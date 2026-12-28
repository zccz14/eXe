//! Tool execution on the device.
//!
//! A signature from an address in `trust` is the whole authorization: there is
//! no second local permission list. Every verb executes under the device user's
//! account with bounded output, explicit deadlines, and process-tree cleanup on
//! timeout or cancellation.
//!
//! Browser and desktop automation are intentionally kept out of eXe itself:
//! call `agent-browser` and `agent-desktop` through `shell`, and read captured
//! screenshots back with `view_image`.
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde_json::{json, Value};
use tokio::process::Command;
use tokio::sync::watch;

use crate::process::{self, ExecError};

pub const DEFAULT_TIMEOUT_SECONDS: u64 = 60;
pub const MAX_OUTPUT_BYTES: usize = 10_000_000;
pub const MAX_VIEW_IMAGE_BYTES: usize = 4 * 1024 * 1024;

pub const AGENT_BROWSER_INSTALL: &str = if cfg!(target_os = "macos") {
    "brew install agent-browser  # or: npm install -g agent-browser (https://github.com/vercel-labs/agent-browser/releases)"
} else {
    "npm install -g agent-browser  # or download binary: https://github.com/vercel-labs/agent-browser/releases"
};

pub const AGENT_DESKTOP_INSTALL: &str = if cfg!(target_os = "macos") {
    "brew install agent-desktop  # or: npm install -g agent-desktop (https://github.com/vercel-labs/agent-desktop/releases)"
} else {
    "npm install -g agent-desktop  # or download binary: https://github.com/vercel-labs/agent-desktop/releases"
};

pub fn failure(code: &str, error: &str) -> String {
    json!({ "ok": false, "code": code, "error": error }).to_string()
}

pub fn from_exec_error(error: ExecError) -> String {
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

pub fn truncate(bytes: &[u8], limit: usize) -> String {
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
pub fn budget(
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

pub fn parse_env(args: &Value) -> std::result::Result<Vec<(&str, &str)>, String> {
    let Some(value) = args.get("env") else {
        return Ok(Vec::new());
    };
    let Some(map) = value.as_object() else {
        return Err("env must be a JSON object mapping string keys to string values".to_owned());
    };
    let mut envs = Vec::with_capacity(map.len());
    for (key, raw) in map {
        if key.is_empty() || key.contains('=') || key.contains('\0') {
            return Err("env key must be non-empty and cannot contain '=' or NUL".to_owned());
        }
        let Some(val) = raw.as_str() else {
            return Err(format!("env value for `{key}` must be a string"));
        };
        if val.contains('\0') {
            return Err(format!("env value for `{key}` cannot contain NUL"));
        }
        envs.push((key.as_str(), val));
    }
    Ok(envs)
}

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
    let envs = match parse_env(args) {
        Ok(envs) => envs,
        Err(error) => return failure("invalid_args", &error),
    };
    let shell_bin = if cfg!(windows) {
        "cmd"
    } else if cfg!(target_os = "android") {
        "/system/bin/sh"
    } else {
        "sh"
    };
    let mut cmd = Command::new(shell_bin);
    if cfg!(windows) {
        cmd.arg("/C").arg(command);
    } else {
        cmd.arg("-c").arg(command);
    }
    if let Some(dir) = args.get("cwd").and_then(Value::as_str) {
        cmd.current_dir(dir);
    }
    let base_env = crate::shell_env::base_env();
    cmd.envs(base_env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    cmd.envs(envs);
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
    view_image_in(args, None).await
}

pub async fn view_image_in(args: &Value, base_dir: Option<&Path>) -> String {
    let path = match required_string(args, "path") {
        Ok(path) => path,
        Err(error) => return failure("invalid_args", &error.to_string()),
    };
    let resolved = match base_dir {
        Some(base) if !Path::new(path).is_absolute() => base.join(path),
        _ => PathBuf::from(path),
    };
    let bytes = match tokio::fs::read(&resolved).await {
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
            "media_type": media_type,
            "bytes": bytes.len(),
            "data": STANDARD.encode(&bytes),
        }
    })
    .to_string()
}

// --- diagnostics -------------------------------------------------------------

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Locates an optional companion CLI (`agent-browser`, `agent-desktop`) on PATH
/// or standard user/Homebrew bin directories without spawning anything.
pub fn find_cli(name: &str) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = crate::shell_env::effective_path()
        .map(|paths| std::env::split_paths(&paths).collect())
        .unwrap_or_default();
    #[cfg(unix)]
    {
        dirs.push(PathBuf::from("/opt/homebrew/bin"));
        dirs.push(PathBuf::from("/usr/local/bin"));
        if let Some(home) = std::env::var_os("HOME") {
            let home = PathBuf::from(home);
            dirs.push(home.join(".local/bin"));
            dirs.push(home.join(".cargo/bin"));
        }
    }
    #[cfg(windows)]
    let candidates = [
        format!("{name}.exe"),
        format!("{name}.cmd"),
        name.to_string(),
    ];
    #[cfg(not(windows))]
    let candidates = [name.to_string()];

    for dir in dirs {
        for candidate in &candidates {
            let full = dir.join(candidate);
            if is_executable_file(&full) {
                return Some(full);
            }
        }
    }
    None
}

