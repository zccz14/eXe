//! Isolated Chromium/Chrome/Edge automation over Chrome DevTools Protocol (CDP).
//!
//! Beyond raw single-step CDP calls, this module provides:
//! - `inspect`: compact one-line-per-element page observation with short handles (`e1..eN`),
//!   decision-relevant state only, Shadow DOM & same-origin iframe traversal, and explicit truncation.
//! - semantic/ref targeting on `click`, `type`, `press`, and `select` (with optional post-action `inspect`).
//! - `run_script`: Playwright-style live locator script (`page.getByRole`, `getByLabel`, `locator`,
//!   `byRef`, auto-waiting) keeping intermediate DOM state on the device.
//! - `batch`: multi-step, cross-navigation sequences executed over a single CDP session, stopping on
//!   the first failure with step-by-step progress and final page observation.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Context, Result};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Message;

use crate::process;

const CDP_BASE: &str = "http://127.0.0.1:9222";
const CDP_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub const DEFAULT_COMMAND_TIMEOUT_SECONDS: u64 = 30;
const CDP_RESTART_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_BATCH_STEPS: usize = 50;
const MAX_WAIT_MS: u64 = 30_000;
const DEFAULT_NAVIGATE_WAIT_MS: u64 = 8_000;
const BROWSER_RUNTIME_JS: &str = include_str!("browser_runtime.js");

#[derive(Deserialize)]
struct DevtoolsTarget {
    id: String,
    #[serde(rename = "webSocketDebuggerUrl")]
    websocket_url: Option<String>,
    #[serde(rename = "type")]
    target_type: String,
}

type WsStream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

struct CdpSession {
    socket: WsStream,
    next_id: i64,
}

impl CdpSession {
    async fn connect(target: &DevtoolsTarget) -> Result<Self> {
        let websocket_url = target
            .websocket_url
            .as_deref()
            .context("browser target has no DevTools socket")?;
        let (socket, _) = tokio::time::timeout(
            CDP_CONNECT_TIMEOUT,
            tokio_tungstenite::connect_async(websocket_url),
        )
        .await
        .context("Browser Control connect timed out")??;
        Ok(Self { socket, next_id: 1 })
    }

    async fn send(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.socket
            .send(Message::Text(
                json!({ "id": id, "method": method, "params": params })
                    .to_string()
                    .into(),
            ))
            .await?;
        while let Some(message) = self.socket.next().await {
            let message = message?;
            if let Message::Text(text) = message {
                let response: Value = serde_json::from_str(&text)?;
                if response.get("id").and_then(Value::as_i64) == Some(id) {
                    if let Some(error) = response.get("error") {
                        bail!("Browser Control failed: {error}");
                    }
                    return Ok(response.get("result").cloned().unwrap_or_else(|| json!({})));
                }
            }
        }
        bail!("Browser Control connection closed without a response")
    }

    async fn eval_raw(&mut self, expression: &str) -> Result<Value> {
        self.send(
            "Runtime.evaluate",
            json!({
                "expression": expression,
                "returnByValue": true,
                "awaitPromise": true
            }),
        )
        .await
    }

    async fn eval_value(&mut self, expression: &str) -> Result<Value> {
        let raw = self.eval_raw(expression).await?;
        if let Some(details) = raw.get("exceptionDetails") {
            let description = details
                .get("exception")
                .and_then(|e| e.get("description"))
                .and_then(Value::as_str)
                .or_else(|| details.get("text").and_then(Value::as_str))
                .unwrap_or("JavaScript evaluation failed");
            bail!("{description}");
        }
        Ok(raw
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(Value::Null))
    }

    async fn ensure_runtime(&mut self) -> Result<()> {
        self.eval_value(BROWSER_RUNTIME_JS).await?;
        Ok(())
    }

