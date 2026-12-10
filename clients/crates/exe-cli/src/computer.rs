//! Cross-platform desktop automation with structured perception and low-token feedback.
//!
//! Enhancements over raw click/type/screenshot:
//! - `inspect`: captures the frontmost window's accessibility tree into compact one-line-per-element
//!   handles (`e1..eN`) with bounds and decision-relevant state, cached in process for ref lookup and diffing.
//! - semantic diff: after actions (when a prior `inspect` snapshot exists, or `diff: true`), computes a
//!   compact `~`/`+`/`-` semantic diff of the frontmost window instead of forcing full screenshots.
//! - `ref` targeting: `move`, `click`, `double_click`, `right_click`, and `scroll` accept `ref: "eN"`
//!   from the latest snapshot as well as `(x, y)` coordinates.
//! - `key`, `scroll`, `double_click`, `right_click`, `wait`.
//! - `batch`: executes up to 50 desktop actions in one call, stopping on the first failure with progress
//!   and an end-of-batch semantic diff.
//! - `zoom`: captures and enlarges `{x, y, width, height}` by `scale` using platform-native imaging
//!   (zero extra Rust dependencies), validates the PNG header, and returns exact coordinate mapping.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tokio::process::Command;
use tokio::sync::watch;

use crate::process::{self, ExecError};

pub const DEFAULT_TIMEOUT_SECONDS: u64 = 600;
const MAX_OUTPUT_BYTES: usize = 10_000_000;
const MAX_BATCH_STEPS: usize = 50;
const MAX_WAIT_MS: u64 = 30_000;
const DEFAULT_INSPECT_LIMIT: usize = 120;
const MAX_INSPECT_LIMIT: usize = 300;
const MAX_DIFF_LINES: usize = 60;
const MAX_ZOOM_SIDE: u32 = 2400;
const INSPECT_TIMEOUT: Duration = Duration::from_secs(12);
const POST_ACTION_SETTLE_MS: u64 = 120;

static LAST_SNAPSHOT: OnceLock<Mutex<Option<AxSnapshot>>> = OnceLock::new();

fn snapshot_cache() -> &'static Mutex<Option<AxSnapshot>> {
    LAST_SNAPSHOT.get_or_init(|| Mutex::new(None))
}

fn get_last_snapshot() -> Option<AxSnapshot> {
    snapshot_cache().lock().ok().and_then(|guard| guard.clone())
}

