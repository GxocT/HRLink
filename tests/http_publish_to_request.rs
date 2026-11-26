use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use hrlink::args::TopLevelCmd;
use ntest::timeout;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

use common::headless_thread;
mod common;

/// Every slow-dummy fixture uses this band with `bpm_speed = 0.2`, so the source steps one BPM
/// every 5 seconds. Poll windows below stay well under that interval.
const LOW_BPM: u16 = 86;
const HIGH_BPM: u16 = 88;

fn test_config(config: &str) -> PathBuf {
    PathBuf::from(format!("tests/test_configs/{config}"))
}

/// Reads a test config as TOML, so the config files stay the only place its ports are written.
fn read_config(config: &str) -> toml::Table {
    let text = std::fs::read_to_string(test_config(config))
        .unwrap_or_else(|e| panic!("failed to read {config}: {e}"));
    toml::from_str(&text).unwrap_or_else(|e| panic!("failed to parse {config}: {e}"))
}

fn table_in<'a>(config: &str, table: &'a toml::Table, name: &str) -> &'a toml::Table {
    table
        .get(name)
        .and_then(toml::Value::as_table)
        .unwrap_or_else(|| panic!("no [{name}] table in {config}"))
}

/// The endpoint and single live path a fixture's `http.url` describes.
struct HttpTarget {
    addr: SocketAddr,
    path: String,
}

fn http_target(config: &str, table: &toml::Table) -> HttpTarget {
    let url = table_in(config, table, "http")
        .get("url")
        .and_then(toml::Value::as_str)
        .unwrap_or_else(|| panic!("no http.url string in {config}"));
    let (authority, path) = url
        .split_once('/')
        .unwrap_or_else(|| panic!("http.url {url:?} in {config} should hold /path"));
    let addr = authority
        .parse()
        .unwrap_or_else(|e| panic!("bad http address {authority} in {config}: {e}"));
    HttpTarget {
        addr,
        path: format!("/{path}"),
    }
}

/// Starts the app headless in its own thread, and returns the shutdown handle together with the
/// loopback HTTP endpoint being tested. Every fixture selects the dummy heart-rate source.
fn start_app(config: &str) -> (CancellationToken, std::thread::JoinHandle<()>, HttpTarget) {
    let settings = read_config(config);
    let arg_config = TopLevelCmd {
        config_override: Some(test_config(config)),
        config_required: true,
        no_save: true,
        subcommands: None,
        skip_prompts: true,
    };
    let parent_token = CancellationToken::new();
    let app_token = parent_token.clone();
    let app_thread = std::thread::spawn(move || {
        let _ = headless_thread(arg_config, app_token);
    });
    let http = http_target(config, &settings);
    (parent_token, app_thread, http)
}

