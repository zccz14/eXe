//! Serializable runtime state snapshots polled by the Android and iOS UIs.
use std::sync::{Arc, Mutex};

use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "name", rename_all = "snake_case")]
pub enum Phase {
    Stopped,
    Starting,
    Connecting {
        endpoint: String,
    },
    Online {
        endpoint: String,
        run_id: String,
        since: u64,
    },
    Reconnecting {
        attempt: u32,
        endpoint: String,
        last_error: String,
    },
    Failed {
        message: String,
    },
}

#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    pub running: bool,
    pub phase: Phase,
    pub version: String,
    pub hostname: String,
    pub platform: String,
    pub address: String,
    pub endpoints: Vec<String>,
    pub trust: Vec<String>,
    pub active_endpoint: Option<String>,
    pub connected_at: Option<u64>,
    pub run_id: Option<String>,
    pub last_error: Option<String>,
}

pub type SharedState = Arc<Mutex<Snapshot>>;

impl Snapshot {
    pub fn stopped(
        version: String,
        hostname: String,
        platform: String,
        address: String,
        endpoints: Vec<String>,
        trust: Vec<String>,
    ) -> Self {
        Self {
            running: false,
            phase: Phase::Stopped,
            version,
            hostname,
            platform,
            address,
            endpoints,
            trust,
            active_endpoint: None,
            connected_at: None,
            run_id: None,
            last_error: None,
        }
    }

    pub fn starting(
        version: String,
        hostname: String,
        platform: String,
        address: String,
        endpoints: Vec<String>,
        trust: Vec<String>,
    ) -> Self {
        Self {
            running: true,
            phase: Phase::Starting,
            ..Self::stopped(version, hostname, platform, address, endpoints, trust)
        }
    }
}

pub fn update(state: &SharedState, change: impl FnOnce(&mut Snapshot)) {
    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
    change(&mut guard);
}

pub fn set_phase(state: &SharedState, phase: Phase) {
    update(state, |snapshot| {
        match &phase {
            Phase::Connecting { endpoint } => {
                snapshot.active_endpoint = Some(endpoint.clone());
            }
            Phase::Online {
                endpoint,
                run_id,
                since,
            } => {
                snapshot.active_endpoint = Some(endpoint.clone());
                snapshot.run_id = Some(run_id.clone());
                snapshot.connected_at = Some(*since);
                snapshot.last_error = None;
            }
            Phase::Reconnecting {
                endpoint,
                last_error,
                ..
            } => {
                snapshot.active_endpoint = Some(endpoint.clone());
                snapshot.last_error = Some(last_error.clone());
            }
            Phase::Failed { message } => {
                snapshot.last_error = Some(message.clone());
            }
            Phase::Stopped | Phase::Starting => {}
        }
        snapshot.phase = phase;
    });
}

pub fn fail(state: &SharedState, message: String) {
    set_phase(state, Phase::Failed { message });
}
