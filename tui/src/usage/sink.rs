//! PostHog `/batch/` HTTP transport for anonymous usage statistics.
//!
//! Uses blocking `reqwest` (rustls-tls), no redirects, bounded timeouts, and
//! silent drop on failure. Enforces `https_only(true)` for non-loopback
//! endpoints; plain HTTP is only constructible for `127.0.0.1` in tests.

use std::collections::BTreeMap;
use std::sync::mpsc;
use std::time::Duration;

use serde::Serialize;
use serde_json::Value;

use super::events::{UsageEvent, MAX_BATCH_EVENTS};

pub const DEFAULT_POSTHOG_HOST: &str = "https://us.i.posthog.com";
pub const FLUSH_TIMEOUT: Duration = Duration::from_secs(5);
pub const QUIT_FLUSH_TIMEOUT: Duration = Duration::from_secs(2);

/// Transport port for flushing anonymous usage events, injected through `AppOptions`.
pub trait UsageSink: Send + Sync {
    /// Whether this sink is configured to send events.
    fn is_enabled(&self) -> bool;
    /// Target host URL (for `rakumux usage-stats status` / `show`).
    fn host(&self) -> &str;
    /// Send a batch of events for `install_id` within `timeout`.
    /// Returns `true` on success, `false` on error (silent drop).
    fn send_batch(&self, install_id: &str, events: &[UsageEvent], timeout: Duration) -> bool;
}

/// Safe no-op sink used in tests that do not exercise usage transport.
#[cfg(test)]
#[derive(Debug, Default)]
pub struct NoopUsageSink;

#[cfg(test)]
impl UsageSink for NoopUsageSink {
    fn is_enabled(&self) -> bool {
        false
    }

    fn host(&self) -> &str {
        DEFAULT_POSTHOG_HOST
    }

    fn send_batch(&self, _install_id: &str, _events: &[UsageEvent], _timeout: Duration) -> bool {
        true
    }
}

/// Standard PostHog `/batch/` JSON payload.
#[derive(Debug, Serialize)]
struct PostHogBatchPayload<'a> {
    api_key: &'a str,
    batch: Vec<PostHogEvent<'a>>,
}

#[derive(Debug, Serialize)]
struct PostHogEvent<'a> {
    event: &'a str,
    distinct_id: &'a str,
    timestamp: &'a str,
    properties: &'a BTreeMap<String, Value>,
}

/// Real PostHog `/batch/` HTTP sink.
#[derive(Debug, Clone)]
pub struct PostHogUsageSink {
    host: String,
    batch_url: String,
    api_key: Option<String>,
    https_only: bool,
}

impl PostHogUsageSink {
    /// Resolve PostHog host and API key from runtime env vars or compile-time
    /// `option_env!`. Never logs or prints the API key.
    pub fn from_env() -> Self {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    pub fn from_lookup(var: impl Fn(&str) -> Option<String>) -> Self {
        let api_key = var("RAKUMUX_POSTHOG_API_KEY")
            .filter(|v| !v.trim().is_empty())
            .or_else(|| {
                option_env!("RAKUMUX_POSTHOG_API_KEY")
                    .map(str::to_string)
                    .filter(|v| !v.trim().is_empty())
            });
        let host = var("RAKUMUX_POSTHOG_HOST")
            .filter(|v| !v.trim().is_empty())
            .or_else(|| {
                option_env!("RAKUMUX_POSTHOG_HOST")
                    .map(str::to_string)
                    .filter(|v| !v.trim().is_empty())
            })
            .unwrap_or_else(|| DEFAULT_POSTHOG_HOST.to_string());
        Self::new(host, api_key)
    }

    /// Production constructor: enforces `https_only(true)` and rejects non-HTTPS hosts
    /// by degrading safely to a no-op.
    pub fn new(host: String, api_key: Option<String>) -> Self {
        let host = host.trim().trim_end_matches('/').to_string();
        let valid_https = host.starts_with("https://");
        let api_key = if valid_https {
            api_key.filter(|k| !k.trim().is_empty())
        } else {
            None
        };
        let batch_url = format!("{host}/batch/");
        Self {
            host,
            batch_url,
            api_key,
            https_only: true,
        }
    }

    /// Test-only constructor allowing plain HTTP exclusively to `127.0.0.1`
    /// (or `[::1]`) for real loopback HTTP tests without mocks.
    #[cfg(test)]
    pub fn for_loopback_test(host: String, api_key: String) -> Self {
        let host = host.trim().trim_end_matches('/').to_string();
        assert!(
            host.starts_with("http://127.0.0.1:")
                || host == "http://127.0.0.1"
                || host.starts_with("http://[::1]:"),
            "loopback test sink only permits http://127.0.0.1 or http://[::1], got {host}"
        );
        let batch_url = format!("{host}/batch/");
        Self {
            host,
            batch_url,
            api_key: Some(api_key),
            https_only: false,
        }
    }

    fn post_once(
        &self,
        api_key: &str,
        install_id: &str,
        events: &[UsageEvent],
        timeout: Duration,
    ) -> bool {
        let payload = PostHogBatchPayload {
            api_key,
            batch: events
                .iter()
                .map(|event| PostHogEvent {
                    event: &event.event,
                    distinct_id: install_id,
                    timestamp: &event.timestamp,
                    properties: &event.properties,
                })
                .collect(),
        };
        let Ok(body) = serde_json::to_vec(&payload) else {
            return false;
        };
        let url = self.batch_url.clone();
        let https_only = self.https_only;

        // Run blocking reqwest on a dedicated OS thread so this never panics
        // when called from inside a Tokio runtime (async main or tokio::test)
        // and enforces a strict wall-clock cap (e.g. 2 s on quit).
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("rakumux-usage-post".into())
            .spawn(move || {
                let ok = send_http(&url, body, https_only, timeout);
                let _ = tx.send(ok);
            });
        if spawned.is_err() {
            return false;
        }
        let wait = timeout + Duration::from_millis(200);
        rx.recv_timeout(wait).unwrap_or(false)
    }
}

fn send_http(url: &str, body: Vec<u8>, https_only: bool, timeout: Duration) -> bool {
    let client = match reqwest::blocking::Client::builder()
        .user_agent(concat!("rakumux/", env!("CARGO_PKG_VERSION")))
        .https_only(https_only)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(timeout)
        .timeout(timeout)
        .build()
    {
        Ok(client) => client,
        Err(_) => return false,
    };
    match client
        .post(url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(body)
        .send()
    {
        Ok(response) => response.status().is_success(),
        Err(_) => false,
    }
}

impl UsageSink for PostHogUsageSink {
    fn is_enabled(&self) -> bool {
        self.api_key.is_some()
    }

    fn host(&self) -> &str {
        &self.host
    }

    fn send_batch(&self, install_id: &str, events: &[UsageEvent], timeout: Duration) -> bool {
        let Some(api_key) = self.api_key.as_deref() else {
            return true;
        };
        if events.is_empty() || install_id.is_empty() {
            return true;
        }
        let mut all_ok = true;
        for chunk in events.chunks(MAX_BATCH_EVENTS) {
            if !self.post_once(api_key, install_id, chunk, timeout) {
                all_ok = false;
                break;
            }
        }
        all_ok
    }
}
