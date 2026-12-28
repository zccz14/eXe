//! Mobile tool execution for Android (`/system/bin/sh`) and iOS (in-process
//! POSIX command engine).
use std::path::{Path, PathBuf};

#[cfg(not(target_os = "ios"))]
use exe::exec::from_exec_error;
use exe::exec::{
    budget, failure, parse_env, truncate, view_image_in, DEFAULT_TIMEOUT_SECONDS, MAX_OUTPUT_BYTES,
};
use serde_json::{json, Value};
use tokio::sync::watch;

#[cfg(not(target_os = "ios"))]
use tokio::process::Command;

fn resolve_dir(base: &Path, requested: Option<&str>) -> PathBuf {
    match requested {
        Some(dir) if !dir.trim().is_empty() => {
            let path = Path::new(dir);
            if path.is_absolute() {
                path.to_path_buf()
            } else {
                base.join(path)
            }
        }
        _ => base.to_path_buf(),
    }
}

/// Runs one verified, decrypted eXe tool call with mobile semantics.
#[allow(clippy::too_many_arguments)]
pub async fn execute_mobile(
    name: &str,
    args: &str,
    expires_at: u64,
    mut cancel: watch::Receiver<bool>,
    work_dir: &Path,
    hostname: &str,
    platform: &str,
    version: &str,
) -> String {
    if *cancel.borrow() {
        return failure("cancelled", "call cancelled by the caller");
    }
    let args: Value = match serde_json::from_str(args) {
        Ok(value @ Value::Object(_)) => value,
        _ => return failure("invalid_args", "arguments must be a JSON object"),
    };
    match name {
        "shell" => shell_mobile(&args, expires_at, &mut cancel, work_dir, hostname).await,
        "view_image" => view_image_in(&args, Some(work_dir)).await,
        "diagnostics" => {
            let output = diagnostics_mobile(work_dir, hostname, platform, version).await;
            json!({ "ok": true, "output": output }).to_string()
        }
        other => failure(
            "unknown_tool",
            &format!("`{other}` is not implemented by this client"),
        ),
    }
}

#[cfg(unix)]
pub async fn execute_in_process_shell(
    args: &Value,
    expires_at: u64,
    cancel: &mut watch::Receiver<bool>,
    work_dir: &Path,
    hostname: &str,
) -> String {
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
    let target_cwd = resolve_dir(work_dir, args.get("cwd").and_then(Value::as_str));
    if !target_cwd.is_dir() {
        return failure(
            "exec_failed",
            &format!("working directory does not exist: {}", target_cwd.display()),
        );
    }

    let mut state = crate::shell::ShellState::new(work_dir.to_path_buf(), hostname.to_owned());
    state.cwd = target_cwd.clone();
    state
        .vars
        .insert("PWD".to_owned(), target_cwd.display().to_string());
    for (key, value) in envs {
        state.vars.insert(key.to_owned(), value.to_owned());
    }

    let result = tokio::select! {
        result = crate::shell::run(command, &mut state) => result,
        _ = tokio::time::sleep(limit) => {
            return failure(
                "timeout",
                &format!("command exceeded {}s and was killed", limit.as_secs()),
            );
        }
        _ = exe::process::wait_cancelled(cancel) => {
            return failure("cancelled", "call cancelled by the caller");
        }
    };

    let stdout_raw = result.stdout.as_bytes();
    let stderr_raw = result.stderr.as_bytes();
    let stdout_bytes = stdout_raw.len().min(MAX_OUTPUT_BYTES);
    let stderr_bytes = stderr_raw.len().min(MAX_OUTPUT_BYTES - stdout_bytes);
    json!({
        "ok": result.exit_code == 0,
        "output": {
            "tool": "shell",
            "exit_code": result.exit_code,
            "stdout": truncate(stdout_raw, stdout_bytes),
            "stderr": truncate(stderr_raw, stderr_bytes),
        }
    })
    .to_string()
}

#[cfg(target_os = "ios")]
async fn shell_mobile(
    args: &Value,
    expires_at: u64,
    cancel: &mut watch::Receiver<bool>,
    work_dir: &Path,
    hostname: &str,
) -> String {
    execute_in_process_shell(args, expires_at, cancel, work_dir, hostname).await
}

#[cfg(not(target_os = "ios"))]
async fn shell_mobile(
    args: &Value,
    expires_at: u64,
    cancel: &mut watch::Receiver<bool>,
    work_dir: &Path,
    _hostname: &str,
) -> String {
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
    let target_cwd = resolve_dir(work_dir, args.get("cwd").and_then(Value::as_str));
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
    cmd.current_dir(&target_cwd);
    cmd.env("HOME", work_dir);
    cmd.envs(envs);
    match exe::process::output(cmd, limit, cancel).await {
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

async fn diagnostics_mobile(
    work_dir: &Path,
    hostname: &str,
    platform: &str,
    version: &str,
) -> Value {
    let (_tx, mut cancel) = watch::channel(false);
    let check_args = json!({ "command": "echo exe-check", "timeout_seconds": 5 });
    let raw = shell_mobile(
        &check_args,
        exe_core::unix_now() + 30,
        &mut cancel,
        work_dir,
        hostname,
    )
    .await;
    let engine_name = if cfg!(target_os = "ios") {
        "in-process"
    } else if cfg!(target_os = "android") {
        "/system/bin/sh"
    } else {
        "sh"
    };
    let parsed: Option<Value> = serde_json::from_str(&raw).ok();
    let shell_ok = parsed.as_ref().is_some_and(|v| {
        v.get("ok").and_then(Value::as_bool) == Some(true)
            && v.get("output")
                .and_then(|o| o.get("stdout"))
                .and_then(Value::as_str)
                .map(str::trim)
                == Some("exe-check")
    });
    let shell = if shell_ok {
        json!({ "status": "ready", "detail": "shell_ok", "engine": engine_name })
    } else {
        json!({ "status": "failed", "detail": "shell_failed", "engine": engine_name })
    };
    json!({
        "tool": "diagnostics",
        "shell": shell,
        "agent_browser": {
            "status": "not_installed",
            "install": "Not available on mobile devices."
        },
        "agent_desktop": {
            "status": "not_installed",
            "install": "Not available on mobile devices."
        },
        "platform": platform,
        "arch": std::env::consts::ARCH,
        "version": version,
    })
}
