//! Tool execution on the device.
//!
//! A signature from an address in `trust` is the whole authorization: there is
//! no second local permission list. Every verb executes under the device user's
//! account with bounded output, explicit deadlines, and process-tree cleanup on
//! timeout or cancellation.
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::process::Command;
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Message;

use crate::process::{self, ExecError};

const DEFAULT_TIMEOUT_SECONDS: u64 = 60;
const DEFAULT_COMPUTER_TIMEOUT_SECONDS: u64 = 600;
const MAX_OUTPUT_BYTES: usize = 10_000_000;
pub const MAX_VIEW_IMAGE_BYTES: usize = 4 * 1024 * 1024;
const CDP_BASE: &str = "http://127.0.0.1:9222";
const CDP_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const CDP_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
const CDP_RESTART_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Deserialize)]
struct DevtoolsTarget {
    id: String,
    #[serde(rename = "webSocketDebuggerUrl")]
    websocket_url: Option<String>,
    #[serde(rename = "type")]
    target_type: String,
}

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

fn required_number(args: &Value, key: &str) -> Result<i64> {
    args.get(key)
        .and_then(|value| {
            value
                .as_i64()
                .or_else(|| value.as_f64().map(|n| n.round() as i64))
        })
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
        CDP_COMMAND_TIMEOUT.as_secs(),
        expires_at,
        exe_core::unix_now(),
    ) {
        Ok(limit) => limit,
        Err(error) => return failure("invalid_args", error),
    };
    let outcome = tokio::select! {
        result = browser_control_inner(action, args, timeout) => result,
        _ = process::wait_cancelled(cancel) => return failure("cancelled", "call cancelled by the caller"),
    };
    match outcome {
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
            json!({ "ok": true, "output": Value::Object(output) }).to_string()
        }
        Err(error) => failure("browser_error", &error.to_string()),
    }
}

async fn browser_control_inner(action: &str, args: &Value, timeout: Duration) -> Result<Value> {
    ensure_browser().await?;
    match action {
        "navigate" | "open" => {
            let url = valid_url(required_string(args, "url")?)?;
            cdp_command(CDP_BASE, "Page.navigate", json!({ "url": url }), timeout).await
        }
        "evaluate" => {
            let expression = required_string(args, "text")?;
            cdp_command(
                CDP_BASE,
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true
                }),
                timeout,
            )
            .await
        }
        "click" => {
            let selector = required_string(args, "selector")?;
            let expression = format!(
                "document.querySelector({})?.click() ?? false",
                serde_json::to_string(selector)?
            );
            cdp_command(
                CDP_BASE,
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true
                }),
                timeout,
            )
            .await
        }
        "type" => {
            let selector = required_string(args, "selector")?;
            let text = required_string(args, "text")?;
            let expression = format!(
                "(() => {{ const element = document.querySelector({}); if (!element) return false; element.focus(); element.value = {}; element.dispatchEvent(new Event('input', {{bubbles:true}})); element.dispatchEvent(new Event('change', {{bubbles:true}})); return true }})()",
                serde_json::to_string(selector)?,
                serde_json::to_string(text)?
            );
            cdp_command(
                CDP_BASE,
                "Runtime.evaluate",
                json!({
                    "expression": expression,
                    "returnByValue": true,
                    "awaitPromise": true
                }),
                timeout,
            )
            .await
        }
        "screenshot" => {
            cdp_command(
                CDP_BASE,
                "Page.captureScreenshot",
                json!({ "format": "png" }),
                timeout,
            )
            .await
        }
        unknown => bail!("unsupported browser action: {unknown}"),
    }
}