fn set_last_snapshot(snapshot: AxSnapshot) {
    if let Ok(mut guard) = snapshot_cache().lock() {
        *guard = Some(snapshot);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AxElement {
    pub ref_id: String,
    pub role: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    pub enabled: bool,
    pub focused: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bounds: Option<[i64; 4]>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AxSnapshot {
    pub app: String,
    pub window: String,
    pub elements: Vec<AxElement>,
    pub total: usize,
    pub truncated: bool,
}

#[derive(Deserialize)]
struct RawSnapshot {
    #[serde(default)]
    app: String,
    #[serde(default)]
    window: String,
    #[serde(default)]
    elements: Vec<RawElement>,
}

#[derive(Deserialize)]
struct RawElement {
    #[serde(default)]
    role: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    value: Option<String>,
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default)]
    focused: bool,
    #[serde(default)]
    bounds: Option<[i64; 4]>,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffReport {
    pub changed: bool,
    pub summary: String,
    pub added: usize,
    pub removed: usize,
    pub modified: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PointerKind {
    Move,
    Click,
    DoubleClick,
    RightClick,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Modifier {
    Command,
    Control,
    Alt,
    Shift,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct KeyChord {
    modifiers: Vec<Modifier>,
    key: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ZoomRegion {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZoomPlan {
    pub region: ZoomRegion,
    pub out_width: u32,
    pub out_height: u32,
    pub scale_x: f64,
    pub scale_y: f64,
}

pub enum ComputerExecError {
    InvalidArgs(String),
    Cancelled,
    TimedOut(Duration),
    Failed { code: &'static str, message: String },
}

impl From<ExecError> for ComputerExecError {
    fn from(error: ExecError) -> Self {
        match error {
            ExecError::Cancelled => Self::Cancelled,
            ExecError::TimedOut(limit) => Self::TimedOut(limit),
            ExecError::Spawn(err) => Self::Failed {
                code: "spawn_failed",
                message: err.to_string(),
            },
            ExecError::Io(err) => Self::Failed {
                code: "exec_failed",
                message: err.to_string(),
            },
        }
    }
}

fn truncate_bytes(bytes: &[u8], limit: usize) -> String {
    let slice = if bytes.len() > limit {
        &bytes[..limit]
    } else {
        bytes
    };
    String::from_utf8_lossy(slice).into_owned()
}

fn required_string<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .with_context(|| format!("{key} is required"))
}

fn optional_i64(args: &Value, key: &str) -> Option<i64> {
    args.get(key).and_then(|value| {
        value
            .as_i64()
            .or_else(|| value.as_f64().map(|n| n.round() as i64))
    })
}

fn required_i64(args: &Value, key: &str) -> Result<i64> {
    optional_i64(args, key).with_context(|| format!("{key} is required"))
}

fn resolve_ref_center_in(snapshot: &AxSnapshot, ref_id: &str) -> Result<(i64, i64)> {
    let element = snapshot
        .elements
        .iter()
        .find(|el| el.ref_id == ref_id)
        .with_context(|| {
            format!("element ref \"{ref_id}\" not found in latest snapshot; call inspect again")
        })?;
    let bounds = element
        .bounds
        .with_context(|| format!("element ref \"{ref_id}\" has no screen bounds"))?;
    ensure!(
        bounds[2] > 0 && bounds[3] > 0,
        "element ref \"{ref_id}\" has empty bounds"
    );
    Ok((bounds[0] + bounds[2] / 2, bounds[1] + bounds[3] / 2))
}

fn resolve_coordinates(args: &Value, required: bool) -> Result<Option<(i64, i64)>> {
    if let Some(ref_id) = args
        .get("ref")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        let snapshot = get_last_snapshot().context(
            "no accessibility snapshot cached yet; call computer_use inspect before using `ref`",
        )?;
        let coords = resolve_ref_center_in(&snapshot, ref_id.trim())?;
        return Ok(Some(coords));
    }
    let x = optional_i64(args, "x");
    let y = optional_i64(args, "y");
    match (x, y) {
        (Some(x), Some(y)) => Ok(Some((x, y))),
        (None, None) if !required => Ok(None),
        _ => bail!("coordinates require (`x` and `y`) or `ref`"),
    }
}

fn validate_action_args(action: &str, args: &Value, in_batch: bool) -> Result<()> {
    match action {
        "move" | "click" | "double_click" | "right_click" => {
            let has_ref = args
                .get("ref")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());
            let has_xy = optional_i64(args, "x").is_some() && optional_i64(args, "y").is_some();
            ensure!(
                has_ref || has_xy,
                "{action} requires (`x` and `y`) or `ref`"
            );
        }
        "type" => {
            required_string(args, "text")?;
        }
        "key" => {
            parse_key_chord(required_string(args, "key")?)?;
        }
        "scroll" => {
            let dx = optional_i64(args, "dx").unwrap_or(0);
            let dy = optional_i64(args, "dy").unwrap_or(0);
            ensure!(dx != 0 || dy != 0, "scroll requires non-zero `dx` or `dy`");
        }
        "wait" => {
            let ms = args
                .get("ms")
                .and_then(Value::as_u64)
                .context("wait requires `ms`")?;
            ensure!(ms <= MAX_WAIT_MS, "wait `ms` must be at most {MAX_WAIT_MS}");
        }
        "inspect" | "screenshot" => {}
        "zoom" => {
            let x = required_i64(args, "x")?;
            let y = required_i64(args, "y")?;
            let width = required_i64(args, "width")?;
            let height = required_i64(args, "height")?;
            ensure!(x >= 0 && y >= 0, "zoom `x` and `y` must be non-negative");
            ensure!(
                width > 0 && height > 0,
                "zoom `width` and `height` must be positive"
            );
            if let Some(scale) = args.get("scale").and_then(Value::as_f64) {
                ensure!(
                    (1.0..=4.0).contains(&scale),
                    "zoom `scale` must be between 1.0 and 4.0"
                );
            }
        }
        "batch" => {
            ensure!(!in_batch, "nested batch is not supported");
            let steps = args
                .get("steps")
                .and_then(Value::as_array)
                .context("batch requires a non-empty `steps` array")?;
            ensure!(!steps.is_empty(), "batch `steps` must not be empty");
            ensure!(
                steps.len() <= MAX_BATCH_STEPS,
                "batch supports at most {MAX_BATCH_STEPS} steps, got {}",
                steps.len()
            );
            for (index, step) in steps.iter().enumerate() {
                let step_action = required_string(step, "action")
                    .with_context(|| format!("batch step {index} requires `action`"))?;
                validate_action_args(step_action, step, true)
                    .with_context(|| format!("batch step {index} ({step_action}) is invalid"))?;
            }
        }
        unknown => bail!("unsupported computer action: {unknown}"),
    }
    Ok(())
}

pub async fn execute(
    action: &str,
    args: &Value,
    limit: Duration,
    cancel: &mut watch::Receiver<bool>,
) -> std::result::Result<(bool, Value), ComputerExecError> {
    if let Err(error) = validate_action_args(action, args, false) {
        return Err(ComputerExecError::InvalidArgs(error.to_string()));
    }
    if action == "batch" {
        return run_batch(args, limit, cancel).await;
    }

    let before_snapshot = get_last_snapshot();
    let want_diff = match args.get("diff").and_then(Value::as_bool) {
        Some(explicit) => explicit,
        None => before_snapshot.is_some() && !matches!(action, "inspect" | "screenshot" | "zoom"),
    };

    let (ok, mut output) = run_single_action(action, args, limit, cancel).await?;
    if ok && want_diff {
        attach_semantic_diff(before_snapshot, &mut output, limit, cancel).await;
    }
    Ok((ok, output))
}

async fn run_single_action(
    action: &str,
    args: &Value,
    limit: Duration,
    cancel: &mut watch::Receiver<bool>,
) -> std::result::Result<(bool, Value), ComputerExecError> {
    match action {
        "move" | "click" | "double_click" | "right_click" => {
            let (x, y) = resolve_coordinates(args, true)
                .map_err(|e| ComputerExecError::InvalidArgs(e.to_string()))?
                .unwrap();
            let kind = match action {
                "move" => PointerKind::Move,
                "click" => PointerKind::Click,
                "double_click" => PointerKind::DoubleClick,
                _ => PointerKind::RightClick,
            };
            let cmd = platform_pointer_command(kind, x, y);
            let output = process::output(cmd, limit, cancel).await?;
            let mut body = command_output_json(action, &output);
            if let Some(map) = body.as_object_mut() {
                map.insert("x".into(), json!(x));
                map.insert("y".into(), json!(y));
                if let Some(ref_id) = args.get("ref").and_then(Value::as_str) {
                    map.insert("ref".into(), json!(ref_id));
                }
            }
            Ok((output.status.success(), body))
        }
        "type" => {
            let text = required_string(args, "text")
                .map_err(|e| ComputerExecError::InvalidArgs(e.to_string()))?;
            let cmd = platform_type_command(text)
                .map_err(|e| ComputerExecError::InvalidArgs(e.to_string()))?;
            let output = process::output(cmd, limit, cancel).await?;
            Ok((
                output.status.success(),
                command_output_json("type", &output),
            ))
        }
        "key" => {
            let key_raw = required_string(args, "key")
                .map_err(|e| ComputerExecError::InvalidArgs(e.to_string()))?;
            let chord = parse_key_chord(key_raw)
                .map_err(|e| ComputerExecError::InvalidArgs(e.to_string()))?;
            let cmd = platform_key_command(&chord)
                .map_err(|e| ComputerExecError::InvalidArgs(e.to_string()))?;
            let output = process::output(cmd, limit, cancel).await?;
            let mut body = command_output_json("key", &output);
            if let Some(map) = body.as_object_mut() {
                map.insert("key".into(), json!(key_raw));
            }
            Ok((output.status.success(), body))
        }
        "scroll" => {
            let coords = resolve_coordinates(args, false)
                .map_err(|e| ComputerExecError::InvalidArgs(e.to_string()))?;
            let dx = optional_i64(args, "dx").unwrap_or(0);
            let dy = optional_i64(args, "dy").unwrap_or(0);
            let cmd = platform_scroll_command(coords.map(|c| c.0), coords.map(|c| c.1), dx, dy);
            let output = process::output(cmd, limit, cancel).await?;
            let mut body = command_output_json("scroll", &output);
            if let Some(map) = body.as_object_mut() {
                map.insert("dx".into(), json!(dx));
                map.insert("dy".into(), json!(dy));
            }
            Ok((output.status.success(), body))
        }
        "wait" => {
            let ms = args
                .get("ms")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                .min(MAX_WAIT_MS);
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(ms)) => {}
                _ = process::wait_cancelled(cancel) => return Err(ComputerExecError::Cancelled),
            }
            Ok((
                true,
                json!({
                    "tool": "computer_use",
                    "action": "wait",
                    "waited_ms": ms,
                }),
            ))
        }
        "inspect" => {
            let filter_text = args.get("text").and_then(Value::as_str);
            let elem_limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .map(|v| (v as usize).clamp(1, MAX_INSPECT_LIMIT))
                .unwrap_or(DEFAULT_INSPECT_LIMIT);
            let snapshot = capture_accessibility_snapshot(
                filter_text,
                elem_limit,
                limit.min(INSPECT_TIMEOUT),
                cancel,
            )
            .await?;
            let lines = format_snapshot(&snapshot);
            let shown = snapshot.elements.len();
            let total = snapshot.total;
            let truncated = snapshot.truncated;
            let app = snapshot.app.clone();
            let window = snapshot.window.clone();
            set_last_snapshot(snapshot);
            Ok((
                true,
                json!({
                    "tool": "computer_use",
                    "action": "inspect",
                    "app": app,
                    "window": window,
                    "shown": shown,
                    "total": total,
                    "truncated": truncated,
                    "remaining": total.saturating_sub(shown),
                    "lines": lines,
                }),
            ))
        }
        "screenshot" => {
            let png_bytes =
                capture_png(platform_screenshot_command(), "screenshot", limit, cancel).await?;
            let dims = png_dimensions(&png_bytes).ok();
            let mut body = json!({
                "tool": "computer_use",
                "action": "screenshot",
                "media_type": "image/png",
                "data": STANDARD.encode(&png_bytes),
            });
            if let Some((w, h)) = dims {
                body["width"] = json!(w);
                body["height"] = json!(h);
            }
            Ok((true, body))
        }
        "zoom" => {
            let region = ZoomRegion {
                x: required_i64(args, "x")
                    .map_err(|e| ComputerExecError::InvalidArgs(e.to_string()))?
                    as u32,
                y: required_i64(args, "y")
                    .map_err(|e| ComputerExecError::InvalidArgs(e.to_string()))?
                    as u32,
                width: required_i64(args, "width")
                    .map_err(|e| ComputerExecError::InvalidArgs(e.to_string()))?
                    as u32,
                height: required_i64(args, "height")
                    .map_err(|e| ComputerExecError::InvalidArgs(e.to_string()))?
                    as u32,
            };
            let scale = args.get("scale").and_then(Value::as_f64).unwrap_or(2.0);
            let plan = compute_zoom_plan(region, scale)
                .map_err(|e| ComputerExecError::InvalidArgs(e.to_string()))?;
            let png_bytes =
                capture_png(platform_zoom_command(&plan), "zoom", limit, cancel).await?;
            let (out_w, out_h) =
                png_dimensions(&png_bytes).map_err(|err| ComputerExecError::Failed {
                    code: "zoom_failed",
                    message: err.to_string(),
                })?;
            let scale_x = (out_w as f64) / (plan.region.width as f64);
            let scale_y = (out_h as f64) / (plan.region.height as f64);
            Ok((
                true,
                json!({
                    "tool": "computer_use",
                    "action": "zoom",
                    "media_type": "image/png",
                    "data": STANDARD.encode(&png_bytes),
                    "region": {
                        "x": plan.region.x,
                        "y": plan.region.y,
                        "width": plan.region.width,
                        "height": plan.region.height,
                    },
                    "output_size": {
                        "width": out_w,
                        "height": out_h,
                    },
                    "scale": {
                        "x": scale_x,
                        "y": scale_y,
                    },
                    "coordinate_mapping": "screen_x = region.x + img_x / scale.x; screen_y = region.y + img_y / scale.y",
                }),
            ))
        }
        unknown => Err(ComputerExecError::InvalidArgs(format!(
            "unsupported computer action: {unknown}"
        ))),
    }
}

async fn run_batch(
    args: &Value,
    limit: Duration,
    cancel: &mut watch::Receiver<bool>,
) -> std::result::Result<(bool, Value), ComputerExecError> {
    let steps = args
        .get("steps")
        .and_then(Value::as_array)
        .ok_or_else(|| ComputerExecError::InvalidArgs("batch requires `steps`".into()))?;
    let total = steps.len();
    let before_snapshot = get_last_snapshot();
    let want_diff = match args.get("diff").and_then(Value::as_bool) {
        Some(explicit) => explicit,
        None => before_snapshot.is_some(),
    };

    let mut step_results = Vec::with_capacity(total);
    let mut last_image: Option<Value> = None;
    let mut last_inspect: Option<Value> = None;

    for (index, step) in steps.iter().enumerate() {
        let step_action = required_string(step, "action")
            .map_err(|e| ComputerExecError::InvalidArgs(e.to_string()))?;
        match run_single_action(step_action, step, limit, cancel).await {
            Ok((true, output)) => {
                if matches!(step_action, "screenshot" | "zoom") {
                    last_image = Some(output.clone());
                    step_results.push(json!({
                        "index": index,
                        "action": step_action,
                        "ok": true,
                        "bytes_base64": output.get("data").and_then(Value::as_str).map(str::len).unwrap_or(0),
                    }));
                } else if step_action == "inspect" {
                    last_inspect = Some(output.clone());
                    step_results.push(json!({
                        "index": index,
                        "action": step_action,
                        "ok": true,
                        "shown": output.get("shown").cloned().unwrap_or(Value::Null),
                        "total": output.get("total").cloned().unwrap_or(Value::Null),
                    }));
                } else {
                    step_results.push(json!({
                        "index": index,
                        "action": step_action,
                        "ok": true,
                    }));
                }
            }
            Ok((false, output)) => {
                let err_msg = output
                    .get("stderr")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("desktop action exited non-zero")
                    .trim()
                    .to_owned();
                let mut map = batch_failure_map(index, total, &err_msg, step_results);
                if want_diff {
                    attach_semantic_diff_to_map(before_snapshot, &mut map, limit, cancel).await;
                }
                return Ok((true, Value::Object(map)));
            }
            Err(ComputerExecError::Cancelled) => return Err(ComputerExecError::Cancelled),
            Err(ComputerExecError::TimedOut(dur)) => return Err(ComputerExecError::TimedOut(dur)),
            Err(ComputerExecError::InvalidArgs(msg))
            | Err(ComputerExecError::Failed { message: msg, .. }) => {
                let mut map = batch_failure_map(index, total, &msg, step_results);
                if want_diff {
                    attach_semantic_diff_to_map(before_snapshot, &mut map, limit, cancel).await;
                }
                return Ok((true, Value::Object(map)));
            }
        }
    }

    let mut map = Map::new();
    map.insert("tool".into(), json!("computer_use"));
    map.insert("action".into(), json!("batch"));
    map.insert("all_succeeded".into(), json!(true));
    map.insert("completed".into(), json!(total));
    map.insert("total".into(), json!(total));
    map.insert("steps".into(), Value::Array(step_results));
    if let Some(inspect) = last_inspect {
        map.insert("inspect".into(), inspect);
    }
    if let Some(img) = last_image {
        if let Some(data) = img.get("data").cloned() {
            map.insert("data".into(), data);
            map.insert("media_type".into(), json!("image/png"));
        }
        if let Some(region) = img.get("region").cloned() {
            map.insert("region".into(), region);
        }
        if let Some(scale) = img.get("scale").cloned() {
            map.insert("scale".into(), scale);
        }
    }
    if want_diff {
        attach_semantic_diff_to_map(before_snapshot, &mut map, limit, cancel).await;
    }
    Ok((true, Value::Object(map)))
}

fn batch_failure_map(
    stopped_at: usize,
    total: usize,
    error: &str,
    steps: Vec<Value>,
) -> Map<String, Value> {
    let mut map = Map::new();
    map.insert("tool".into(), json!("computer_use"));
    map.insert("action".into(), json!("batch"));
    map.insert("all_succeeded".into(), json!(false));
    map.insert("completed".into(), json!(stopped_at));
    map.insert("total".into(), json!(total));
    map.insert("stopped_at".into(), json!(stopped_at));
    map.insert("error".into(), json!(error));
    map.insert("steps".into(), Value::Array(steps));
    map
}

async fn attach_semantic_diff(
    before: Option<AxSnapshot>,
    output: &mut Value,
    limit: Duration,
    cancel: &mut watch::Receiver<bool>,
) {
    if let Some(map) = output.as_object_mut() {
        attach_semantic_diff_to_map(before, map, limit, cancel).await;
    }
}

async fn attach_semantic_diff_to_map(
    before: Option<AxSnapshot>,
    map: &mut Map<String, Value>,
    limit: Duration,
    cancel: &mut watch::Receiver<bool>,
) {
    tokio::time::sleep(Duration::from_millis(POST_ACTION_SETTLE_MS)).await;
    let Ok(after) = capture_accessibility_snapshot(
        None,
        DEFAULT_INSPECT_LIMIT,
        limit.min(INSPECT_TIMEOUT),
        cancel,
    )
    .await
    else {
        return;
    };
    if let Some(prev) = before {
        let report = diff_snapshots(&prev, &after);
        map.insert(
            "diff".into(),
            json!({
                "changed": report.changed,
                "added": report.added,
                "removed": report.removed,
                "modified": report.modified,
                "summary": report.summary,
            }),
        );
    } else {
        map.insert("inspect".into(), json!(format_snapshot(&after)));
    }
    set_last_snapshot(after);
}

fn command_output_json(action: &str, output: &std::process::Output) -> Value {
    let stdout_bytes = output.stdout.len().min(MAX_OUTPUT_BYTES);
    let stderr_bytes = output.stderr.len().min(MAX_OUTPUT_BYTES - stdout_bytes);
    json!({
        "tool": "computer_use",
        "action": action,
        "exit_code": output.status.code(),
        "stdout": truncate_bytes(&output.stdout, stdout_bytes),
        "stderr": truncate_bytes(&output.stderr, stderr_bytes),
    })
}

async fn capture_png(
    command: Command,
    label: &str,
    limit: Duration,
    cancel: &mut watch::Receiver<bool>,
) -> std::result::Result<Vec<u8>, ComputerExecError> {
    let output = process::output(command, limit, cancel).await?;
    let code = if label == "zoom" {
        "zoom_failed"
    } else {
        "screenshot_failed"
    };
    if !output.status.success() {
        return Err(ComputerExecError::Failed {
            code,
            message: format!(
                "{label} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ),
        });
    }
    let data = String::from_utf8(output.stdout).map_err(|_| ComputerExecError::Failed {
        code,
        message: format!("{label} output is not UTF-8"),
    })?;
    let compact: String = data.chars().filter(|c| !c.is_whitespace()).collect();
    STANDARD
        .decode(compact.as_bytes())
        .map_err(|err| ComputerExecError::Failed {
            code,
            message: format!("{label} base64 decode failed: {err}"),
        })
}

async fn capture_accessibility_snapshot(
    filter_text: Option<&str>,
    elem_limit: usize,
    limit: Duration,
    cancel: &mut watch::Receiver<bool>,
) -> std::result::Result<AxSnapshot, ComputerExecError> {
    let cmd = platform_inspect_command();
    let output = process::output(cmd, limit, cancel).await?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        return Err(ComputerExecError::Failed {
            code: "inspect_failed",
            message: format!("accessibility inspect failed: {detail}"),
        });
    }
    let text = String::from_utf8_lossy(&output.stdout);
    parse_raw_snapshot(&text, filter_text, elem_limit).map_err(|err| ComputerExecError::Failed {
        code: "inspect_failed",
        message: err.to_string(),
    })
}

// --- pure Rust PNG header inspection & zoom math -----------------------------

pub fn compute_zoom_plan(region: ZoomRegion, scale: f64) -> Result<ZoomPlan> {
    ensure!(
        region.width > 0 && region.height > 0,
        "zoom width and height must be positive"
    );
    ensure!(
        (1.0..=4.0).contains(&scale),
        "zoom scale must be between 1.0 and 4.0"
    );
    let desired_w = (region.width as f64) * scale;
    let desired_h = (region.height as f64) * scale;
    let cap_factor = (MAX_ZOOM_SIDE as f64 / desired_w)
        .min(MAX_ZOOM_SIDE as f64 / desired_h)
        .min(1.0);
    let out_width = (desired_w * cap_factor).round().max(1.0) as u32;
    let out_height = (desired_h * cap_factor).round().max(1.0) as u32;
    Ok(ZoomPlan {
        region,
        out_width,
        out_height,
        scale_x: (out_width as f64) / (region.width as f64),
        scale_y: (out_height as f64) / (region.height as f64),
    })
}

/// Validates PNG magic + IHDR chunk and reads `(width, height)` in pure Rust.
pub fn png_dimensions(bytes: &[u8]) -> Result<(u32, u32)> {
    const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    ensure!(
        bytes.len() >= 24 && &bytes[0..8] == PNG_MAGIC && &bytes[12..16] == b"IHDR",
        "output is not a valid PNG image"
    );
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    ensure!(width > 0 && height > 0, "PNG has zero dimensions");
    Ok((width, height))
}

// --- pure Rust accessibility formatting & semantic diff ----------------------

fn norm_ws(text: &str, max_chars: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        collapsed
    } else {
        let mut out: String = collapsed
            .chars()
            .take(max_chars.saturating_sub(1))
            .collect();
        out.push('…');
        out
    }
}

fn is_meaningful_element(el: &RawElement) -> bool {
    let role = el.role.trim().to_lowercase();
    let has_text =
        !el.name.trim().is_empty() || el.value.as_deref().is_some_and(|v| !v.trim().is_empty());
    if has_text || el.focused {
        return true;
    }
    matches!(
        role.as_str(),
        "button"
            | "axbutton"
            | "checkbox"
            | "axcheckbox"
            | "radiobutton"
            | "axradiobutton"
            | "textfield"
            | "axtextfield"
            | "textarea"
            | "axtextarea"
            | "combobox"
            | "axcombobox"
            | "popupbutton"
            | "axpopupbutton"
            | "link"
            | "axlink"
            | "menuitem"
            | "axmenuitem"
            | "tab"
            | "axtab"
            | "slider"
            | "axslider"
    )
}

fn clean_role(raw: &str) -> String {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix("AX")
        .or_else(|| trimmed.strip_prefix("ControlType."))
        .unwrap_or(trimmed);
    stripped.to_lowercase()
}

pub fn parse_raw_snapshot(
    json_text: &str,
    filter_text: Option<&str>,
    elem_limit: usize,
) -> Result<AxSnapshot> {
    let raw: RawSnapshot =
        serde_json::from_str(json_text.trim()).context("invalid accessibility JSON output")?;
    let needle = filter_text
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty());

    let filtered: Vec<&RawElement> = raw
        .elements
        .iter()
        .filter(|el| is_meaningful_element(el))
        .filter(|el| {
            let Some(needle) = needle.as_deref() else {
                return true;
            };
            let hay = format!(
                "{} {} {}",
                clean_role(&el.role),
                el.name,
                el.value.as_deref().unwrap_or("")
            )
            .to_lowercase();
            hay.contains(needle)
        })
        .collect();

    let total = filtered.len();
    let take = total.min(elem_limit);
    let elements = filtered
        .into_iter()
        .take(take)
        .enumerate()
        .map(|(i, el)| AxElement {
            ref_id: format!("e{}", i + 1),
            role: clean_role(&el.role),
            name: norm_ws(&el.name, 100),
            value: el
                .value
                .as_deref()
                .map(|v| norm_ws(v, 80))
                .filter(|v| !v.is_empty()),
            enabled: el.enabled,
            focused: el.focused,
            bounds: el.bounds,
        })
        .collect();

    Ok(AxSnapshot {
        app: norm_ws(&raw.app, 80),
        window: norm_ws(&raw.window, 120),
        elements,
        total,
        truncated: total > take,
    })
}

fn format_ax_element(el: &AxElement) -> String {
    let mut parts = vec![el.ref_id.clone(), el.role.clone()];
    if !el.name.is_empty() {
        parts.push(serde_json::to_string(&el.name).unwrap_or_default());
    }
    if let Some(value) = &el.value {
        parts.push(format!(
            "value={}",
            serde_json::to_string(value).unwrap_or_default()
        ));
    }
    if el.focused {
        parts.push("focused".into());
    }
    if !el.enabled {
        parts.push("disabled".into());
    }
    if let Some([x, y, w, h]) = el.bounds {
        parts.push(format!("@({x},{y},{w},{h})"));
    }
    parts.join(" ")
}

pub fn format_snapshot(snapshot: &AxSnapshot) -> String {
    let mut lines = Vec::with_capacity(snapshot.elements.len() + 2);
    lines.push(format!(
        "app={} window={} (shown {} / {})",
        serde_json::to_string(&snapshot.app).unwrap_or_default(),
        serde_json::to_string(&snapshot.window).unwrap_or_default(),
        snapshot.elements.len(),
        snapshot.total,
    ));
    for el in &snapshot.elements {
        lines.push(format_ax_element(el));
    }
    if snapshot.truncated {
        let remaining = snapshot.total.saturating_sub(snapshot.elements.len());
        lines.push(format!(
            "... (truncated: {remaining} more elements; narrow with text)"
        ));
    }
    lines.join("\n")
}

type ElementMatchKey = (String, String, Option<(i64, i64)>);

fn element_match_key(el: &AxElement) -> ElementMatchKey {
    // Bucket coordinates to 8px so sub-pixel or minor scroll jitter still aligns the same widget.
    let bucket = el.bounds.map(|[x, y, _, _]| (x / 8, y / 8));
    (el.role.clone(), el.name.clone(), bucket)
}

pub fn diff_snapshots(before: &AxSnapshot, after: &AxSnapshot) -> DiffReport {
    let mut lines = Vec::new();
    let mut added = 0usize;
    let mut removed = 0usize;
    let mut modified = 0usize;

    if before.app != after.app || before.window != after.window {
        lines.push(format!(
            "window: \"{}/{}\" -> \"{}/{}\"",
            before.app, before.window, after.app, after.window
        ));
    }

    let mut before_map: HashMap<ElementMatchKey, Vec<&AxElement>> = HashMap::new();
    for el in &before.elements {
        before_map
            .entry(element_match_key(el))
            .or_default()
            .push(el);
    }

    for el in &after.elements {
        let key = element_match_key(el);
        if let Some(list) = before_map.get_mut(&key) {
            if let Some(prev) = list.first().copied() {
                list.remove(0);
                let mut diffs = Vec::new();
                if prev.value != el.value {
                    diffs.push(format!(
                        "value: {:?} -> {:?}",
                        prev.value.as_deref().unwrap_or(""),
                        el.value.as_deref().unwrap_or("")
                    ));
                }
                if prev.enabled != el.enabled {
                    diffs.push(if el.enabled { "enabled" } else { "disabled" }.into());
                }
                if prev.focused != el.focused {
                    diffs.push(if el.focused { "focused" } else { "blurred" }.into());
                }
                if !diffs.is_empty() {
                    modified += 1;
                    lines.push(format!(
                        "~ {} {} {} [{}]",
                        el.ref_id,
                        el.role,
                        serde_json::to_string(&el.name).unwrap_or_default(),
                        diffs.join(", ")
                    ));
                }
                continue;
            }
        }
        added += 1;
        lines.push(format!("+ {}", format_ax_element(el)));
    }

    for remaining in before_map.into_values() {
        for prev in remaining {
            removed += 1;
            lines.push(format!(
                "- {} {}",
                prev.role,
                serde_json::to_string(&prev.name).unwrap_or_default()
            ));
        }
    }

    let changed = !lines.is_empty();
    let summary = if !changed {
        "no UI change detected".into()
    } else if lines.len() > MAX_DIFF_LINES {
        let extra = lines.len() - MAX_DIFF_LINES;
        let mut clipped = lines[..MAX_DIFF_LINES].to_vec();
        clipped.push(format!("... ({extra} more changes)"));
        clipped.join("\n")
    } else {
        lines.join("\n")
    };

    DiffReport {
        changed,
        summary,
        added,
        removed,
        modified,
    }
}

// --- cross-platform key chord parsing & formatting ---------------------------

fn parse_key_chord(raw: &str) -> Result<KeyChord> {
    let parts: Vec<&str> = raw
        .split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    ensure!(!parts.is_empty(), "key must not be empty");
    let mut modifiers = Vec::new();
    for &part in &parts[..parts.len() - 1] {
        let modifier = match part.to_ascii_lowercase().as_str() {
            "cmd" | "command" | "meta" | "super" => Modifier::Command,
            "ctrl" | "control" => Modifier::Control,
            "alt" | "option" => Modifier::Alt,
            "shift" => Modifier::Shift,
            other => bail!("unknown modifier key: {other}"),
        };
        if !modifiers.contains(&modifier) {
            modifiers.push(modifier);
        }
    }
    let key = parts[parts.len() - 1].to_owned();
    Ok(KeyChord { modifiers, key })
}

#[allow(dead_code)]
fn macos_key_script(chord: &KeyChord) -> Result<String> {
    let mods: Vec<&str> = chord
        .modifiers
        .iter()
        .map(|m| match m {
            Modifier::Command => "command down",
            Modifier::Control => "control down",
            Modifier::Alt => "option down",
            Modifier::Shift => "shift down",
        })
        .collect();
    let using_clause = if mods.is_empty() {
        String::new()
    } else {
        format!(" using {{{}}}", mods.join(", "))
    };
    let key_code = match chord.key.to_ascii_lowercase().as_str() {
        "return" | "enter" => Some(36),
        "tab" => Some(48),
        "space" => Some(49),
        "backspace" | "delete" => Some(51),
        "escape" | "esc" => Some(53),
        "left" | "arrowleft" => Some(123),
        "right" | "arrowright" => Some(124),
        "down" | "arrowdown" => Some(125),
        "up" | "arrowup" => Some(126),
        "home" => Some(115),
        "end" => Some(119),
        "pageup" => Some(116),
        "pagedown" => Some(121),
        "forwarddelete" => Some(117),
        _ => None,
    };
    if let Some(code) = key_code {
        Ok(format!(
            "tell application \"System Events\" to key code {code}{using_clause}"
        ))
    } else if chord.key.chars().count() == 1 {
        Ok(format!(
            "tell application \"System Events\" to keystroke {}{using_clause}",
            serde_json::to_string(&chord.key)?
        ))
    } else {
        bail!("unsupported macOS key: {}", chord.key)
    }
}

#[allow(dead_code)]
fn windows_sendkeys_string(chord: &KeyChord) -> String {
    let mut seq = String::new();
    for modifier in &chord.modifiers {
        match modifier {
            Modifier::Command | Modifier::Control => seq.push('^'),
            Modifier::Alt => seq.push('%'),
            Modifier::Shift => seq.push('+'),
        }
    }
    let key = match chord.key.to_ascii_lowercase().as_str() {
        "return" | "enter" => "{ENTER}".into(),
        "tab" => "{TAB}".into(),
        "escape" | "esc" => "{ESC}".into(),
        "backspace" => "{BACKSPACE}".into(),
        "delete" | "forwarddelete" => "{DELETE}".into(),
        "space" => " ".into(),
        "up" | "arrowup" => "{UP}".into(),
        "down" | "arrowdown" => "{DOWN}".into(),
        "left" | "arrowleft" => "{LEFT}".into(),
        "right" | "arrowright" => "{RIGHT}".into(),
        "home" => "{HOME}".into(),
        "end" => "{END}".into(),
        "pageup" => "{PGUP}".into(),
        "pagedown" => "{PGDN}".into(),
        _ => chord.key.clone(),
    };
    seq.push_str(&key);
    seq
}

#[allow(dead_code)]
fn linux_xdotool_key(chord: &KeyChord) -> String {
    let mut parts: Vec<String> = chord
        .modifiers
        .iter()
        .map(|m| match m {
            Modifier::Command => "super".into(),
            Modifier::Control => "ctrl".into(),
            Modifier::Alt => "alt".into(),
            Modifier::Shift => "shift".into(),
        })
        .collect();
    let key = match chord.key.to_ascii_lowercase().as_str() {
        "return" | "enter" => "Return",
        "tab" => "Tab",
        "escape" | "esc" => "Escape",
        "backspace" => "BackSpace",
        "delete" | "forwarddelete" => "Delete",
        "space" => "space",
        "up" | "arrowup" => "Up",
        "down" | "arrowdown" => "Down",
        "left" | "arrowleft" => "Left",
        "right" | "arrowright" => "Right",
        "home" => "Home",
        "end" => "End",
        "pageup" => "Prior",
        "pagedown" => "Next",
        _ => chord.key.as_str(),
    };
    parts.push(key.into());
    parts.join("+")
}

// --- platform command builders -----------------------------------------------

fn platform_pointer_command(kind: PointerKind, x: i64, y: i64) -> Command {
    #[cfg(target_os = "macos")]
    {
        let script = match kind {
            PointerKind::Move => format!(
                "ObjC.import('CoreGraphics'); \
                 const pt = {{x: {x}, y: {y}}}; \
                 const ev = $.CGEventCreateMouseEvent($(), $.kCGEventMouseMoved, pt, $.kCGMouseButtonLeft); \
                 $.CGEventPost($.kCGHIDEventTap, ev);"
            ),
            PointerKind::Click => format!(
                "ObjC.import('CoreGraphics'); \
                 const pt = {{x: {x}, y: {y}}}; \
                 const down = $.CGEventCreateMouseEvent($(), $.kCGEventLeftMouseDown, pt, $.kCGMouseButtonLeft); \
                 const up = $.CGEventCreateMouseEvent($(), $.kCGEventLeftMouseUp, pt, $.kCGMouseButtonLeft); \
                 $.CGEventPost($.kCGHIDEventTap, down); $.CGEventPost($.kCGHIDEventTap, up);"
            ),
            PointerKind::DoubleClick => format!(
                "ObjC.import('CoreGraphics'); \
                 const pt = {{x: {x}, y: {y}}}; \
                 for (let n = 1; n <= 2; n++) {{ \
                   const down = $.CGEventCreateMouseEvent($(), $.kCGEventLeftMouseDown, pt, $.kCGMouseButtonLeft); \
                   const up = $.CGEventCreateMouseEvent($(), $.kCGEventLeftMouseUp, pt, $.kCGMouseButtonLeft); \
                   $.CGEventSetIntegerValueField(down, $.kCGMouseEventClickState, n); \
                   $.CGEventSetIntegerValueField(up, $.kCGMouseEventClickState, n); \
                   $.CGEventPost($.kCGHIDEventTap, down); $.CGEventPost($.kCGHIDEventTap, up); \
                 }}"
            ),
            PointerKind::RightClick => format!(
                "ObjC.import('CoreGraphics'); \
                 const pt = {{x: {x}, y: {y}}}; \
                 const down = $.CGEventCreateMouseEvent($(), $.kCGEventRightMouseDown, pt, $.kCGMouseButtonRight); \
                 const up = $.CGEventCreateMouseEvent($(), $.kCGEventRightMouseUp, pt, $.kCGMouseButtonRight); \
                 $.CGEventPost($.kCGHIDEventTap, down); $.CGEventPost($.kCGHIDEventTap, up);"
            ),
        };
        let mut command = Command::new("/usr/bin/osascript");
        command.args(["-l", "JavaScript", "-e", &script]);
        command
    }
    #[cfg(target_os = "windows")]
    {
        let script = match kind {
            PointerKind::Move => format!(
                "Add-Type -AssemblyName System.Windows.Forms; \
                 [System.Windows.Forms.Cursor]::Position=New-Object System.Drawing.Point({x},{y})"
            ),
            PointerKind::Click => format!(
                "Add-Type -TypeDefinition 'using System; using System.Runtime.InteropServices; \
                 public class Mouse {{ [DllImport(\"user32.dll\")] public static extern void mouse_event(int f,int x,int y,int d,int e); \
                 [DllImport(\"user32.dll\")] public static extern bool SetCursorPos(int x,int y); }}'; \
                 [Mouse]::SetCursorPos({x},{y}); [Mouse]::mouse_event(2,0,0,0,0); [Mouse]::mouse_event(4,0,0,0,0)"
            ),
            PointerKind::DoubleClick => format!(
                "Add-Type -TypeDefinition 'using System; using System.Runtime.InteropServices; \
                 public class Mouse {{ [DllImport(\"user32.dll\")] public static extern void mouse_event(int f,int x,int y,int d,int e); \
                 [DllImport(\"user32.dll\")] public static extern bool SetCursorPos(int x,int y); }}'; \
                 [Mouse]::SetCursorPos({x},{y}); \
                 [Mouse]::mouse_event(2,0,0,0,0); [Mouse]::mouse_event(4,0,0,0,0); \
                 Start-Sleep -Milliseconds 50; \
                 [Mouse]::mouse_event(2,0,0,0,0); [Mouse]::mouse_event(4,0,0,0,0)"
            ),
            PointerKind::RightClick => format!(
                "Add-Type -TypeDefinition 'using System; using System.Runtime.InteropServices; \
                 public class Mouse {{ [DllImport(\"user32.dll\")] public static extern void mouse_event(int f,int x,int y,int d,int e); \
                 [DllImport(\"user32.dll\")] public static extern bool SetCursorPos(int x,int y); }}'; \
                 [Mouse]::SetCursorPos({x},{y}); [Mouse]::mouse_event(8,0,0,0,0); [Mouse]::mouse_event(16,0,0,0,0)"
            ),
        };
        let mut command = Command::new("powershell");
        command.args(["-NoProfile", "-Command", &script]);
        command
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut command = Command::new("xdotool");
        match kind {
            PointerKind::Move => {
                command.args(["mousemove", &x.to_string(), &y.to_string()]);
            }
            PointerKind::Click => {
                command.args([
                    "mousemove",
                    "--sync",
                    &x.to_string(),
                    &y.to_string(),
                    "click",
                    "1",
                ]);
            }
            PointerKind::DoubleClick => {
                command.args([
                    "mousemove",
                    "--sync",
                    &x.to_string(),
                    &y.to_string(),
                    "click",
                    "--repeat",
                    "2",
                    "1",
                ]);
            }
            PointerKind::RightClick => {
                command.args([
                    "mousemove",
                    "--sync",
                    &x.to_string(),
                    &y.to_string(),
                    "click",
                    "3",
                ]);
            }
        }
        command
    }
}

fn platform_type_command(text: &str) -> Result<Command> {
    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "tell application \"System Events\" to keystroke {}",
            serde_json::to_string(text)?
        );
        let mut command = Command::new("/usr/bin/osascript");
        command.args(["-e", &script]);
        Ok(command)
    }
    #[cfg(target_os = "windows")]
    {
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.SendKeys]::SendWait({})",
            serde_json::to_string(text)?
        );
        let mut command = Command::new("powershell");
        command.args(["-NoProfile", "-Command", &script]);
        Ok(command)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut command = Command::new("xdotool");
        command.args(["type", "--delay", "1", "--", text]);
        Ok(command)
    }
}

