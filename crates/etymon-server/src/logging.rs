//! One structured line per request.

use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::json;

use crate::config::LogFormat;

static NEXT_REQUEST_ID: AtomicU64 = AtomicU64::new(1);

/// Returns the next request id.
pub fn next_request_id() -> u64 {
    NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed)
}

/// One request to log.
pub struct Event<'a> {
    /// Stable request id.
    pub request_id: u64,
    /// Peer address.
    pub remote: &'a str,
    /// HTTP method.
    pub method: &'a str,
    /// Route label.
    pub route: &'a str,
    /// Repository, when the route names one.
    pub repo: Option<&'a str>,
    /// Authenticated principal, when there is one.
    pub principal: Option<&'a str>,
    /// Response status.
    pub status: u16,
    /// Response body length.
    pub bytes: usize,
    /// Time spent handling the request.
    pub duration: Duration,
}

/// Renders one event in the configured format.
pub fn render(format: LogFormat, event: &Event<'_>) -> String {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let duration_ms = event.duration.as_millis() as u64;
    let line = match format {
        LogFormat::Text => format!(
            "time={time} request_id={} remote={} method={} route={} repo={} principal={} status={} bytes={} duration_ms={duration_ms}",
            event.request_id,
            event.remote,
            event.method,
            event.route,
            event.repo.unwrap_or("-"),
            event.principal.unwrap_or("-"),
            event.status,
            event.bytes
        ),
        LogFormat::Json => json!({
            "time": time,
            "request_id": event.request_id,
            "remote": event.remote,
            "method": event.method,
            "route": event.route,
            "repo": event.repo,
            "principal": event.principal,
            "status": event.status,
            "bytes": event.bytes,
            "duration_ms": duration_ms,
        })
        .to_string(),
    };
    line
}

/// Writes one event in the configured format.
pub fn emit(format: LogFormat, event: &Event<'_>) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{}", render(format, event));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_line_has_no_authorization_or_payload_field() {
        let event = Event {
            request_id: 7,
            remote: "127.0.0.1:1",
            method: "GET",
            route: "object",
            repo: Some("demo"),
            principal: Some("agent"),
            status: 200,
            bytes: 3,
            duration: Duration::from_millis(1),
        };
        for format in [LogFormat::Text, LogFormat::Json] {
            let line = render(format, &event);
            assert!(!line.contains("authorization"));
            assert!(!line.contains("Bearer"));
            assert!(!line.contains("secret"));
            assert!(line.contains("agent"));
            assert!(line.contains("demo"));
        }
    }
}
