#![deny(unused_must_use)]

use args::TopLevelCmd;
use errors::AppError;
use ratatui::{Terminal, backend::CrosstermBackend};
use std::{io, path::PathBuf};
use tokio::fs::create_dir;
use tokio_util::sync::CancellationToken;

use crate::app::App;
use event::{Event, EventHandler};
use handler::handle_key_events;
use std::error;

use tui::Tui;

use rolling_file::{BasicRollingFileAppender, RollingConditionBasic};
use tracing::info;
use tracing_subscriber::{filter, prelude::*};
use tracing_subscriber::{fmt::time::ChronoLocal, layer::SubscriberExt, util::SubscriberInitExt};

#[cfg(not(any(debug_assertions, feature = "portable")))]
use directories::BaseDirs;

pub mod args;
pub mod errors;

/// Tooling surface for offline utilities such as `examples/regen_report.rs`.
///
/// The session entity and its HTML renderer, re-exported so tools can rebuild reports
/// from recorded JSON. The app itself reaches these through private module paths.
pub mod session_tools {
    pub use crate::session::{SessionRecord, render_session_html};
    pub use crate::zones::hex_palette;
}

mod app;
mod company_codes;
#[cfg(windows)]
mod console_ctrl;
mod heart_rate;
mod http;
mod logging;
mod macros;
mod panic_handler;
mod scan;
mod session;
mod settings;
mod structs;
mod utils;
mod widgets;
mod zones;

mod event;
mod handler;
mod tui;
mod ui;

/// Application result type.
pub type AppResult<T> = std::result::Result<T, Box<dyn error::Error>>;

/// Build the full path for `-c/--config_override` without requiring the file to exist yet: the
/// argument's help promises to create the file, and `-r/--config_required` is what reports a
/// missing one (`Settings::load`'s `required` handling). `std::path::absolute` normalizes `.` and
/// `..` lexically and resolves a relative path against the current directory — the same directory
/// `canonicalize` used before, because this runs before `run_tui` changes the working directory.
fn resolve_config_override(path: PathBuf) -> PathBuf {
    std::path::absolute(&path).unwrap_or(path)
}

#[allow(clippy::too_many_lines)]
pub async fn run_tui(mut arg_config: TopLevelCmd) -> AppResult<()> {
    let working_directory = determine_working_directory().ok_or(AppError::WorkDir)?;
    arg_config.config_override = arg_config.config_override.map(resolve_config_override);
    if !working_directory.exists() {
        create_dir(&working_directory)
            .await
            .map_err(|e| AppError::CreateDir {
                path: working_directory.clone(),
                source: e,
            })?;
    }
    std::env::set_current_dir(&working_directory).expect("Failed to change working directory");
    let log_name = std::env::current_exe()?
        .with_extension("log")
        .file_name()
        .expect("Couldn't build log path!")
        .to_owned();
    // let console = console_subscriber::spawn();
    let file_appender = BasicRollingFileAppender::new(
        log_name,
        RollingConditionBasic::new().max_size(1024 * 1024 * 5),
        2,
    )
    .unwrap();
    let (non_blocking, _guard) = tracing_appender::non_blocking(file_appender);
    let time_fmt = ChronoLocal::new("%Y-%m-%d %H:%M:%S%.6f".to_owned());
    let fmt_layer = tracing_subscriber::fmt::layer()
        .with_writer(non_blocking)
        // .pretty()
        .with_file(false)
        .with_ansi(false)
        .with_target(true)
        .with_timer(time_fmt)
        .with_line_number(true)
        .with_filter(filter::LevelFilter::DEBUG);
    let (fmt_layer, reload_handle) = tracing_subscriber::reload::Layer::new(fmt_layer);
    // Allow everything through but limit lnk to just info, since it spits out a bit too much when reading shortcuts
    let env_filter = tracing_subscriber::EnvFilter::new("trace,lnk=info");
    tracing_subscriber::registry()
        // .with(console)
        .with(env_filter)
        .with(fmt_layer)
        .init();

    let mut app = App::build(&arg_config, None);

    // Closing the console window (X) must not kill the process instantly: the handler
    // triggers the same graceful shutdown as `q`/Ctrl+C and waits for the BLE link to
    // come down before letting the process go.
    #[cfg(windows)]
    if let Some(done_rx) = app.shutdown_done_rx.take() {
        console_ctrl::install(app.cancel_app.clone(), done_rx);
    }

    // Initialize the terminal user interface.
    let backend = CrosstermBackend::new(io::stdout());
    let terminal = Terminal::new(backend)?;
    let events = EventHandler::new(100);
    let mut tui = Tui::new(terminal, events);
    tui.init()?;

    info!("Starting app... v{}", env!("CARGO_PKG_VERSION"));

    // Starting off at DEBUG, and setting to whatever user has defined
    reload_handle.modify(|layer| *layer.filter_mut() = app.settings.get_log_level())?;

    app.init(&arg_config);

    // Start the main loop.
    let cancel_app = app.cancel_app.clone();
    while !cancel_app.is_cancelled() {
        // Render the user interface.
        tui.draw(&mut app)?;
        tokio::select! {
            biased;
            // A cancel from another thread (the console close handler) must wake an idle
            // loop at once instead of waiting for the next event or HR update.
            () = cancel_app.cancelled() => break,
            // Handle Crossterm events.
            val = tui.events.next() => {
                match val {
                    Ok(event) => {
                        match event {
                            Event::Tick => app.term_tick(),
                            Event::Key(key_event) => handle_key_events(&mut app, key_event),
                            Event::Resize => tui.autoresize()?,
                        }
                    }
                    Err(e) => {
                        return Err(e);
                    }
                }
            }
            // Handle BLE Manager Events/Update UI with HR info
            data = app.app_receivers() => app.app_handlers(data)
        }
    }
    // After while loop closes
    app.join_threads().await;

    info!("Shutting down gracefully...");

    // Reset the terminal.
    tui.exit()?;
    Ok(())
}

