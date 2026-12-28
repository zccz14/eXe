//! Mobile core and FFI / JNI surface shared by the Android and iOS eXe apps.
//!
//! Both platforms run the exact same Ed25519 / X25519 trust verification,
//! blind-relay SSE transport, dedup cache, and local audit log as the desktop
//! `exe` binary. iOS executes `shell` through an in-process POSIX command
//! engine (since iOS forbids `exec` in sandboxed apps); Android executes
//! `shell` via `/system/bin/sh`.
pub mod engine;
pub mod mobile_exec;
pub mod platform;
#[cfg(unix)]
pub mod shell;
pub mod state;

use std::ffi::{c_char, c_void, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use serde_json::json;

use crate::engine::DeviceInfo;

/// App-side callbacks registered by the iOS Swift shell.
#[repr(C)]
pub struct ExePlatform {
    pub context: *mut c_void,
    pub open_url: Option<platform::OpenUrlFn>,
}

fn init_tracing() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_ansi(false)
        .with_target(false)
        .try_init();
}

fn read_c_str(value: *const c_char) -> Option<String> {
    if value.is_null() {
        return None;
    }
    // SAFETY: caller passes a valid NUL-terminated UTF-8 C string.
    unsafe { CStr::from_ptr(value) }
        .to_str()
        .ok()
        .map(str::to_owned)
}

fn export_c_str(value: String) -> *mut c_char {
    CString::new(value)
        .map(CString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

fn json_ok_trust(trust: Vec<String>) -> String {
    json!({ "ok": true, "trust": trust }).to_string()
}

fn json_err(message: impl std::fmt::Display) -> String {
    json!({ "ok": false, "error": message.to_string() }).to_string()
}

// --- C ABI (used by iOS Swift shell via exe_mobile.h) ------------------------

/// Registers host callbacks (such as `open_url` via UIKit). Call before start.
///
/// # Safety
/// `bridge` must be null or point to a valid [`ExePlatform`] for this call.
#[no_mangle]
pub unsafe extern "C" fn exe_mobile_register_platform(bridge: *const ExePlatform) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Some(bridge) = bridge.as_ref() {
            platform::register_bridge(bridge.context, bridge.open_url);
        }
    }));
}

#[no_mangle]
pub extern "C" fn exe_mobile_version() -> *mut c_char {
    export_c_str(env!("CARGO_PKG_VERSION").to_owned())
}

/// Starts the mobile eXe engine in a background thread.
///
/// # Safety
/// All non-null string pointers must be valid NUL-terminated UTF-8 strings.
#[no_mangle]
pub unsafe extern "C" fn exe_mobile_start(
    config_dir: *const c_char,
    work_dir: *const c_char,
    device_info_json: *const c_char,
) -> bool {
    init_tracing();
    let result = catch_unwind(AssertUnwindSafe(|| -> anyhow::Result<()> {
        let config_dir =
            read_c_str(config_dir).ok_or_else(|| anyhow::anyhow!("config_dir is missing"))?;
        let work_dir = read_c_str(work_dir).unwrap_or_else(|| config_dir.clone());
        let device: DeviceInfo = match read_c_str(device_info_json) {
            Some(raw) if !raw.trim().is_empty() => serde_json::from_str(&raw)?,
            _ => DeviceInfo {
                hostname: String::new(),
                platform: String::new(),
                version: String::new(),
                cloud: None,
            },
        };
        engine::start(PathBuf::from(config_dir), PathBuf::from(work_dir), device)
    }));
    match result {
        Ok(Ok(())) => true,
        Ok(Err(error)) => {
            tracing::error!(%error, "exe_mobile_start failed");
            false
        }
        Err(_) => {
            tracing::error!("exe_mobile_start panicked");
            false
        }
    }
}

/// Requests graceful shutdown and waits briefly for the engine thread to exit.
#[no_mangle]
pub extern "C" fn exe_mobile_stop() {
    let _ = catch_unwind(AssertUnwindSafe(engine::stop));
}

