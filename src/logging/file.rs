use crate::app::{AppUpdate, ErrorPopup};
use crate::broadcast;
use crate::errors::AppError;
use crate::heart_rate::HeartRateStatus;
use crate::settings::MiscSettings;

use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::fs::File;
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tokio::sync::broadcast::Receiver as BReceiver;
use tokio::sync::broadcast::Sender as BSender;
use tokio::sync::broadcast::error::RecvError;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

pub(super) struct FileLoggingActor {
    misc_settings: MiscSettings,
    // Used to report a broken output to the app. An output that cannot be opened or written is
    // dropped on its own, so the app and the other outputs keep working.
    broadcast_tx: BSender<AppUpdate>,
    txt_writer: Option<File>,
    txt_path: Option<PathBuf>,
    rr_writer: Option<File>,
    rr_path: Option<PathBuf>,
    files_initialized: bool,
}

impl FileLoggingActor {
    pub(super) const fn new(misc_settings: MiscSettings, broadcast_tx: BSender<AppUpdate>) -> Self {
        Self {
            misc_settings,
            broadcast_tx,
            txt_writer: None,
            txt_path: None,
            rr_writer: None,
            rr_path: None,
            files_initialized: false,
        }
    }
    pub(super) async fn rx_loop(
        &mut self,
        broadcast_rx: &mut BReceiver<AppUpdate>,
        cancel_token: CancellationToken,
    ) {
        loop {
            tokio::select! {
                heart_rate_status = broadcast_rx.recv() => {
                    match heart_rate_status {
                        Ok(AppUpdate::HeartRateStatus(data)) => {
                            self.handle_data(data).await;
                        },
                        Ok(_) => {},
                        Err(RecvError::Closed) => {
                            error!("File Logging: Channel closed");
                            return;
                        },
                        Err(RecvError::Lagged(count)) => {
                            warn!("File Logging: Lagged! Missed {count} messages");
                        }
                    }
                }
                () = cancel_token.cancelled() => {
                    info!("Logging thread shutting down");
                    return;
                }
            }
        }
    }
    /// Opens each enabled output on its own. One output failing to open must not stop the other,
    /// so a failure is reported to the app and that output is simply left unopened.
    async fn initialize_files(&mut self) {
        if self.misc_settings.write_bpm_to_file {
            let txt_path = PathBuf::from(self.misc_settings.bpm_file_path.clone());
            match File::create(&txt_path).await {
                Ok(file) => {
                    // Honestly this probably doesn't benefit from being in a BufWriter due to being polled every whole second or so.
                    // self.txt_writer = Some(BufWriter::new(file));
                    self.txt_path = Some(txt_path);
                    self.txt_writer = Some(file);
                }
                Err(source) => self.report_failed_output(&AppError::CreateFile {
                    path: txt_path.clone(),
                    source,
                }),
            }
        }
        if self.misc_settings.write_rr_to_file {
            let rr_path = PathBuf::from(self.misc_settings.rr_file_path.clone());
            match File::create(&rr_path).await {
                Ok(file) => {
                    self.rr_path = Some(rr_path);
                    self.rr_writer = Some(file);
                }
                Err(source) => self.report_failed_output(&AppError::CreateFile {
                    path: rr_path.clone(),
                    source,
                }),
            }
        }
        self.files_initialized = true;
    }
    async fn handle_data(&mut self, heart_rate_status: HeartRateStatus) {
        // A 0 BPM reading means there is no sensor right now, so both files keep the value of
        // the last real reading. The HTTP endpoint is what reports the 0.
        if heart_rate_status.heart_rate_bpm == 0 {
            return;
        }
        if !self.files_initialized {
            self.initialize_files().await;
        }

        let bpm_result = match (&mut self.txt_writer, &self.txt_path) {
            (Some(txt_writer), Some(txt_path)) => Some(
                rewrite_file_with_single_value(
                    txt_writer,
                    txt_path,
                    heart_rate_status.heart_rate_bpm.to_string(),
                )
                .await,
            ),
            _ => None,
        };
        if let Some(Err(error)) = bpm_result {
            // Drop only this output: a file that cannot be written would otherwise report on
            // every reading.
            self.txt_writer = None;
            self.report_failed_output(&error);
        }

        let rr_result = match (&mut self.rr_writer, &self.rr_path) {
            (Some(rr_writer), Some(rr_path)) => {
                // The interval of the latest reading, or 0 when it reported none. Never an older one.
                let rr_millis = heart_rate_status
                    .rr_intervals
                    .last()
                    .map_or(0, Duration::as_millis);
                Some(
                    rewrite_file_with_single_value(rr_writer, rr_path, rr_millis.to_string()).await,
                )
            }
            _ => None,
        };
        if let Some(Err(error)) = rr_result {
            self.rr_writer = None;
            self.report_failed_output(&error);
        }
    }
    /// Reports one output that stopped working as a popup the user dismisses, which is what keeps
    /// the app and the other outputs running. `ErrorPopup::detailed` would cancel every actor.
    fn report_failed_output(&self, error: &AppError) {
        error!("File Logging error: {error}");
        broadcast!(
            self.broadcast_tx,
            ErrorPopup::UserMustDismiss(format!("Heart rate file output stopped: {error}"))
        );
    }
}

