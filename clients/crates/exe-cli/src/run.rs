use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use anyhow::{bail, ensure, Context, Result};
use exe_core::protocol::{request_headers, seal_blob, Event, ResultEnvelope};
use exe_core::{unix_now, CallEnvelope, Identity};
use futures_util::StreamExt;
use tokio::sync::{watch, Mutex, Notify};
use tracing::{info, warn};

use crate::candidates::{self, Selector};
use crate::config::{self, Config};
use crate::update;

/// Delivery is at-least-once: a lost receipt makes the relay send the same
/// `call_id` again. The envelope is remembered before it is uploaded, so a
/// repeat is answered from memory instead of running the tool twice.
const REMEMBERED_RESULTS: usize = 256;

/// What travels back inline. This is a reader's budget, not a storage one: a
/// result is meant to land in a model's context, where a few tens of kilobytes
/// is already a lot to read. Anything past this is attached and stays one click
/// away, so the inline path never has to grow with the database.
const INLINE_RESULT_BYTES: usize = 64 * 1024;

/// A truncated shell answer still shows its head: most commands say what
/// matters in the first screen, and a pointer with no preview forces a round
/// trip to learn anything at all. stdout gets the room; stderr only needs to be
/// enough to see the error.
const PREVIEW_BYTES: usize = 32 * 1024;
const PREVIEW_STDERR_BYTES: usize = 8 * 1024;

/// Liveness bounds for the relay SSE stream; the body itself stays unbounded.
const STREAM_HEADERS_TIMEOUT: Duration = Duration::from_secs(60);
const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(45);
const STREAM_HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(60);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const BLOB_UPLOAD_TIMEOUT: Duration = Duration::from_secs(120);

/// Switch relay entries after this many consecutive failed reconnects, and
/// re-check which entry is fastest this often while the stream is healthy.
const FAILURES_BEFORE_SWITCH: u32 = 3;
const REPROBE_INTERVAL: Duration = Duration::from_secs(30 * 60);

/// The first `limit` bytes of a string, never splitting a character.
fn head(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// What the row says instead of the bytes when a result exceeds the inline
/// budget: the outcome, a compact preview, and the `blob` pointer (or upload
/// error). Preserves non-shell tools' metadata (`media_type`, `action`, `bytes`)
/// instead of pretending every large answer is a shell stream.
fn summarise(full: &str, ok: bool, note: serde_json::Value) -> String {
    let value: serde_json::Value = serde_json::from_str(full).unwrap_or(serde_json::Value::Null);
    let output = value.get("output");
    let tool = output
        .and_then(|value| value.get("tool"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("shell");
    let summary_output = match tool {
        "shell" => {
            let stream = |field: &str| -> &str {
                output
                    .and_then(|value| value.get(field))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
            };
            serde_json::json!({
                "tool": "shell",
                "exit_code": output.and_then(|value| value.get("exit_code")).cloned().unwrap_or(serde_json::Value::Null),
                "stdout": head(stream("stdout"), PREVIEW_BYTES),
                "stderr": head(stream("stderr"), PREVIEW_STDERR_BYTES),
                "truncated": true,
                "stdout_bytes": stream("stdout").len(),
                "stderr_bytes": stream("stderr").len(),
            })
        }
        other => {
            let mut map = serde_json::Map::new();
            map.insert("tool".into(), serde_json::json!(other));
            map.insert("truncated".into(), serde_json::json!(true));
            if let Some(action) = output.and_then(|value| value.get("action")).cloned() {
                map.insert("action".into(), action);
            }
            if let Some(media_type) = output.and_then(|value| value.get("media_type")).cloned() {
                map.insert("media_type".into(), media_type);
            }
            if let Some(bytes) = output.and_then(|value| value.get("bytes")).cloned() {
                map.insert("bytes".into(), bytes);
            }
            if let Some(data) = output
                .and_then(|value| value.get("data"))
                .and_then(serde_json::Value::as_str)
            {
                map.insert("data_bytes".into(), serde_json::json!(data.len()));
            }
            serde_json::Value::Object(map)
        }
    };
    serde_json::json!({
        "ok": ok,
        "output": summary_output,
        "blob": note,
    })
    .to_string()
}

#[derive(Default)]
struct ResultCache {
    order: VecDeque<String>,
    envelopes: HashMap<String, String>,
}

impl ResultCache {
    fn get(&self, call_id: &str) -> Option<String> {
        self.envelopes.get(call_id).cloned()
    }
    fn insert(&mut self, call_id: String, envelope: String) {
        if self.envelopes.insert(call_id.clone(), envelope).is_none() {
            self.order.push_back(call_id);
        }
        while self.order.len() > REMEMBERED_RESULTS {
            if let Some(oldest) = self.order.pop_front() {
                self.envelopes.remove(&oldest);
            }
        }
    }
}

/// Retryable HTTP / transport failures: connection resets, timeouts, 408, 429,
/// and 5xx. Permanent 4xx answers (e.g. 409 already settled, 403 rejected) stop
/// retrying immediately.
fn retryable_status(status: reqwest::StatusCode) -> bool {
    status.is_server_error() || status.as_u16() == 408 || status.as_u16() == 429
}

fn retry_delay(attempt: u32) -> Duration {
    let base = (1u64 << attempt.saturating_sub(1).min(5)).min(30) * 1000;
    let jitter = u64::from(uuid::Uuid::new_v4().as_bytes()[0]) * base / 1024;
    Duration::from_millis((base + jitter).min(30_000))
}

fn retry_after(response: &reqwest::Response) -> Option<Duration> {
    response
        .headers()
        .get("retry-after")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .map(Duration::from_secs)
}

/// Lifecycle phases reported by [`run_with_options`] for embedded hosts
/// (Android / iOS shells) that render live connection state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunPhase {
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
}

pub type StatusHook = Arc<dyn Fn(RunPhase) + Send + Sync>;
pub type ToolExecFn = Arc<
    dyn Fn(
            String,
            String,
            u64,
            watch::Receiver<bool>,
        ) -> Pin<Box<dyn Future<Output = String> + Send>>
        + Send
        + Sync,
>;

/// Runtime hooks so mobile shells reuse the exact desktop relay loop,
/// verification, idempotency, and attachment upload logic without forking it.
pub struct RunOptions {
    pub platform: Option<String>,
    pub version: Option<String>,
    pub enable_auto_update: bool,
    pub enable_shell_env_probe: bool,
    pub enable_lock: bool,
    pub shutdown: Option<watch::Receiver<bool>>,
    pub reload: Option<Arc<Notify>>,
    pub on_phase: Option<StatusHook>,
    pub tool_executor: Option<ToolExecFn>,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            platform: None,
            version: None,
            enable_auto_update: true,
            enable_shell_env_probe: true,
            enable_lock: true,
            shutdown: None,
            reload: None,
            on_phase: None,
            tool_executor: None,
        }
    }
}