async fn ensure_browser() -> Result<()> {
    if devtools_target(CDP_BASE).await.is_ok() {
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
        if devtools_target(CDP_BASE).await.is_ok() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    bail!("Chromium did not expose its DevTools endpoint")
}

async fn cdp_command(base: &str, method: &str, params: Value, timeout: Duration) -> Result<Value> {
    let mut target_id = None;
    let outcome = tokio::time::timeout(timeout, async {
        let target = devtools_target(base).await?;
        target_id = Some(target.id.clone());
        browser_command(&target, method, params).await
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

async fn browser_command(target: &DevtoolsTarget, method: &str, params: Value) -> Result<Value> {
    let websocket_url = target
        .websocket_url
        .as_deref()
        .context("browser target has no DevTools socket")?;
    let (mut socket, _) = tokio::time::timeout(
        CDP_CONNECT_TIMEOUT,
        tokio_tungstenite::connect_async(websocket_url),
    )
    .await
    .context("Browser Control connect timed out")??;
    socket
        .send(Message::Text(
            json!({ "id": 1, "method": method, "params": params })
                .to_string()
                .into(),
        ))
        .await?;
    while let Some(message) = socket.next().await {
        let message = message?;
        if let Message::Text(text) = message {
            let response: Value = serde_json::from_str(&text)?;
            if response.get("id").and_then(Value::as_i64) == Some(1) {
                if let Some(error) = response.get("error") {
                    bail!("Browser Control failed: {error}");
                }
                return Ok(response.get("result").cloned().unwrap_or_else(|| json!({})));
            }
        }
    }
    bail!("Browser Control connection closed without a response")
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

// --- computer_use ------------------------------------------------------------

async fn computer_use(args: &Value, expires_at: u64, cancel: &mut watch::Receiver<bool>) -> String {
    let action = match required_string(args, "action") {
        Ok(action) => action,
        Err(error) => return failure("invalid_args", &error.to_string()),
    };
    let limit = match budget(
        args,
        DEFAULT_COMPUTER_TIMEOUT_SECONDS,
        expires_at,
        exe_core::unix_now(),
    ) {
        Ok(limit) => limit,
        Err(error) => return failure("invalid_args", error),
    };
    match action {
        "move" | "click" => {
            let (x, y) = match (required_number(args, "x"), required_number(args, "y")) {
                (Ok(x), Ok(y)) => (x, y),
                (Err(e), _) | (_, Err(e)) => return failure("invalid_args", &e.to_string()),
            };
            let command = match computer_command(action, x, y, None) {
                Ok(command) => command,
                Err(error) => return failure("invalid_args", &error.to_string()),
            };
            match process::output(command, limit, cancel).await {
                Ok(output) => {
                    let stdout_bytes = output.stdout.len().min(MAX_OUTPUT_BYTES);
                    let stderr_bytes = output.stderr.len().min(MAX_OUTPUT_BYTES - stdout_bytes);
                    json!({
                        "ok": output.status.success(),
                        "output": {
                            "tool": "computer_use",
                            "action": action,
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
        "type" => {
            let text = match required_string(args, "text") {
                Ok(text) => text,
                Err(error) => return failure("invalid_args", &error.to_string()),
            };
            let command = match computer_command("type", 0, 0, Some(text)) {
                Ok(command) => command,
                Err(error) => return failure("invalid_args", &error.to_string()),
            };
            match process::output(command, limit, cancel).await {
                Ok(output) => {
                    let stdout_bytes = output.stdout.len().min(MAX_OUTPUT_BYTES);
                    let stderr_bytes = output.stderr.len().min(MAX_OUTPUT_BYTES - stdout_bytes);
                    json!({
                        "ok": output.status.success(),
                        "output": {
                            "tool": "computer_use",
                            "action": action,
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
        "screenshot" => {
            let command = screenshot_command();
            match process::output(command, limit, cancel).await {
                Ok(output) => {
                    if !output.status.success() {
                        return failure(
                            "screenshot_failed",
                            &format!(
                                "screenshot failed: {}",
                                String::from_utf8_lossy(&output.stderr).trim()
                            ),
                        );
                    }
                    let Ok(data) = String::from_utf8(output.stdout) else {
                        return failure("screenshot_failed", "screenshot output is not UTF-8");
                    };
                    json!({
                        "ok": true,
                        "output": {
                            "tool": "computer_use",
                            "action": "screenshot",
                            "data": data.trim(),
                        }
                    })
                    .to_string()
                }
                Err(error) => from_exec_error(error),
            }
        }
        unknown => failure(
            "invalid_args",
            &format!("unsupported computer action: {unknown}"),
        ),
    }
}

fn computer_command(action: &str, x: i64, y: i64, text: Option<&str>) -> Result<Command> {
    #[cfg(target_os = "macos")]
    {
        let script = match action {
            "move" => format!(
                "tell application \"System Events\" to set the position of the mouse to {{{x}, {y}}}"
            ),
            "click" => format!("tell application \"System Events\" to click at {{{x}, {y}}}"),
            "type" => format!(
                "tell application \"System Events\" to keystroke {}",
                serde_json::to_string(text.context("text is required")?)?
            ),
            _ => bail!("unsupported computer action"),
        };
        let mut command = Command::new("/usr/bin/osascript");
        command.args(["-e", &script]);
        Ok(command)
    }
    #[cfg(target_os = "windows")]
    {
        let script = match action {
            "move" => format!(
                "Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.Cursor]::Position=New-Object System.Drawing.Point({x},{y})"
            ),
            "click" => format!(
                "Add-Type -TypeDefinition 'using System; using System.Runtime.InteropServices; public class Mouse {{ [DllImport(\"user32.dll\")] public static extern void mouse_event(int f,int x,int y,int d,int e); [DllImport(\"user32.dll\")] public static extern bool SetCursorPos(int x,int y); }}'; [Mouse]::SetCursorPos({x},{y}); [Mouse]::mouse_event(2,0,0,0,0); [Mouse]::mouse_event(4,0,0,0,0)"
            ),
            "type" => format!(
                "Add-Type -AssemblyName System.Windows.Forms; [System.Windows.Forms.SendKeys]::SendWait({})",
                serde_json::to_string(text.context("text is required")?)?
            ),
            _ => bail!("unsupported computer action"),
        };
        let mut command = Command::new("powershell");
        command.args(["-NoProfile", "-Command", &script]);
        Ok(command)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut command = Command::new("xdotool");
        match action {
            "move" => {
                command.args(["mousemove", &x.to_string(), &y.to_string()]);
            }
            "click" => {
                command.args([
                    "mousemove",
                    "--sync",
                    &x.to_string(),
                    &y.to_string(),
                    "click",
                    "1",
                ]);
            }
            "type" => {
                command.args([
                    "type",
                    "--delay",
                    "1",
                    "--",
                    text.context("text is required")?,
                ]);
            }
            _ => bail!("unsupported computer action"),
        }
        Ok(command)
    }
}

fn screenshot_command() -> Command {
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
    use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
    use axum::extract::State;
    use axum::response::Response;
    use axum::routing::get;
    use axum::{Json, Router};
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use tokio::net::TcpListener;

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

    struct FakeBrowser {
        address: SocketAddr,
        page_closed: AtomicBool,
        page_recreated: AtomicBool,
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

    #[tokio::test]
    async fn browser_command_restarts_unresponsive_page_after_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let browser = Arc::new(FakeBrowser {
            address,
            page_closed: AtomicBool::new(false),
            page_recreated: AtomicBool::new(false),
        });
        let app = Router::new()
            .route("/json/version", get(version))
            .route("/json/list", get(list))
            .route("/devtools/page/page-1", get(unresponsive_page))
            .route("/devtools/browser", get(browser_socket))
            .with_state(browser.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let base = format!("http://{address}");
        let error = cdp_command(
            &base,
            "Runtime.evaluate",
            json!({ "expression": "1+1" }),
            Duration::from_millis(300),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("unresponsive"), "{error}");
        assert!(browser.page_closed.load(Ordering::SeqCst));
        assert!(browser.page_recreated.load(Ordering::SeqCst));
        server.abort();
    }
}