    async fn wait_ready(&mut self, timeout_ms: u64) -> Result<()> {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms.min(MAX_WAIT_MS));
        loop {
            match self.eval_value("document.readyState").await {
                Ok(Value::String(state)) if state == "interactive" || state == "complete" => {
                    return Ok(());
                }
                Ok(_) | Err(_) => {
                    // During cross-document navigation the previous execution context may briefly
                    // disappear before the new document is ready.
                }
            }
            if Instant::now() >= deadline {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    async fn dispatch_key(&mut self, key: &str) -> Result<()> {
        let (code, vk, text) = key_descriptor(key);
        let mut down = json!({
            "type": "rawKeyDown",
            "key": key,
            "code": code,
            "windowsVirtualKeyCode": vk,
            "nativeVirtualKeyCode": vk,
        });
        if let Some(ch) = text {
            down["text"] = json!(ch);
            down["unmodifiedText"] = json!(ch);
        }
        self.send("Input.dispatchKeyEvent", down).await?;
        if let Some(ch) = text {
            self.send(
                "Input.dispatchKeyEvent",
                json!({
                    "type": "char",
                    "key": key,
                    "code": code,
                    "text": ch,
                    "unmodifiedText": ch,
                }),
            )
            .await?;
        }
        self.send(
            "Input.dispatchKeyEvent",
            json!({
                "type": "keyUp",
                "key": key,
                "code": code,
                "windowsVirtualKeyCode": vk,
                "nativeVirtualKeyCode": vk,
            }),
        )
        .await?;
        Ok(())
    }
}

fn key_descriptor(key: &str) -> (&str, i64, Option<&str>) {
    match key {
        "Enter" => ("Enter", 13, Some("\r")),
        "Tab" => ("Tab", 9, None),
        "Escape" => ("Escape", 27, None),
        "Backspace" => ("Backspace", 8, None),
        "Delete" => ("Delete", 46, None),
        "Space" | " " => ("Space", 32, Some(" ")),
        "ArrowUp" => ("ArrowUp", 38, None),
        "ArrowDown" => ("ArrowDown", 40, None),
        "ArrowLeft" => ("ArrowLeft", 37, None),
        "ArrowRight" => ("ArrowRight", 39, None),
        "Home" => ("Home", 36, None),
        "End" => ("End", 35, None),
        "PageUp" => ("PageUp", 33, None),
        "PageDown" => ("PageDown", 34, None),
        other if other.chars().count() == 1 => {
            let ch = other.chars().next().unwrap_or('\0');
            let vk = ch.to_ascii_uppercase() as i64;
            (other, vk, Some(other))
        }
        other => (other, 0, None),
    }
}

pub fn chromium_executable() -> Option<PathBuf> {
    let candidates: Vec<PathBuf> = if cfg!(target_os = "macos") {
        vec![
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into(),
            "/Applications/Chromium.app/Contents/MacOS/Chromium".into(),
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge".into(),
        ]
    } else if cfg!(windows) {
        let mut paths = Vec::new();
        for root in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"] {
            if let Some(root) = std::env::var_os(root) {
                let root = PathBuf::from(root);
                paths.push(root.join("Google/Chrome/Application/chrome.exe"));
                paths.push(root.join("Microsoft/Edge/Application/msedge.exe"));
                paths.push(root.join("Chromium/Application/chrome.exe"));
            }
        }
        paths
    } else {
        vec![
            "/usr/bin/google-chrome".into(),
            "/usr/bin/google-chrome-stable".into(),
            "/usr/bin/chromium".into(),
            "/usr/bin/chromium-browser".into(),
            "/usr/bin/microsoft-edge".into(),
        ]
    };
    candidates.into_iter().find(|path| path.is_file())
}

pub async fn execute(
    action: &str,
    args: &Value,
    timeout: Duration,
    cancel: &mut watch::Receiver<bool>,
) -> std::result::Result<Value, BrowserExecError> {
    tokio::select! {
        result = async {
            ensure_browser(CDP_BASE).await?;
            execute_against(CDP_BASE, action, args, timeout).await
        } => result.map_err(BrowserExecError::Failed),
        _ = process::wait_cancelled(cancel) => Err(BrowserExecError::Cancelled),
    }
}

pub enum BrowserExecError {
    Cancelled,
    Failed(anyhow::Error),
}

async fn execute_against(
    base: &str,
    action: &str,
    args: &Value,
    timeout: Duration,
) -> Result<Value> {
    validate_action_args(action, args, false)?;
    let mut target_id = None;
    let outcome = tokio::time::timeout(timeout, async {
        let target = devtools_target(base).await?;
        target_id = Some(target.id.clone());
        let mut session = CdpSession::connect(&target).await?;
        if action == "batch" {
            run_batch(&mut session, args).await
        } else {
            run_single_action(&mut session, action, args).await
        }
    })
    .await;
    match outcome {
        Ok(result) => result,
        Err(_) => {
            if let Some(target_id) = target_id {
                let _ =
                    tokio::time::timeout(CDP_RESTART_TIMEOUT, restart_page(base, &target_id)).await;
                bail!(
                    "Browser Control timed out after {} seconds: the page was unresponsive; it has been closed and a fresh tab opened, retry the request",
                    timeout.as_secs()
                );
            }
            bail!(
                "Browser Control timed out after {} seconds waiting for the browser to list targets",
                timeout.as_secs()
            );
        }
    }
}

fn required_string<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .with_context(|| format!("{key} is required"))
}

