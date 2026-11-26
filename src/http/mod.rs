use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::broadcast::{Receiver, Sender as BSender};
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};

use crate::app::{AppUpdate, ErrorPopup};
use crate::broadcast;
use crate::errors::AppError;
use crate::settings::{HttpSettings, HttpUrlParts};

/// Maximum number of request bytes read from a client before the connection is closed.
const MAX_REQUEST_BYTES: usize = 8 * 1024;
/// Time a client gets to send a complete request before its connection is closed.
const REQUEST_READ_TIMEOUT: Duration = Duration::from_secs(5);
/// How often a replacement publisher retries its bind while the previous one is still
/// tearing down (the app's own listener, not a real conflict).
const RE_BIND_BIND_ATTEMPTS: usize = 4;
/// Pause between those retry attempts.
const RE_BIND_RETRY_PAUSE: Duration = Duration::from_millis(100);

/// What a parsed request should be answered with.
#[derive(Debug, PartialEq, Eq)]
enum Route {
    ServeValue,
    NotFound,
    MethodNotAllowed,
}

/// Splits a `METHOD PATH VERSION` request line into its method and path.
///
/// Returns `None` for anything unparseable so callers can close the connection silently.
fn parse_request_line(request_line: &str) -> Option<(&str, &str)> {
    let mut parts = request_line.split(' ');
    let method = parts.next()?;
    let path = parts.next()?;
    let version = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if method.is_empty() || !path.starts_with('/') || !matches!(version, "HTTP/1.0" | "HTTP/1.1") {
        return None;
    }
    Some((method, path))
}

/// Maps a parsed request to its route: only the single configured path answers the value,
/// every other `GET` path (the former aliases included) is `404`, and any non-`GET`
/// method is `405`.
fn dispatch(method: &str, path: &str, configured_path: &str) -> Route {
    match method {
        "GET" if path == configured_path => Route::ServeValue,
        "GET" => Route::NotFound,
        _ => Route::MethodNotAllowed,
    }
}

/// Builds the heart-rate body: exactly one integer plus one trailing newline.
fn value_body(value: u32) -> String {
    format!("{value}\n")
}