async fn wait_for_listener(addr: SocketAddr, what: &str) -> SocketAddr {
    for _ in 0..80 {
        if TcpStream::connect(addr).await.is_ok() {
            return addr;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("no {what} listening on {addr} within 8s");
}

/// One HTTP exchange, using a raw TCP write half so that malformed requests can be sent
/// exactly as written. Shutting the write half down makes a truncated request close promptly
/// instead of waiting for the server's read timeout.
async fn http_exchange(addr: SocketAddr, request: impl AsRef<[u8]>) -> Vec<u8> {
    let mut stream = TcpStream::connect(addr)
        .await
        .unwrap_or_else(|e| panic!("connecting to the HTTP server at {addr} failed: {e}"));
    stream.set_nodelay(true).expect("setting nodelay failed");
    let _ = stream.write_all(request.as_ref()).await;
    let _ = stream.shutdown().await;
    let mut response = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(4), stream.read_to_end(&mut response)).await;
    response
}

fn get_request(path: &str) -> Vec<u8> {
    format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").into_bytes()
}

/// The status code from the status line, or None when the server closed without replying.
fn status_code(response: &[u8]) -> Option<u16> {
    let head = String::from_utf8_lossy(response).into_owned();
    head.split("\r\n")
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
}

/// Everything after the blank line that ends the headers, which is empty for 404 and 405.
fn response_body(response: &[u8]) -> String {
    let text = String::from_utf8_lossy(response).into_owned();
    text.split("\r\n\r\n")
        .nth(1)
        .unwrap_or_default()
        .to_string()
}

/// The value of a response header, or None when the header is absent.
fn header_value(response: &[u8], name: &str) -> Option<String> {
    let head = String::from_utf8_lossy(response)
        .split("\r\n\r\n")
        .next()
        .unwrap_or_default()
        .to_string();
    for line in head.split("\r\n").skip(1) {
        let (key, value) = line.split_once(':')?;
        if key.trim().eq_ignore_ascii_case(name) {
            return Some(value.trim().to_string());
        }
    }
    None
}

fn parse_bpm(body: &str) -> u16 {
    body.trim()
        .parse::<u16>()
        .unwrap_or_else(|e| panic!("body {body:?} is not a BPM value: {e}"))
}

fn in_band(bpm: u16) -> bool {
    (LOW_BPM..=HIGH_BPM).contains(&bpm)
}

/// Polls the HTTP endpoint every 250 ms, the way a live consumer would, and returns the sequence of
/// bodies. The connection is only closed after the app has been cancelled.
async fn poll_http(target: &HttpTarget, polls: u32, interval: Duration) -> Vec<String> {
    let mut bodies = Vec::new();
    let mut last_error = String::new();
    for _ in 0..polls {
        let response = tokio::time::timeout(
            Duration::from_secs(2),
            http_exchange(target.addr, get_request(&target.path)),
        )
        .await;
        match response {
            Ok(response) => {
                let body = response_body(&response);
                if status_code(&response) == Some(200) {
                    bodies.push(body.trim().to_string());
                    last_error.clear();
                } else {
                    let text = String::from_utf8_lossy(&response).into_owned();
                    last_error = format!("bad status: {text:?}");
                }
            }
            Err(_elapsed) => last_error = "HTTP request timed out".to_string(),
        }
        tokio::time::sleep(interval).await;
    }
    assert!(
        !bodies.is_empty(),
        "no 200 reply from {}: {last_error}",
        target.addr
    );
    bodies
}

/// Polls until the dummy source's first value appears. Until the first dummy tick the server
/// answers 0, which is the only value allowed outside the band.
async fn wait_for_band_value(target: &HttpTarget) -> u16 {
    let mut last = String::new();
    for _ in 0..60 {
        let response = http_exchange(target.addr, get_request(&target.path)).await;
        if status_code(&response) == Some(200) {
            let body = response_body(&response);
            last = body.trim().to_string();
            if let Ok(bpm) = last.parse::<u16>()
                && in_band(bpm)
            {
                return bpm;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("no dummy heart rate value served within 6s: last body {last:?}");
}

/// Polls `polls` times and asserts what the slow dummy source guarantees over a window shorter
/// than its 5 s update interval: every served value lies in the configured band, at most one
/// update lands inside the window (so at most two values, adjacent because the dummy steps by
/// one), and the held value answers at least `min_modal` of the polls. Returns that held value.
async fn poll_band_and_hold(
    target: &HttpTarget,
    polls: u32,
    interval: Duration,
    min_modal: usize,
) -> u16 {
    let bodies = poll_http(target, polls, interval).await;
    let values: Vec<u16> = bodies.iter().map(|body| parse_bpm(body)).collect();
    for (index, value) in values.iter().enumerate() {
        assert!(
            in_band(*value),
            "poll {index} served {value}, outside the dummy band {LOW_BPM}..={HIGH_BPM}: {values:?}"
        );
    }
    let mut counts: Vec<(u16, usize)> = Vec::new();
    for value in &values {
        match counts.iter_mut().find(|(seen, _)| seen == value) {
            Some(entry) => entry.1 += 1,
            None => counts.push((*value, 1)),
        }
    }
    assert!(
        counts.len() <= 2,
        "more than one dummy update happened within the poll window: {values:?}"
    );
    if counts.len() == 2 {
        assert_eq!(
            counts[0].0.abs_diff(counts[1].0),
            1,
            "the dummy source only steps by 1: {values:?}"
        );
    }
    let (modal, count) = counts
        .iter()
        .max_by_key(|(_, count)| *count)
        .expect("at least one poll body");
    assert!(
        *count >= min_modal,
        "the held value {modal} answered only {count} of {} polls: {values:?}",
        values.len()
    );
    *modal
}

/// Waits until a fresh HTTP poll and the heart rate file agree on one dummy value, and returns
/// that value with the file contents that matched it. Both consume the same broadcast, so they
/// converge long before the next 5 s update. The file holds only the BPM integer.
async fn wait_for_http_file_agreement(target: &HttpTarget, bpm_file: &str) -> (u16, String) {
    let mut last_file = String::new();
    for _ in 0..40 {
        let response = http_exchange(target.addr, get_request(&target.path)).await;
        if status_code(&response) != Some(200) {
            tokio::time::sleep(Duration::from_millis(150)).await;
            continue;
        }
        let value = parse_bpm(&response_body(&response));
        match tokio::fs::read_to_string(bpm_file).await {
            Ok(contents) => {
                last_file = contents;
                let file_bpm = last_file.trim().parse::<u16>();
                if file_bpm == Ok(value) && in_band(value) {
                    return (value, last_file);
                }
            }
            Err(_missing) => {}
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    panic!("HTTP value and {bpm_file} never agreed within 6s: file {last_file:?}");
}

/// Asserts a file holds exactly one base-10 integer and nothing else, not even a newline.
fn assert_single_integer(contents: &str, path: &str) {
    assert!(
        contents.lines().count() == 1 && !contents.contains('\n'),
        "{path} should hold one value with no extra line: {contents:?}"
    );
    contents
        .parse::<u64>()
        .unwrap_or_else(|e| panic!("{path} should hold an integer, got {contents:?}: {e}"));
}

/// Waits until the bpm file, the RR file and a fresh poll all describe the same dummy value. The
/// actor rewrites both files in one update, so a value that explains the bpm file also explains the
/// RR file; a 5 s dummy step landing mid-read is simply retried.
async fn wait_for_both_files_and_http(
    target: &HttpTarget,
    bpm_file: &str,
    rr_file: &str,
) -> (u16, String, String) {
    let mut last = String::new();
    for _ in 0..40 {
        let Ok(bpm_contents) = tokio::fs::read_to_string(bpm_file).await else {
            last = format!("no {bpm_file} yet");
            tokio::time::sleep(Duration::from_millis(150)).await;
            continue;
        };
        let Ok(rr_contents) = tokio::fs::read_to_string(rr_file).await else {
            last = format!("bpm {bpm_contents:?}, no {rr_file} yet");
            tokio::time::sleep(Duration::from_millis(150)).await;
            continue;
        };
        last = format!("bpm file {bpm_contents:?}, rr file {rr_contents:?}");
        let Some(value) = bpm_contents.trim().parse::<u16>().ok() else {
            tokio::time::sleep(Duration::from_millis(150)).await;
            continue;
        };
        let Some(rr) = rr_contents.trim().parse::<u128>().ok() else {
            tokio::time::sleep(Duration::from_millis(150)).await;
            continue;
        };
        // The dummy source derives its interval from the BPM it is holding (src/heart_rate/dummy.rs).
        let expected_rr = Duration::from_secs_f32(60.0 / f32::from(value)).as_millis();
        if !in_band(value) || rr != expected_rr {
            tokio::time::sleep(Duration::from_millis(150)).await;
            continue;
        }
        let response = http_exchange(target.addr, get_request(&target.path)).await;
        let served = if status_code(&response) == Some(200) {
            response_body(&response).trim().parse::<u16>().ok()
        } else {
            None
        };
        if served == Some(value) {
            return (value, bpm_contents, rr_contents);
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    panic!("the bpm file, the RR file and a fresh poll never agreed within 6s: {last}");
}

/// Cancels the app and waits for it to finish.
async fn shut_down(cancel_handle: CancellationToken, app_thread: std::thread::JoinHandle<()>) {
    cancel_handle.cancel();
    tokio::time::sleep(Duration::from_millis(400)).await;
    let _ = app_thread.join();
}

async fn remove_if_present(path: &str) {
    let _ = tokio::fs::remove_file(path).await;
}

/// 5.1
/// The HTTP server answers a plain GET request, and the value it serves
/// changes while the app is running.
#[test_log::test(tokio::test)]
#[ignore = "runs one app instance at a time"]
#[timeout(25000)]
async fn dummy_source_serves_live_heart_rate_values() {
    let (cancel_handle, app_thread, http) = start_app("http_dummy_source.toml");
    wait_for_listener(http.addr, "HTTP server").await;

    let bodies = poll_http(&http, 8, Duration::from_millis(250)).await;
    let values: Vec<u16> = bodies.iter().map(|body| parse_bpm(body)).collect();
    // This dummy sweeps one BPM every 0.5 s between 86 and 88, so the served values land
    // in that range and move while the client keeps polling. Only before the first dummy tick
    // may a poll still read 0.
    let live: Vec<u16> = values.iter().copied().filter(|bpm| in_band(*bpm)).collect();
    assert!(
        live.len() >= 4,
        "the dummy source value was never served: {values:?}"
    );
    assert!(
        live.windows(2).any(|pair| pair[0] != pair[1]),
        "the served value never changed while polling: {values:?}"
    );

    shut_down(cancel_handle, app_thread).await;
}

/// 2.3
/// With `http.enabled = false` the app never binds its configured address, so nothing
/// answers there while the rest of the app runs.
#[test_log::test(tokio::test)]
#[ignore = "runs one app instance at a time"]
#[timeout(20000)]
async fn disabled_http_never_listens_on_the_configured_address() {
    let (cancel_handle, app_thread, http) = start_app("http_disabled.toml");

    for _ in 0..8 {
        assert!(
            TcpStream::connect(http.addr).await.is_err(),
            "the disabled publisher must not listen on {}",
            http.addr
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }

    shut_down(cancel_handle, app_thread).await;
}

/// 5.2
/// The server publishes the app's live heart rate with the headers a polling client reads, and it is
/// the same single integer the heart rate file holds.
#[test_log::test(tokio::test)]
#[ignore = "runs one app instance at a time"]
#[timeout(30000)]
async fn serves_the_live_value_and_matches_the_heart_rate_file() {
    let bpm_file = "tests/output/http_fed_bpm";
    let rr_file = "tests/output/http_fed_rr";
    remove_if_present(bpm_file).await;
    remove_if_present(rr_file).await;
    let (cancel_handle, app_thread, http) = start_app("http_serves_fed_bpm.toml");
    wait_for_listener(http.addr, "HTTP server").await;

    let response = http_exchange(http.addr, get_request(&http.path)).await;
    assert_eq!(status_code(&response), Some(200), "response: {response:?}");
    assert_eq!(
        header_value(&response, "Content-Type").as_deref(),
        Some("text/plain; charset=utf-8"),
        "response: {response:?}"
    );
    assert_eq!(
        header_value(&response, "Cache-Control").as_deref(),
        Some("no-store"),
        "response: {response:?}"
    );
    let body = response_body(&response);
    let content_length = body.len().to_string();
    assert_eq!(
        header_value(&response, "Content-Length").as_deref(),
        Some(content_length.as_str()),
        "response: {response:?}"
    );
    parse_bpm(&body); // the body is a single integer even before the first dummy tick

    let (value, contents) = wait_for_http_file_agreement(&http, bpm_file).await;
    // The heart rate file holds only that value: this fork writes the RR interval to its own file,
    // so the number the server published came from the live reading and not from the file.
    assert_single_integer(&contents, bpm_file);
    assert_eq!(
        contents,
        value.to_string(),
        "heart rate file contents: {contents:?}"
    );

    shut_down(cancel_handle, app_thread).await;
}

/// add-rr-file-output 3.2
/// With both outputs enabled, the RR interval goes to its own file: the heart rate file holds one
/// integer with no newline at all, the RR file holds one integer, and the value served over HTTP is
/// that same integer rather than a two-line reading.
#[test_log::test(tokio::test)]
#[ignore = "runs one app instance at a time"]
#[timeout(30000)]
async fn writes_the_rr_interval_to_its_own_file() {
    let bpm_file = "tests/output/http_rr_file_bpm";
    let rr_file = "tests/output/http_rr_file_rr";
    remove_if_present(bpm_file).await;
    remove_if_present(rr_file).await;
    let (cancel_handle, app_thread, http) = start_app("http_rr_file.toml");
    wait_for_listener(http.addr, "HTTP server").await;

    // The helper only returns once the two files and a fresh poll describe one dummy value, with
    // the RR file holding the interval the dummy source derives from that BPM.
    let (value, bpm_contents, rr_contents) =
        wait_for_both_files_and_http(&http, bpm_file, rr_file).await;
    assert_single_integer(&bpm_contents, bpm_file);
    assert_single_integer(&rr_contents, rr_file);
    assert_eq!(
        bpm_contents,
        value.to_string(),
        "bpm file: {bpm_contents:?}"
    );
    let expected_rr = Duration::from_secs_f32(60.0 / f32::from(value)).as_millis();
    assert_eq!(
        rr_contents,
        expected_rr.to_string(),
        "the RR file should hold the {value} BPM reading's interval: {rr_contents:?}"
    );

    // The body is the served value with its usual single trailing newline, so the integer it
    // carries is exactly the one in the bpm file.
    let response = http_exchange(http.addr, get_request(&http.path)).await;
    assert_eq!(status_code(&response), Some(200), "response: {response:?}");
    assert_eq!(
        response_body(&response).trim(),
        bpm_contents,
        "the served value and {bpm_file} disagree: {response:?}"
    );

    shut_down(cancel_handle, app_thread).await;
}

/// 5.3
/// Only the single configured path serves the value: the former aliases are unknown paths
/// answered with 404, other paths are not found, and methods the spec does not use are refused.
#[test_log::test(tokio::test)]
#[ignore = "runs one app instance at a time"]
#[timeout(30000)]
async fn serves_the_value_only_on_the_configured_path() {
    let (cancel_handle, app_thread, http) = start_app("http_paths.toml");
    wait_for_listener(http.addr, "HTTP server").await;
    assert_eq!(
        http.path, "/game",
        "the fixture should publish a custom path"
    );
    wait_for_band_value(&http).await;

    // Poll the configured path back to back; the held dummy value makes the polls agree, but
    // a step landing between two requests is retried.
    let mut last_bodies = Vec::new();
    let mut served = None;
    for _ in 0..8 {
        let mut bodies = Vec::new();
        for _ in 0..3 {
            let response = http_exchange(http.addr, get_request(&http.path)).await;
            assert_eq!(
                status_code(&response),
                Some(200),
                "{} response: {response:?}",
                http.path
            );
            bodies.push(response_body(&response));
        }
        last_bodies = bodies.clone();
        if bodies.windows(2).all(|pair| pair[0] == pair[1]) {
            let value = parse_bpm(&bodies[0]);
            assert!(
                in_band(value),
                "served value {value} is outside the dummy band: {bodies:?}"
            );
            served = Some(value);
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let served = served
        .unwrap_or_else(|| panic!("the configured path never served one value: {last_bodies:?}"));
    assert!(
        last_bodies
            .iter()
            .all(|body| body.as_str() == last_bodies[0].as_str()),
        "the configured path served different bodies: {last_bodies:?}"
    );

    // The former aliases are just unknown paths now: they answer 404 with no value.
    for path in ["/bpm.txt", "/bpm", "/", "/heart-rate", "/index.html"] {
        let response = http_exchange(http.addr, get_request(path)).await;
        assert_eq!(
            status_code(&response),
            Some(404),
            "{path} response: {response:?}"
        );
        assert!(
            response_body(&response).is_empty(),
            "{path} sent a body: {response:?}"
        );
    }

    for method in ["POST", "PUT", "DELETE"] {
        let request = format!("{method} /game HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n");
        let response = http_exchange(http.addr, request.as_bytes()).await;
        assert_eq!(
            status_code(&response),
            Some(405),
            "{method} response: {response:?}"
        );
        assert!(
            response_body(&response).is_empty(),
            "{method} sent a body: {response:?}"
        );
    }

    // The configured path still serves the live value after the refused requests.
    let after = parse_bpm(&response_body(
        &http_exchange(http.addr, get_request(&http.path)).await,
    ));
    assert!(
        in_band(after) && after.abs_diff(served) <= 1,
        "the value jumped from {served} to {after} across the refused requests"
    );

    shut_down(cancel_handle, app_thread).await;
}

/// 5.2
/// The value served is the app's current value: a held value keeps answering on every poll,
/// every value is published without filtering, and only consecutive dummy values appear.
/// The exact 0-before / 0-after-disconnect semantics live in `src/http/mod.rs`'s unit tests.
#[test_log::test(tokio::test)]
#[ignore = "runs one app instance at a time"]
#[timeout(30000)]
async fn holds_the_current_value_on_every_poll() {
    let (cancel_handle, app_thread, http) = start_app("http_value_semantics.toml");
    wait_for_listener(http.addr, "HTTP server").await;
    let started = wait_for_band_value(&http).await;

    let held = poll_band_and_hold(&http, 8, Duration::from_millis(250), 4).await;
    assert!(
        held.abs_diff(started) <= 1,
        "the value moved from {started} to {held} during one poll window"
    );

    shut_down(cancel_handle, app_thread).await;
}

/// 5.5
/// Serving the value does not need the heart rate file, the RR file or session logging.
#[test_log::test(tokio::test)]
#[ignore = "runs one app instance at a time"]
#[timeout(30000)]
async fn serves_the_current_value_with_file_logging_disabled() {
    let bpm_file = "tests/output/http_no_files_bpm";
    let rr_file = "tests/output/http_no_files_rr";
    remove_if_present(bpm_file).await;
    remove_if_present(rr_file).await;
    let (cancel_handle, app_thread, http) = start_app("http_no_files.toml");
    wait_for_listener(http.addr, "HTTP server").await;
    wait_for_band_value(&http).await;

    poll_band_and_hold(&http, 8, Duration::from_millis(250), 4).await;

    for (name, path) in [("heart rate file", bpm_file), ("RR file", rr_file)] {
        assert!(
            !std::path::Path::new(path).exists(),
            "{name} {path} appeared even though its write switch was disabled"
        );
    }

    shut_down(cancel_handle, app_thread).await;
}

/// 5.2 verification
/// A sustained polling session keeps working, malformed and unused requests do not disturb the
/// server, and the other threads keep running through them.
#[test_log::test(tokio::test)]
#[ignore = "runs one app instance at a time"]
#[timeout(45000)]
async fn sustains_polling_and_ignores_malformed_and_unused_requests() {
    let bpm_file = "tests/output/http_bad_requests_bpm";
    remove_if_present(bpm_file).await;
    let (cancel_handle, app_thread, http) = start_app("http_bad_requests.toml");
    wait_for_listener(http.addr, "HTTP server").await;
    wait_for_band_value(&http).await;

    let held = poll_band_and_hold(&http, 10, Duration::from_millis(250), 5).await;

    // Malformed requests are answered with nothing: the connection is closed silently.
    for (name, request) in [
        ("garbage line", b"GARBAGE-LINE-WITHOUT-CRLF".to_vec()),
        ("empty connection", Vec::new()),
        ("truncated request", b"GET /bpm HTTP/1.1".to_vec()),
        ("oversized request", vec![b'X'; 12_000]),
    ] {
        let response = http_exchange(http.addr, &request).await;
        assert!(
            status_code(&response).is_none(),
            "{name} was answered with a response: {response:?}"
        );
    }

    // A method the spec does not use is refused with an empty body.
    let response = http_exchange(
        http.addr,
        b"POST /bpm HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 3\r\n\r\nabc",
    )
    .await;
    assert_eq!(
        status_code(&response),
        Some(405),
        "POST response: {response:?}"
    );
    assert!(
        response_body(&response).is_empty(),
        "POST sent a body: {response:?}"
    );

    // The server still serves the live value afterwards, still within one dummy step.
    let after = parse_bpm(&response_body(
        &http_exchange(http.addr, get_request(&http.path)).await,
    ));
    assert!(
        in_band(after) && after.abs_diff(held) <= 1,
        "the value jumped from {held} to {after} across the malformed requests"
    );

    // The heart rate file followed the same broadcasts and agrees with a fresh poll.
    let (agreed, _contents) = wait_for_http_file_agreement(&http, bpm_file).await;
    assert!(
        agreed.abs_diff(after) <= 1,
        "the heart rate file value {agreed} diverged from the served value {after}"
    );

    shut_down(cancel_handle, app_thread).await;
}