fn valid_url(value: &str) -> Result<String> {
    let parsed = url::Url::parse(value).context("url is invalid")?;
    ensure!(
        matches!(parsed.scheme(), "http" | "https"),
        "url must use HTTP or HTTPS"
    );
    Ok(parsed.into())
}

fn extract_target_spec(args: &Value) -> Option<Value> {
    const TARGET_KEYS: [&str; 8] = [
        "ref",
        "selector",
        "role",
        "name",
        "exact",
        "label",
        "placeholder",
        "target_text",
    ];
    let mut map = Map::new();
    let mut has_locator = false;
    for key in TARGET_KEYS {
        if let Some(value) = args.get(key) {
            if !value.is_null() {
                if matches!(
                    key,
                    "ref" | "selector" | "role" | "label" | "placeholder" | "target_text"
                ) && value.as_str().is_some_and(|s| !s.trim().is_empty())
                {
                    has_locator = true;
                }
                map.insert(key.into(), value.clone());
            }
        }
    }
    if let Some(nth) = args.get("nth").and_then(Value::as_u64) {
        map.insert("nth".into(), json!(nth));
    }
    has_locator.then_some(Value::Object(map))
}

fn validate_action_args(action: &str, args: &Value, in_batch: bool) -> Result<()> {
    match action {
        "navigate" | "open" => {
            valid_url(required_string(args, "url")?)?;
        }
        "inspect" => {}
        "evaluate" => {
            required_string(args, "text")?;
        }
        "run_script" => {
            required_string(args, "script")?;
        }
        "click" => {
            ensure!(
                extract_target_spec(args).is_some(),
                "click requires a target (ref, selector, role, label, placeholder, or target_text)"
            );
        }
        "type" => {
            ensure!(
                extract_target_spec(args).is_some(),
                "type requires a target (ref, selector, role, label, placeholder, or target_text)"
            );
            required_string(args, "text")?;
        }
        "press" => {
            required_string(args, "key")?;
        }
        "select" => {
            ensure!(
                extract_target_spec(args).is_some(),
                "select requires a target (ref, selector, role, label, placeholder, or target_text)"
            );
            required_string(args, "value")?;
        }
        "wait" => {}
        "screenshot" => {}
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
        unknown => bail!("unsupported browser action: {unknown}"),
    }
    Ok(())
}

async fn run_inspect(session: &mut CdpSession, args: &Value) -> Result<Value> {
    session.ensure_runtime().await?;
    let mut opts = Map::new();
    if let Some(selector) = args.get("selector").and_then(Value::as_str) {
        opts.insert("selector".into(), json!(selector));
    }
    if let Some(text) = args.get("text").and_then(Value::as_str) {
        opts.insert("text".into(), json!(text));
    }
    if let Some(limit) = args.get("limit").and_then(Value::as_u64) {
        opts.insert("limit".into(), json!(limit));
    }
    let expr = format!(
        "globalThis.__exeBrowser.inspect({})",
        serde_json::to_string(&Value::Object(opts))?
    );
    session.eval_value(&expr).await
}

async fn maybe_attach_inspect(session: &mut CdpSession, args: &Value, result: &mut Value) {
    if args.get("inspect").and_then(Value::as_bool) != Some(true) {
        return;
    }
    if let Ok(snapshot) = run_inspect(session, &json!({})).await {
        if let Some(map) = result.as_object_mut() {
            map.insert("inspect".into(), snapshot);
        }
    }
}

