use crate::app::AppUpdate;

use crate::settings::MiscSettings;

use file::FileLoggingActor;
use tokio::sync::broadcast::{Receiver as BReceiver, Sender as BSender};
use tokio_util::sync::CancellationToken;
use tracing::info;

mod file;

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