/// Truncates an output file and writes its one value, so a file never grows or keeps characters
/// from the previous reading.
async fn rewrite_file_with_single_value(
    file: &mut File,
    path: &Path,
    value: String,
) -> Result<(), AppError> {
    file.set_len(0).await.map_err(|e| AppError::WriteFile {
        path: path.to_path_buf(),
        source: e,
    })?;
    file.seek(tokio::io::SeekFrom::Start(0))
        .await
        .map_err(|e| AppError::WriteFile {
            path: path.to_path_buf(),
            source: e,
        })?;
    file.write_all(value.as_bytes())
        .await
        .map_err(|e| AppError::WriteFile {
            path: path.to_path_buf(),
            source: e,
        })?;
    file.flush().await.map_err(|e| AppError::WriteFile {
        path: path.to_path_buf(),
        source: e,
    })?;
    // file
    //     .sync_data()
    //     .await
    //     .map_err(|e| AppError::WriteFile {
    //         path: path.to_path_buf(),
    //         source: e,
    //     })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_paths(label: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir();
        (
            dir.join(format!("hrlink-file-{label}-bpm")),
            dir.join(format!("hrlink-file-{label}-rr")),
        )
    }

    fn misc(bpm_path: &Path, rr_path: &Path, write_bpm: bool, write_rr: bool) -> MiscSettings {
        let mut misc = MiscSettings::default();
        misc.write_bpm_to_file = write_bpm;
        misc.write_rr_to_file = write_rr;
        misc.bpm_file_path = bpm_path.display().to_string();
        misc.rr_file_path = rr_path.display().to_string();
        misc
    }

    fn status(bpm: u16, interval_millis: &[u64]) -> HeartRateStatus {
        HeartRateStatus {
            heart_rate_bpm: bpm,
            rr_intervals: interval_millis
                .iter()
                .map(|ms| Duration::from_millis(*ms))
                .collect(),
            ..HeartRateStatus::default()
        }
    }

    fn read_output(path: &Path) -> String {
        std::fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("{} should be readable: {e}", path.display()))
    }

    fn clean_up(paths: &[&Path]) {
        for path in paths {
            let _ = std::fs::remove_file(path);
        }
    }

    /// A broadcast channel the actor can report on, with a receiver kept alive so a report always
    /// lands somewhere.
    fn test_broadcast() -> (BSender<AppUpdate>, BReceiver<AppUpdate>) {
        tokio::sync::broadcast::channel(16)
    }

    async fn wait_for_contents(path: &Path, expected: &str) {
        for _ in 0..100 {
            if std::fs::read_to_string(path).is_ok_and(|contents| contents == expected) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("{} should hold {expected}", path.display());
    }

    async fn wait_for_popup(rx: &mut BReceiver<AppUpdate>) -> ErrorPopup {
        for _ in 0..100 {
            match rx.try_recv() {
                Ok(AppUpdate::Error(popup)) => return popup,
                Ok(
                    AppUpdate::HeartRateStatus(_)
                    | AppUpdate::DeviceConnected { .. }
                    | AppUpdate::ConnectionLost
                    | AppUpdate::HttpReady(_)
                    | AppUpdate::HttpBindFailed { .. },
                ) => {}
                Err(tokio::sync::broadcast::error::TryRecvError::Closed) => {
                    panic!("the report channel should stay open")
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
        panic!("the actor must report the failure to the app");
    }

    #[tokio::test]
    async fn writes_latest_bpm_and_latest_rr_as_separate_files() {
        let (bpm_path, rr_path) = temp_paths("latest");
        let (tx, _report_rx) = test_broadcast();
        let mut actor = FileLoggingActor::new(misc(&bpm_path, &rr_path, true, true), tx);

        actor.handle_data(status(168, &[851, 870])).await;

        assert_eq!(read_output(&bpm_path), "168");
        assert_eq!(read_output(&rr_path), "870");
        clean_up(&[&bpm_path, &rr_path]);
    }

    #[tokio::test]
    async fn rr_file_holds_zero_when_no_interval_is_reported() {
        let (bpm_path, rr_path) = temp_paths("no-interval");
        let (tx, _report_rx) = test_broadcast();
        let mut actor = FileLoggingActor::new(misc(&bpm_path, &rr_path, true, true), tx);

        actor.handle_data(status(168, &[870])).await;
        assert_eq!(read_output(&rr_path), "870");

        // Two readings that report no intervals must not keep the old interval alive.
        actor.handle_data(status(170, &[])).await;
        actor.handle_data(status(171, &[])).await;

        assert_eq!(read_output(&rr_path), "0");
        assert_eq!(read_output(&bpm_path), "171");
        clean_up(&[&bpm_path, &rr_path]);
    }

    /// The BPM file used to carry the RR interval on a second line when `write_rr_to_file` was on.
    #[tokio::test]
    async fn bpm_file_always_holds_a_single_integer() {
        let (bpm_path, rr_path) = temp_paths("single-integer");
        let (tx, _report_rx) = test_broadcast();
        let mut actor = FileLoggingActor::new(misc(&bpm_path, &rr_path, true, true), tx);

        actor.handle_data(status(172, &[833])).await;
        // A shorter value must not leave leftovers.
        actor.handle_data(status(71, &[845])).await;

        let bpm_contents = read_output(&bpm_path);
        assert_eq!(bpm_contents, "71");
        assert!(
            bpm_contents.lines().count() == 1,
            "the BPM file should hold one line, got {bpm_contents:?}"
        );
        assert_eq!(read_output(&rr_path), "845");
        clean_up(&[&bpm_path, &rr_path]);
    }

    #[tokio::test]
    async fn a_zero_bpm_reading_leaves_both_files_as_they_were() {
        let (bpm_path, rr_path) = temp_paths("disconnected");
        let (tx, _report_rx) = test_broadcast();
        let mut actor = FileLoggingActor::new(misc(&bpm_path, &rr_path, true, true), tx);

        actor.handle_data(status(142, &[880])).await;

        // What the app broadcasts when a sensor disconnects: a 0 BPM reading is ignored.
        actor.handle_data(HeartRateStatus::default()).await;

        assert_eq!(read_output(&bpm_path), "142");
        assert_eq!(read_output(&rr_path), "880");
        clean_up(&[&bpm_path, &rr_path]);
    }

    #[tokio::test]
    async fn only_the_enabled_output_is_created() {
        let (bpm_path, rr_path) = temp_paths("only-rr");
        let (tx, _report_rx) = test_broadcast();
        let mut actor = FileLoggingActor::new(misc(&bpm_path, &rr_path, false, true), tx);

        actor.handle_data(status(96, &[625])).await;

        assert_eq!(read_output(&rr_path), "625");
        assert!(
            !bpm_path.exists(),
            "{} should not exist when write_bpm_to_file is false",
            bpm_path.display()
        );
        clean_up(&[&rr_path]);
    }

    /// One output pointing at a parent directory that does not exist is a dismissible popup naming
    /// the file, not a fatal error: the actor keeps reading, the other output keeps writing, and
    /// nothing the app relies on is cancelled.
    #[tokio::test]
    async fn a_file_that_cannot_be_opened_reports_a_dismissible_error_and_keeps_the_other_output() {
        let dir = std::env::temp_dir();
        let bpm_path = dir.join("hrlink-file-bad-parent-bpm");
        let missing_parent = dir.join("hrlink-file-bad-parent-missing-dir");
        let rr_path = missing_parent.join("rr");
        let _ = std::fs::remove_dir_all(&missing_parent);
        assert!(!missing_parent.exists(), "the RR parent must not exist");

        let (tx, mut report_rx) = test_broadcast();
        let mut reading_rx = tx.subscribe();
        let cancel_actors = CancellationToken::new();
        let token = cancel_actors.clone();
        let mut actor = FileLoggingActor::new(misc(&bpm_path, &rr_path, true, true), tx.clone());
        let actor_handle = tokio::spawn(async move { actor.rx_loop(&mut reading_rx, token).await });

        tx.send(AppUpdate::HeartRateStatus(status(150, &[700])))
            .expect("the reading should reach the actor");

        let popup = wait_for_popup(&mut report_rx).await;
        let ErrorPopup::UserMustDismiss(message) = popup else {
            panic!("the report must be a dismissible popup, got {popup:?}");
        };
        assert!(
            message.contains(&rr_path.display().to_string()),
            "the popup must name the file it could not open: {message}"
        );

        // The actor is still reading and still writing the output that works.
        tx.send(AppUpdate::HeartRateStatus(status(163, &[730])))
            .expect("the second reading should reach the actor");
        wait_for_contents(&bpm_path, "163").await;

        assert!(
            !rr_path.exists(),
            "the output that failed must not leave a file behind"
        );
        assert!(
            !cancel_actors.is_cancelled(),
            "a broken output must not cancel the app's actors"
        );
        assert!(
            !actor_handle.is_finished(),
            "the logging actor must keep running after one output fails"
        );

        cancel_actors.cancel();
        actor_handle
            .await
            .expect("the actor should shut down cleanly");
        clean_up(&[&bpm_path]);
    }
}