async fn run_single_action(session: &mut CdpSession, action: &str, args: &Value) -> Result<Value> {
    match action {
        "navigate" | "open" => {
            let url = valid_url(required_string(args, "url")?)?;
            let mut nav = session.send("Page.navigate", json!({ "url": url })).await?;
            let wait = args.get("wait").and_then(Value::as_bool).unwrap_or(true);
            if wait {
                let wait_ms = args
                    .get("wait_ms")
                    .and_then(Value::as_u64)
                    .unwrap_or(DEFAULT_NAVIGATE_WAIT_MS);
                session.wait_ready(wait_ms).await?;
            }
            maybe_attach_inspect(session, args, &mut nav).await;
            Ok(nav)
        }
        "inspect" => run_inspect(session, args).await,
        "evaluate" => {
            let expression = required_string(args, "text")?;
            session.eval_raw(expression).await
        }
        "run_script" => {
            session.ensure_runtime().await?;
            let script = required_string(args, "script")?;
            let expr =
                format!("(async (page) => {{\n{script}\n}})(globalThis.__exeBrowser.createPage())");
            let value = session.eval_value(&expr).await?;
            let url = session
                .eval_value("location.href")
                .await
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                .unwrap_or_default();
            let mut out = json!({
                "action": "run_script",
                "url": url,
                "result": value,
            });
            maybe_attach_inspect(session, args, &mut out).await;
            Ok(out)
        }
        "click" => {
            session.ensure_runtime().await?;
            let spec = extract_target_spec(args).context("click requires a target")?;
            let expr = format!(
                "globalThis.__exeBrowser.click({})",
                serde_json::to_string(&spec)?
            );
            let mut out = session.eval_value(&expr).await?;
            maybe_attach_inspect(session, args, &mut out).await;
            Ok(out)
        }
        "type" => {
            session.ensure_runtime().await?;
            let spec = extract_target_spec(args).context("type requires a target")?;
            let text = required_string(args, "text")?;
            let clear = args.get("clear").and_then(Value::as_bool).unwrap_or(true);
            let expr = format!(
                "globalThis.__exeBrowser.fill({}, {}, {})",
                serde_json::to_string(&spec)?,
                serde_json::to_string(text)?,
                clear
            );
            let mut out = session.eval_value(&expr).await?;
            if args.get("submit").and_then(Value::as_bool) == Some(true) {
                session.dispatch_key("Enter").await?;
                if let Some(map) = out.as_object_mut() {
                    map.insert("submitted".into(), json!(true));
                }
            }
            maybe_attach_inspect(session, args, &mut out).await;
            Ok(out)
        }
        "press" => {
            let key = required_string(args, "key")?;
            if let Some(spec) = extract_target_spec(args) {
                session.ensure_runtime().await?;
                let expr = format!(
                    "globalThis.__exeBrowser.focus({})",
                    serde_json::to_string(&spec)?
                );
                session.eval_value(&expr).await?;
            }
            session.dispatch_key(key).await?;
            let mut out = json!({ "pressed": true, "key": key });
            maybe_attach_inspect(session, args, &mut out).await;
            Ok(out)
        }
        "select" => {
            session.ensure_runtime().await?;
            let spec = extract_target_spec(args).context("select requires a target")?;
            let value = required_string(args, "value")?;
            let expr = format!(
                "globalThis.__exeBrowser.selectOption({}, {})",
                serde_json::to_string(&spec)?,
                serde_json::to_string(value)?
            );
            let mut out = session.eval_value(&expr).await?;
            maybe_attach_inspect(session, args, &mut out).await;
            Ok(out)
        }
        "wait" => run_wait(session, args).await,
        "screenshot" => {
            let mut params = json!({ "format": "png" });
            if args.get("full_page").and_then(Value::as_bool) == Some(true) {
                params["captureBeyondViewport"] = json!(true);
            }
            session.send("Page.captureScreenshot", params).await
        }
        unknown => bail!("unsupported browser action: {unknown}"),
    }
}