fn platform_key_command(chord: &KeyChord) -> Result<Command> {
    #[cfg(target_os = "macos")]
    {
        let script = macos_key_script(chord)?;
        let mut command = Command::new("/usr/bin/osascript");
        command.args(["-e", &script]);
        Ok(command)
    }
    #[cfg(target_os = "windows")]
    {
        let seq = windows_sendkeys_string(chord);
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.SendKeys]::SendWait({})",
            serde_json::to_string(&seq)?
        );
        let mut command = Command::new("powershell");
        command.args(["-NoProfile", "-Command", &script]);
        Ok(command)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let key = linux_xdotool_key(chord);
        let mut command = Command::new("xdotool");
        command.args(["key", "--clearmodifiers", &key]);
        Ok(command)
    }
}

fn platform_scroll_command(x: Option<i64>, y: Option<i64>, dx: i64, dy: i64) -> Command {
    #[cfg(target_os = "macos")]
    {
        let move_part = match (x, y) {
            (Some(x), Some(y)) => format!(
                "const m = $.CGEventCreateMouseEvent($(), $.kCGEventMouseMoved, {{x: {x}, y: {y}}}, $.kCGMouseButtonLeft); \
                 $.CGEventPost($.kCGHIDEventTap, m);"
            ),
            _ => String::new(),
        };
        let script = format!(
            "ObjC.import('CoreGraphics'); {move_part} \
             const ev = $.CGEventCreateScrollWheelEvent($(), $.kCGScrollEventUnitLine, 2, {dy}, {dx}); \
             $.CGEventPost($.kCGHIDEventTap, ev);"
        );
        let mut command = Command::new("/usr/bin/osascript");
        command.args(["-l", "JavaScript", "-e", &script]);
        command
    }
    #[cfg(target_os = "windows")]
    {
        let move_part = match (x, y) {
            (Some(x), Some(y)) => format!("[Mouse]::SetCursorPos({x},{y});"),
            _ => String::new(),
        };
        let v_delta = dy.saturating_mul(120);
        let h_delta = dx.saturating_mul(120);
        let script = format!(
            "Add-Type -TypeDefinition 'using System; using System.Runtime.InteropServices; \
             public class Mouse {{ [DllImport(\"user32.dll\")] public static extern void mouse_event(int f,int x,int y,int d,int e); \
             [DllImport(\"user32.dll\")] public static extern bool SetCursorPos(int x,int y); }}'; \
             {move_part} \
             if ({v_delta} -ne 0) {{ [Mouse]::mouse_event(0x0800,0,0,{v_delta},0) }}; \
             if ({h_delta} -ne 0) {{ [Mouse]::mouse_event(0x1000,0,0,{h_delta},0) }}"
        );
        let mut command = Command::new("powershell");
        command.args(["-NoProfile", "-Command", &script]);
        command
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut args: Vec<String> = Vec::new();
        if let (Some(x), Some(y)) = (x, y) {
            args.extend([
                "mousemove".into(),
                "--sync".into(),
                x.to_string(),
                y.to_string(),
            ]);
        }
        if dy != 0 {
            let button = if dy > 0 { "4" } else { "5" };
            let count = dy.unsigned_abs().min(50).to_string();
            args.extend(["click".into(), "--repeat".into(), count, button.into()]);
        }
        if dx != 0 {
            let button = if dx > 0 { "7" } else { "6" };
            let count = dx.unsigned_abs().min(50).to_string();
            args.extend(["click".into(), "--repeat".into(), count, button.into()]);
        }
        let mut command = Command::new("xdotool");
        command.args(args);
        command
    }
}

