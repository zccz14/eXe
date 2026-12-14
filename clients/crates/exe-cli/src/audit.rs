//! Local-only authorization history and call statistics.
//!
//! The relay never archives calls (`docs/SOUL.md` #11). Anything a person wants
//! to inspect on this device — who was trusted or revoked, how many calls ran,
//! which ones failed or were rejected — is appended locally under `config_dir`
//! as bounded JSONL and aggregated on demand by `exe stats [--json]`.
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::config;

const AUTH_MAX_BYTES: u64 = 2 * 1024 * 1024;
const AUTH_KEEP_LINES: usize = 1000;
const CALL_MAX_BYTES: u64 = 4 * 1024 * 1024;
const CALL_KEEP_LINES: usize = 2000;
const SECONDS_24H: u64 = 24 * 60 * 60;
const SECONDS_7D: u64 = 7 * SECONDS_24H;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthAction {
    Grant,
    Revoke,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthEvent {
    pub ts: u64,
    pub action: AuthAction,
    pub address: String,
    pub source: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallOutcome {
    Ok,
    Failed,
    Cancelled,
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallEvent {
    pub ts: u64,
    pub call_id: String,
    pub caller: String,
    pub tool: String,
    pub outcome: CallOutcome,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Totals {
    pub all: u64,
    pub ok: u64,
    pub failed: u64,
    pub cancelled: u64,
    pub rejected: u64,
    pub last_24h: u64,
    pub last_7d: u64,
    pub avg_duration_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolStats {
    pub tool: String,
    pub total: u64,
    pub ok: u64,
    pub failed: u64,
    pub cancelled: u64,
    pub avg_duration_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallerStats {
    pub caller: String,
    pub total: u64,
    pub ok: u64,
    pub failed: u64,
    pub cancelled: u64,
    pub rejected: u64,
    pub last_seen: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatsReport {
    pub generated_at: u64,
    pub totals: Totals,
    pub by_tool: Vec<ToolStats>,
    pub by_caller: Vec<CallerStats>,
    pub recent_calls: Vec<CallEvent>,
    pub auth_events: Vec<AuthEvent>,
}

pub fn auth_events_path() -> PathBuf {
    config::config_dir().join("auth-events.jsonl")
}

pub fn call_events_path() -> PathBuf {
    config::config_dir().join("call-events.jsonl")
}

pub fn record_auth(action: AuthAction, address: &str, source: &str) {
    let event = AuthEvent {
        ts: exe_core::unix_now(),
        action,
        address: address.to_owned(),
        source: source.to_owned(),
    };
    append_jsonl(&auth_events_path(), &event, AUTH_MAX_BYTES, AUTH_KEEP_LINES);
}

pub fn record_call(event: &CallEvent) {
    append_jsonl(&call_events_path(), event, CALL_MAX_BYTES, CALL_KEEP_LINES);
}

pub fn load_stats(now: u64, recent_limit: usize) -> StatsReport {
    let calls: Vec<CallEvent> = read_jsonl(&call_events_path());
    let auths: Vec<AuthEvent> = read_jsonl(&auth_events_path());
    build_report(now, recent_limit, calls, auths)
}

pub fn build_report(
    now: u64,
    recent_limit: usize,
    calls: Vec<CallEvent>,
    auths: Vec<AuthEvent>,
) -> StatsReport {
    let mut totals = Totals::default();
    let mut duration_sum = 0u64;
    let mut duration_count = 0u64;
    let mut tools: HashMap<String, (u64, u64, u64, u64, u64)> = HashMap::new();
    let mut callers: HashMap<String, CallerStats> = HashMap::new();

    for call in &calls {
        totals.all += 1;
        if now.saturating_sub(call.ts) <= SECONDS_24H {
            totals.last_24h += 1;
        }
        if now.saturating_sub(call.ts) <= SECONDS_7D {
            totals.last_7d += 1;
        }
        match call.outcome {
            CallOutcome::Ok => totals.ok += 1,
            CallOutcome::Failed => totals.failed += 1,
            CallOutcome::Cancelled => totals.cancelled += 1,
            CallOutcome::Rejected => totals.rejected += 1,
        }
        if call.outcome != CallOutcome::Rejected {
            duration_sum = duration_sum.saturating_add(call.duration_ms);
            duration_count += 1;
        }
        if !call.tool.is_empty() {
            let entry = tools.entry(call.tool.clone()).or_default();
            entry.0 += 1;
            match call.outcome {
                CallOutcome::Ok => entry.1 += 1,
                CallOutcome::Failed => entry.2 += 1,
                CallOutcome::Cancelled => entry.3 += 1,
                CallOutcome::Rejected => {}
            }
            entry.4 = entry.4.saturating_add(call.duration_ms);
        }
        if !call.caller.is_empty() {
            let entry = callers
                .entry(call.caller.clone())
                .or_insert_with(|| CallerStats {
                    caller: call.caller.clone(),
                    total: 0,
                    ok: 0,
                    failed: 0,
                    cancelled: 0,
                    rejected: 0,
                    last_seen: 0,
                });
            entry.total += 1;
            match call.outcome {
                CallOutcome::Ok => entry.ok += 1,
                CallOutcome::Failed => entry.failed += 1,
                CallOutcome::Cancelled => entry.cancelled += 1,
                CallOutcome::Rejected => entry.rejected += 1,
            }
            entry.last_seen = entry.last_seen.max(call.ts);
        }
    }
    if duration_count > 0 {
        totals.avg_duration_ms = duration_sum / duration_count;
    }

    let mut by_tool: Vec<ToolStats> = tools
        .into_iter()
        .map(
            |(tool, (total, ok, failed, cancelled, dur_sum))| ToolStats {
                tool,
                total,
                ok,
                failed,
                cancelled,
                avg_duration_ms: if total > 0 { dur_sum / total } else { 0 },
            },
        )
        .collect();
    by_tool.sort_by(|a, b| b.total.cmp(&a.total).then_with(|| a.tool.cmp(&b.tool)));

    let mut by_caller: Vec<CallerStats> = callers.into_values().collect();
    by_caller.sort_by(|a, b| {
        b.total
            .cmp(&a.total)
            .then_with(|| b.last_seen.cmp(&a.last_seen))
            .then_with(|| a.caller.cmp(&b.caller))
    });

    let recent_calls: Vec<CallEvent> = calls.into_iter().rev().take(recent_limit).collect();
    let auth_events: Vec<AuthEvent> = auths.into_iter().rev().take(recent_limit).collect();

    StatsReport {
        generated_at: now,
        totals,
        by_tool,
        by_caller,
        recent_calls,
        auth_events,
    }
}

fn append_jsonl<T: Serialize>(path: &Path, entry: &T, max_bytes: u64, keep_lines: usize) {
    // RECOVERY: local audit recording is observational; an I/O error here must
    // never block returning a signed call result or updating trust.
    if let Some(parent) = path.parent() {
        if let Err(error) = std::fs::create_dir_all(parent) {
            warn!(path = %path.display(), %error, "could not create audit directory");
            return;
        }
    }
    let Ok(line) = serde_json::to_string(entry) else {
        return;
    };
    let created = !path.exists();
    match OpenOptions::new().create(true).append(true).open(path) {
        Ok(mut file) => {
            if let Err(error) = writeln!(file, "{line}") {
                warn!(path = %path.display(), %error, "could not write audit record");
                return;
            }
        }
        Err(error) => {
            warn!(path = %path.display(), %error, "could not open audit file");
            return;
        }
    }
    if created {
        restrict_permissions(path);
    }
    trim_if_oversized(path, max_bytes, keep_lines);
}

fn trim_if_oversized(path: &Path, max_bytes: u64, keep_lines: usize) {
    let Ok(meta) = std::fs::metadata(path) else {
        return;
    };
    if meta.len() <= max_bytes {
        return;
    }
    let Ok(text) = std::fs::read_to_string(path) else {
        return;
    };
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(keep_lines);
    let mut trimmed = lines[start..].join("\n");
    if !trimmed.is_empty() {
        trimmed.push('\n');
    }
    let tmp = path.with_extension(format!("jsonl.tmp.{}", std::process::id()));
    if std::fs::write(&tmp, trimmed).is_ok() {
        restrict_permissions(&tmp);
        if std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

#[cfg(unix)]
fn restrict_permissions(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn restrict_permissions(_path: &Path) {}

fn read_jsonl<T: DeserializeOwned>(path: &Path) -> Vec<T> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .filter_map(|line| serde_json::from_str::<T>(line).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_aggregates_totals_tools_callers_and_recent_order() {
        let now = 1_765_700_000u64;
        let calls = vec![
            CallEvent {
                ts: now - 10 * SECONDS_24H,
                call_id: "c1".into(),
                caller: "callerA".into(),
                tool: "shell".into(),
                outcome: CallOutcome::Ok,
                duration_ms: 100,
                code: None,
                detail: None,
            },
            CallEvent {
                ts: now - 3600,
                call_id: "c2".into(),
                caller: "callerA".into(),
                tool: "shell".into(),
                outcome: CallOutcome::Failed,
                duration_ms: 300,
                code: Some("exit_1".into()),
                detail: None,
            },
            CallEvent {
                ts: now - 1200,
                call_id: "c3".into(),
                caller: "callerB".into(),
                tool: "view_image".into(),
                outcome: CallOutcome::Ok,
                duration_ms: 50,
                code: None,
                detail: None,
            },
            CallEvent {
                ts: now - 60,
                call_id: "c4".into(),
                caller: "stranger".into(),
                tool: String::new(),
                outcome: CallOutcome::Rejected,
                duration_ms: 0,
                code: Some("untrusted".into()),
                detail: Some("caller is not in trust".into()),
            },
        ];
        let auths = vec![
            AuthEvent {
                ts: now - 5000,
                action: AuthAction::Grant,
                address: "callerA".into(),
                source: "cli".into(),
            },
            AuthEvent {
                ts: now - 100,
                action: AuthAction::Revoke,
                address: "callerB".into(),
                source: "app".into(),
            },
        ];

        let report = build_report(now, 2, calls, auths);
        assert_eq!(report.totals.all, 4);
        assert_eq!(report.totals.ok, 2);
        assert_eq!(report.totals.failed, 1);
        assert_eq!(report.totals.cancelled, 0);
        assert_eq!(report.totals.rejected, 1);
        assert_eq!(report.totals.last_24h, 3);
        assert_eq!(report.totals.last_7d, 3);
        assert_eq!(report.totals.avg_duration_ms, 150);

        assert_eq!(report.by_tool.len(), 2);
        assert_eq!(report.by_tool[0].tool, "shell");
        assert_eq!(report.by_tool[0].total, 2);
        assert_eq!(report.by_tool[0].avg_duration_ms, 200);
        assert_eq!(report.by_tool[1].tool, "view_image");

        assert_eq!(report.by_caller.len(), 3);
        assert_eq!(report.by_caller[0].caller, "callerA");
        assert_eq!(report.by_caller[0].total, 2);

        assert_eq!(report.recent_calls.len(), 2);
        assert_eq!(report.recent_calls[0].call_id, "c4");
        assert_eq!(report.recent_calls[1].call_id, "c3");

        assert_eq!(report.auth_events.len(), 2);
        assert_eq!(report.auth_events[0].action, AuthAction::Revoke);
        assert_eq!(report.auth_events[1].action, AuthAction::Grant);
    }

    #[test]
    fn jsonl_roundtrip_and_trim_keep_newest_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("events.jsonl");
        for i in 0..10u64 {
            append_jsonl(
                &path,
                &AuthEvent {
                    ts: 1000 + i,
                    action: AuthAction::Grant,
                    address: format!("addr-{i}"),
                    source: "test".into(),
                },
                120,
                3,
            );
        }
        let entries: Vec<AuthEvent> = read_jsonl(&path);
        assert!(entries.len() <= 4, "trimmed to bounded tail: {entries:?}");
        assert_eq!(entries.last().unwrap().address, "addr-9");
    }
}