async fn run_wait(session: &mut CdpSession, args: &Value) -> Result<Value> {
    if let Some(ms) = args.get("ms").and_then(Value::as_u64) {
        let clamped = ms.min(MAX_WAIT_MS);
        tokio::time::sleep(Duration::from_millis(clamped)).await;
        return Ok(json!({ "waited_ms": clamped }));
    }
    let timeout_ms = args
        .get("timeout_ms")
        .and_then(Value::as_u64)
        .unwrap_or(5_000)
        .min(MAX_WAIT_MS);
    if let Some(spec) = extract_target_spec(args) {
        session.ensure_runtime().await?;
        let state = args
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("visible");
        let expr = format!(
            "globalThis.__exeBrowser.createPage().locator({}).waitFor({{ state: {}, timeout: {} }})",
            serde_json::to_string(spec.get("selector").and_then(Value::as_str).unwrap_or(""))?,
            serde_json::to_string(state)?,
            timeout_ms
        );
        if spec.get("selector").is_some() {
            session.eval_value(&expr).await?;
        } else {
            let fallback = format!(
                "(() => {{ const p = globalThis.__exeBrowser.createPage(); const s = {}; const loc = s.ref ? p.byRef(s.ref) : s.role ? p.getByRole(s.role, {{ name: s.name, exact: s.exact }}) : s.label ? p.getByLabel(s.label, {{ exact: s.exact }}) : s.placeholder ? p.getByPlaceholder(s.placeholder, {{ exact: s.exact }}) : p.getByText(s.target_text, {{ exact: s.exact }}); return loc.waitFor({{ state: {}, timeout: {} }}); }})()",
                serde_json::to_string(&spec)?,
                serde_json::to_string(state)?,
                timeout_ms
            );
            session.eval_value(&fallback).await?;
        }
        return Ok(json!({ "waited": true, "state": state }));
    }
    if let Some(text) = args.get("text").and_then(Value::as_str) {
        session.ensure_runtime().await?;
        let expr = format!(
            "globalThis.__exeBrowser.createPage().getByText({}).waitFor({{ timeout: {} }})",
            serde_json::to_string(text)?,
            timeout_ms
        );
        session.eval_value(&expr).await?;
        return Ok(json!({ "waited": true, "text": text }));
    }
    session.wait_ready(timeout_ms).await?;
    Ok(json!({ "waited": true, "ready": true }))
}

async fn run_batch(session: &mut CdpSession, args: &Value) -> Result<Value> {
    let steps = args
        .get("steps")
        .and_then(Value::as_array)
        .context("batch requires `steps`")?;
    let total = steps.len();
    let mut results = Vec::with_capacity(total);
    let mut last_screenshot: Option<String> = None;
    let mut last_inspect: Option<Value> = None;

    for (index, step) in steps.iter().enumerate() {
        let step_action = required_string(step, "action")?;
        match run_single_action(session, step_action, step).await {
            Ok(output) => {
                if step_action == "screenshot" {
                    if let Some(data) = output.get("data").and_then(Value::as_str) {
                        last_screenshot = Some(data.to_owned());
                    }
                    results.push(json!({
                        "index": index,
                        "action": step_action,
                        "ok": true,
                        "bytes_base64": output.get("data").and_then(Value::as_str).map(str::len).unwrap_or(0),
                    }));
                } else if step_action == "inspect" {
                    last_inspect = Some(output.clone());
                    results.push(json!({
                        "index": index,
                        "action": step_action,
                        "ok": true,
                        "shown": output.get("shown").cloned().unwrap_or(Value::Null),
                        "total": output.get("total").cloned().unwrap_or(Value::Null),
                    }));
                } else {
                    results.push(json!({
                        "index": index,
                        "action": step_action,
                        "ok": true,
                        "output": output,
                    }));
                }
            }
            Err(error) => {
                let final_inspect = run_inspect(session, &json!({})).await.ok().or(last_inspect);
                let mut map = Map::new();
                map.insert("action".into(), json!("batch"));
                map.insert("all_succeeded".into(), json!(false));
                map.insert("completed".into(), json!(index));
                map.insert("total".into(), json!(total));
                map.insert("stopped_at".into(), json!(index));
                map.insert("error".into(), json!(error.to_string()));
                map.insert("steps".into(), Value::Array(results));
                if let Some(inspect) = final_inspect {
                    map.insert("inspect".into(), inspect);
                }
                return Ok(Value::Object(map));
            }
        }
    }

    let want_inspect = args
        .get("inspect")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if want_inspect && last_inspect.is_none() {
        last_inspect = run_inspect(session, &json!({})).await.ok();
    }

    let mut map = Map::new();
    map.insert("action".into(), json!("batch"));
    map.insert("all_succeeded".into(), json!(true));
    map.insert("completed".into(), json!(total));
    map.insert("total".into(), json!(total));
    map.insert("steps".into(), Value::Array(results));
    if let Some(inspect) = last_inspect {
        map.insert("inspect".into(), inspect);
    }
    if let Some(data) = last_screenshot {
        map.insert("data".into(), json!(data));
    }
    Ok(Value::Object(map))
}