#[derive(Clone)]
struct Client {
    http: reqwest::Client,
    stream_http: reqwest::Client,
    selector: Arc<Selector>,
    identity: Identity,
    /// Reloaded on SIGHUP, disk polling, or an explicit host reload signal.
    trust: Arc<RwLock<Vec<String>>>,
    /// This process, not this device: a restart changes it. The relay uses it to
    /// tell "the process that took your call is gone" from "it is still working",
    /// and to refuse to re-deliver a call whose side effects may already exist.
    run_id: String,
    platform: String,
    version: String,
    on_phase: Option<StatusHook>,
    tool_executor: Option<ToolExecFn>,
    /// Cancel handles for calls currently executing.
    cancels: Arc<Mutex<HashMap<String, watch::Sender<bool>>>>,
    /// Counts every in-flight execution and upload so upgrades wait for them.
    active: Arc<AtomicUsize>,
    results: Arc<Mutex<ResultCache>>,
}

struct ActiveGuard(Arc<AtomicUsize>);

impl ActiveGuard {
    fn enter(active: &Arc<AtomicUsize>) -> Self {
        active.fetch_add(1, Ordering::SeqCst);
        Self(active.clone())
    }
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

pub async fn run(config: Config) -> Result<()> {
    run_with_options(config, RunOptions::default()).await
}

fn emit_phase(hook: &Option<StatusHook>, phase: RunPhase) {
    if let Some(callback) = hook {
        callback(phase);
    }
}

fn is_shutdown(shutdown: &watch::Receiver<bool>) -> bool {
    *shutdown.borrow()
}

async fn wait_shutdown(shutdown: &mut watch::Receiver<bool>) {
    if *shutdown.borrow() {
        return;
    }
    while shutdown.changed().await.is_ok() {
        if *shutdown.borrow() {
            return;
        }
    }
    std::future::pending::<()>().await;
}

async fn sleep_or_shutdown(duration: Duration, shutdown: &mut watch::Receiver<bool>) -> bool {
    if is_shutdown(shutdown) {
        return true;
    }
    tokio::select! {
        _ = tokio::time::sleep(duration) => false,
        _ = wait_shutdown(shutdown) => true,
    }
}

pub async fn run_with_options(config: Config, options: RunOptions) -> Result<()> {
    // A service has no terminal: the previous generation of the log is kept, and
    // a second process on this address is refused before it can run anything twice.
    crate::logs::rotate();
    // Before the address is claimed: a pending upgrade either confirms itself or
    // puts the previous binary back, and the relay only ever sees the survivor.
    if options.enable_auto_update {
        update::begin_trial()?;
    }
    let _lock = if options.enable_lock {
        Some(crate::lock::acquire()?)
    } else {
        None
    };
    let identity = config.identity()?;
    let bad_trust = config.check_trust();
    if !bad_trust.is_empty() {
        bail!("trust contains entries that are not eXe addresses: {bad_trust:?}");
    }
    if config.trust.is_empty() {
        warn!("trust is empty: this device will refuse every call until a caller is trusted");
    }
    let endpoints = config.endpoints();
    let platform = options.platform.unwrap_or_else(config::platform);
    let version = options
        .version
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());
    let on_phase = options.on_phase;
    let (_default_shutdown_tx, default_shutdown_rx) = watch::channel(false);
    let mut shutdown = options.shutdown.unwrap_or(default_shutdown_rx);

    emit_phase(&on_phase, RunPhase::Starting);
    info!(
        address = identity.address().as_str(),
        endpoints = ?endpoints,
        trust = ?config.trust,
        platform = platform.as_str(),
        version = version.as_str(),
        "eXe client starting"
    );

    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .user_agent(format!("exe/{version}"))
        .build()?;
    let stream_http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .user_agent(format!("exe/{version}"))
        .build()?;
    let selector = Selector::new(endpoints.clone())?;
    let run_id = uuid::Uuid::now_v7().to_string();
    let cancels: Arc<Mutex<HashMap<String, watch::Sender<bool>>>> = Arc::default();
    let active = Arc::new(AtomicUsize::new(0));
    let results: Arc<Mutex<ResultCache>> = Arc::default();

