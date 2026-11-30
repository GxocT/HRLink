use std::time::Duration;

use hrlink::args::TopLevelCmd;
use ntest::timeout;
use tokio_util::sync::CancellationToken;

use common::headless_thread;
mod common;

/// 10.5: an invalid configuration with `no_save: true` no longer aborts the run. The app
/// starts with the built-in defaults (no error popup, file untouched) and simply runs;
/// the test cancels it after startup so the run stays finite.
fn run_until_cancelled(config: &str) -> Result<(), hrlink::errors::AppError> {
    let arg_config = TopLevelCmd {
        config_override: Some(format!("tests/test_configs/{config}").into()),
        config_required: true,
        no_save: true,
        subcommands: None,
        skip_prompts: true,
    };
    let parent_token = CancellationToken::new();
    let app_token = parent_token.clone();
    let app_thread = std::thread::spawn(move || headless_thread(arg_config, app_token));
    // Give the app time to build (config load, the error-free assertion, actor startup).
    std::thread::sleep(Duration::from_millis(500));
    parent_token.cancel();
    app_thread.join().unwrap()
}

#[test]
#[ignore = "can't be concurrent"]
#[timeout(3000)] // 3s timeout
fn misspelled_bool() {
    run_until_cancelled("misspelled_bool.toml")
        .expect("an invalid config starts the app on the built-in defaults");
}

#[test]
#[ignore = "can't be concurrent"]
#[timeout(3000)] // 3s timeout
fn missing_end_quote() {
    run_until_cancelled("missing_end_quote.toml")
        .expect("an invalid config starts the app on the built-in defaults");
}

#[test]
#[ignore = "can't be concurrent"]
#[timeout(3000)] // 3s timeout
fn unknown_section() {
    run_until_cancelled("unknown_section.toml")
        .expect("an invalid config starts the app on the built-in defaults");
}

#[test]
#[ignore = "can't be concurrent"]
#[timeout(3000)] // 3s timeout
fn unknown_key() {
    run_until_cancelled("unknown_key.toml")
        .expect("an invalid config starts the app on the built-in defaults");
}