fn platform_screenshot_command() -> Command {
    #[cfg(target_os = "macos")]
    {
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            "f=$(mktemp \"${TMPDIR:-/tmp}/exe-shot.XXXXXX\"); /usr/sbin/screencapture -x -t png \"$f\" && /usr/bin/base64 -i \"$f\"; rc=$?; rm -f \"$f\"; exit $rc",
        ]);
        command
    }
    #[cfg(target_os = "windows")]
    {
        let mut command = Command::new("powershell");
        command.args([
            "-NoProfile",
            "-Command",
            "Add-Type -AssemblyName System.Windows.Forms; Add-Type -AssemblyName System.Drawing; $bounds=[System.Windows.Forms.SystemInformation]::VirtualScreen; $bitmap=[System.Drawing.Bitmap]::new($bounds.Width,$bounds.Height); $graphics=[System.Drawing.Graphics]::FromImage($bitmap); $graphics.CopyFromScreen($bounds.X,$bounds.Y,0,0,$bitmap.Size); $stream=[System.IO.MemoryStream]::new(); $bitmap.Save($stream,[System.Drawing.Imaging.ImageFormat]::Png); [Convert]::ToBase64String($stream.ToArray())",
        ]);
        command
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            "f=$(mktemp \"${TMPDIR:-/tmp}/exe-shot.XXXXXX\"); import -window root -silent \"png:$f\" && base64 -w0 \"$f\"; rc=$?; rm -f \"$f\"; exit $rc",
        ]);
        command
    }
}