    // The device keeps itself current without anyone visiting it: one signed
    // check an hour, and an upgrade only while nothing is executing or uploading.
    if options.enable_auto_update
        && config.update.auto
        && std::env::var("EXE_UPDATE")
            .map(|value| value != "off")
            .unwrap_or(true)
    {
        let interval = Duration::from_secs(config.update.interval_seconds.max(60));
        let busy_active = active.clone();
        let busy: update::Busy = Arc::new(move || busy_active.load(Ordering::SeqCst) > 0);
        tokio::spawn(update::serve(
            http.clone(),
            endpoints.clone(),
            interval,
            busy,
        ));
    }

    let trust: Arc<RwLock<Vec<String>>> = Arc::new(RwLock::new(config.trust.clone()));
    let reload = Arc::new(Notify::new());
    if let Some(external_reload) = options.reload {
        let trust = trust.clone();
        let notify = reload.clone();
        let mut bg_shutdown = shutdown.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = external_reload.notified() => {
                        match config::load() {
                            Ok(fresh) => {
                                let count = fresh.trust.len();
                                if let Ok(mut current) = trust.write() {
                                    *current = fresh.trust.clone();
                                }
                                info!(callers = count, "trust reloaded by host; re-registering");
                                notify.notify_one();
                            }
                            Err(error) => warn!(%error, "could not reload the configuration"),
                        }
                    }
                    _ = wait_shutdown(&mut bg_shutdown) => break,
                }
            }
        });
    }
    #[cfg(unix)]
    {
        let trust = trust.clone();
        let notify = reload.clone();
        let mut bg_shutdown = shutdown.clone();
        tokio::spawn(async move {
            let Ok(mut hangup) =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())
            else {
                return;
            };
            loop {
                tokio::select! {
                    sig = hangup.recv() => {
                        if sig.is_none() {
                            break;
                        }
                        match config::load() {
                            Ok(fresh) => {
                                let count = fresh.trust.len();
                                if let Ok(mut current) = trust.write() {
                                    *current = fresh.trust.clone();
                                }
                                info!(callers = count, "trust reloaded; re-registering");
                                notify.notify_one();
                            }
                            Err(error) => warn!(%error, "could not reload the configuration"),
                        }
                    }
                    _ = wait_shutdown(&mut bg_shutdown) => break,
                }
            }
        });
    }
    // SIGHUP is the fast path; the file itself is the truth.
    {
        let trust = trust.clone();
        let notify = reload.clone();
        let mut bg_shutdown = shutdown.clone();
        tokio::spawn(async move {
            let path = config::config_path();
            let mut seen = stamp(&path);
            loop {
                if sleep_or_shutdown(Duration::from_secs(2), &mut bg_shutdown).await {
                    break;
                }
                let now = stamp(&path);
                if now == seen {
                    continue;
                }
                seen = now;
                match config::load() {
                    Ok(fresh) => {
                        let count = fresh.trust.len();
                        if let Ok(mut current) = trust.write() {
                            *current = fresh.trust.clone();
                        }
                        info!(callers = count, "trust reloaded from disk; re-registering");
                        notify.notify_one();
                    }
                    Err(error) => {
                        warn!(%error, "the configuration changed but could not be read")
                    }
                }
            }
        });
    }

    // Periodic multi-entry re-probe: networks shift under a long-lived device.
    {
        let reprobe_http = http.clone();
        let reprobe_selector = selector.clone();
        let mut bg_shutdown = shutdown.clone();
        tokio::spawn(async move {
            loop {
                if sleep_or_shutdown(REPROBE_INTERVAL, &mut bg_shutdown).await {
                    break;
                }
                candidates::rebalance(&reprobe_http, &reprobe_selector).await;
            }
        });
    }

    // Initialise the user's shell environment once in parallel with the initial
    // relay probe so `sh -c` calls inherit Homebrew, language managers, and
    // locale even when launchd / systemd started the daemon with a bare PATH.
    let chosen = if options.enable_shell_env_probe {
        let (_, chosen) = tokio::join!(
            crate::shell_env::init(),
            candidates::choose(&http, &selector)
        );
        chosen
    } else {
        tokio::select! {
            chosen = candidates::choose(&http, &selector) => chosen,
            _ = wait_shutdown(&mut shutdown) => return Ok(()),
        }
    };
    let mut probed = chosen.is_some();
    let client = Client {
        http: http.clone(),
        stream_http,
        selector: selector.clone(),
        identity,
        trust,
        run_id,
        platform,
        version,
        on_phase: on_phase.clone(),
        tool_executor: options.tool_executor,
        cancels,
        active,
        results,
    };

    let mut failures = 0u32;
    loop {
        if is_shutdown(&shutdown) {
            break;
        }
        if !probed {
            let probe = tokio::select! {
                chosen = candidates::choose(&http, &selector) => chosen,
                _ = wait_shutdown(&mut shutdown) => break,
            };
            probed = probe.is_some();
            if !probed {
                failures += 1;
                emit_phase(
                    &on_phase,
                    RunPhase::Reconnecting {
                        attempt: failures,
                        endpoint: selector.current(),
                        last_error: "no relay endpoint answered".to_owned(),
                    },
                );
                if sleep_or_shutdown(retry_delay(failures), &mut shutdown).await {
                    break;
                }
                continue;
            }
        }
        emit_phase(
            &on_phase,
            RunPhase::Connecting {
                endpoint: selector.current(),
            },
        );
        let reg_result = tokio::select! {
            res = client.register() => res,
            _ = wait_shutdown(&mut shutdown) => break,
        };
        if let Err(error) = reg_result {
            warn!(%error, endpoint = selector.current().as_str(), "self-registration failed; will retry");
            failures += 1;
            emit_phase(
                &on_phase,
                RunPhase::Reconnecting {
                    attempt: failures,
                    endpoint: selector.current(),
                    last_error: error.to_string(),
                },
            );
            if failures % FAILURES_BEFORE_SWITCH == 0 && selector.len() > 1 {
                let next = selector.advance();
                warn!(
                    endpoint = next.as_str(),
                    "could not register; failing over to the next relay endpoint"
                );
            }
            if failures >= FAILURES_BEFORE_SWITCH * (selector.len() as u32) {
                probed = false;
            }
            if sleep_or_shutdown(retry_delay(failures), &mut shutdown).await {
                break;
            }
            continue;
        }
        match client
            .listen(
                &reload,
                &mut shutdown,
                STREAM_HEADERS_TIMEOUT,
                STREAM_IDLE_TIMEOUT,
                STREAM_HEARTBEAT_TIMEOUT,
            )
            .await
        {
            // Normal stream rotation, intentional endpoint switch, or host shutdown.
            Ok(()) => {
                if is_shutdown(&shutdown) {
                    break;
                }
                failures = 0;
                if sleep_or_shutdown(Duration::from_secs(1), &mut shutdown).await {
                    break;
                }
            }
            Err(error) => {
                if is_shutdown(&shutdown) {
                    break;
                }
                warn!(%error, endpoint = selector.current().as_str(), "event stream ended; reconnecting");
                failures += 1;
                emit_phase(
                    &on_phase,
                    RunPhase::Reconnecting {
                        attempt: failures,
                        endpoint: selector.current(),
                        last_error: error.to_string(),
                    },
                );
                if failures % FAILURES_BEFORE_SWITCH == 0 && selector.len() > 1 {
                    let next = selector.advance();
                    warn!(
                        endpoint = next.as_str(),
                        "could not keep event stream; failing over to the next relay endpoint"
                    );
                }
                if failures >= FAILURES_BEFORE_SWITCH * (selector.len() as u32) {
                    probed = false;
                }
                if sleep_or_shutdown(retry_delay(failures), &mut shutdown).await {
                    break;
                }
            }
        }
    }

    // Cancel any in-flight tool calls on graceful shutdown.
    let cancels = client.cancels.lock().await;
    for sender in cancels.values() {
        let _ = sender.send(true);
    }
    Ok(())
}
fn signed(
    mut request: reqwest::RequestBuilder,
    identity: &Identity,
    method: &str,
    path: &str,
) -> reqwest::RequestBuilder {
    for (name, value) in request_headers(identity, method, path) {
        request = request.header(name, value);
    }
    request
}