/// Returns a JSON-serialized [`state::Snapshot`]. Free with `exe_mobile_string_free`.
///
/// # Safety
/// `config_dir` may be null or a valid NUL-terminated UTF-8 string.
#[no_mangle]
pub unsafe extern "C" fn exe_mobile_status(config_dir: *const c_char) -> *mut c_char {
    let payload = catch_unwind(AssertUnwindSafe(|| {
        let dir = read_c_str(config_dir).map(PathBuf::from);
        let snap = engine::snapshot(dir.as_deref());
        serde_json::to_string(&snap).unwrap_or_else(json_err)
    }))
    .unwrap_or_else(|_| json_err("status panicked"));
    export_c_str(payload)
}

/// Adds a trusted caller address and hot-reloads the running engine.
///
/// # Safety
/// Both pointers must be valid NUL-terminated UTF-8 strings.
#[no_mangle]
pub unsafe extern "C" fn exe_mobile_trust_add(
    config_dir: *const c_char,
    address: *const c_char,
) -> *mut c_char {
    let payload = catch_unwind(AssertUnwindSafe(|| {
        let (Some(dir), Some(addr)) = (read_c_str(config_dir), read_c_str(address)) else {
            return json_err("config_dir and address are required");
        };
        match engine::trust_add(Path::new(&dir), &addr) {
            Ok(trust) => json_ok_trust(trust),
            Err(error) => json_err(error),
        }
    }))
    .unwrap_or_else(|_| json_err("trust_add panicked"));
    export_c_str(payload)
}

/// Revokes a trusted caller address and hot-reloads the running engine.
///
/// # Safety
/// Both pointers must be valid NUL-terminated UTF-8 strings.
#[no_mangle]
pub unsafe extern "C" fn exe_mobile_trust_remove(
    config_dir: *const c_char,
    address: *const c_char,
) -> *mut c_char {
    let payload = catch_unwind(AssertUnwindSafe(|| {
        let (Some(dir), Some(addr)) = (read_c_str(config_dir), read_c_str(address)) else {
            return json_err("config_dir and address are required");
        };
        match engine::trust_remove(Path::new(&dir), &addr) {
            Ok(trust) => json_ok_trust(trust),
            Err(error) => json_err(error),
        }
    }))
    .unwrap_or_else(|_| json_err("trust_remove panicked"));
    export_c_str(payload)
}

/// Returns a JSON-serialized local `StatsReport`. Free with `exe_mobile_string_free`.
///
/// # Safety
/// `config_dir` must be a valid NUL-terminated UTF-8 string.
#[no_mangle]
pub unsafe extern "C" fn exe_mobile_stats(
    config_dir: *const c_char,
    recent_limit: u32,
) -> *mut c_char {
    let payload = catch_unwind(AssertUnwindSafe(|| {
        let Some(dir) = read_c_str(config_dir) else {
            return json_err("config_dir is required");
        };
        let report = engine::stats(Path::new(&dir), recent_limit as usize);
        serde_json::to_string(&report).unwrap_or_else(json_err)
    }))
    .unwrap_or_else(|_| json_err("stats panicked"));
    export_c_str(payload)
}

/// Resets this device's Ed25519 identity while stopped and returns the new address.
///
/// # Safety
/// `config_dir` must be a valid NUL-terminated UTF-8 string.
#[no_mangle]
pub unsafe extern "C" fn exe_mobile_reset(config_dir: *const c_char) -> *mut c_char {
    let payload = catch_unwind(AssertUnwindSafe(|| {
        let Some(dir) = read_c_str(config_dir) else {
            return json_err("config_dir is required");
        };
        match engine::reset_identity(Path::new(&dir)) {
            Ok(address) => json!({ "ok": true, "address": address }).to_string(),
            Err(error) => json_err(error),
        }
    }))
    .unwrap_or_else(|_| json_err("reset panicked"));
    export_c_str(payload)
}

/// Frees a string returned by any `exe_mobile_*` function.
///
/// # Safety
/// `value` must come from this library and be freed at most once.
#[no_mangle]
pub unsafe extern "C" fn exe_mobile_string_free(value: *mut c_char) {
    if !value.is_null() {
        drop(CString::from_raw(value));
    }
}

