//! Tool execution on the device.
//!
//! A signature from an address in `trust` is the whole authorization: there is
//! no second local permission list. Every verb executes under the device user's
//! account with bounded output, explicit deadlines, and process-tree cleanup on
//! timeout or cancellation.
use std::time::Duration;

use anyhow::{Context, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde_json::{json, Value};
use tokio::process::Command;
use tokio::sync::watch;

use crate::browser::{self, BrowserExecError};
use crate::computer::{self, ComputerExecError};
use crate::process::{self, ExecError};

const DEFAULT_TIMEOUT_SECONDS: u64 = 60;
const MAX_OUTPUT_BYTES: usize = 10_000_000;
pub const MAX_VIEW_IMAGE_BYTES: usize = 4 * 1024 * 1024;

pub use crate::browser::chromium_executable;

fn failure(code: &str, error: &str) -> String {
    json!({ "ok": false, "code": code, "error": error }).to_string()
}

fn from_exec_error(error: ExecError) -> String {
    match error {
        ExecError::Cancelled => failure("cancelled", "call cancelled by the caller"),
        ExecError::TimedOut(limit) => failure(
            "timeout",
            &format!("command exceeded {}s and was killed", limit.as_secs()),
        ),
        ExecError::Spawn(err) => failure("spawn_failed", &err.to_string()),
        ExecError::Io(err) => failure("exec_failed", &err.to_string()),
    }
}

fn truncate(bytes: &[u8], limit: usize) -> String {
    let slice = if bytes.len() > limit {
        &bytes[..limit]
    } else {
        bytes
    };
    String::from_utf8_lossy(slice).into_owned()
}

/// Runs one verified, decrypted command and returns the JSON answer body.
pub async fn execute(
    name: &str,
    args: &str,
    expires_at: u64,
    cancel: &mut watch::Receiver<bool>,
) -> String {
    if *cancel.borrow() {
        return failure("cancelled", "call cancelled by the caller");
    }
    let args: Value = match serde_json::from_str(args) {
        Ok(value @ Value::Object(_)) => value,
        _ => return failure("invalid_args", "arguments must be a JSON object"),
    };
    match name {
        "shell" => shell(&args, expires_at, cancel).await,
        "browser_control" => browser_control(&args, expires_at, cancel).await,
        "computer_use" => computer_use(&args, expires_at, cancel).await,
        "view_image" => view_image(&args).await,
        "diagnostics" => json!({ "ok": true, "output": diagnostics().await }).to_string(),
        other => failure(
            "unknown_tool",
            &format!("`{other}` is not implemented by this client"),
        ),
    }
}

/// The caller asks, the envelope answers: whatever `timeout_seconds` says, the
/// command cannot run past the moment the call itself expires.
fn budget(
    args: &Value,
    default_seconds: u64,
    expires_at: u64,
    now: u64,
) -> Result<Duration, &'static str> {
    let asked = match args.get("timeout_seconds") {
        None => default_seconds,
        Some(value) => value
            .as_u64()
            .filter(|seconds| *seconds >= 1)
            .ok_or("timeout_seconds must be a positive number of seconds")?,
    };
    let left = expires_at.saturating_sub(now).max(1);
    Ok(Duration::from_secs(asked.min(left)))
}

fn required_string<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .with_context(|| format!("{key} is required"))
}

// --- shell -------------------------------------------------------------------

/// Runs `command` through the platform shell (`sh -c` on Unix, `cmd /C` on Windows).
async fn shell(args: &Value, expires_at: u64, cancel: &mut watch::Receiver<bool>) -> String {
    let Some(command) = args.get("command").and_then(Value::as_str) else {
        return failure("invalid_args", "shell requires a `command` string");
    };
    let limit = match budget(
        args,
        DEFAULT_TIMEOUT_SECONDS,
        expires_at,
        exe_core::unix_now(),
    ) {
        Ok(limit) => limit,
        Err(error) => return failure("invalid_args", error),
    };
    let mut cmd = Command::new(if cfg!(windows) { "cmd" } else { "sh" });
    if cfg!(windows) {
        cmd.arg("/C").arg(command);
    } else {
        cmd.arg("-c").arg(command);
    }
    if let Some(dir) = args.get("cwd").and_then(Value::as_str) {
        cmd.current_dir(dir);
    }
    match process::output(cmd, limit, cancel).await {
        Ok(output) => {
            let stdout_bytes = output.stdout.len().min(MAX_OUTPUT_BYTES);
            let stderr_bytes = output.stderr.len().min(MAX_OUTPUT_BYTES - stdout_bytes);
            json!({
                "ok": output.status.success(),
                "output": {
                    "tool": "shell",
                    "exit_code": output.status.code(),
                    "stdout": truncate(&output.stdout, stdout_bytes),
                    "stderr": truncate(&output.stderr, stderr_bytes),
                }
            })
            .to_string()
        }
        Err(error) => from_exec_error(error),
    }
}