impl Client {
    /// The device announces itself with its own signature; there is no token.
    async fn register(&self) -> Result<()> {
        let base = self.selector.current();
        let path = format!("/v1/devices/{}", self.identity.address());
        let request = signed(
            self.http
                .put(format!("{base}{path}"))
                .timeout(REQUEST_TIMEOUT)
                .json(&serde_json::json!({
                    "platform": self.platform.as_str(),
                    "version": self.version.as_str(),
                    "trust": self.trust.read().map(|list| list.join(",")).unwrap_or_default(),
                    "run_id": self.run_id.as_str(),
                })),
            &self.identity,
            "PUT",
            &path,
        );
        let response = request.send().await.context("could not reach the relay")?;
        if !response.status().is_success() {
            bail!("registration rejected with {}", response.status());
        }
        info!("registered with the relay");
        Ok(())
    }

    async fn listen(
        &self,
        reload: &Notify,
        shutdown: &mut watch::Receiver<bool>,
        headers_timeout: Duration,
        idle_timeout: Duration,
        heartbeat_timeout: Duration,
    ) -> Result<()> {
        let base = self.selector.current();
        let mut switch = self.selector.subscribe();
        let path = format!("/v1/devices/{}/stream", self.identity.address());
        let request = signed(
            self.stream_http.get(format!("{base}{path}")),
            &self.identity,
            "GET",
            &path,
        );
        let response = tokio::select! {
            res = tokio::time::timeout(headers_timeout, request.send()) => {
                res.context("event stream headers timeout")?
                    .context("could not open the event stream")?
            }
            _ = wait_shutdown(shutdown) => return Ok(()),
        };
        if !response.status().is_success() {
            bail!("event stream rejected with {}", response.status());
        }
        info!("subscribed to the event stream");
        emit_phase(
            &self.on_phase,
            RunPhase::Online {
                endpoint: base.clone(),
                run_id: self.run_id.clone(),
                since: unix_now(),
            },
        );

        let mut stream = response.bytes_stream();
        let mut buffer: Vec<u8> = Vec::with_capacity(8192);
        let mut last_event = Instant::now();
        loop {
            tokio::select! {
                _ = wait_shutdown(shutdown) => return Ok(()),
                switched = switch.changed() => {
                    if switched.is_err() {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        continue;
                    }
                    info!(
                        endpoint = self.selector.current().as_str(),
                        "relay endpoint switched; reopening the event stream"
                    );
                    return Ok(());
                }
                _ = reload.notified() => {
                    match self.register().await {
                        Ok(()) => info!("re-registered with the new trust list"),
                        Err(error) => warn!(%error, "re-registering after a trust change failed"),
                    }
                }
                chunk = tokio::time::timeout(idle_timeout, stream.next()) => {
                    let chunk = chunk.context("event stream idle timeout")?;
                    let Some(chunk) = chunk else { return Ok(()) };
                    let chunk = chunk.context("event stream failed")?;
                    buffer.extend_from_slice(&chunk);
                    while let Some((position, width)) = find_frame_end(&buffer) {
                        let frame: Vec<u8> = buffer.drain(..position + width).collect();
                        let raw = &frame[..position];
                        // Application events carry `event:`; comments alone do not refresh liveness.
                        if std::str::from_utf8(raw)
                            .ok()
                            .is_some_and(|text| text.lines().any(|line| line.starts_with("event:")))
                        {
                            last_event = Instant::now();
                        }
                        if let Some((event, data)) = parse_frame(raw) {
                            if let Some(event) = Event::parse(&event, &data) {
                                self.handle(event).await;
                            }
                        }
                    }
                    ensure!(
                        last_event.elapsed() < heartbeat_timeout,
                        "event stream heartbeat timeout"
                    );
                }
            }
        }
    }

