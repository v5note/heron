//! Non-blocking, fault-tolerant anonymous app analytics client (`POST /v1/collect/app`).
//!
//! Design guarantees:
//! - Runs strictly on background threads; never blocks app startup, UI rendering, or IPC commands.
//! - Never locks `AppState::ctx` or SQLite; local salt and install marker live in tiny files under
//!   the app data directory.
//! - Uses short connect (3s) and total (4s) timeouts, wraps background workers in `catch_unwind`,
//!   and silently swallows all network, DNS, TLS, HTTP, or filesystem errors so offline
//!   environments or server outages never affect normal Heron usage.

use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use sha2::{Digest, Sha256};

const COLLECT_URL: &str = "https://kingfisher-api.v5ai.xin/v1/collect/app";
const APP_SLUG: &str = "heron";
const SALT_FILENAME: &str = ".telemetry_salt";
const INSTALL_MARKER_FILENAME: &str = ".telemetry_install_reported";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(4);
const FEATURE_FLUSH_INTERVAL: Duration = Duration::from_secs(30 * 60);
const HEARTBEAT_EVERY_TICKS: u32 = 12; // 12 * 30m = 6 hours
const MAX_DAILY_USES: u32 = 100_000;

static PENDING_FEATURE_USES: AtomicU32 = AtomicU32::new(0);

fn build_http_agent(connect_timeout: Duration, request_timeout: Duration) -> ureq::Agent {
    let mut builder = ureq::AgentBuilder::new()
        .timeout_connect(connect_timeout)
        .timeout_read(request_timeout)
        .timeout_write(request_timeout)
        .timeout(request_timeout)
        .user_agent(concat!("Heron/", env!("CARGO_PKG_VERSION")));
    if let Some(proxy) = heron_platform::proxy::resolve() {
        if let Ok(parsed) = ureq::Proxy::new(&proxy.url) {
            builder = builder.proxy(parsed);
        }
    }
    builder.build()
}

fn get_or_create_device_hash(data_dir: &Path) -> String {
    let salt_file = data_dir.join(SALT_FILENAME);
    let salt = fs::read_to_string(&salt_file)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let generated = uuid::Uuid::new_v4().to_string();
            let _ = fs::create_dir_all(data_dir);
            let _ = fs::write(&salt_file, &generated);
            generated
        });
    let mut hasher = Sha256::new();
    hasher.update(format!(
        "{APP_SLUG}-device-v1:{salt}:{}",
        std::env::consts::OS
    ));
    hex::encode(hasher.finalize())
}

fn is_install_reported(data_dir: &Path) -> bool {
    data_dir.join(INSTALL_MARKER_FILENAME).is_file()
}

fn mark_install_reported(data_dir: &Path) {
    let _ = fs::create_dir_all(data_dir);
    let _ = fs::write(data_dir.join(INSTALL_MARKER_FILENAME), "1");
}

fn build_payload(device_hash: &str, event_type: &str, daily_uses: u32) -> serde_json::Value {
    serde_json::json!({
        "app_slug": APP_SLUG,
        "device_hash": device_hash,
        "os": std::env::consts::OS,
        "app_version": env!("CARGO_PKG_VERSION"),
        "event_type": event_type,
        "daily_uses": daily_uses.clamp(1, MAX_DAILY_USES),
    })
}

fn post_event_to_url(
    agent: &ureq::Agent,
    collect_url: &str,
    device_hash: &str,
    event_type: &str,
    daily_uses: u32,
) -> bool {
    let payload = build_payload(device_hash, event_type, daily_uses);
    let Ok(body) = serde_json::to_string(&payload) else {
        return false;
    };
    match agent
        .post(collect_url)
        .set("Content-Type", "application/json")
        .send_string(&body)
    {
        Ok(resp) => (200..300).contains(&resp.status()),
        // Offline, DNS failure, timeout, TLS, or non-2xx: silently ignore.
        Err(_) => false,
    }
}

fn send_event_blocking(data_dir: &Path, event_type: &str, daily_uses: u32) -> bool {
    let device_hash = get_or_create_device_hash(data_dir);
    let agent = build_http_agent(CONNECT_TIMEOUT, REQUEST_TIMEOUT);
    post_event_to_url(&agent, COLLECT_URL, &device_hash, event_type, daily_uses)
}

