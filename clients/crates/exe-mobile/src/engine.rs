//! Single-instance mobile runtime supervising `exe::run::run_with_options`,
//! trust management, local stats, and identity lifecycle.
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use exe::audit::{self, AuthAction, StatsReport};
use exe::config;
use exe::run::{RunOptions, RunPhase};
use exe_core::parse_address;
use serde::Deserialize;
use tokio::sync::{watch, Notify};

use crate::mobile_exec::execute_mobile;
use crate::state::{self, Phase, SharedState, Snapshot};

#[derive(Clone, Debug, Deserialize)]
pub struct DeviceInfo {
    #[serde(default)]
    pub hostname: String,
    #[serde(default)]
    pub platform: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub cloud: Option<String>,
}

impl DeviceInfo {
    fn normalized(mut self) -> Self {
        if self.version.trim().is_empty() {
            self.version = env!("CARGO_PKG_VERSION").to_owned();
        }
        if self.platform.trim().is_empty() {
            self.platform = config::platform();
        }
        if self.hostname.trim().is_empty() {
            self.hostname = "mobile".to_owned();
        }
        self
    }
}

struct Engine {
    config_dir: PathBuf,
    shutdown: watch::Sender<bool>,
    reload: Arc<Notify>,
    handle: Option<thread::JoinHandle<()>>,
    state: SharedState,
}

static ENGINE: Mutex<Option<Engine>> = Mutex::new(None);
static CONFIG_LOCK: Mutex<()> = Mutex::new(());

fn with_config_dir<T>(config_dir: &Path, action: impl FnOnce() -> T) -> T {
    let _guard = CONFIG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var("EXE_CONFIG_DIR", config_dir);
    action()
}

pub fn ensure_config(config_dir: &Path) -> Result<(config::Config, String)> {
    with_config_dir(config_dir, || {
        std::fs::create_dir_all(config_dir)?;
        let (cfg, _) = config::load_or_create()?;
        let address = cfg.address()?;
        let _ = std::fs::write(config_dir.join("address.txt"), format!("{address}\n"));
        Ok((cfg, address))
    })
}

pub fn address(config_dir: &Path) -> Result<String> {
    let (_, addr) = ensure_config(config_dir)?;
    Ok(addr)
}

pub fn start(config_dir: PathBuf, work_dir: PathBuf, device: DeviceInfo) -> Result<()> {
    let device = device.normalized();
    let mut engine_slot = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = engine_slot.as_ref() {
        if existing
            .handle
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
        {
            return Ok(());
        }
    }

    std::fs::create_dir_all(&config_dir)?;
    std::fs::create_dir_all(&work_dir)?;

    let (cfg, address) = with_config_dir(&config_dir, || -> Result<(config::Config, String)> {
        let (mut cfg, _) = config::load_or_create()?;
        if let Some(cloud) = device.cloud.as_deref() {
            if !cloud.trim().is_empty() {
                cfg.endpoints = config::split_endpoints(cloud);
                cfg.cloud = None;
                config::save(&cfg)?;
            }
        }
        let address = cfg.address()?;
        let _ = std::fs::write(config_dir.join("address.txt"), format!("{address}\n"));
        Ok((cfg, address))
    })?;

    let state: SharedState = Arc::new(Mutex::new(Snapshot::starting(
        device.version.clone(),
        device.hostname.clone(),
        device.platform.clone(),
        address,
        cfg.endpoints(),
        cfg.trust.clone(),
    )));

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let reload = Arc::new(Notify::new());
    let thread_state = state.clone();
    let thread_reload = reload.clone();
    let thread_config_dir = config_dir.clone();
    let thread_work_dir = work_dir.clone();
    let thread_device = device.clone();

    let handle = thread::Builder::new()
        .name("exe-mobile".to_owned())
        .spawn(move || {
            let shutdown_probe = shutdown_rx.clone();
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build();
            match runtime {
                Ok(runtime) => {
                    let phase_state = thread_state.clone();
                    let on_phase = Arc::new(move |phase: RunPhase| {
                        let mapped = match phase {
                            RunPhase::Starting => Phase::Starting,
                            RunPhase::Connecting { endpoint } => Phase::Connecting { endpoint },
                            RunPhase::Online {
                                endpoint,
                                run_id,
                                since,
                            } => Phase::Online {
                                endpoint,
                                run_id,
                                since,
                            },
                            RunPhase::Reconnecting {
                                attempt,
                                endpoint,
                                last_error,
                            } => Phase::Reconnecting {
                                attempt,
                                endpoint,
                                last_error,
                            },
                        };
                        state::set_phase(&phase_state, mapped);
                    });

                    let exec_work_dir = thread_work_dir.clone();
                    let exec_hostname = thread_device.hostname.clone();
                    let exec_platform = thread_device.platform.clone();
                    let exec_version = thread_device.version.clone();
                    let tool_executor = Arc::new(
                        move |name: String,
                              args: String,
                              expires_at: u64,
                              cancel: watch::Receiver<bool>| {
                            let work_dir = exec_work_dir.clone();
                            let hostname = exec_hostname.clone();
                            let platform = exec_platform.clone();
                            let version = exec_version.clone();
                            Box::pin(async move {
                                execute_mobile(
                                    &name, &args, expires_at, cancel, &work_dir, &hostname,
                                    &platform, &version,
                                )
                                .await
                            })
                                as std::pin::Pin<
                                    Box<dyn std::future::Future<Output = String> + Send>,
                                >
                        },
                    );

                    std::env::set_var("EXE_CONFIG_DIR", &thread_config_dir);
                    let options = RunOptions {
                        platform: Some(thread_device.platform.clone()),
                        version: Some(thread_device.version.clone()),
                        enable_auto_update: false,
                        enable_shell_env_probe: false,
                        enable_lock: false,
                        shutdown: Some(shutdown_rx),
                        reload: Some(thread_reload),
                        on_phase: Some(on_phase),
                        tool_executor: Some(tool_executor),
                    };
                    if let Err(error) = runtime.block_on(exe::run::run_with_options(cfg, options)) {
                        if !*shutdown_probe.borrow() {
                            state::fail(&thread_state, format!("{error:#}"));
                        }
                    }
                }
                Err(error) => {
                    state::fail(
                        &thread_state,
                        format!("could not start the async runtime: {error}"),
                    );
                }
            }
            state::update(&thread_state, |snapshot| {
                snapshot.running = false;
                if !matches!(snapshot.phase, Phase::Failed { .. }) {
                    snapshot.phase = Phase::Stopped;
                }
            });
        })
        .context("could not spawn exe-mobile thread")?;

    *engine_slot = Some(Engine {
        config_dir,
        shutdown: shutdown_tx,
        reload,
        handle: Some(handle),
        state,
    });
    Ok(())
}