    async fn handle(&self, event: Event) {
        match event {
            Event::Hello | Event::Heartbeat => {}
            Event::Cancel(call_id) => {
                let cancels = self.cancels.lock().await;
                if let Some(sender) = cancels.get(&call_id) {
                    let _ = sender.send(true);
                    info!(call = call_id.as_str(), "cancellation signalled");
                }
            }
            Event::Call(call) => {
                let trust = self
                    .trust
                    .read()
                    .map(|list| list.clone())
                    .unwrap_or_default();
                if let Err(error) = call.verify(&trust, &self.identity.address(), unix_now()) {
                    warn!(call = call.call_id.as_str(), %error, "rejected a call that failed verification");
                    crate::audit::record_call(&crate::audit::CallEvent {
                        ts: unix_now(),
                        call_id: call.call_id.clone(),
                        caller: call.caller.clone(),
                        tool: String::new(),
                        outcome: crate::audit::CallOutcome::Rejected,
                        duration_ms: 0,
                        code: Some("verification_failed".into()),
                        detail: Some(error.to_string()),
                    });
                    return;
                }
                let mut cancels = self.cancels.lock().await;
                if cancels.contains_key(&call.call_id) {
                    // The call is still running, so the relay may have lost our
                    // original receipt: confirm delivery again without re-running.
                    info!(
                        call = call.call_id.as_str(),
                        "already executing; re-sending receipt for duplicate delivery"
                    );
                    let client = self.clone();
                    let call_id = call.call_id.clone();
                    let expires_at = call.expires_at;
                    let guard = ActiveGuard::enter(&self.active);
                    tokio::spawn(async move {
                        let _guard = guard;
                        client.send_receipt(&call_id, expires_at).await;
                    });
                    return;
                }
                if self.results.lock().await.get(&call.call_id).is_some() {
                    info!(
                        call = call.call_id.as_str(),
                        "duplicate delivery; replaying the stored result"
                    );
                    let client = self.clone();
                    let guard = ActiveGuard::enter(&self.active);
                    tokio::spawn(async move {
                        let _guard = guard;
                        client.replay(&call).await;
                    });
                    return;
                }
                let (cancel_tx, cancel_rx) = watch::channel(false);
                cancels.insert(call.call_id.clone(), cancel_tx);
                drop(cancels);

                let client = self.clone();
                let call_id = call.call_id.clone();
                let guard = ActiveGuard::enter(&self.active);
                tokio::spawn(async move {
                    let _guard = guard;
                    client.execute(call, cancel_rx).await;
                    client.cancels.lock().await.remove(&call_id);
                });
            }
        }
    }

    /// Sends one device request with exponential backoff until confirmed, the
    /// call expires, or the relay returns a permanent 4xx refusal. Re-reads
    /// `selector.current()` on every attempt so retries follow endpoint switches.
    async fn send_until_confirmed(
        &self,
        method: reqwest::Method,
        path: &str,
        payload: Option<(&str, Vec<u8>)>,
        timeout: Duration,
        expires_at: u64,
        label: &str,
    ) -> Result<()> {
        let mut attempts = 0u32;
        loop {
            let base = self.selector.current();
            let mut builder = self
                .http
                .request(method.clone(), format!("{base}{path}"))
                .timeout(timeout);
            if let Some((content_type, ref bytes)) = payload {
                builder = builder
                    .header("content-type", content_type)
                    .body(bytes.clone());
            }
            let request = signed(builder, &self.identity, method.as_str(), path);
            let outcome = request.send().await;
            match outcome {
                Ok(response) if response.status().is_success() => return Ok(()),
                Ok(response) if retryable_status(response.status()) => {
                    attempts += 1;
                    let delay = retry_after(&response).unwrap_or_else(|| retry_delay(attempts));
                    if unix_now() >= expires_at.saturating_add(60) {
                        bail!(
                            "{label} expired after {attempts} attempts (last status {})",
                            response.status()
                        );
                    }
                    warn!(
                        label,
                        status = %response.status(),
                        attempt = attempts,
                        delay_ms = delay.as_millis() as u64,
                        "retrying relay request"
                    );
                    tokio::time::sleep(delay).await;
                }
                Ok(response) => {
                    bail!("{label} rejected with {}", response.status());
                }
                Err(error) => {
                    attempts += 1;
                    if unix_now() >= expires_at.saturating_add(60) {
                        bail!("{label} failed after {attempts} attempts: {error}");
                    }
                    let delay = retry_delay(attempts);
                    warn!(
                        label,
                        %error,
                        attempt = attempts,
                        delay_ms = delay.as_millis() as u64,
                        "retrying relay request after transport error"
                    );
                    tokio::time::sleep(delay).await;
                }
            }
        }
    }

