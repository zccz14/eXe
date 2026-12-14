//! One-time user shell environment initialization for background supervisors.
//!
//! Service managers (`launchd` on macOS, `systemd --user` on Linux) launch
//! `exe run` with a stripped-down environment — typically just
//! `PATH=/usr/bin:/bin:/usr/sbin:/sbin` and no locale — so `sh -c` commands
//! fail to find Homebrew (`/opt/homebrew/bin`), user toolchains (`~/.local/bin`,
//! `~/.cargo/bin`), or version managers (`nvm`, `pnpm`, `conda`).
//!
//! Running every command inside a login shell would re-run slow profile hooks
//! on every call and risk polluting stdout/stderr. Instead, `exe run` probes
//! the user's login shell **once** at startup (bounded by a strict timeout and
//! process-tree kill guard), merges the resulting `PATH` and missing baseline
//! variables into a cached overlay, and falls back to existing well-known bin
//! directories if the probe fails.
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[cfg(unix)]
use std::time::Duration;
#[cfg(unix)]
use tokio::process::Command;
#[cfg(unix)]
use tokio::sync::watch;
#[cfg(unix)]
use tracing::{debug, info};

#[cfg(unix)]
const PROBE_TIMEOUT: Duration = Duration::from_secs(8);

/// Minimal supervisor PATH entries that should yield precedence to the user's
/// probed shell PATH (or fallback Homebrew/user bin directories) rather than
/// shadowing newer Homebrew/user binaries with system copies in `/usr/bin`.
const SYSTEM_DEFAULT_DIRS: &[&str] = &[
    "/usr/local/sbin",
    "/usr/local/bin",
    "/usr/sbin",
    "/usr/bin",
    "/sbin",
    "/bin",
    "/System/Cryptexes/App/usr/bin",
];

/// Transient, terminal-bound, or eXe-control variables that must never be
/// imported from the probe subshell.
const SKIPPED_VARS: &[&str] = &[
    "PATH",
    "PWD",
    "OLDPWD",
    "SHLVL",
    "_",
    "RANDOM",
    "LINENO",
    "SECONDS",
    "EPOCHSECONDS",
    "EPOCHREALTIME",
    "PS1",
    "PS2",
    "PS3",
    "PS4",
    "PROMPT",
    "RPROMPT",
    "PROMPT_COMMAND",
    "TERM",
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
    "TERM_SESSION_ID",
    "COLORTERM",
    "SSH_TTY",
    "SSH_CONNECTION",
    "SSH_CLIENT",
    "TTY",
    "GPG_TTY",
    "SECURITYSESSIONID",
    "__CF_USER_TEXT_ENCODING",
    "XPC_SERVICE_NAME",
    "XPC_FLAGS",
    "LAUNCH_JOB_LABEL",
    "EXE_CONFIG_DIR",
    "EXE_CLOUD",
    "EXE_UPDATE",
    "EXE_BINARY",
    "RUST_LOG",
    "CYBION_THREAD_TOKEN",
];

static INITIALIZED: OnceLock<Vec<(String, String)>> = OnceLock::new();

/// Captures the user's login shell environment once for this `exe run` process.
/// Safe to call repeatedly; subsequent calls are no-ops.
pub async fn init() {
    if INITIALIZED.get().is_some() {
        return;
    }
    let overlay = build_initialized_overlay().await;
    let _ = INITIALIZED.set(overlay);
}

#[cfg(unix)]
async fn build_initialized_overlay() -> Vec<(String, String)> {
    let current: Vec<(String, String)> = std::env::vars().collect();
    let probed = probe_login_shell().await;
    let probe_ok = probed.is_some();
    let probed = probed.unwrap_or_default();
    let fallbacks = existing_fallback_dirs();
    let merged = merge_env(&current, &probed, &fallbacks);

    let path_entries = merged
        .iter()
        .find(|(k, _)| k == "PATH")
        .map(|(_, v)| std::env::split_paths(v).count())
        .unwrap_or(0);
    let extra_vars = merged.iter().filter(|(k, _)| k != "PATH").count();
    info!(
        probed = probe_ok,
        path_entries, extra_vars, "initialized shell environment"
    );
    merged
}