pub fn stop() {
    let Some(mut engine) = ENGINE.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return;
    };
    let _ = engine.shutdown.send(true);
    if let Some(handle) = engine.handle.take() {
        let (done_tx, done_rx) = mpsc::channel();
        thread::spawn(move || {
            let _ = handle.join();
            let _ = done_tx.send(());
        });
        let _ = done_rx.recv_timeout(Duration::from_secs(5));
    }
    state::update(&engine.state, |snapshot| {
        snapshot.running = false;
        if !matches!(snapshot.phase, Phase::Failed { .. }) {
            snapshot.phase = Phase::Stopped;
        }
    });
}

pub fn is_running() -> bool {
    let guard = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
    guard.as_ref().is_some_and(|engine| {
        engine
            .handle
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
    })
}

pub fn snapshot(config_dir: Option<&Path>) -> Snapshot {
    let live = {
        let guard = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().map(|engine| {
            let snap = engine
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            (snap, engine.config_dir.clone())
        })
    };

    if let Some((mut snap, engine_dir)) = live {
        let dir = config_dir.unwrap_or(&engine_dir);
        if let Ok((cfg, address)) = ensure_config(dir) {
            snap.address = address;
            snap.endpoints = cfg.endpoints();
            snap.trust = cfg.trust;
        }
        return snap;
    }

    if let Some(dir) = config_dir {
        if let Ok((cfg, address)) = ensure_config(dir) {
            return Snapshot::stopped(
                env!("CARGO_PKG_VERSION").to_owned(),
                String::new(),
                config::platform(),
                address,
                cfg.endpoints(),
                cfg.trust,
            );
        }
    }

    Snapshot::stopped(
        env!("CARGO_PKG_VERSION").to_owned(),
        String::new(),
        config::platform(),
        String::new(),
        config::DEFAULT_ENDPOINTS
            .iter()
            .map(|entry| (*entry).to_owned())
            .collect(),
        Vec::new(),
    )
}

fn notify_running_reload() {
    let guard = ENGINE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(engine) = guard.as_ref() {
        engine.reload.notify_one();
    }
}

pub fn trust_add(config_dir: &Path, raw_address: &str) -> Result<Vec<String>> {
    let address = raw_address.trim();
    if address.is_empty() {
        bail!("caller address is required");
    }
    parse_address(address)
        .map_err(|_| anyhow::anyhow!("`{address}` is not a valid eXe address"))?;
    let trust = with_config_dir(config_dir, || -> Result<Vec<String>> {
        std::fs::create_dir_all(config_dir)?;
        let (mut cfg, _) = config::load_or_create()?;
        if !cfg.trust.iter().any(|entry| entry == address) {
            cfg.trust.push(address.to_owned());
            config::save(&cfg)?;
            audit::record_auth(AuthAction::Grant, address, "app");
        }
        Ok(cfg.trust)
    })?;
    notify_running_reload();
    Ok(trust)
}

pub fn trust_remove(config_dir: &Path, raw_address: &str) -> Result<Vec<String>> {
    let address = raw_address.trim();
    let trust = with_config_dir(config_dir, || -> Result<Vec<String>> {
        std::fs::create_dir_all(config_dir)?;
        let (mut cfg, _) = config::load_or_create()?;
        let before = cfg.trust.len();
        cfg.trust.retain(|entry| entry != address);
        if cfg.trust.len() != before {
            config::save(&cfg)?;
            audit::record_auth(AuthAction::Revoke, address, "app");
        }
        Ok(cfg.trust)
    })?;
    notify_running_reload();
    Ok(trust)
}

pub fn stats(config_dir: &Path, recent_limit: usize) -> StatsReport {
    with_config_dir(config_dir, || {
        audit::load_stats(exe_core::unix_now(), recent_limit.clamp(1, 200))
    })
}

pub fn reset_identity(config_dir: &Path) -> Result<String> {
    if is_running() {
        bail!("stop the device before resetting its identity");
    }
    with_config_dir(config_dir, || -> Result<String> {
        for name in ["config.toml", "address.txt", "run.lock"] {
            let path = config_dir.join(name);
            if path.exists() {
                std::fs::remove_file(&path)?;
            }
        }
        std::fs::create_dir_all(config_dir)?;
        let (cfg, _) = config::load_or_create()?;
        let address = cfg.address()?;
        let _ = std::fs::write(config_dir.join("address.txt"), format!("{address}\n"));
        Ok(address)
    })
}