    async fn send_receipt(&self, call_id: &str, expires_at: u64) {
        let path = format!(
            "/v1/devices/{}/calls/{call_id}/received",
            self.identity.address()
        );
        if let Err(error) = self
            .send_until_confirmed(
                reqwest::Method::POST,
                &path,
                None,
                REQUEST_TIMEOUT,
                expires_at,
                "receipt",
            )
            .await
        {
            warn!(call = call_id, %error, "receipt delivery stopped");
        }
    }

    /// Uploads the sealed outcome as an attachment with retries on transient
    /// errors. The relay stores opaque bytes; only the caller can open them.
    async fn upload_blob(
        &self,
        call: &CallEnvelope,
        plaintext: &[u8],
        issued_at: u64,
    ) -> Result<usize> {
        let sealed = seal_blob(call, plaintext, issued_at)?;
        let len = sealed.len();
        let path = format!(
            "/v1/devices/{}/calls/{}/blob",
            self.identity.address(),
            call.call_id
        );
        self.send_until_confirmed(
            reqwest::Method::PUT,
            &path,
            Some(("application/octet-stream", sealed)),
            BLOB_UPLOAD_TIMEOUT,
            call.expires_at,
            "attachment upload",
        )
        .await?;
        Ok(len)
    }

    async fn replay(&self, call: &CallEnvelope) {
        let Some(envelope) = self.results.lock().await.get(&call.call_id) else {
            return;
        };
        let path = format!(
            "/v1/devices/{}/calls/{}/result",
            self.identity.address(),
            call.call_id
        );
        match self
            .send_until_confirmed(
                reqwest::Method::POST,
                &path,
                Some(("application/json", envelope.into_bytes())),
                REQUEST_TIMEOUT,
                call.expires_at,
                "replayed result",
            )
            .await
        {
            Ok(()) => info!(call = call.call_id.as_str(), "stored result re-delivered"),
            Err(error) => warn!(call = call.call_id.as_str(), %error, "replayed result stopped"),
        }
    }

    async fn execute(&self, call: CallEnvelope, mut cancel: watch::Receiver<bool>) {
        // Send receipt asynchronously with retries so slow networks never stall
        // tool startup, while keeping the upload inside the upgrade drain window.
        {
            let client = self.clone();
            let call_id = call.call_id.clone();
            let expires_at = call.expires_at;
            let guard = ActiveGuard::enter(&self.active);
            tokio::spawn(async move {
                let _guard = guard;
                client.send_receipt(&call_id, expires_at).await;
            });
        }

        let sealed = match call.open(&self.identity) {
            Ok(sealed) => sealed,
            Err(error) => {
                warn!(call = call.call_id.as_str(), %error, "could not open the sealed command");
                return;
            }
        };
        info!(
            call = call.call_id.as_str(),
            tool = sealed.name.as_str(),
            "executing"
        );
        let started = Instant::now();
        let full = if let Some(executor) = &self.tool_executor {
            executor(
                sealed.name.clone(),
                sealed.args.clone(),
                call.expires_at,
                cancel.clone(),
            )
            .await
        } else {
            crate::exec::execute(&sealed.name, &sealed.args, call.expires_at, &mut cancel).await
        };
        let duration_ms = started.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
        let parsed = serde_json::from_str::<serde_json::Value>(&full).ok();
        let ok = parsed
            .as_ref()
            .and_then(|value| value.get("ok").and_then(serde_json::Value::as_bool))
            .unwrap_or(false);
        let code = parsed.as_ref().and_then(|value| {
            value
                .get("code")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
                .or_else(|| {
                    value
                        .get("output")
                        .and_then(|output| output.get("exit_code"))
                        .and_then(serde_json::Value::as_i64)
                        .filter(|exit| *exit != 0)
                        .map(|exit| format!("exit_{exit}"))
                })
        });
        let outcome = if ok {
            crate::audit::CallOutcome::Ok
        } else if code.as_deref() == Some("cancelled") {
            crate::audit::CallOutcome::Cancelled
        } else {
            crate::audit::CallOutcome::Failed
        };
        crate::audit::record_call(&crate::audit::CallEvent {
            ts: unix_now(),
            call_id: call.call_id.clone(),
            caller: call.caller.clone(),
            tool: sealed.name.clone(),
            outcome,
            duration_ms,
            code,
            detail: None,
        });
        // One timestamp for the whole answer so attachment and envelope AAD agree.
        let issued_at = unix_now();
        let plaintext = if full.len() > INLINE_RESULT_BYTES {
            match self.upload_blob(&call, full.as_bytes(), issued_at).await {
                Ok(bytes) => {
                    info!(call = call.call_id.as_str(), bytes, "result attached");
                    summarise(&full, ok, serde_json::json!({ "bytes": bytes }))
                }
                Err(error) => {
                    warn!(call = call.call_id.as_str(), %error, "could not attach the result; answering truncated");
                    summarise(&full, ok, serde_json::json!({ "error": error.to_string() }))
                }
            }
        } else {
            full
        };
        let envelope = match ResultEnvelope::build(&self.identity, &call, ok, &plaintext, issued_at)
        {
            Ok(envelope) => envelope,
            Err(error) => {
                warn!(call = call.call_id.as_str(), %error, "could not seal the result");
                return;
            }
        };
        let body = match serde_json::to_string(&envelope) {
            Ok(body) => body,
            Err(error) => {
                warn!(call = call.call_id.as_str(), %error, "could not encode the result");
                return;
            }
        };
        // Remember before uploading: a re-delivery must never trigger a second execution.
        self.results
            .lock()
            .await
            .insert(call.call_id.clone(), body.clone());

        let path = format!(
            "/v1/devices/{}/calls/{}/result",
            self.identity.address(),
            call.call_id
        );
        match self
            .send_until_confirmed(
                reqwest::Method::POST,
                &path,
                Some(("application/json", body.into_bytes())),
                REQUEST_TIMEOUT,
                call.expires_at,
                "result upload",
            )
            .await
        {
            Ok(()) => info!(call = call.call_id.as_str(), "result delivered"),
            Err(error) => warn!(call = call.call_id.as_str(), %error, "result upload stopped"),
        }
    }
}