// --- view_image --------------------------------------------------------------

/// The whitelisted image formats, recognized by magic number only: PNG, JPEG,
/// GIF, WebP.
pub fn image_media_type(bytes: &[u8]) -> Option<&'static str> {
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
    if bytes.starts_with(PNG) {
        return Some("image/png");
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if bytes.starts_with(b"RIFF") && bytes.len() >= 12 && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

async fn view_image(args: &Value) -> String {
    let path = match required_string(args, "path") {
        Ok(path) => path,
        Err(error) => return failure("invalid_args", &error.to_string()),
    };
    let bytes = match tokio::fs::read(path).await {
        Ok(bytes) => bytes,
        Err(error) => {
            return failure(
                "read_failed",
                &format!("view_image cannot read {path}: {error}"),
            )
        }
    };
    if bytes.len() > MAX_VIEW_IMAGE_BYTES {
        return failure(
            "too_large",
            &format!(
                "view_image supports images up to 4 MiB, but {path} is {} bytes; resize it first",
                bytes.len()
            ),
        );
    }
    let Some(media_type) = image_media_type(&bytes) else {
        return failure(
            "unsupported_format",
            &format!("{path} is not a PNG, JPEG, WebP, or GIF image"),
        );
    };
    json!({
        "ok": true,
        "output": {
            "tool": "view_image",
            "data": STANDARD.encode(&bytes),
            "media_type": media_type,
            "bytes": bytes.len(),
        }
    })
    .to_string()
}

// --- browser_control ---------------------------------------------------------

async fn browser_control(
    args: &Value,
    expires_at: u64,
    cancel: &mut watch::Receiver<bool>,
) -> String {
    let action = match required_string(args, "action") {
        Ok(action) => action,
        Err(error) => return failure("invalid_args", &error.to_string()),
    };
    let timeout = match budget(
        args,
        browser::DEFAULT_COMMAND_TIMEOUT_SECONDS,
        expires_at,
        exe_core::unix_now(),
    ) {
        Ok(limit) => limit,
        Err(error) => return failure("invalid_args", error),
    };
    match browser::execute(action, args, timeout, cancel).await {
        Ok(result) => {
            let mut output = match result {
                Value::Object(map) => map,
                other => {
                    let mut map = serde_json::Map::new();
                    map.insert("result".into(), other);
                    map
                }
            };
            output.insert("tool".into(), json!("browser_control"));
            output
                .entry("action".to_owned())
                .or_insert_with(|| json!(action));
            json!({ "ok": true, "output": Value::Object(output) }).to_string()
        }
        Err(BrowserExecError::Cancelled) => failure("cancelled", "call cancelled by the caller"),
        Err(BrowserExecError::Failed(error)) => failure("browser_error", &error.to_string()),
    }
}

// --- computer_use ------------------------------------------------------------

async fn computer_use(args: &Value, expires_at: u64, cancel: &mut watch::Receiver<bool>) -> String {
    let action = match required_string(args, "action") {
        Ok(action) => action,
        Err(error) => return failure("invalid_args", &error.to_string()),
    };
    let limit = match budget(
        args,
        computer::DEFAULT_TIMEOUT_SECONDS,
        expires_at,
        exe_core::unix_now(),
    ) {
        Ok(limit) => limit,
        Err(error) => return failure("invalid_args", error),
    };
    match computer::execute(action, args, limit, cancel).await {
        Ok((ok, output)) => json!({ "ok": ok, "output": output }).to_string(),
        Err(ComputerExecError::InvalidArgs(msg)) => failure("invalid_args", &msg),
        Err(ComputerExecError::Cancelled) => failure("cancelled", "call cancelled by the caller"),
        Err(ComputerExecError::TimedOut(dur)) => failure(
            "timeout",
            &format!("command exceeded {}s and was killed", dur.as_secs()),
        ),
        Err(ComputerExecError::Failed { code, message }) => failure(code, &message),
    }
}

// --- diagnostics -------------------------------------------------------------

/// Non-invasive capability check: runs only a fixed `echo` test, checks whether
/// a Chromium-family browser binary exists, and reports display presence on
/// Linux without launching a browser or clicking the desktop.
pub async fn diagnostics() -> Value {
    let (_tx, mut cancel) = watch::channel(false);
    let mut cmd = Command::new(if cfg!(windows) { "cmd" } else { "sh" });
    if cfg!(windows) {
        cmd.args(["/C", "echo exe-check"]);
    } else {
        cmd.args(["-c", "echo exe-check"]);
    }
    let shell = match process::output(cmd, Duration::from_secs(5), &mut cancel).await {
        Ok(output)
            if output.status.success()
                && String::from_utf8_lossy(&output.stdout).trim() == "exe-check" =>
        {
            json!({ "status": "ready", "detail": "shell_ok" })
        }
        _ => json!({ "status": "failed", "detail": "shell_failed" }),
    };
    let browser = if chromium_executable().is_some() {
        json!({ "status": "not_checked", "detail": "browser_installed" })
    } else {
        json!({ "status": "missing_dependency", "detail": "browser_missing" })
    };
    let desktop = if cfg!(target_os = "linux") && std::env::var_os("DISPLAY").is_none() {
        json!({ "status": "unsupported", "detail": "no_display" })
    } else {
        json!({ "status": "not_checked", "detail": "desktop_permissions" })
    };
    json!({
        "tool": "diagnostics",
        "shell": shell,
        "browser": browser,
        "desktop": desktop,
        "platform": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "version": env!("CARGO_PKG_VERSION"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_may_ask_for_more_than_a_minute() {
        let asked = json!({ "command": "true", "timeout_seconds": 900 });
        assert_eq!(
            budget(
                &asked,
                DEFAULT_TIMEOUT_SECONDS,
                exe_core::unix_now() + 3600,
                exe_core::unix_now()
            )
            .unwrap(),
            Duration::from_secs(900)
        );
    }

    #[test]
    fn the_envelope_is_the_ceiling() {
        let now = exe_core::unix_now();
        let asked = json!({ "command": "true", "timeout_seconds": 900 });
        assert_eq!(
            budget(&asked, DEFAULT_TIMEOUT_SECONDS, now + 30, now).unwrap(),
            Duration::from_secs(30)
        );
    }

    #[test]
    fn the_default_stays_at_one_minute() {
        let now = exe_core::unix_now();
        assert_eq!(
            budget(
                &json!({ "command": "true" }),
                DEFAULT_TIMEOUT_SECONDS,
                now + 3600,
                now
            )
            .unwrap(),
            Duration::from_secs(DEFAULT_TIMEOUT_SECONDS)
        );
    }

    #[test]
    fn a_timeout_must_be_a_positive_integer() {
        let now = exe_core::unix_now();
        for bad in [json!(0), json!(-1), json!("soon"), json!(1.5)] {
            let args = json!({ "command": "true", "timeout_seconds": bad });
            assert!(
                budget(&args, DEFAULT_TIMEOUT_SECONDS, now + 3600, now).is_err(),
                "{bad} was accepted"
            );
        }
    }

    #[tokio::test]
    async fn a_timeout_kills_the_command_it_promised_to_kill() {
        let (_tx, mut cancel) = watch::channel(false);
        let args = json!({ "command": "sleep 30", "timeout_seconds": 1 }).to_string();
        let started = std::time::Instant::now();
        let result = execute("shell", &args, exe_core::unix_now() + 60, &mut cancel).await;
        assert!(result.contains("timeout"), "{result}");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[tokio::test]
    async fn cancellation_stops_a_running_command_with_cancelled_code() {
        let (tx, mut cancel) = watch::channel(false);
        let args = json!({ "command": "sleep 30", "timeout_seconds": 60 }).to_string();
        let started = std::time::Instant::now();
        let task = tokio::spawn(async move {
            execute("shell", &args, exe_core::unix_now() + 60, &mut cancel).await
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        tx.send(true).unwrap();
        let result = task.await.unwrap();
        let value: Value = serde_json::from_str(&result).unwrap();
        assert_eq!(value["ok"], false);
        assert_eq!(value["code"], "cancelled");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[tokio::test]
    async fn exit_codes_and_streams_come_back() {
        let (_tx, mut cancel) = watch::channel(false);
        let args = json!({ "command": "echo out; echo err >&2; exit 3" }).to_string();
        let result = execute("shell", &args, exe_core::unix_now() + 60, &mut cancel).await;
        let value: Value = serde_json::from_str(&result).unwrap();
        assert_eq!(value["output"]["exit_code"], 3);
        assert_eq!(value["output"]["stdout"], "out\n");
        assert_eq!(value["output"]["stderr"], "err\n");
    }

    #[test]
    fn view_image_sniffs_only_whitelisted_formats() {
        assert_eq!(
            image_media_type(b"\x89PNG\r\n\x1a\nrest"),
            Some("image/png")
        );
        assert_eq!(
            image_media_type(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some("image/jpeg")
        );
        assert_eq!(image_media_type(b"GIF87a1234"), Some("image/gif"));
        assert_eq!(image_media_type(b"GIF89a1234"), Some("image/gif"));
        assert_eq!(
            image_media_type(b"RIFF\x00\x00\x00\x00WEBPVP8 "),
            Some("image/webp")
        );
        assert_eq!(image_media_type(b"RIFF\x00\x00\x00\x00WAVEfmt "), None);
        assert_eq!(image_media_type(b"plain text"), None);
        assert_eq!(image_media_type(b""), None);
    }

    #[tokio::test]
    async fn view_image_reads_valid_files_and_rejects_others() {
        let (_tx, mut cancel) = watch::channel(false);
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("capture.png");
        tokio::fs::write(&png, b"\x89PNG\r\n\x1a\npayload")
            .await
            .unwrap();
        let result = execute(
            "view_image",
            &json!({ "path": png }).to_string(),
            exe_core::unix_now() + 60,
            &mut cancel,
        )
        .await;
        let value: Value = serde_json::from_str(&result).unwrap();
        assert_eq!(value["ok"], true);
        assert_eq!(value["output"]["tool"], "view_image");
        assert_eq!(value["output"]["media_type"], "image/png");
        assert_eq!(
            value["output"]["data"],
            STANDARD.encode(b"\x89PNG\r\n\x1a\npayload")
        );

        let text = dir.path().join("notes.txt");
        tokio::fs::write(&text, b"not an image").await.unwrap();
        let bad = execute(
            "view_image",
            &json!({ "path": text }).to_string(),
            exe_core::unix_now() + 60,
            &mut cancel,
        )
        .await;
        let bad: Value = serde_json::from_str(&bad).unwrap();
        assert_eq!(bad["ok"], false);
        assert_eq!(bad["code"], "unsupported_format");

        let large = dir.path().join("large.png");
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.resize(MAX_VIEW_IMAGE_BYTES + 1, 0);
        tokio::fs::write(&large, &bytes).await.unwrap();
        let too_big = execute(
            "view_image",
            &json!({ "path": large }).to_string(),
            exe_core::unix_now() + 60,
            &mut cancel,
        )
        .await;
        let too_big: Value = serde_json::from_str(&too_big).unwrap();
        assert_eq!(too_big["ok"], false);
        assert_eq!(too_big["code"], "too_large");
    }

    #[tokio::test]
    async fn diagnostics_checks_shell_without_claiming_browser_or_desktop_ready() {
        let (_tx, mut cancel) = watch::channel(false);
        let result = execute("diagnostics", "{}", exe_core::unix_now() + 60, &mut cancel).await;
        let value: Value = serde_json::from_str(&result).unwrap();
        assert_eq!(value["ok"], true);
        assert_eq!(value["output"]["shell"]["status"], "ready");
        assert_ne!(value["output"]["browser"]["status"], "ready");
        assert_ne!(value["output"]["desktop"]["status"], "ready");
    }
}