#[cfg(not(unix))]
async fn build_initialized_overlay() -> Vec<(String, String)> {
    Vec::new()
}

/// Returns the environment overlay to apply to spawned `shell` children before
/// any per-call `env` overrides.
///
/// If `init()` has already run (the normal path in `exe run`), this returns the
/// cached overlay without spawning anything. Otherwise it returns a lightweight
/// static PATH merge so direct callers and unit tests still find standard
/// Homebrew/user bin directories without incurring a shell probe.
pub fn base_env() -> Cow<'static, [(String, String)]> {
    if let Some(overlay) = INITIALIZED.get() {
        return Cow::Borrowed(overlay.as_slice());
    }
    #[cfg(unix)]
    {
        let current_path = std::env::var("PATH").ok();
        let fallbacks = existing_fallback_dirs();
        if let Some(path) = merge_paths(current_path.as_deref(), None, &fallbacks) {
            return Cow::Owned(vec![("PATH".to_owned(), path)]);
        }
    }
    Cow::Borrowed(&[])
}

/// Returns the effective `PATH` seen by `shell` children and `diagnostics`.
pub fn effective_path() -> Option<OsString> {
    let env = base_env();
    if let Some((_, path)) = env.iter().find(|(k, _)| k == "PATH") {
        return Some(OsString::from(path));
    }
    std::env::var_os("PATH")
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|meta| meta.is_file() && (meta.permissions().mode() & 0o111 != 0))
        .unwrap_or(false)
}