/// Formats a complete `HTTP/1.1` response with headers and body.
fn build_response(route: &Route, value: u32) -> Vec<u8> {
    let (status, reason, body) = match route {
        Route::ServeValue => (200, "OK", value_body(value)),
        Route::NotFound => (404, "Not Found", String::new()),
        Route::MethodNotAllowed => (405, "Method Not Allowed", String::new()),
    };
    format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

/// Reads request headers until `\r\n\r\n` with a size cap, a read timeout, and cancellation.
///
/// Returns the request line, or `None` when the connection should be closed without a response.
async fn read_request_line(stream: &mut TcpStream, cancel: &CancellationToken) -> Option<String> {
    let headers = async {
        let mut buf: Vec<u8> = Vec::with_capacity(256);
        let mut chunk = [0u8; 512];
        loop {
            let Ok(read) = stream.read(&mut chunk).await else {
                return None;
            };
            if read == 0 {
                // The client closed before completing its headers.
                return None;
            }
            buf.extend_from_slice(&chunk[..read]);
            if buf.len() >= MAX_REQUEST_BYTES {
                return None;
            }
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        let line_end = buf.windows(2).position(|w| w == b"\r\n")?;
        String::from_utf8(buf[..line_end].to_vec()).ok()
    };

    tokio::select! {
        result = tokio::time::timeout(REQUEST_READ_TIMEOUT, headers) => result.ok().flatten(),
        () = cancel.cancelled() => None,
    }
}

/// Answers one short-lived request and closes, matching the consumer's per-poll connections.
async fn handle_connection(
    mut stream: TcpStream,
    value: Arc<AtomicU32>,
    path: Arc<String>,
    cancel: CancellationToken,
) {
    let Some(request_line) = read_request_line(&mut stream, &cancel).await else {
        return;
    };
    let Some((method, req_path)) = parse_request_line(&request_line) else {
        debug!("Closing connection on unparseable request: {request_line:?}");
        return;
    };
    let response = build_response(
        &dispatch(method, req_path, &path),
        value.load(Ordering::Relaxed),
    );
    if let Err(err) = stream.write_all(&response).await {
        debug!("HTTP response write failed: {err}");
        return;
    }
    if let Err(err) = stream.shutdown().await {
        debug!("HTTP connection shutdown failed: {err}");
    }
}

pub struct HttpPublisher {
    listener: TcpListener,
    /// The one live path: everything else answers 404.
    path: Arc<String>,
    value: Arc<AtomicU32>,
}

impl HttpPublisher {
    /// Binds the configured address, returning the publisher and its parsed components.
    pub async fn build(settings: &HttpSettings) -> Result<(Self, HttpUrlParts), AppError> {
        let parts = HttpUrlParts::parse(&settings.url)?;
        let listener = TcpListener::bind(parts.socket_addr()).await?;
        Ok((
            Self {
                listener,
                path: Arc::new(parts.path.clone()),
                value: Arc::new(AtomicU32::new(0)),
            },
            parts,
        ))
    }

    /// Accept loop that answers polls with the latest heart rate until `cancel` fires.
    pub async fn run(
        self,
        mut rx: Receiver<AppUpdate>,
        cancel: CancellationToken,
    ) -> Result<(), AppError> {
        let Self {
            listener,
            path,
            value,
        } = self;
        info!(
            "HTTP publisher listening on {} (path {path})",
            listener.local_addr()?
        );
        loop {
            tokio::select! {
                accepted = listener.accept() => match accepted {
                    Ok((stream, _peer)) => {
                        let value = Arc::clone(&value);
                        let path = Arc::clone(&path);
                        let handler_cancel = cancel.clone();
                        tokio::spawn(async move { handle_connection(stream, value, path, handler_cancel).await });
                    }
                    Err(err) => warn!("HTTP accept failed: {err}"),
                },
                received = rx.recv() => match received {
                    Ok(AppUpdate::HeartRateStatus(status)) => {
                        value.store(u32::from(status.heart_rate_bpm), Ordering::Relaxed);
                    }
                    Ok(_) => {}
                    Err(RecvError::Lagged(missed)) => {
                        warn!("HTTP publisher missed {missed} app updates");
                    }
                    Err(RecvError::Closed) => {
                        info!("App update channel closed, stopping HTTP publisher");
                        return Ok(());
                    }
                },
                () = cancel.cancelled() => {
                    info!("Shutting down HTTP publisher!");
                    return Ok(());
                }
            }
        }
    }
}

/// Thread entry for the HTTP publisher: bind, publish the canonical URL, then serve until
/// cancelled. A bind failure is reported, never fatal: at startup as a dismissible popup
/// naming the address, and when replacing a running publisher as `HttpBindFailed` so the
/// app can restore the previous address.
pub async fn http_publish_thread(
    broadcast_tx: BSender<AppUpdate>,
    http_settings: HttpSettings,
    previous_url: Option<String>,
    cancel_token: CancellationToken,
) {
    // A replacement spawn races the previous publisher's teardown: retry the bind a few
    // times before declaring a real conflict.
    let attempts = if previous_url.is_some() {
        RE_BIND_BIND_ATTEMPTS
    } else {
        1
    };
    let mut last_error = None;
    let mut built = None;
    for attempt in 0..attempts {
        match HttpPublisher::build(&http_settings).await {
            Ok(result) => {
                built = Some(result);
                break;
            }
            Err(err) => {
                last_error = Some(err);
                if attempt + 1 < attempts {
                    tokio::time::sleep(RE_BIND_RETRY_PAUSE).await;
                }
            }
        }
    }
    let Some((publisher, parts)) = built else {
        let err = last_error.expect("a failed bind loop records its last error");
        let canonical = HttpUrlParts::parse_field(&http_settings.url)
            .map_or_else(|_| http_settings.url.clone(), |parts| parts.canonical());
        // Deliberately not `ErrorPopup::detailed` (fatal): a taken port must not cancel the
        // other actors or exit the app, so the user only dismisses a message naming the port.
        if let Some(previous_url) = previous_url {
            broadcast!(
                broadcast_tx,
                AppUpdate::HttpBindFailed {
                    failed: canonical,
                    previous: previous_url,
                }
            );
        } else {
            let message = format!("HTTP publisher could not listen on {canonical}: {err}");
            broadcast!(broadcast_tx, ErrorPopup::UserMustDismiss(message));
        }
        return;
    };

    // Sharing the URL with the UI
    broadcast!(broadcast_tx, AppUpdate::HttpReady(parts.canonical()));

    if let Err(err) = publisher.run(broadcast_tx.subscribe(), cancel_token).await {
        error!("HTTP publisher error: {err}");
        broadcast!(
            broadcast_tx,
            ErrorPopup::UserMustDismiss(format!("HTTP publisher stopped: {err}"))
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heart_rate::HeartRateStatus;
    use std::net::SocketAddr;

    #[test]
    fn parses_standard_request_lines() {
        assert_eq!(
            parse_request_line("GET /bpm HTTP/1.1"),
            Some(("GET", "/bpm"))
        );
        assert_eq!(
            parse_request_line("POST /bpm HTTP/1.1"),
            Some(("POST", "/bpm"))
        );
        assert_eq!(
            parse_request_line("GET /heart-rate HTTP/1.0"),
            Some(("GET", "/heart-rate"))
        );
    }

    #[test]
    fn rejects_unparseable_request_lines() {
        assert_eq!(parse_request_line("GARBAGE"), None);
        assert_eq!(parse_request_line("GET /bpm HTTP/2.0"), None);
        assert_eq!(parse_request_line("GET bpm HTTP/1.1"), None);
        assert_eq!(parse_request_line("GET /bpm HTTP/1.1 extra"), None);
        assert_eq!(parse_request_line(""), None);
    }

    #[test]
    fn dispatches_paths_and_methods() {
        // Only the single configured path answers; former aliases are just paths now.
        assert_eq!(dispatch("GET", "/game", "/game"), Route::ServeValue);
        assert_eq!(dispatch("GET", "/bpm.txt", "/game"), Route::NotFound);
        assert_eq!(dispatch("GET", "/bpm", "/game"), Route::NotFound);
        assert_eq!(dispatch("GET", "/", "/game"), Route::NotFound);
        assert_eq!(dispatch("GET", "/heart-rate", "/game"), Route::NotFound);
        assert_eq!(dispatch("POST", "/game", "/game"), Route::MethodNotAllowed);
        assert_eq!(dispatch("HEAD", "/game", "/game"), Route::MethodNotAllowed);
    }

    /// Mirrors what `^\d+` against the body without a trailing newline would accept.
    fn assert_single_integer(body: &str) {
        let Some(line) = body.strip_suffix('\n') else {
            panic!("body {body:?} must end with a single newline");
        };
        assert!(!line.is_empty(), "body {body:?} must contain digits");
        assert!(
            line.bytes().all(|byte| byte.is_ascii_digit()),
            "body {body:?} must contain only digits"
        );
    }

    #[test]
    fn value_body_is_a_single_integer() {
        assert_eq!(value_body(172), "172\n");
        assert_single_integer(&value_body(172));
        assert_single_integer(&value_body(0));
    }

    #[test]
    fn responses_carry_headers_and_expected_bodies() {
        let ok = String::from_utf8(build_response(&Route::ServeValue, 172))
            .expect("response must be valid UTF-8");
        let (headers, body) = ok.split_once("\r\n\r\n").expect("headers must end body");
        assert!(headers.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(headers.contains("Content-Type: text/plain; charset=utf-8\r\n"));
        assert!(headers.contains(&format!("Content-Length: {}\r\n", body.len())));
        assert!(headers.contains("Cache-Control: no-store\r\n"));
        assert_eq!(body, "172\n");
        assert_single_integer(body);

        let not_found = String::from_utf8(build_response(&Route::NotFound, 172))
            .expect("response must be valid UTF-8");
        let (headers, body) = not_found
            .split_once("\r\n\r\n")
            .expect("headers must end body");
        assert!(headers.starts_with("HTTP/1.1 404 Not Found\r\n"));
        assert!(headers.contains("Content-Length: 0\r\n"));
        assert_eq!(body, "");
        assert!(!not_found.contains("172"));

        let not_allowed = String::from_utf8(build_response(&Route::MethodNotAllowed, 172))
            .expect("response must be valid UTF-8");
        let (headers, body) = not_allowed
            .split_once("\r\n\r\n")
            .expect("headers must end body");
        assert!(headers.starts_with("HTTP/1.1 405 Method Not Allowed\r\n"));
        assert!(headers.contains("Content-Length: 0\r\n"));
        assert_eq!(body, "");
        assert!(!not_allowed.contains("172"));
    }

    /// Port 0 is a configuration error, so tests bind a probed free port instead.
    async fn free_port() -> u16 {
        let probe = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("probe listener should bind an ephemeral port");
        let port = probe
            .local_addr()
            .expect("probe should have an address")
            .port();
        drop(probe);
        port
    }

    #[tokio::test]
    async fn run_loop_serves_value_and_shuts_down() {
        let port = free_port().await;
        let settings = HttpSettings {
            enabled: true,
            url: format!("127.0.0.1:{port}/game"),
        };
        let (publisher, parts) = HttpPublisher::build(&settings)
            .await
            .expect("bind to the probed port should succeed");
        let addr = parts.socket_addr();
        let (tx, _keeper) = tokio::sync::broadcast::channel::<AppUpdate>(8);
        let cancel = CancellationToken::new();
        let run_handle = tokio::spawn(publisher.run(tx.subscribe(), cancel.clone()));

        // Before any reading is fed, the value is 0.
        let body = poll_path(addr, "/game").await;
        assert_eq!(body, "0\n");

        // The value follows the fed status.
        tx.send(AppUpdate::HeartRateStatus(HeartRateStatus {
            heart_rate_bpm: 172,
            ..Default::default()
        }))
        .expect("broadcast should accept the status");
        let mut fed_body = poll_path(addr, "/game").await;
        for _ in 0..20 {
            if fed_body == "172\n" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            fed_body = poll_path(addr, "/game").await;
        }
        assert_eq!(fed_body, "172\n");

        // With no further broadcast, the same held value answers every poll.
        for _ in 0..3 {
            assert_eq!(poll_path(addr, "/game").await, "172\n");
        }

        // A heart rate of 0 (a dropped source) is published as 0, not filtered away.
        tx.send(AppUpdate::HeartRateStatus(HeartRateStatus {
            heart_rate_bpm: 0,
            ..Default::default()
        }))
        .expect("broadcast should accept the status");
        let mut zero_body = poll_path(addr, "/game").await;
        for _ in 0..20 {
            if zero_body == "0\n" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            zero_body = poll_path(addr, "/game").await;
        }
        assert_eq!(zero_body, "0\n");

        // The former aliases are just unknown paths now: no value, and a 405 method does
        // not break the listener.
        for alias in ["/bpm.txt", "/bpm", "/"] {
            let not_found = poll_raw(addr, &format!("GET {alias} HTTP/1.1\r\n\r\n")).await;
            assert!(
                not_found.starts_with("HTTP/1.1 404 Not Found"),
                "{alias} should answer 404: {not_found:?}"
            );
            assert!(not_found.ends_with("\r\n\r\n"));
        }

        let not_allowed = poll_raw(addr, "POST /game HTTP/1.1\r\n\r\n").await;
        assert!(not_allowed.starts_with("HTTP/1.1 405 Method Not Allowed"));

        // A malformed request line gets no response, and later polls still work.
        let garbage = poll_raw(addr, "GARBAGE\r\n\r\n").await;
        assert_eq!(garbage, "");
        assert_eq!(poll_path(addr, "/game").await, "0\n");

        cancel.cancel();
        tokio::time::timeout(Duration::from_secs(3), run_handle)
            .await
            .expect("run loop should exit after cancellation")
            .expect("run task should not be cancelled")
            .expect("run loop should end without error");
    }

    /// A port another listener already holds must produce a dismissible popup naming the port,
    /// not a fatal popup (which would cancel the other actors and exit the app).
    #[tokio::test]
    async fn bind_failure_reports_port_without_being_fatal() {
        let occupied = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("test listener should hold a port");
        let port = occupied
            .local_addr()
            .expect("test listener should have an address")
            .port();

        let (tx, mut rx) = tokio::sync::broadcast::channel::<AppUpdate>(8);
        let settings = HttpSettings {
            enabled: true,
            url: format!("127.0.0.1:{port}/bpm"),
        };
        http_publish_thread(tx, settings, None, CancellationToken::new()).await;

        let received = rx
            .recv()
            .await
            .expect("bind failure should broadcast an update");
        match received {
            AppUpdate::Error(ErrorPopup::UserMustDismiss(message)) => {
                assert!(
                    message.contains(&port.to_string()),
                    "popup {message:?} should name port {port}"
                );
            }
            other => panic!("expected a dismissible error naming port {port}, got {other:?}"),
        }
    }

    /// A replacement publisher that cannot bind must broadcast `HttpBindFailed` naming both
    /// the address that failed and the previous one to restore, rather than only a popup.
    #[tokio::test]
    async fn re_bind_failure_offers_the_previous_address() {
        let occupied = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("test listener should hold a port");
        let port = occupied
            .local_addr()
            .expect("test listener should have an address")
            .port();

        let (tx, mut rx) = tokio::sync::broadcast::channel::<AppUpdate>(8);
        let settings = HttpSettings {
            enabled: true,
            url: format!("127.0.0.1:{port}/bpm"),
        };
        http_publish_thread(
            tx,
            settings,
            Some("127.0.0.1:62151/bpm".to_string()),
            CancellationToken::new(),
        )
        .await;

        let received = rx
            .recv()
            .await
            .expect("a failed re-bind should broadcast an update");
        match received {
            AppUpdate::HttpBindFailed { failed, previous } => {
                assert!(
                    failed.contains(&port.to_string()),
                    "failed {failed:?} should name port {port}"
                );
                assert_eq!(previous, "127.0.0.1:62151/bpm");
            }
            other => panic!("expected HttpBindFailed, got {other:?}"),
        }
    }

    async fn poll_path(addr: SocketAddr, path: &str) -> String {
        let response = poll_raw(addr, &format!("GET {path} HTTP/1.1\r\n\r\n")).await;
        response
            .split_once("\r\n\r\n")
            .expect("response should have headers and a body")
            .1
            .to_owned()
    }

    async fn poll_raw(addr: SocketAddr, request: &str) -> String {
        let mut stream = TcpStream::connect(addr)
            .await
            .expect("connection to the test publisher should succeed");
        stream
            .write_all(request.as_bytes())
            .await
            .expect("request should be writable");
        let mut response = Vec::new();
        stream
            .read_to_end(&mut response)
            .await
            .expect("response should be readable");
        String::from_utf8_lossy(&response).into_owned()
    }
}