// --- Android JNI (called by io.ntnl.exe.ExeCore) -----------------------------

#[cfg(target_os = "android")]
mod android {
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::path::{Path, PathBuf};

    use jni::objects::{JClass, JString};
    use jni::sys::{jboolean, jint, jstring, JNI_FALSE, JNI_TRUE};
    use jni::JNIEnv;
    use serde_json::json;

    use crate::engine::{self, DeviceInfo};

    fn get_string(env: &mut JNIEnv, value: &JString) -> Option<String> {
        env.get_string(value).ok().map(Into::into)
    }

    fn return_string(env: &JNIEnv, value: String) -> jstring {
        match env.new_string(value) {
            Ok(s) => s.into_raw(),
            Err(_) => std::ptr::null_mut(),
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_io_ntnl_exe_ExeCore_nativeStart<'local>(
        mut env: JNIEnv<'local>,
        _class: JClass<'local>,
        config_dir: JString<'local>,
        work_dir: JString<'local>,
        device_info_json: JString<'local>,
    ) -> jboolean {
        crate::init_tracing();
        let result = catch_unwind(AssertUnwindSafe(|| -> anyhow::Result<()> {
            let config_dir = get_string(&mut env, &config_dir)
                .ok_or_else(|| anyhow::anyhow!("config_dir is missing"))?;
            let work_dir = get_string(&mut env, &work_dir).unwrap_or_else(|| config_dir.clone());
            let device_json = get_string(&mut env, &device_info_json).unwrap_or_default();
            let device: DeviceInfo = if device_json.trim().is_empty() {
                DeviceInfo {
                    hostname: String::new(),
                    platform: String::new(),
                    version: String::new(),
                    cloud: None,
                }
            } else {
                serde_json::from_str(&device_json)?
            };
            engine::start(PathBuf::from(config_dir), PathBuf::from(work_dir), device)
        }));
        match result {
            Ok(Ok(())) => JNI_TRUE,
            Ok(Err(error)) => {
                tracing::error!(%error, "nativeStart failed");
                JNI_FALSE
            }
            Err(_) => {
                tracing::error!("nativeStart panicked");
                JNI_FALSE
            }
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_io_ntnl_exe_ExeCore_nativeStop<'local>(
        _env: JNIEnv<'local>,
        _class: JClass<'local>,
    ) {
        let _ = catch_unwind(AssertUnwindSafe(engine::stop));
    }

    #[no_mangle]
    pub extern "system" fn Java_io_ntnl_exe_ExeCore_nativeStatus<'local>(
        mut env: JNIEnv<'local>,
        _class: JClass<'local>,
        config_dir: JString<'local>,
    ) -> jstring {
        let dir = get_string(&mut env, &config_dir).map(PathBuf::from);
        let payload = catch_unwind(AssertUnwindSafe(|| {
            let snap = engine::snapshot(dir.as_deref());
            serde_json::to_string(&snap).unwrap_or_else(crate::json_err)
        }))
        .unwrap_or_else(|_| crate::json_err("status panicked"));
        return_string(&env, payload)
    }

    #[no_mangle]
    pub extern "system" fn Java_io_ntnl_exe_ExeCore_nativeTrustAdd<'local>(
        mut env: JNIEnv<'local>,
        _class: JClass<'local>,
        config_dir: JString<'local>,
        address: JString<'local>,
    ) -> jstring {
        let dir = get_string(&mut env, &config_dir);
        let addr = get_string(&mut env, &address);
        let payload = catch_unwind(AssertUnwindSafe(|| match (dir, addr) {
            (Some(dir), Some(addr)) => match engine::trust_add(Path::new(&dir), &addr) {
                Ok(trust) => crate::json_ok_trust(trust),
                Err(error) => crate::json_err(error),
            },
            _ => crate::json_err("config_dir and address are required"),
        }))
        .unwrap_or_else(|_| crate::json_err("trust_add panicked"));
        return_string(&env, payload)
    }