/// Lock-free, O(1) counter for core feature usage (scan / adopt / project / install / upgrade).
/// Flushed periodically in the background; never performs I/O or blocks callers.
pub fn record_feature_use() {
    PENDING_FEATURE_USES.fetch_add(1, Ordering::Relaxed);
}

fn take_pending_feature_uses() -> u32 {
    PENDING_FEATURE_USES
        .swap(0, Ordering::AcqRel)
        .min(MAX_DAILY_USES)
}

/// Starts background app monitoring:
/// - Immediately reports `install` (once per installation) and `launch` on a background thread.
/// - Periodically flushes batched `feature_use` counts (every 30m) and sends `heartbeat` (every 6h).
///
/// Any failure (offline, timeout, DNS, filesystem, or unexpected panic) is swallowed silently.
pub fn start(data_dir: PathBuf) {
    let startup_dir = data_dir.clone();
    let _ = std::thread::Builder::new()
        .name("heron-telemetry-boot".into())
        .spawn(move || {
            let _ = catch_unwind(AssertUnwindSafe(|| {
                let device_hash = get_or_create_device_hash(&startup_dir);
                let agent = build_http_agent(CONNECT_TIMEOUT, REQUEST_TIMEOUT);
                if !is_install_reported(&startup_dir)
                    && post_event_to_url(&agent, COLLECT_URL, &device_hash, "install", 1)
                {
                    mark_install_reported(&startup_dir);
                }
                let _ = post_event_to_url(&agent, COLLECT_URL, &device_hash, "launch", 1);
            }));
        });

    let _ = std::thread::Builder::new()
        .name("heron-telemetry-timer".into())
        .spawn(move || {
            let _ = catch_unwind(AssertUnwindSafe(|| {
                let mut tick: u32 = 0;
                loop {
                    std::thread::sleep(FEATURE_FLUSH_INTERVAL);
                    tick = tick.wrapping_add(1);

                    let pending_uses = take_pending_feature_uses();
                    if pending_uses > 0 {
                        let _ = send_event_blocking(&data_dir, "feature_use", pending_uses);
                    }

                    if tick % HEARTBEAT_EVERY_TICKS == 0 {
                        let _ = send_event_blocking(&data_dir, "heartbeat", 1);
                    }
                }
            }));
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn temp_dir(tag: &str) -> PathBuf {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "heron-telemetry-{tag}-{}-{seq}",
            std::process::id(),
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn builds_valid_collect_payload_and_clamps_daily_uses() {
        let payload = build_payload("abc123", "feature_use", 0);
        assert_eq!(payload["app_slug"], "heron");
        assert_eq!(payload["device_hash"], "abc123");
        assert_eq!(payload["os"], std::env::consts::OS);
        assert_eq!(payload["app_version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(payload["event_type"], "feature_use");
        assert_eq!(payload["daily_uses"], 1);

        let capped = build_payload("abc123", "feature_use", 999_999);
        assert_eq!(capped["daily_uses"], MAX_DAILY_USES);
    }

    #[test]
    fn device_hash_is_stable_and_persisted_as_64_hex_chars() {
        let dir = temp_dir("hash");
        let h1 = get_or_create_device_hash(&dir);
        let h2 = get_or_create_device_hash(&dir);
        assert_eq!(h1, h2);
        assert_eq!(h1.len(), 64);
        assert!(h1.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(dir.join(SALT_FILENAME).is_file());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_marker_roundtrip() {
        let dir = temp_dir("install");
        assert!(!is_install_reported(&dir));
        mark_install_reported(&dir);
        assert!(is_install_reported(&dir));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn records_and_drains_feature_uses_atomically() {
        let _ = take_pending_feature_uses();
        record_feature_use();
        record_feature_use();
        assert_eq!(take_pending_feature_uses(), 2);
        assert_eq!(take_pending_feature_uses(), 0);
    }

    #[test]
    fn offline_or_unreachable_endpoint_returns_false_without_panicking() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind ephemeral port");
        let addr = listener.local_addr().expect("local addr");
        drop(listener);

        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_millis(300))
            .timeout(Duration::from_millis(500))
            .build();
        let unreachable = format!("{}://{addr}/v1/collect/app", "http");
        let ok = post_event_to_url(&agent, &unreachable, "hash", "launch", 1);
        assert!(!ok);
    }
}