/// Cheap "was the file touched" stamp: mtime plus length, never a hash.
fn stamp(path: &std::path::Path) -> Option<(u128, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    Some((mtime, meta.len()))
}

fn find_frame_end(buffer: &[u8]) -> Option<(usize, usize)> {
    (0..buffer.len()).find_map(|i| {
        if buffer[i..].starts_with(b"\n\n") {
            Some((i, 2))
        } else if buffer[i..].starts_with(b"\r\n\r\n") {
            Some((i, 4))
        } else {
            None
        }
    })
}

fn parse_frame(frame: &[u8]) -> Option<(String, String)> {
    let text = std::str::from_utf8(frame).ok()?;
    let mut event = String::from("message");
    let mut data = String::new();
    for line in text.lines() {
        if let Some(value) = line.strip_prefix("event:") {
            event = value.trim().to_owned();
        } else if let Some(value) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(value.trim_start());
        }
    }
    Some((event, data))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, Bytes};
    use axum::extract::Path as AxumPath;
    use axum::http::StatusCode;
    use axum::response::Response;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use futures_util::stream;
    use serde_json::{json, Value};
    use tokio::net::TcpListener;
    use tokio::sync::mpsc;

    fn make_client(endpoint: String, device: Identity, caller_addr: String) -> Client {
        Client {
            http: reqwest::Client::new(),
            stream_http: reqwest::Client::new(),
            selector: Selector::new(vec![endpoint]).unwrap(),
            identity: device,
            trust: Arc::new(RwLock::new(vec![caller_addr])),
            run_id: "test-run-id".into(),
            platform: config::platform(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            on_phase: None,
            tool_executor: None,
            cancels: Arc::default(),
            active: Arc::new(AtomicUsize::new(0)),
            results: Arc::default(),
        }
    }

    fn build_call(
        caller: &Identity,
        device: &Identity,
        call_id: &str,
        name: &str,
        args: Value,
    ) -> CallEnvelope {
        let now = unix_now();
        let plaintext =
            serde_json::to_vec(&json!({ "name": name, "args": args.to_string() })).unwrap();
        CallEnvelope::build(
            caller,
            &device.address(),
            call_id,
            &plaintext,
            now,
            now + 120,
        )
        .unwrap()
    }

    #[test]
    fn summarise_preserves_non_shell_tool_metadata() {
        let full = json!({
            "ok": true,
            "output": {
                "tool": "view_image",
                "media_type": "image/png",
                "bytes": 123456,
                "data": "AAAA"
            }
        })
        .to_string();
        let summary: Value =
            serde_json::from_str(&summarise(&full, true, json!({ "bytes": 99999 }))).unwrap();
        assert_eq!(summary["ok"], true);
        assert_eq!(summary["output"]["tool"], "view_image");
        assert_eq!(summary["output"]["media_type"], "image/png");
        assert_eq!(summary["output"]["bytes"], 123456);
        assert_eq!(summary["output"]["data_bytes"], 4);
        assert_eq!(summary["output"]["truncated"], true);
        assert_eq!(summary["blob"]["bytes"], 99999);
    }

    #[test]
    fn frame_boundaries_accept_lf_and_crlf() {
        assert_eq!(find_frame_end(b"event: a\r\n\r\nrest"), Some((8, 4)));
        assert_eq!(find_frame_end(b"event: a\n\nrest"), Some((8, 2)));
    }

    #[tokio::test]
    async fn cancel_event_terminates_running_call_and_submits_signed_failure_result() {
        let caller = Identity::generate();
        let device = Identity::generate();
        let call = build_call(
            &caller,
            &device,
            "cancel-1",
            "shell",
            json!({ "command": "sleep 30", "timeout_seconds": 60 }),
        );
        let sse = format!(
            "event: call\ndata: {}\n\nevent: cancel\ndata: {}\n\n",
            serde_json::to_string(&call).unwrap(),
            json!({ "call_id": "cancel-1" })
        );
        let (res_tx, mut res_rx) = mpsc::unbounded_channel::<ResultEnvelope>();
        let (rcpt_tx, mut rcpt_rx) = mpsc::unbounded_channel::<String>();
        let app = Router::new()
            .route(
                "/v1/devices/{addr}/stream",
                get(move || {
                    let sse = sse.clone();
                    async move { ([("content-type", "text/event-stream")], sse) }
                }),
            )
            .route(
                "/v1/devices/{addr}/calls/{id}/received",
                post(move |AxumPath((_addr, id)): AxumPath<(String, String)>| {
                    let rcpt_tx = rcpt_tx.clone();
                    async move {
                        let _ = rcpt_tx.send(id);
                        StatusCode::NO_CONTENT
                    }
                }),
            )
            .route(
                "/v1/devices/{addr}/calls/{id}/result",
                post(move |Json(env): Json<ResultEnvelope>| {
                    let res_tx = res_tx.clone();
                    async move {
                        let _ = res_tx.send(env);
                        StatusCode::NO_CONTENT
                    }
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let client = make_client(url, device.clone(), caller.address());
        let reload = Notify::new();
        let (_shutdown_tx, mut shutdown_rx) = watch::channel(false);
        client
            .listen(
                &reload,
                &mut shutdown_rx,
                Duration::from_secs(5),
                Duration::from_secs(5),
                Duration::from_secs(5),
            )
            .await
            .unwrap();

        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), rcpt_rx.recv())
                .await
                .unwrap()
                .unwrap(),
            "cancel-1"
        );
        let result_env = tokio::time::timeout(Duration::from_secs(5), res_rx.recv())
            .await
            .expect("cancelled call must still submit a signed result")
            .unwrap();
        assert!(!result_env.ok);
        result_env.verify(&device.address()).unwrap();
        let opened: Value =
            serde_json::from_slice(&result_env.open(&caller, &call).unwrap()).unwrap();
        assert_eq!(opened["ok"], false);
        assert_eq!(opened["code"], "cancelled");
        server.abort();
    }

    #[tokio::test]
    async fn result_upload_retries_transient_503_without_re_executing() {
        let caller = Identity::generate();
        let device = Identity::generate();
        let call = build_call(
            &caller,
            &device,
            "retry-1",
            "shell",
            json!({ "command": "printf once" }),
        );
        let sse = format!(
            "event: call\ndata: {}\n\n",
            serde_json::to_string(&call).unwrap()
        );
        let attempts = Arc::new(AtomicUsize::new(0));
        let (done_tx, mut done_rx) = mpsc::unbounded_channel::<ResultEnvelope>();
        let app = Router::new()
            .route(
                "/v1/devices/{addr}/stream",
                get(move || {
                    let sse = sse.clone();
                    async move { ([("content-type", "text/event-stream")], sse) }
                }),
            )
            .route(
                "/v1/devices/{addr}/calls/{id}/received",
                post(|| async { StatusCode::NO_CONTENT }),
            )
            .route(
                "/v1/devices/{addr}/calls/{id}/result",
                post({
                    let attempts = attempts.clone();
                    move |Json(env): Json<ResultEnvelope>| {
                        let attempts = attempts.clone();
                        let done_tx = done_tx.clone();
                        async move {
                            let n = attempts.fetch_add(1, Ordering::SeqCst);
                            if n == 0 {
                                (StatusCode::SERVICE_UNAVAILABLE, [("retry-after", "0")])
                            } else {
                                let _ = done_tx.send(env);
                                (StatusCode::NO_CONTENT, [("retry-after", "0")])
                            }
                        }
                    }
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let client = make_client(url, device.clone(), caller.address());
        let reload = Notify::new();
        let (_shutdown_tx, mut shutdown_rx) = watch::channel(false);
        client
            .listen(
                &reload,
                &mut shutdown_rx,
                Duration::from_secs(5),
                Duration::from_secs(5),
                Duration::from_secs(5),
            )
            .await
            .unwrap();

        let env = tokio::time::timeout(Duration::from_secs(5), done_rx.recv())
            .await
            .expect("retried upload should succeed")
            .unwrap();
        assert_eq!(attempts.load(Ordering::SeqCst), 2);
        let opened: Value = serde_json::from_slice(&env.open(&caller, &call).unwrap()).unwrap();
        assert_eq!(opened["output"]["stdout"], "once");
        server.abort();
    }

    #[tokio::test]
    async fn comment_only_stream_triggers_heartbeat_timeout() {
        let caller = Identity::generate();
        let device = Identity::generate();
        let app = Router::new().route(
            "/v1/devices/{addr}/stream",
            get(|| async {
                let comments = stream::unfold((), |_| async {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    Some((
                        Ok::<_, std::convert::Infallible>(Bytes::from_static(b":\n\n")),
                        (),
                    ))
                });
                Response::builder()
                    .status(200)
                    .header("content-type", "text/event-stream")
                    .body(Body::from_stream(comments))
                    .unwrap()
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let client = make_client(url, device, caller.address());
        let reload = Notify::new();
        let (_shutdown_tx, mut shutdown_rx) = watch::channel(false);
        let error = client
            .listen(
                &reload,
                &mut shutdown_rx,
                Duration::from_secs(5),
                Duration::from_secs(5),
                Duration::from_millis(300),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("heartbeat timeout"), "{error:#}");
        server.abort();
    }
}