    #[no_mangle]
    pub extern "system" fn Java_io_ntnl_exe_ExeCore_nativeTrustRemove<'local>(
        mut env: JNIEnv<'local>,
        _class: JClass<'local>,
        config_dir: JString<'local>,
        address: JString<'local>,
    ) -> jstring {
        let dir = get_string(&mut env, &config_dir);
        let addr = get_string(&mut env, &address);
        let payload = catch_unwind(AssertUnwindSafe(|| match (dir, addr) {
            (Some(dir), Some(addr)) => match engine::trust_remove(Path::new(&dir), &addr) {
                Ok(trust) => crate::json_ok_trust(trust),
                Err(error) => crate::json_err(error),
            },
            _ => crate::json_err("config_dir and address are required"),
        }))
        .unwrap_or_else(|_| crate::json_err("trust_remove panicked"));
        return_string(&env, payload)
    }

    #[no_mangle]
    pub extern "system" fn Java_io_ntnl_exe_ExeCore_nativeStats<'local>(
        mut env: JNIEnv<'local>,
        _class: JClass<'local>,
        config_dir: JString<'local>,
        recent_limit: jint,
    ) -> jstring {
        let dir = get_string(&mut env, &config_dir);
        let limit = recent_limit.max(1) as usize;
        let payload = catch_unwind(AssertUnwindSafe(|| match dir {
            Some(dir) => {
                let report = engine::stats(Path::new(&dir), limit);
                serde_json::to_string(&report).unwrap_or_else(crate::json_err)
            }
            None => crate::json_err("config_dir is required"),
        }))
        .unwrap_or_else(|_| crate::json_err("stats panicked"));
        return_string(&env, payload)
    }

    #[no_mangle]
    pub extern "system" fn Java_io_ntnl_exe_ExeCore_nativeReset<'local>(
        mut env: JNIEnv<'local>,
        _class: JClass<'local>,
        config_dir: JString<'local>,
    ) -> jstring {
        let dir = get_string(&mut env, &config_dir);
        let payload = catch_unwind(AssertUnwindSafe(|| match dir {
            Some(dir) => match engine::reset_identity(Path::new(&dir)) {
                Ok(address) => json!({ "ok": true, "address": address }).to_string(),
                Err(error) => crate::json_err(error),
            },
            None => crate::json_err("config_dir is required"),
        }))
        .unwrap_or_else(|_| crate::json_err("reset panicked"));
        return_string(&env, payload)
    }

    #[no_mangle]
    pub extern "system" fn Java_io_ntnl_exe_ExeCore_nativeVersion<'local>(
        env: JNIEnv<'local>,
        _class: JClass<'local>,
    ) -> jstring {
        return_string(&env, env!("CARGO_PKG_VERSION").to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use exe_core::Identity;
    use serde_json::Value;
    use tokio::sync::watch;

    #[test]
    fn trust_management_validates_persists_and_records_audit_events() {
        let dir = tempfile::tempdir().unwrap();
        let caller = Identity::generate().address();

        let snap = engine::snapshot(Some(dir.path()));
        assert!(!snap.running);
        assert!(!snap.address.is_empty());
        assert!(snap.trust.is_empty());

        assert!(engine::trust_add(dir.path(), "not-a-valid-address").is_err());

        let trust = engine::trust_add(dir.path(), &caller).unwrap();
        assert_eq!(trust, vec![caller.clone()]);

        let trust_again = engine::trust_add(dir.path(), &caller).unwrap();
        assert_eq!(trust_again, vec![caller.clone()]);

        let trust_after = engine::trust_remove(dir.path(), &caller).unwrap();
        assert!(trust_after.is_empty());

        let report = engine::stats(dir.path(), 10);
        assert_eq!(report.auth_events.len(), 2);
        assert_eq!(report.auth_events[0].action, exe::audit::AuthAction::Revoke);
        assert_eq!(report.auth_events[1].action, exe::audit::AuthAction::Grant);
    }

    #[test]
    fn reset_identity_rotates_the_device_address() {
        let dir = tempfile::tempdir().unwrap();
        let first = engine::address(dir.path()).unwrap();
        let second = engine::reset_identity(dir.path()).unwrap();
        assert_ne!(first, second);
        assert_eq!(engine::address(dir.path()).unwrap(), second);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn in_process_shell_handles_pipes_env_cwd_timeout_and_cancel() {
        let work = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(work.path().join("sub")).unwrap();
        let (_tx, mut cancel) = watch::channel(false);

        let args = json!({
            "command": "printf '%s\\n' \"$GREET\" | tr 'a-z' 'A-Z'; pwd",
            "cwd": "sub",
            "env": { "GREET": "hello" }
        });
        let raw = mobile_exec::execute_in_process_shell(
            &args,
            exe_core::unix_now() + 60,
            &mut cancel,
            work.path(),
            "iphone-test",
        )
        .await;
        let val: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(val["ok"], true, "{val}");
        assert_eq!(val["output"]["exit_code"], 0);
        let stdout = val["output"]["stdout"].as_str().unwrap();
        assert!(stdout.starts_with("HELLO\n"), "{stdout}");
        assert!(stdout.contains("/sub"), "{stdout}");

        let timeout_args = json!({ "command": "sleep 10", "timeout_seconds": 1 });
        let raw = mobile_exec::execute_in_process_shell(
            &timeout_args,
            exe_core::unix_now() + 60,
            &mut cancel,
            work.path(),
            "iphone-test",
        )
        .await;
        let val: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(val["ok"], false);
        assert_eq!(val["code"], "timeout");

        let (tx, mut cancel_rx) = watch::channel(false);
        let cancel_work = work.path().to_path_buf();
        let task = tokio::spawn(async move {
            mobile_exec::execute_in_process_shell(
                &json!({ "command": "sleep 10", "timeout_seconds": 60 }),
                exe_core::unix_now() + 60,
                &mut cancel_rx,
                &cancel_work,
                "iphone-test",
            )
            .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        tx.send(true).unwrap();
        let val: Value = serde_json::from_str(&task.await.unwrap()).unwrap();
        assert_eq!(val["ok"], false);
        assert_eq!(val["code"], "cancelled");
    }

    #[tokio::test]
    async fn mobile_exec_runs_diagnostics_view_image_and_rejects_unknown_tools() {
        let work = tempfile::tempdir().unwrap();
        let img = work.path().join("shot.png");
        std::fs::write(&img, b"\x89PNG\r\n\x1a\npayload").unwrap();

        let (_tx, cancel) = watch::channel(false);
        let diag_raw = mobile_exec::execute_mobile(
            "diagnostics",
            "{}",
            exe_core::unix_now() + 60,
            cancel.clone(),
            work.path(),
            "phone",
            "android 15",
            "0.13.0",
        )
        .await;
        let diag: Value = serde_json::from_str(&diag_raw).unwrap();
        assert_eq!(diag["ok"], true, "{diag}");
        assert_eq!(diag["output"]["shell"]["status"], "ready");

        let img_raw = mobile_exec::execute_mobile(
            "view_image",
            &json!({ "path": "shot.png" }).to_string(),
            exe_core::unix_now() + 60,
            cancel.clone(),
            work.path(),
            "phone",
            "android 15",
            "0.13.0",
        )
        .await;
        let img_val: Value = serde_json::from_str(&img_raw).unwrap();
        assert_eq!(img_val["ok"], true, "{img_val}");
        assert_eq!(img_val["output"]["media_type"], "image/png");

        let bad_raw = mobile_exec::execute_mobile(
            "computer_use",
            "{}",
            exe_core::unix_now() + 60,
            cancel,
            work.path(),
            "phone",
            "android 15",
            "0.13.0",
        )
        .await;
        let bad_val: Value = serde_json::from_str(&bad_raw).unwrap();
        assert_eq!(bad_val["ok"], false);
        assert_eq!(bad_val["code"], "unknown_tool");
    }
}