#[cfg(unix)]
fn resolve_shell() -> Option<PathBuf> {
    if let Ok(shell) = std::env::var("SHELL") {
        let candidate = PathBuf::from(shell.trim());
        if !candidate.as_os_str().is_empty() && is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    let defaults: &[&str] = if cfg!(target_os = "macos") {
        &["/bin/zsh", "/bin/bash", "/bin/sh"]
    } else {
        &["/bin/bash", "/bin/sh"]
    };
    defaults
        .iter()
        .map(PathBuf::from)
        .find(|path| is_executable_file(path))
}

#[cfg(unix)]
fn probe_modes(shell: &Path) -> &'static [&'static [&'static str]] {
    let name = shell
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("");
    match name {
        // Many macOS and Linux users place Homebrew (`brew shellenv`), nvm,
        // pnpm, or conda inside ~/.zshrc or ~/.bashrc, which are only read by
        // interactive shells. Try login+interactive first, then fall back to a
        // plain login shell if interactive startup fails or times out.
        "zsh" | "bash" | "fish" => &[&["-l", "-i", "-c"], &["-l", "-c"]],
        _ => &[&["-l", "-c"]],
    }
}

#[cfg(unix)]
async fn probe_login_shell() -> Option<Vec<(String, String)>> {
    let shell = resolve_shell()?;
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let start = format!("__EXE_ENV_START_{nonce}__");
    let end = format!("__EXE_ENV_END_{nonce}__");
    let script = format!("printf '%s' '{start}'; env -0; printf '%s' '{end}'");

    for flags in probe_modes(&shell) {
        let mut cmd = Command::new(&shell);
        cmd.args(*flags).arg(&script);
        let (_tx, mut cancel) = watch::channel(false);
        match crate::process::output(cmd, PROBE_TIMEOUT, &mut cancel).await {
            Ok(out) => {
                if let Some(vars) = parse_probed_env(&out.stdout, &start, &end) {
                    return Some(vars);
                }
                debug!(
                    shell = %shell.display(),
                    flags = ?flags,
                    status = ?out.status.code(),
                    "shell environment probe did not produce marker output; trying fallback"
                );
            }
            Err(error) => {
                debug!(
                    shell = %shell.display(),
                    flags = ?flags,
                    %error,
                    "shell environment probe failed; trying fallback"
                );
            }
        }
    }
    None
}

#[cfg(unix)]
fn existing_fallback_dirs() -> Vec<PathBuf> {
    let mut candidates = vec![
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/opt/homebrew/sbin"),
        PathBuf::from("/usr/local/bin"),
        PathBuf::from("/usr/local/sbin"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        candidates.push(home.join(".local/bin"));
        candidates.push(home.join(".cargo/bin"));
    }
    candidates.into_iter().filter(|dir| dir.is_dir()).collect()
}

/// Extracts NUL-delimited `KEY=VALUE` entries bounded by `start` and `end`
/// markers, ignoring any banner or rc output printed before/after the markers.
pub(crate) fn parse_probed_env(
    stdout: &[u8],
    start: &str,
    end: &str,
) -> Option<Vec<(String, String)>> {
    let start_bytes = start.as_bytes();
    let end_bytes = end.as_bytes();
    let start_pos = stdout
        .windows(start_bytes.len())
        .position(|window| window == start_bytes)?;
    let body_start = start_pos + start_bytes.len();
    let rest = &stdout[body_start..];
    let end_rel = rest
        .windows(end_bytes.len())
        .position(|window| window == end_bytes)?;
    let body = &rest[..end_rel];

    let mut vars = Vec::new();
    for entry in body.split(|byte| *byte == 0) {
        if entry.is_empty() {
            continue;
        }
        let Some(eq) = entry.iter().position(|byte| *byte == b'=') else {
            continue;
        };
        let Ok(key) = std::str::from_utf8(&entry[..eq]) else {
            continue;
        };
        let Ok(value) = std::str::from_utf8(&entry[eq + 1..]) else {
            continue;
        };
        if key.is_empty() || key.contains('=') || key.contains('\0') || value.contains('\0') {
            continue;
        }
        vars.push((key.to_owned(), value.to_owned()));
    }
    if vars.is_empty() {
        None
    } else {
        Some(vars)
    }
}

fn is_system_default_dir(path: &Path) -> bool {
    path.to_str()
        .is_some_and(|text| SYSTEM_DEFAULT_DIRS.contains(&text))
}

fn should_skip_var(key: &str) -> bool {
    key.is_empty() || SKIPPED_VARS.contains(&key)
}

/// Merges `PATH` directories in precedence order without duplicates:
/// 1. Any explicit non-system prefix entries already in `current_path`
///    (preserving custom `PATH=/custom:... exe run` overrides and tests).
/// 2. All entries from `probed_path` (the user's login shell PATH).
/// 3. Existing fallback directories (Homebrew, `~/.local/bin`, `~/.cargo/bin`).
/// 4. Remaining entries from `current_path` (including system defaults).
pub(crate) fn merge_paths(
    current_path: Option<&str>,
    probed_path: Option<&str>,
    fallback_dirs: &[PathBuf],
) -> Option<String> {
    let current_entries: Vec<PathBuf> = current_path
        .map(std::env::split_paths)
        .into_iter()
        .flatten()
        .filter(|path| !path.as_os_str().is_empty())
        .collect();
    let probed_entries: Vec<PathBuf> = probed_path
        .map(std::env::split_paths)
        .into_iter()
        .flatten()
        .filter(|path| !path.as_os_str().is_empty())
        .collect();

    let mut ordered: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut push = |dir: PathBuf| {
        if !dir.as_os_str().is_empty() && seen.insert(dir.clone()) {
            ordered.push(dir);
        }
    };

    for dir in current_entries
        .iter()
        .take_while(|dir| !is_system_default_dir(dir))
    {
        push(dir.clone());
    }
    for dir in probed_entries {
        push(dir);
    }
    for dir in fallback_dirs {
        push(dir.clone());
    }
    for dir in current_entries {
        push(dir);
    }

    if ordered.is_empty() {
        return None;
    }
    std::env::join_paths(&ordered)
        .ok()
        .and_then(|joined| joined.into_string().ok())
}

/// Builds the environment overlay from the current process environment, the
/// probed login shell environment, and existing fallback bin directories.
///
/// - `PATH` is merged and deduplicated via [`merge_paths`].
/// - Other variables from `probed` are imported only when absent from `current`
///   and not in [`SKIPPED_VARS`], so supervisor/caller settings always win.
pub(crate) fn merge_env(
    current: &[(String, String)],
    probed: &[(String, String)],
    fallback_dirs: &[PathBuf],
) -> Vec<(String, String)> {
    let current_map: HashMap<&str, &str> = current
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let probed_path = probed
        .iter()
        .rev()
        .find(|(k, _)| k == "PATH")
        .map(|(_, v)| v.as_str());

    let mut overlay = Vec::new();
    if let Some(path) = merge_paths(current_map.get("PATH").copied(), probed_path, fallback_dirs) {
        overlay.push(("PATH".to_owned(), path));
    }

    let mut seen_keys: HashSet<&str> = HashSet::new();
    for (key, value) in probed {
        if should_skip_var(key) || current_map.contains_key(key.as_str()) {
            continue;
        }
        if seen_keys.insert(key.as_str()) {
            overlay.push((key.clone(), value.clone()));
        }
    }
    overlay
}

#[cfg(test)]
mod tests {
    use super::*;

    fn join(parts: &[&str]) -> String {
        std::env::join_paths(parts).unwrap().into_string().unwrap()
    }

    #[test]
    fn parse_probed_env_ignores_rc_banners_and_handles_multiline_values() {
        let mut raw = Vec::new();
        raw.extend_from_slice(b"Welcome to zsh!\nSome rc noise\n");
        raw.extend_from_slice(b"__START__");
        raw.extend_from_slice(b"PATH=/opt/homebrew/bin:/usr/bin\0");
        raw.extend_from_slice(b"LANG=en_US.UTF-8\0");
        raw.extend_from_slice(b"MULTI=line1\nline2=stillval\0");
        raw.extend_from_slice(b"EMPTY=\0");
        raw.extend_from_slice(b"__END__");
        raw.extend_from_slice(b"goodbye\n");

        let parsed = parse_probed_env(&raw, "__START__", "__END__").unwrap();
        assert_eq!(
            parsed,
            vec![
                ("PATH".into(), "/opt/homebrew/bin:/usr/bin".into()),
                ("LANG".into(), "en_US.UTF-8".into()),
                ("MULTI".into(), "line1\nline2=stillval".into()),
                ("EMPTY".into(), "".into()),
            ]
        );
    }

    #[test]
    fn parse_probed_env_returns_none_without_markers() {
        assert!(parse_probed_env(b"PATH=/usr/bin\0", "__START__", "__END__").is_none());
        assert!(parse_probed_env(b"__START____END__", "__START__", "__END__").is_none());
    }

    #[test]
    fn merge_paths_puts_probed_homebrew_before_launchd_system_path() {
        let current = join(&["/usr/bin", "/bin", "/usr/sbin", "/sbin"]);
        let probed = join(&[
            "/Users/cz/.local/bin",
            "/opt/homebrew/bin",
            "/usr/local/bin",
            "/usr/bin",
            "/bin",
        ]);
        let fallbacks = vec![
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/opt/homebrew/sbin"),
            PathBuf::from("/Users/cz/.cargo/bin"),
        ];

        let merged = merge_paths(Some(&current), Some(&probed), &fallbacks).unwrap();
        let dirs: Vec<String> = std::env::split_paths(&merged)
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            dirs,
            vec![
                "/Users/cz/.local/bin",
                "/opt/homebrew/bin",
                "/usr/local/bin",
                "/usr/bin",
                "/bin",
                "/opt/homebrew/sbin",
                "/Users/cz/.cargo/bin",
                "/usr/sbin",
                "/sbin",
            ]
        );
    }

    #[test]
    fn merge_paths_puts_fallbacks_before_system_path_when_probe_fails() {
        let current = join(&["/usr/bin", "/bin", "/usr/sbin", "/sbin"]);
        let fallbacks = vec![
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/Users/cz/.local/bin"),
        ];

        let merged = merge_paths(Some(&current), None, &fallbacks).unwrap();
        let dirs: Vec<String> = std::env::split_paths(&merged)
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            dirs,
            vec![
                "/opt/homebrew/bin",
                "/Users/cz/.local/bin",
                "/usr/bin",
                "/bin",
                "/usr/sbin",
                "/sbin",
            ]
        );
    }

    #[test]
    fn merge_paths_preserves_explicit_custom_prefix_and_handles_systemd_default() {
        let custom = join(&["/tmp/mock-bin", "/usr/bin", "/bin"]);
        let probed = join(&["/opt/homebrew/bin", "/usr/bin", "/bin"]);
        let merged = merge_paths(Some(&custom), Some(&probed), &[]).unwrap();
        let dirs: Vec<String> = std::env::split_paths(&merged)
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        assert_eq!(dirs[0], "/tmp/mock-bin");
        assert_eq!(dirs[1], "/opt/homebrew/bin");

        // Linux systemd --user default starts with /usr/local/sbin:/usr/local/bin.
        let systemd = join(&["/usr/local/sbin", "/usr/local/bin", "/usr/sbin", "/usr/bin"]);
        let linux_probed = join(&[
            "/home/debian/.local/bin",
            "/home/debian/.cargo/bin",
            "/usr/local/bin",
            "/usr/bin",
        ]);
        let merged = merge_paths(Some(&systemd), Some(&linux_probed), &[]).unwrap();
        let dirs: Vec<String> = std::env::split_paths(&merged)
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        assert_eq!(dirs[0], "/home/debian/.local/bin");
        assert_eq!(dirs[1], "/home/debian/.cargo/bin");
    }

    #[test]
    fn merge_env_imports_missing_baseline_vars_without_clobbering_or_leaking_transient() {
        let current = vec![
            ("PATH".into(), join(&["/usr/bin", "/bin"])),
            ("HOME".into(), "/Users/cz".into()),
            ("RUST_LOG".into(), "debug".into()),
        ];
        let probed = vec![
            (
                "PATH".into(),
                join(&["/opt/homebrew/bin", "/usr/bin", "/bin"]),
            ),
            ("HOME".into(), "/different/home".into()),
            ("LANG".into(), "en_US.UTF-8".into()),
            ("HOMEBREW_PREFIX".into(), "/opt/homebrew".into()),
            ("NVM_DIR".into(), "/Users/cz/.nvm".into()),
            ("SHLVL".into(), "2".into()),
            ("PWD".into(), "/Users/cz".into()),
            ("PS1".into(), "%~ %# ".into()),
            ("RUST_LOG".into(), "warn".into()),
            ("EXE_CONFIG_DIR".into(), "/tmp/bad".into()),
        ];

        let overlay: HashMap<String, String> =
            merge_env(&current, &probed, &[]).into_iter().collect();
        assert!(overlay["PATH"].starts_with("/opt/homebrew/bin"));
        assert_eq!(overlay.get("LANG").map(String::as_str), Some("en_US.UTF-8"));
        assert_eq!(
            overlay.get("HOMEBREW_PREFIX").map(String::as_str),
            Some("/opt/homebrew")
        );
        assert_eq!(
            overlay.get("NVM_DIR").map(String::as_str),
            Some("/Users/cz/.nvm")
        );
        // Existing process vars and skipped transient/control vars are never overwritten.
        assert!(!overlay.contains_key("HOME"));
        assert!(!overlay.contains_key("RUST_LOG"));
        assert!(!overlay.contains_key("SHLVL"));
        assert!(!overlay.contains_key("PWD"));
        assert!(!overlay.contains_key("PS1"));
        assert!(!overlay.contains_key("EXE_CONFIG_DIR"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn live_probe_finds_path_on_unix() {
        let vars = probe_login_shell()
            .await
            .expect("login shell probe should succeed on Unix");
        assert!(
            vars.iter().any(|(k, v)| k == "PATH" && !v.is_empty()),
            "probed env should include non-empty PATH"
        );
    }
}