fn cli_status(name: &str, install: &str) -> Value {
    match find_cli(name) {
        Some(path) => json!({
            "status": "installed",
            "path": path.display().to_string(),
        }),
        None => json!({
            "status": "not_installed",
            "install": install,
        }),
    }
}

/// Non-invasive capability check: runs a fixed echo command and checks whether
/// the optional `agent-browser` and `agent-desktop` CLIs are installed.
pub async fn diagnostics() -> Value {
    let (_tx, mut cancel) = watch::channel(false);
    let shell_bin = if cfg!(windows) {
        "cmd"
    } else if cfg!(target_os = "android") {
        "/system/bin/sh"
    } else {
        "sh"
    };
    let mut cmd = Command::new(shell_bin);
    if cfg!(windows) {
        cmd.args(["/C", "echo exe-check"]);
    } else {
        cmd.args(["-c", "echo exe-check"]);
    }
    let shell = match process::output(cmd, Duration::from_secs(5), &mut cancel).await {
        Ok(out)
            if out.status.success()
                && String::from_utf8_lossy(&out.stdout).trim() == "exe-check" =>
        {
            json!({ "status": "ready", "detail": "shell_ok" })
        }
        _ => json!({ "status": "failed", "detail": "shell_failed" }),
    };
    json!({
        "tool": "diagnostics",
        "shell": shell,
        "agent_browser": cli_status("agent-browser", AGENT_BROWSER_INSTALL),
        "agent_desktop": cli_status("agent-desktop", AGENT_DESKTOP_INSTALL),
        "platform": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "version": env!("CARGO_PKG_VERSION"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_respects_caller_request_and_envelope_deadline() {
        assert_eq!(budget(&json!({}), 60, 1000, 900).unwrap().as_secs(), 60);
        assert_eq!(
            budget(&json!({ "timeout_seconds": 15 }), 60, 1000, 900)
                .unwrap()
                .as_secs(),
            15
        );
        assert_eq!(
            budget(&json!({ "timeout_seconds": 300 }), 60, 1000, 950)
                .unwrap()
                .as_secs(),
            50
        );
        assert!(budget(&json!({ "timeout_seconds": 0 }), 60, 1000, 900).is_err());
        assert!(budget(&json!({ "timeout_seconds": "5" }), 60, 1000, 900).is_err());
    }

    #[tokio::test]
    async fn unknown_tools_including_removed_browser_and_computer_fail_explicitly() {
        let (_tx, mut cancel) = watch::channel(false);
        for verb in ["browser_control", "computer_use", "nope"] {
            let result = execute(verb, "{}", exe_core::unix_now() + 60, &mut cancel).await;
            let value: Value = serde_json::from_str(&result).unwrap();
            assert_eq!(value["ok"], false);
            assert_eq!(value["code"], "unknown_tool");
        }
    }

    #[tokio::test]
    async fn timeout_kills_the_process_tree() {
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
    fn parse_env_validates_keys_and_string_values() {
        assert!(parse_env(&json!({})).unwrap().is_empty());
        assert!(parse_env(&json!({ "env": {} })).unwrap().is_empty());
        let args = json!({ "env": { "EXE_TEST_A": "alpha", "EXE_TEST_EMPTY": "" } });
        let parsed = parse_env(&args).unwrap();
        assert_eq!(parsed.len(), 2);
        assert!(parsed.contains(&("EXE_TEST_A", "alpha")));
        assert!(parsed.contains(&("EXE_TEST_EMPTY", "")));

        for invalid in [
            json!(null),
            json!([]),
            json!("A=1"),
            json!(42),
            json!({ "A": 1 }),
            json!({ "A": true }),
            json!({ "A": null }),
            json!({ "": "empty-key" }),
            json!({ "BAD=KEY": "val" }),
            json!({ "BAD\0KEY": "val" }),
            json!({ "OK": "bad\0val" }),
        ] {
            assert!(
                parse_env(&json!({ "env": invalid })).is_err(),
                "expected error for {invalid}"
            );
        }
    }

    #[tokio::test]
    async fn shell_injects_optional_env_and_rejects_invalid_env() {
        let (_tx, mut cancel) = watch::channel(false);
        let command = if cfg!(windows) {
            "echo %EXE_TEST_A%:%EXE_TEST_B%"
        } else {
            r#"printf '%s:%s:%s' "$EXE_TEST_A" "$EXE_TEST_B" "${EXE_TEST_EMPTY+set}""#
        };
        let args = json!({
            "command": command,
            "env": {
                "EXE_TEST_A": "alpha",
                "EXE_TEST_B": "beta-123",
                "EXE_TEST_EMPTY": ""
            }
        })
        .to_string();
        let result = execute("shell", &args, exe_core::unix_now() + 60, &mut cancel).await;
        let value: Value = serde_json::from_str(&result).unwrap();
        assert_eq!(value["ok"], true, "{value}");
        assert_eq!(value["output"]["exit_code"], 0);
        let expected = if cfg!(windows) {
            "alpha:beta-123"
        } else {
            "alpha:beta-123:set"
        };
        assert_eq!(value["output"]["stdout"].as_str().unwrap().trim(), expected);

        let bad_args = json!({ "command": "echo hi", "env": { "BAD": 123 } }).to_string();
        let bad = execute("shell", &bad_args, exe_core::unix_now() + 60, &mut cancel).await;
        let bad: Value = serde_json::from_str(&bad).unwrap();
        assert_eq!(bad["ok"], false);
        assert_eq!(bad["code"], "invalid_args");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shell_caller_env_overrides_base_env_path() {
        let (_tx, mut cancel) = watch::channel(false);
        let args = json!({
            "command": r#"printf '%s' "$PATH""#,
            "env": { "PATH": "/custom/only:/usr/bin:/bin" }
        })
        .to_string();
        let result = execute("shell", &args, exe_core::unix_now() + 60, &mut cancel).await;
        let value: Value = serde_json::from_str(&result).unwrap();
        assert_eq!(value["ok"], true, "{value}");
        assert_eq!(value["output"]["stdout"], "/custom/only:/usr/bin:/bin");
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
    async fn diagnostics_checks_shell_and_reports_companion_clis() {
        let (_tx, mut cancel) = watch::channel(false);
        let result = execute("diagnostics", "{}", exe_core::unix_now() + 60, &mut cancel).await;
        let value: Value = serde_json::from_str(&result).unwrap();
        assert_eq!(value["ok"], true);
        assert_eq!(value["output"]["shell"]["status"], "ready");
        for key in ["agent_browser", "agent_desktop"] {
            let status = value["output"][key]["status"].as_str().unwrap_or("");
            assert!(
                matches!(status, "installed" | "not_installed"),
                "{key}: {value}"
            );
            if status == "not_installed" {
                assert!(value["output"][key]["install"].as_str().is_some());
            } else {
                assert!(value["output"][key]["path"].as_str().is_some());
            }
        }
    }
}