pub async fn run_headless(
    arg_config: TopLevelCmd,
    parent_token: CancellationToken,
) -> Result<(), AppError> {
    // let working_directory = determine_working_directory().ok_or(AppError::WorkDir)?;
    let mut app = App::build(&arg_config, Some(parent_token));

    assert_eq!(app.error_message, None);

    info!("Loaded config from: {}", app.config_path.display());

    info!("Starting app... v{}", env!("CARGO_PKG_VERSION"));

    app.init(&arg_config);

    // Since there's no UI to dismiss errors, just close the app
    // if the actors aren't happy
    // The loop only re-checks the tokens once an update arrives, and a headless app whose heart
    // rate source has gone quiet never gets one, so cancelling must wake the select itself.
    let cancel_app = app.cancel_app.clone();
    let cancel_actors = app.cancel_actors.clone();
    while !cancel_app.is_cancelled() && !cancel_actors.is_cancelled() {
        assert_eq!(app.error_message, None);
        tokio::select! {
            biased;
            () = cancel_app.cancelled() => break,
            () = cancel_actors.cancelled() => break,
            data = app.app_receivers() => app.app_handlers(data)
        }
    }
    info!("Joining...");
    // After while loop closes
    app.join_threads().await;

    info!("Shutting down gracefully...");

    Ok(())
}

/// Returns the directory that logs, config, and other files should be placed in by default.
// The rules for how it determines the directory is as follows:
// If the app is built with the portable feature, it will just return it's parent directory.
// If there is a config file present adjacent to the executable, the executable's parent path is returned.
// Otherwise, it will return the `directories` `config_dir` output.
//
// Debug builds are always portable. Release builds can optionally have the "portable" feature enabled.
fn determine_working_directory() -> Option<PathBuf> {
    let portable = is_portable();
    let exe_path = std::env::current_exe().expect("Failed to get executable path");
    let exe_parent = exe_path
        .parent()
        .expect("Couldn't get parent dir of executable")
        .to_path_buf();
    let config_path = exe_path.with_extension("toml");

    if portable || config_path.exists() {
        Some(exe_parent)
    } else {
        get_user_dir()
    }
}

#[cfg(any(debug_assertions, feature = "portable"))]
const fn is_portable() -> bool {
    true
}

#[cfg(not(any(debug_assertions, feature = "portable")))]
fn is_portable() -> bool {
    false
}

#[cfg(any(debug_assertions, feature = "portable"))]
const fn get_user_dir() -> Option<PathBuf> {
    None
}

#[cfg(not(any(debug_assertions, feature = "portable")))]
fn get_user_dir() -> Option<PathBuf> {
    if let Some(base_dirs) = BaseDirs::new() {
        let mut config_dir = base_dirs.config_dir().to_owned();
        config_dir.push(env!("CARGO_PKG_NAME"));
        Some(config_dir)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `-c` pointing at a path that does not exist yet resolves without panicking: the app loads
    /// its built-in defaults, and the same path with `required = true` is a configuration error
    /// rather than a panic.
    #[test]
    fn config_override_resolves_without_the_file_existing() {
        let name = "hrlink-config-override-missing.toml";
        let missing = std::env::temp_dir().join(name);
        let _ = std::fs::remove_file(&missing);

        let resolved = resolve_config_override(missing.clone());
        assert_eq!(resolved, missing, "an absolute path is kept as-is");

        let relative = resolve_config_override(PathBuf::from(name));
        assert!(
            relative.is_absolute(),
            "a relative path is resolved against the current directory"
        );
        assert!(relative.to_string_lossy().ends_with(name));

        let settings = settings::Settings::load(resolved.clone(), false)
            .expect("a missing -c path should load defaults instead of stopping");
        assert!(
            settings.http.enabled,
            "the built-in defaults should be in effect"
        );

        let error = settings::Settings::load(resolved, true)
            .expect_err("the same path with required = true should be a configuration error");
        assert!(matches!(error, AppError::Config(_)), "{error}");

        let _ = std::fs::remove_file(&missing);
    }
}
