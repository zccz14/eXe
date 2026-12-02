//! Relay entry selection, multi-sample probing, and periodic re-balancing.
//!
//! A device may know multiple entry domains that reach the same relay
//! (`exe.ntnl.io`, `exe.ntnl.top`). Which entry is fastest or reachable depends
//! on the network and can change over a long-lived session. Every request
//! signs only `method || path || address`, so switching entries never invalidates
//! an in-flight call or receipt.
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use anyhow::{ensure, Result};
use reqwest::Client;
use serde_json::Value;
use tokio::sync::watch;
use tracing::{debug, info, warn};

const PROBE_ATTEMPTS: usize = 3;
const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
/// A challenger must beat the incumbent by this margin before switching.
const SWITCH_MARGIN_PERCENT: f64 = 20.0;
/// Minimum dwell time on a healthy incumbent before switching on latency alone.
const MIN_DWELL: Duration = Duration::from_secs(60);

#[derive(Clone, Debug)]
pub struct Probe {
    pub endpoint: String,
    pub attempts: u32,
    pub successes: u32,
    pub median_ms: Option<u128>,
}

impl Probe {
    pub fn healthy(&self) -> bool {
        self.successes > 0
    }

    /// Median round trip penalized by missed samples, so a flaky entry loses to
    /// a steady one with a similar median.
    pub fn score_ms(&self) -> Option<f64> {
        let median = self.median_ms?;
        Some(median as f64 * f64::from(self.attempts.max(1)) / f64::from(self.successes.max(1)))
    }
}

/// Probes one endpoint `PROBE_ATTEMPTS` times and verifies `service == "exe"`,
/// so a captive portal returning 200 HTML is never mistaken for a relay.
async fn probe_one(client: &Client, endpoint: &str) -> Probe {
    let mut latencies = Vec::new();
    let mut attempts = 0u32;
    for _ in 0..PROBE_ATTEMPTS {
        attempts += 1;
        let started = Instant::now();
        let response = client
            .get(format!("{endpoint}/api/health"))
            .timeout(PROBE_TIMEOUT)
            .send()
            .await;
        let ok = match response {
            Ok(response) if response.status().is_success() => response
                .json::<Value>()
                .await
                .ok()
                .and_then(|value| {
                    value
                        .get("service")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .is_some_and(|service| service == "exe"),
            _ => false,
        };
        if ok {
            latencies.push(started.elapsed().as_millis());
        }
    }
    latencies.sort_unstable();
    Probe {
        endpoint: endpoint.to_owned(),
        attempts,
        successes: latencies.len() as u32,
        median_ms: latencies.get(latencies.len() / 2).copied(),
    }
}

/// Probes every configured endpoint concurrently and returns them best-first.
pub async fn probe_all(client: &Client, endpoints: &[String]) -> Vec<Probe> {
    let mut probes =
        futures_util::future::join_all(endpoints.iter().map(|entry| probe_one(client, entry)))
            .await;
    probes.sort_by(|a, b| match (a.score_ms(), b.score_ms()) {
        (Some(a), Some(b)) => a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    });
    probes
}

fn log_probes(probes: &[Probe], current: &str) {
    for (rank, probe) in probes.iter().enumerate() {
        match probe.score_ms() {
            Some(score) => info!(
                endpoint = probe.endpoint.as_str(),
                rank = rank + 1,
                current = probe.endpoint == current,
                ok = probe.successes,
                attempts = probe.attempts,
                score_ms = score.round() as u64,
                "relay endpoint probe"
            ),
            None => warn!(
                endpoint = probe.endpoint.as_str(),
                rank = rank + 1,
                current = probe.endpoint == current,
                attempts = probe.attempts,
                "relay endpoint did not answer the probe"
            ),
        }
    }
}

/// Startup probe: ranks every endpoint and adopts the best reachable one.
pub async fn choose(client: &Client, selector: &Arc<Selector>) -> Option<String> {
    let probes = probe_all(client, selector.endpoints()).await;
    log_probes(&probes, &selector.current());
    if let Some(best) = probes.iter().find(|probe| probe.healthy()) {
        if let Some(index) = selector.index_of(&best.endpoint) {
            selector.select(index);
        }
        info!(
            endpoint = best.endpoint.as_str(),
            "chose the fastest relay endpoint"
        );
        Some(best.endpoint.clone())
    } else {
        warn!("no relay endpoint answered; will keep trying");
        None
    }
}

/// Periodic re-probe: switches only when the active endpoint is unreachable or
/// a challenger beats it by `SWITCH_MARGIN_PERCENT` past `MIN_DWELL`.
pub async fn rebalance(client: &Client, selector: &Arc<Selector>) -> bool {
    if selector.len() < 2 {
        return false;
    }
    let probes = probe_all(client, selector.endpoints()).await;
    log_probes(&probes, &selector.current());
    let Some(best) = probes.iter().find(|probe| probe.healthy()) else {
        return false;
    };
    let Some(best_index) = selector.index_of(&best.endpoint) else {
        return false;
    };
    if best_index == selector.current_index() {
        return false;
    }
    let incumbent_score = probes
        .iter()
        .find(|probe| selector.index_of(&probe.endpoint) == Some(selector.current_index()))
        .and_then(Probe::score_ms);
    let worth_it = match (incumbent_score, best.score_ms()) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(incumbent), Some(challenger)) => {
            challenger * 100.0 < incumbent * (100.0 - SWITCH_MARGIN_PERCENT)
        }
    };
    if !worth_it {
        return false;
    }
    if incumbent_score.is_some() && selector.dwell() < MIN_DWELL {
        debug!(
            endpoint = best.endpoint.as_str(),
            dwell_seconds = selector.dwell().as_secs(),
            "a faster relay endpoint was measured, but the current one is still in its dwell window"
        );
        return false;
    }
    let from = selector.current();
    selector.select(best_index);
    warn!(
        from = from.as_str(),
        to = best.endpoint.as_str(),
        "switching relay endpoint after re-check"
    );
    true
}