fn platform_zoom_command(plan: &ZoomPlan) -> Command {
    let ZoomRegion {
        x,
        y,
        width,
        height,
    } = plan.region;
    let out_w = plan.out_width;
    let out_h = plan.out_height;

    #[cfg(target_os = "macos")]
    {
        let script = format!(
            "f=$(mktemp \"${{TMPDIR:-/tmp}}/exe-zoom.XXXXXX\"); \
             /usr/sbin/screencapture -x -R {x},{y},{width},{height} -t png \"$f\" && \
             /usr/bin/sips -z {out_h} {out_w} \"$f\" >/dev/null && \
             /usr/bin/base64 -i \"$f\"; \
             rc=$?; rm -f \"$f\"; exit $rc"
        );
        let mut command = Command::new("/bin/sh");
        command.args(["-c", &script]);
        command
    }
    #[cfg(target_os = "windows")]
    {
        let script = format!(
            "Add-Type -AssemblyName System.Drawing; \
             $src=[System.Drawing.Bitmap]::new({width},{height}); \
             $g1=[System.Drawing.Graphics]::FromImage($src); \
             $g1.CopyFromScreen({x},{y},0,0,$src.Size); \
             $dst=[System.Drawing.Bitmap]::new({out_w},{out_h}); \
             $g2=[System.Drawing.Graphics]::FromImage($dst); \
             $g2.InterpolationMode=[System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic; \
             $g2.DrawImage($src,0,0,{out_w},{out_h}); \
             $ms=[System.IO.MemoryStream]::new(); \
             $dst.Save($ms,[System.Drawing.Imaging.ImageFormat]::Png); \
             [Convert]::ToBase64String($ms.ToArray())"
        );
        let mut command = Command::new("powershell");
        command.args(["-NoProfile", "-Command", &script]);
        command
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let script = format!(
            "f=$(mktemp \"${{TMPDIR:-/tmp}}/exe-zoom.XXXXXX\"); \
             import -window root -crop {width}x{height}+{x}+{y} +repage -resize {out_w}x{out_h}! -silent \"png:$f\" && \
             base64 -w0 \"$f\"; \
             rc=$?; rm -f \"$f\"; exit $rc"
        );
        let mut command = Command::new("/bin/sh");
        command.args(["-c", &script]);
        command
    }
}

