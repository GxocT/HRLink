//! The session-logging smoke test: one full dummy app run, finalized on shutdown into a
//! JSON record plus its HTML report under one stem, in a throwaway directory that is
//! never next to a user build.

use std::path::PathBuf;
use std::time::Duration;

use hrlink::args::TopLevelCmd;
use ntest::timeout;
use tokio_util::sync::CancellationToken;

use common::headless_thread;
mod common;

/// The fixture's `dir` resolves against the fixture's own directory
/// (`tests/test_configs`), so the session lands here.
const SESSION_DIR: &str = "tests/output/session_smoke";

fn start_app() -> (CancellationToken, std::thread::JoinHandle<()>) {
    let arg_config = TopLevelCmd {
        config_override: Some(PathBuf::from("tests/test_configs/session_dummy_smoke.toml")),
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
    (parent_token, app_thread)
}

fn session_files() -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut jsons = Vec::new();
    let mut htmls = Vec::new();
    if let Ok(entries) = std::fs::read_dir(SESSION_DIR) {
        for entry in entries.flatten() {
            let path = entry.path();
            match path.extension().and_then(|ext| ext.to_str()) {
                Some("json") => jsons.push(path),
                Some("html") => htmls.push(path),
                _ => {}
            }
        }
    }
    (jsons, htmls)
}

/// 5.3: a full dummy run finalizes exactly one session — the JSON record and the HTML
/// report under one `sess-*-unknown` stem. The device is `unknown` because the dummy
/// source emits no connect event, and the contact, energy, and battery-dependent fields
/// the dummy does not report stay `null`, never zero.
#[test_log::test(tokio::test)]
#[ignore = "runs one app instance at a time"]
#[timeout(30000)]
async fn a_dummy_run_finalizes_one_record_and_report() {
    let _ = std::fs::remove_dir_all(SESSION_DIR);
    let (cancel_handle, app_thread) = start_app();

    // Let the dummy source deliver a handful of readings (two per second).
    tokio::time::sleep(Duration::from_secs(4)).await;

    // The cancel runs the graceful shutdown: the session actor finalizes while the app
    // thread joins, so once the thread is done the files exist.
    cancel_handle.cancel();
    tokio::time::sleep(Duration::from_millis(400)).await;
    let _ = app_thread.join();

    let (jsons, htmls) = session_files();
    assert_eq!(jsons.len(), 1, "exactly one session record: {jsons:?}");
    assert_eq!(htmls.len(), 1, "exactly one session report: {htmls:?}");
    assert_eq!(
        jsons[0].file_stem(),
        htmls[0].file_stem(),
        "the record and the report share one stem"
    );
    let stem = jsons[0]
        .file_stem()
        .expect("a file stem")
        .to_string_lossy()
        .to_string();
    assert!(
        stem.starts_with("sess-"),
        "the stem names a session: {stem}"
    );
    assert!(
        stem.ends_with("-unknown"),
        "the dummy run has no device to name: {stem}"
    );

    let contents = std::fs::read_to_string(&jsons[0]).expect("the record is readable");
    let record: serde_json::Value =
        serde_json::from_str(&contents).expect("the record parses as JSON");
    assert!(
        record["device"].is_null(),
        "the dummy run reports no device"
    );
    assert!(
        record["stats"]["contact_off_secs"].is_null(),
        "the dummy reports no sensor contact"
    );
    assert!(
        record["stats"]["energy"].is_null(),
        "the dummy reports no energy"
    );
    let readings = record["stats"]["readings_count"]
        .as_u64()
        .expect("the readings count");
    assert!(
        readings >= 2,
        "the dummy run should deliver several readings: {readings}"
    );
    assert_eq!(
        record["series"].as_array().map(Vec::len),
        Some(readings as usize),
        "the series carries every accepted reading"
    );
    assert_eq!(
        record["settings"]["max_bpm"], 185,
        "the record carries the spawn-time zone maximum"
    );

    // The frame is the training frame: it starts and ends with the series, not with the
    // app's start and shutdown.
    let series = record["series"].as_array().expect("the series array");
    let first_t = series
        .first()
        .and_then(|reading| reading["t"].as_str())
        .expect("the first reading's timestamp");
    let last_t = series
        .last()
        .and_then(|reading| reading["t"].as_str())
        .expect("the last reading's timestamp");
    assert_eq!(
        record["session"]["started_at"].as_str(),
        Some(first_t),
        "the frame starts at the first accepted reading"
    );
    assert_eq!(
        record["session"]["ended_at"].as_str(),
        Some(last_t),
        "the frame ends at the last accepted reading"
    );
    let first = chrono::DateTime::parse_from_rfc3339(first_t).expect("a parseable timestamp");
    let last = chrono::DateTime::parse_from_rfc3339(last_t).expect("a parseable timestamp");
    let expected_duration = (last - first).num_milliseconds() as f64 / 1000.0;
    assert_eq!(
        record["session"]["duration_secs"].as_f64(),
        Some(expected_duration),
        "the duration is the time between the first and last reading"
    );

    let html = std::fs::read_to_string(&htmls[0]).expect("the report is readable");
    assert!(html.contains("<svg"), "the report carries the chart");
    assert!(
        !html.contains("<script"),
        "the report carries no JavaScript"
    );
    assert!(
        html.contains("not reported"),
        "the report states what the dummy does not report"
    );

    let _ = std::fs::remove_dir_all(SESSION_DIR);
}