/// In-process source of truth for which relay entry this client talks to.
#[derive(Debug)]
pub struct Selector {
    endpoints: Vec<String>,
    current: RwLock<usize>,
    switched_at: RwLock<Instant>,
    switch: watch::Sender<u64>,
}

impl Selector {
    pub fn new(endpoints: Vec<String>) -> Result<Arc<Self>> {
        let mut unique = Vec::new();
        for endpoint in endpoints {
            let trimmed = endpoint.trim().trim_end_matches('/').to_owned();
            if !trimmed.is_empty() && !unique.contains(&trimmed) {
                unique.push(trimmed);
            }
        }
        ensure!(
            !unique.is_empty(),
            "at least one relay endpoint is required"
        );
        let (switch, _) = watch::channel(0u64);
        Ok(Arc::new(Self {
            endpoints: unique,
            current: RwLock::new(0),
            switched_at: RwLock::new(Instant::now()),
            switch,
        }))
    }

    pub fn endpoints(&self) -> &[String] {
        &self.endpoints
    }

    pub fn len(&self) -> usize {
        self.endpoints.len()
    }

    pub fn is_empty(&self) -> bool {
        self.endpoints.is_empty()
    }

    pub fn current_index(&self) -> usize {
        *self.current.read().expect("selector index lock poisoned")
    }

    pub fn current(&self) -> String {
        self.endpoints[self.current_index()].clone()
    }

    pub fn index_of(&self, endpoint: &str) -> Option<usize> {
        self.endpoints.iter().position(|entry| entry == endpoint)
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.switch.subscribe()
    }

    pub fn dwell(&self) -> Duration {
        self.switched_at
            .read()
            .expect("selector dwell lock poisoned")
            .elapsed()
    }

    pub fn select(&self, index: usize) -> String {
        if self.len() > 1 && index != self.current_index() {
            {
                let mut current = self.current.write().expect("selector index lock poisoned");
                *current = index % self.endpoints.len();
            }
            *self
                .switched_at
                .write()
                .expect("selector dwell lock poisoned") = Instant::now();
            let next = *self.switch.borrow() + 1;
            let _ = self.switch.send(next);
        }
        self.current()
    }

    pub fn advance(&self) -> String {
        if self.len() > 1 {
            self.select((self.current_index() + 1) % self.endpoints.len())
        } else {
            self.current()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::get, Json, Router};
    use serde_json::json;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn choose_skips_dead_and_non_exe_endpoints() {
        let fake = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fake_url = format!("http://{}", fake.local_addr().unwrap());
        let fake_server = tokio::spawn(async move {
            let app = Router::new().route("/api/health", get(|| async { "<html>portal</html>" }));
            axum::serve(fake, app).await.unwrap();
        });

        let real = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let real_url = format!("http://{}", real.local_addr().unwrap());
        let real_server = tokio::spawn(async move {
            let app = Router::new().route(
                "/api/health",
                get(|| async { Json(json!({ "ok": true, "service": "exe" })) }),
            );
            axum::serve(real, app).await.unwrap();
        });

        let selector = Selector::new(vec![
            "http://127.0.0.1:1".into(),
            fake_url,
            real_url.clone(),
        ])
        .unwrap();
        let chosen = choose(&Client::new(), &selector).await;
        assert_eq!(chosen.as_deref(), Some(real_url.as_str()));
        assert_eq!(selector.current(), real_url);

        fake_server.abort();
        real_server.abort();
    }

    #[tokio::test]
    async fn rebalance_switches_away_from_dead_incumbent_and_respects_dwell() {
        let healthy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let healthy_url = format!("http://{}", healthy.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let app = Router::new().route(
                "/api/health",
                get(|| async { Json(json!({ "ok": true, "service": "exe" })) }),
            );
            axum::serve(healthy, app).await.unwrap();
        });

        let selector =
            Selector::new(vec!["http://127.0.0.1:1".into(), healthy_url.clone()]).unwrap();
        let switch = selector.subscribe();
        assert!(rebalance(&Client::new(), &selector).await);
        assert_eq!(selector.current(), healthy_url);
        assert!(switch.has_changed().unwrap());
        // Incumbent is now healthy and still inside the dwell window.
        assert!(!rebalance(&Client::new(), &selector).await);
        server.abort();
    }
}
