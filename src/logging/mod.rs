use crate::app::AppUpdate;

use crate::settings::MiscSettings;

use std::path::PathBuf;

use file::FileLoggingActor;
use session::SessionLoggingActor;
use tokio::sync::broadcast::{Receiver as BReceiver, Sender as BSender};
use tokio_util::sync::CancellationToken;
use tracing::info;

mod file;
mod session;

pub async fn file_logging_thread(
    mut broadcast_rx: BReceiver<AppUpdate>,
    broadcast_tx: BSender<AppUpdate>,
    misc_settings: MiscSettings,
    cancel_token: CancellationToken,
) {
    if !misc_settings.write_bpm_to_file && !misc_settings.write_rr_to_file {
        info!("No file logging was enabled! Shutting down thread.");
        return;
    }

    let mut logging = FileLoggingActor::new(misc_settings, broadcast_tx);

    info!("Logging thread started!");

    // A file that cannot be opened or written is reported by the actor as a popup the user
    // dismisses, and only that output is dropped. A bad path is never a reason to stop the app,
    // so nothing here carries a fatal error out.
    logging.rx_loop(&mut broadcast_rx, cancel_token).await;
}

/// The session recording thread: one session per app run, finalized on the cancel token.
/// Like every actor, a broken record is a dismissible popup that drops only this output —
/// never a reason to stop the app.
pub async fn session_logging_thread(
    mut broadcast_rx: BReceiver<AppUpdate>,
    broadcast_tx: BSender<AppUpdate>,
    session_dir: PathBuf,
    max_bpm: u16,
    zone_theme: u8,
    cancel_token: CancellationToken,
) {
    let mut logging = SessionLoggingActor::new(
        session_dir,
        max_bpm,
        zone_theme,
        broadcast_tx,
        session::DEFAULT_FLUSH_INTERVAL,
    );

    info!("Session logging thread started!");

    logging.rx_loop(&mut broadcast_rx, cancel_token).await;
}