fn platform_inspect_command() -> Command {
    #[cfg(target_os = "macos")]
    {
        let script = r#"
ObjC.import("ApplicationServices");
ObjC.import("AppKit");
if (!$.AXIsProcessTrusted()) {
  throw new Error("macOS Accessibility permission is not granted for the eXe host process");
}
const front = $.NSWorkspace.sharedWorkspace.frontmostApplication;
const appName = front ? ObjC.unwrap(front.localizedName) : "";
if (!appName || appName === "loginwindow") {
  throw new Error("no active desktop window (frontmost app: " + (appName || "none") + ")");
}
const se = Application("System Events");
const procs = se.applicationProcesses.whose({ frontmost: true });
if (procs.length === 0) throw new Error("no frontmost application process");
const proc = procs[0];
const wins = proc.windows();
const root = wins.length > 0 ? wins[0] : proc;
let winTitle = "";
try { winTitle = String(root.name() || ""); } catch (e) {}
const elements = [];
const queue = [{ node: root, depth: 0 }];
const MAX_NODES = 400;
const MAX_DEPTH = 8;
while (queue.length > 0 && elements.length < MAX_NODES) {
  const { node, depth } = queue.shift();
  let role = "", name = "", value = null, enabled = true, focused = false, bounds = null;
  try { role = String(node.role() || ""); } catch (e) {}
  try { name = String(node.title() || node.description() || node.name() || ""); } catch (e) {}
  try {
    const v = node.value();
    if (v !== null && v !== undefined && typeof v !== "object") value = String(v);
  } catch (e) {}
  try { enabled = Boolean(node.enabled()); } catch (e) {}
  try { focused = Boolean(node.focused()); } catch (e) {}
  try {
    const pos = node.position();
    const sz = node.size();
    if (pos && sz) bounds = [Math.round(pos[0]), Math.round(pos[1]), Math.round(sz[0]), Math.round(sz[1])];
  } catch (e) {}
  if (depth > 0 && role) {
    elements.push({ role, name, value, enabled, focused, bounds });
  }
  if (depth < MAX_DEPTH) {
    try {
      const children = node.uiElements();
      for (let i = 0; i < children.length && queue.length < MAX_NODES * 2; i++) {
        queue.push({ node: children[i], depth: depth + 1 });
      }
    } catch (e) {}
  }
}
JSON.stringify({ app: appName, window: winTitle, elements });
"#;
        let mut command = Command::new("/usr/bin/osascript");
        command.args(["-l", "JavaScript", "-e", script]);
        command
    }
    #[cfg(target_os = "windows")]
    {
        let script = r#"
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
$walker = [System.Windows.Automation.TreeWalker]::ControlViewWalker
$focused = [System.Windows.Automation.AutomationElement]::FocusedElement
if ($null -eq $focused) { throw "no focused window" }
$win = $focused
while ($true) {
  $parent = $walker.GetParent($win)
  if ($null -eq $parent -or $parent -eq [System.Windows.Automation.AutomationElement]::RootElement) { break }
  $win = $parent
}
$appName = try { (Get-Process -Id $win.Current.ProcessId).ProcessName } catch { "" }
$winTitle = $win.Current.Name
$elements = New-Object System.Collections.Generic.List[object]
$queue = New-Object System.Collections.Generic.Queue[object]
$queue.Enqueue(@($win, 0))
while ($queue.Count -gt 0 -and $elements.Count -lt 400) {
  $item = $queue.Dequeue()
  $node = $item[0]; $depth = $item[1]
  if ($depth -gt 0) {
    $rect = $node.Current.BoundingRectangle
    $bounds = $null
    if (-not $rect.IsEmpty -and $rect.Width -gt 0 -and $rect.Height -gt 0) {
      $bounds = @([int][Math]::Round($rect.X), [int][Math]::Round($rect.Y), [int][Math]::Round($rect.Width), [int][Math]::Round($rect.Height))
    }
    $val = $null
    $vp = $null
    if ($node.TryGetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern, [ref]$vp)) {
      $val = $vp.Current.Value
    }
    $elements.Add(@{
      role = $node.Current.ControlType.ProgrammaticName
      name = $node.Current.Name
      value = $val
      enabled = $node.Current.IsEnabled
      focused = $node.Current.HasKeyboardFocus
      bounds = $bounds
    })
  }
  if ($depth -lt 8) {
    $child = $walker.GetFirstChild($node)
    while ($null -ne $child -and $queue.Count -lt 800) {
      $queue.Enqueue(@($child, $depth + 1))
      $child = $walker.GetNextSibling($child)
    }
  }
}
@{ app = $appName; window = $winTitle; elements = $elements } | ConvertTo-Json -Compress -Depth 5
"#;
        let mut command = Command::new("powershell");
        command.args(["-NoProfile", "-Command", script]);
        command
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let script = r#"
import json, sys
from collections import deque
try:
    import pyatspi
except Exception as exc:
    sys.stderr.write(f"pyatspi is required for Linux accessibility inspect: {exc}\n")
    sys.exit(1)

desktop = pyatspi.Registry.getDesktop(0)
active_app = None
active_win = None
for app in desktop:
    if app is None:
        continue
    for win in app:
        if win is None:
            continue
        try:
            state = win.getState()
            if state.contains(pyatspi.STATE_ACTIVE):
                active_app = app
                active_win = win
                break
        except Exception:
            continue
    if active_win is not None:
        break

if active_win is None:
    sys.stderr.write("no active desktop window found via AT-SPI\n")
    sys.exit(1)

elements = []
queue = deque([(active_win, 0)])
while queue and len(elements) < 400:
    node, depth = queue.popleft()
    if depth > 0:
        try:
            role = node.getRoleName() or ""
            name = node.name or ""
            state = node.getState()
            enabled = state.contains(pyatspi.STATE_ENABLED)
            focused = state.contains(pyatspi.STATE_FOCUSED)
            val = None
            try:
                text = node.queryText()
                val = text.getText(0, min(text.characterCount, 120))
            except Exception:
                pass
            bounds = None
            try:
                comp = node.queryComponent()
                ext = comp.getExtents(pyatspi.DESKTOP_COORDS)
                if ext.width > 0 and ext.height > 0:
                    bounds = [int(ext.x), int(ext.y), int(ext.width), int(ext.height)]
            except Exception:
                pass
            elements.append({
                "role": role,
                "name": name,
                "value": val,
                "enabled": enabled,
                "focused": focused,
                "bounds": bounds,
            })
        except Exception:
            pass
    if depth < 8:
        try:
            for i in range(node.childCount):
                if len(queue) >= 800:
                    break
                child = node.getChildAtIndex(i)
                if child is not None:
                    queue.append((child, depth + 1))
        except Exception:
            pass

print(json.dumps({"app": active_app.name or "", "window": active_win.name or "", "elements": elements}))
"#;
        let mut command = Command::new("python3");
        command.args(["-c", script]);
        command
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_png_header(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::from(&b"\x89PNG\r\n\x1a\n"[..]);
        bytes.extend_from_slice(&13u32.to_be_bytes());
        bytes.extend_from_slice(b"IHDR");
        bytes.extend_from_slice(&width.to_be_bytes());
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&[8, 6, 0, 0, 0]);
        bytes
    }

    #[test]
    fn zoom_plan_scales_and_caps_large_regions() {
        let plan = compute_zoom_plan(
            ZoomRegion {
                x: 120,
                y: 20,
                width: 40,
                height: 30,
            },
            2.0,
        )
        .unwrap();
        assert_eq!(plan.out_width, 80);
        assert_eq!(plan.out_height, 60);
        assert!((plan.scale_x - 2.0).abs() < 1e-6);

        let capped = compute_zoom_plan(
            ZoomRegion {
                x: 0,
                y: 0,
                width: 1500,
                height: 1000,
            },
            3.0,
        )
        .unwrap();
        assert_eq!(capped.out_width, MAX_ZOOM_SIDE);
        assert_eq!(capped.out_height, 1600);
        assert!(compute_zoom_plan(
            ZoomRegion {
                x: 0,
                y: 0,
                width: 0,
                height: 10
            },
            2.0
        )
        .is_err());
    }

    #[test]
    fn png_dimensions_reads_valid_ihdr_and_rejects_junk() {
        assert_eq!(
            png_dimensions(&fake_png_header(640, 480)).unwrap(),
            (640, 480)
        );
        assert!(png_dimensions(b"not a png").is_err());
        assert!(png_dimensions(&fake_png_header(0, 10)).is_err());
    }

    #[test]
    fn snapshot_parse_format_ref_resolution_and_semantic_diff() {
        let raw_before = json!({
            "app": "Notes",
            "window": "Draft",
            "elements": [
                { "role": "AXGroup", "name": "", "enabled": true, "focused": false },
                { "role": "AXTextField", "name": "Title", "value": "Old", "enabled": true, "focused": true, "bounds": [10, 20, 200, 30] },
                { "role": "AXButton", "name": "Save", "enabled": true, "focused": false, "bounds": [220, 20, 80, 30] }
            ]
        })
        .to_string();
        let before = parse_raw_snapshot(&raw_before, None, 100).unwrap();
        assert_eq!(before.elements.len(), 2);
        assert_eq!(before.elements[0].ref_id, "e1");
        assert_eq!(before.elements[1].ref_id, "e2");
        assert_eq!(resolve_ref_center_in(&before, "e2").unwrap(), (260, 35));
        assert!(resolve_ref_center_in(&before, "e9").is_err());

        let formatted = format_snapshot(&before);
        assert!(formatted.contains("e1 textfield \"Title\" value=\"Old\" focused @(10,20,200,30)"));
        assert!(formatted.contains("e2 button \"Save\" @(220,20,80,30)"));

        let raw_after = json!({
            "app": "Notes",
            "window": "Draft",
            "elements": [
                { "role": "AXTextField", "name": "Title", "value": "New", "enabled": true, "focused": false, "bounds": [10, 20, 200, 30] },
                { "role": "AXStaticText", "name": "Saved", "enabled": true, "focused": false, "bounds": [10, 60, 80, 20] }
            ]
        })
        .to_string();
        let after = parse_raw_snapshot(&raw_after, None, 100).unwrap();
        let report = diff_snapshots(&before, &after);
        assert!(report.changed);
        assert_eq!(report.modified, 1);
        assert_eq!(report.added, 1);
        assert_eq!(report.removed, 1);
        assert!(report.summary.contains("value: \"Old\" -> \"New\""));
        assert!(report.summary.contains("+ e2 statictext \"Saved\""));
        assert!(report.summary.contains("- button \"Save\""));

        let same = diff_snapshots(&after, &after);
        assert!(!same.changed);
        assert_eq!(same.summary, "no UI change detected");
    }

    #[test]
    fn key_chord_parsing_and_platform_mappings() {
        let chord = parse_key_chord("cmd+shift+s").unwrap();
        assert_eq!(chord.modifiers, vec![Modifier::Command, Modifier::Shift]);
        assert_eq!(chord.key, "s");
        assert!(macos_key_script(&chord)
            .unwrap()
            .contains("keystroke \"s\" using {command down, shift down}"));
        assert_eq!(windows_sendkeys_string(&chord), "^+s");
        assert_eq!(linux_xdotool_key(&chord), "super+shift+s");

        let enter = parse_key_chord("Enter").unwrap();
        assert!(macos_key_script(&enter).unwrap().contains("key code 36"));
        assert_eq!(windows_sendkeys_string(&enter), "{ENTER}");
        assert_eq!(linux_xdotool_key(&enter), "Return");

        assert!(parse_key_chord("").is_err());
        assert!(parse_key_chord("bogus+a").is_err());
    }

    #[test]
    fn batch_and_action_validation_rejects_bad_inputs() {
        assert!(validate_action_args("batch", &json!({ "steps": [] }), false).is_err());
        assert!(validate_action_args(
            "batch",
            &json!({ "steps": [{ "action": "batch", "steps": [{ "action": "wait", "ms": 10 }] }] }),
            false
        )
        .is_err());
        assert!(validate_action_args("click", &json!({}), false).is_err());
        assert!(validate_action_args("click", &json!({ "ref": "e1" }), false).is_ok());
        assert!(validate_action_args("scroll", &json!({ "dx": 0, "dy": 0 }), false).is_err());
        assert!(validate_action_args(
            "zoom",
            &json!({ "x": 0, "y": 0, "width": 100, "height": 100, "scale": 2.0 }),
            false
        )
        .is_ok());
        assert!(validate_action_args(
            "zoom",
            &json!({ "x": 0, "y": 0, "width": 0, "height": 100 }),
            false
        )
        .is_err());
    }
}