async fn ensure_browser(base: &str) -> Result<()> {
    if devtools_target(base).await.is_ok() {
        return Ok(());
    }
    let executable = chromium_executable().context("could not find Chromium, Chrome, or Edge")?;
    let profile = crate::config::config_dir().join("browser");
    std::fs::create_dir_all(&profile)?;
    let mut command = std::process::Command::new(executable);
    command
        .arg("--remote-debugging-port=9222")
        .arg("--remote-allow-origins=*")
        .arg(format!("--user-data-dir={}", profile.display()))
        .arg("about:blank")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(process::CREATE_NO_WINDOW);
    }
    command.spawn().context("could not launch Chromium")?;
    for _ in 0..20 {
        if devtools_target(base).await.is_ok() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    bail!("Chromium did not expose its DevTools endpoint")
}

async fn restart_page(base: &str, target_id: &str) {
    if let Err(error) = restart_page_inner(base, target_id).await {
        tracing::warn!(%error, target_id, "failed to restart unresponsive browser page");
    }
}

async fn restart_page_inner(base: &str, target_id: &str) -> Result<()> {
    let version: Value = reqwest::Client::new()
        .get(format!("{base}/json/version"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let websocket_url = version
        .get("webSocketDebuggerUrl")
        .and_then(Value::as_str)
        .context("browser has no DevTools socket")?;
    let (mut socket, _) = tokio::time::timeout(
        CDP_CONNECT_TIMEOUT,
        tokio_tungstenite::connect_async(websocket_url),
    )
    .await
    .context("Browser Control connect timed out")??;
    socket
        .send(Message::Text(
            json!({
                "id": 1,
                "method": "Target.closeTarget",
                "params": { "targetId": target_id }
            })
            .to_string()
            .into(),
        ))
        .await?;
    for _ in 0..30 {
        if !page_target_ids(base)
            .await?
            .iter()
            .any(|id| id.as_str() == target_id)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    ensure!(
        !page_target_ids(base)
            .await?
            .iter()
            .any(|id| id.as_str() == target_id),
        "unresponsive page {target_id} did not close"
    );
    if devtools_target(base).await.is_ok() {
        return Ok(());
    }
    socket
        .send(Message::Text(
            json!({
                "id": 2,
                "method": "Target.createTarget",
                "params": { "url": "about:blank" }
            })
            .to_string()
            .into(),
        ))
        .await?;
    for _ in 0..30 {
        if devtools_target(base).await.is_ok() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    bail!("browser has no page target after restart")
}

async fn page_target_ids(base: &str) -> Result<Vec<String>> {
    let targets = reqwest::Client::new()
        .get(format!("{base}/json/list"))
        .send()
        .await?
        .error_for_status()?
        .json::<Vec<DevtoolsTarget>>()
        .await?;
    Ok(targets.into_iter().map(|target| target.id).collect())
}

async fn devtools_target(base: &str) -> Result<DevtoolsTarget> {
    let targets = reqwest::Client::new()
        .get(format!("{base}/json/list"))
        .send()
        .await?
        .error_for_status()?
        .json::<Vec<DevtoolsTarget>>()
        .await?;
    targets
        .into_iter()
        .find(|target| target.target_type == "page" && target.websocket_url.is_some())
        .context("browser has no page target")
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
    use axum::extract::State;
    use axum::response::Response;
    use axum::routing::get;
    use axum::{Json, Router};
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;

    struct FakeBrowser {
        address: SocketAddr,
        page_closed: AtomicBool,
        page_recreated: AtomicBool,
        ws_connections: AtomicUsize,
        methods: Mutex<Vec<String>>,
        fail_on_click: AtomicBool,
    }

    async fn version(State(browser): State<Arc<FakeBrowser>>) -> Json<Value> {
        Json(json!({
            "webSocketDebuggerUrl": format!("ws://{}/devtools/browser", browser.address)
        }))
    }

    async fn list(State(browser): State<Arc<FakeBrowser>>) -> Json<Value> {
        let page = |id: &str| {
            json!({
                "id": id,
                "type": "page",
                "webSocketDebuggerUrl": format!("ws://{}/devtools/page/{id}", browser.address)
            })
        };
        if !browser.page_closed.load(Ordering::SeqCst) {
            Json(json!([page("page-1")]))
        } else if !browser.page_recreated.load(Ordering::SeqCst) {
            Json(json!([]))
        } else {
            Json(json!([page("page-2")]))
        }
    }

    async fn unresponsive_page(ws: WebSocketUpgrade) -> Response {
        ws.on_upgrade(|mut socket: WebSocket| async move {
            let _ = socket.recv().await;
            tokio::time::sleep(Duration::from_secs(3600)).await;
        })
    }

    async fn interactive_page(
        State(browser): State<Arc<FakeBrowser>>,
        ws: WebSocketUpgrade,
    ) -> Response {
        browser.ws_connections.fetch_add(1, Ordering::SeqCst);
        ws.on_upgrade(move |mut socket: WebSocket| async move {
            while let Some(Ok(message)) = socket.recv().await {
                if let WsMessage::Text(text) = message {
                    let request: Value = serde_json::from_str(text.as_str()).unwrap();
                    let method = request["method"].as_str().unwrap_or_default().to_owned();
                    browser.methods.lock().unwrap().push(method.clone());

                    let result = match method.as_str() {
                        "Page.navigate" => json!({ "frameId": "main" }),
                        "Input.dispatchKeyEvent" => json!({}),
                        "Page.captureScreenshot" => json!({ "data": "iVBORw0KGgo=" }),
                        "Runtime.evaluate" => {
                            let expr = request["params"]["expression"].as_str().unwrap_or_default();
                            if expr == "document.readyState" {
                                json!({ "result": { "value": "complete" } })
                            } else if expr == "location.href" {
                                json!({ "result": { "value": "https://example.com/app" } })
                            } else if expr.contains("__exeBrowser.inspect(") {
                                json!({
                                    "result": {
                                        "value": {
                                            "url": "https://example.com/app",
                                            "title": "App",
                                            "total": 2,
                                            "shown": 2,
                                            "truncated": false,
                                            "remaining": 0,
                                            "lines": "e1 textbox \"Email\"\ne2 button \"Sign in\""
                                        }
                                    }
                                })
                            } else if expr.contains("__exeBrowser.click(") {
                                if browser.fail_on_click.load(Ordering::SeqCst) {
                                    json!({
                                        "exceptionDetails": {
                                            "text": "Uncaught",
                                            "exception": { "description": "Error: element ref \"e9\" is not found" }
                                        }
                                    })
                                } else {
                                    json!({ "result": { "value": { "clicked": true, "role": "button", "name": "Sign in" } } })
                                }
                            } else if expr.contains("__exeBrowser.fill(") {
                                json!({ "result": { "value": { "typed": true, "length": 5 } } })
                            } else if expr.contains("__exeBrowser.createPage()") {
                                json!({ "result": { "value": { "rows": 3 } } })
                            } else {
                                json!({ "result": { "value": null } })
                            }
                        }
                        _ => json!({}),
                    };
                    let response = json!({ "id": request["id"], "result": result }).to_string();
                    let _ = socket.send(WsMessage::Text(response.into())).await;
                }
            }
        })
    }

    async fn browser_socket(
        State(browser): State<Arc<FakeBrowser>>,
        ws: WebSocketUpgrade,
    ) -> Response {
        ws.on_upgrade(move |mut socket: WebSocket| async move {
            while let Some(Ok(message)) = socket.recv().await {
                if let WsMessage::Text(text) = message {
                    let request: Value = serde_json::from_str(text.as_str()).unwrap();
                    match request["method"].as_str() {
                        Some("Target.closeTarget") => {
                            browser.page_closed.store(true, Ordering::SeqCst)
                        }
                        Some("Target.createTarget") => {
                            browser.page_recreated.store(true, Ordering::SeqCst)
                        }
                        _ => {}
                    }
                    let response = json!({ "id": request["id"], "result": {} }).to_string();
                    let _ = socket.send(WsMessage::Text(response.into())).await;
                }
            }
        })
    }

    async fn start_fake_browser(
        unresponsive: bool,
    ) -> (String, Arc<FakeBrowser>, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let browser = Arc::new(FakeBrowser {
            address,
            page_closed: AtomicBool::new(false),
            page_recreated: AtomicBool::new(false),
            ws_connections: AtomicUsize::new(0),
            methods: Mutex::new(Vec::new()),
            fail_on_click: AtomicBool::new(false),
        });
        let page_route = if unresponsive {
            get(unresponsive_page)
        } else {
            get(interactive_page)
        };
        let app = Router::new()
            .route("/json/version", get(version))
            .route("/json/list", get(list))
            .route("/devtools/page/page-1", page_route)
            .route("/devtools/browser", get(browser_socket))
            .with_state(browser.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{address}"), browser, server)
    }

    #[tokio::test]
    async fn browser_command_restarts_unresponsive_page_after_timeout() {
        let (base, browser, server) = start_fake_browser(true).await;
        let error = execute_against(
            &base,
            "evaluate",
            &json!({ "text": "1+1" }),
            Duration::from_millis(300),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("unresponsive"), "{error}");
        assert!(browser.page_closed.load(Ordering::SeqCst));
        assert!(browser.page_recreated.load(Ordering::SeqCst));
        server.abort();
    }

    #[tokio::test]
    async fn inspect_and_run_script_work_over_cdp() {
        let (base, _browser, server) = start_fake_browser(false).await;
        let inspected = execute_against(
            &base,
            "inspect",
            &json!({ "limit": 50 }),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert_eq!(inspected["shown"], 2);
        assert!(inspected["lines"].as_str().unwrap().contains("e1 textbox"));

        let script = execute_against(
            &base,
            "run_script",
            &json!({ "script": "return { rows: 3 };" }),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert_eq!(script["result"]["rows"], 3);
        assert_eq!(script["url"], "https://example.com/app");
        server.abort();
    }

    #[tokio::test]
    async fn batch_reuses_one_cdp_socket_across_navigation_and_stops_on_first_failure() {
        let (base, browser, server) = start_fake_browser(false).await;
        let ok_batch = execute_against(
            &base,
            "batch",
            &json!({
                "inspect": true,
                "steps": [
                    { "action": "navigate", "url": "https://example.com/login" },
                    { "action": "type", "ref": "e1", "text": "alice" },
                    { "action": "click", "role": "button", "name": "Sign in" },
                    { "action": "press", "key": "Enter" }
                ]
            }),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert_eq!(ok_batch["all_succeeded"], true);
        assert_eq!(ok_batch["completed"], 4);
        assert_eq!(ok_batch["total"], 4);
        assert!(ok_batch["inspect"]["lines"]
            .as_str()
            .unwrap()
            .contains("e2 button"));
        assert_eq!(browser.ws_connections.load(Ordering::SeqCst), 1);

        browser.fail_on_click.store(true, Ordering::SeqCst);
        let failed_batch = execute_against(
            &base,
            "batch",
            &json!({
                "steps": [
                    { "action": "navigate", "url": "https://example.com/login" },
                    { "action": "click", "ref": "e9" },
                    { "action": "press", "key": "Enter" }
                ]
            }),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert_eq!(failed_batch["all_succeeded"], false);
        assert_eq!(failed_batch["completed"], 1);
        assert_eq!(failed_batch["stopped_at"], 1);
        assert!(failed_batch["error"].as_str().unwrap().contains("e9"));
        assert!(failed_batch["inspect"]["lines"].is_string());
        server.abort();
    }

    #[test]
    fn batch_validation_rejects_empty_and_nested_batches() {
        assert!(validate_action_args("batch", &json!({ "steps": [] }), false).is_err());
        assert!(validate_action_args(
            "batch",
            &json!({ "steps": [{ "action": "batch", "steps": [{ "action": "inspect" }] }] }),
            false
        )
        .is_err());
        assert!(validate_action_args("click", &json!({}), false).is_err());
        assert!(validate_action_args("press", &json!({}), false).is_err());
        assert!(validate_action_args("run_script", &json!({}), false).is_err());
    }
}
