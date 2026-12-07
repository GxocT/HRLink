//! The session logging actor: the thin glue between the broadcast bus and the session
//! entity. It subscribes like every other actor, accumulates the run's story in a
//! [`SessionLog`], rewrites the JSON record periodically through a temp file plus rename
//! so a crash always leaves a parseable record, and finalizes on the cancel token —
//! writing the JSON and the HTML report under one stem, or nothing at all when the run
//! logged no accepted reading.

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::Local;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::broadcast::{Receiver as BReceiver, Sender as BSender};
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

use crate::app::{AppUpdate, ErrorPopup};
use crate::broadcast;
use crate::errors::AppError;
use crate::session::{SessionLog, SessionRecord, render_session_html, session_file_stem};
use crate::zones::hex_palette;

/// The periodic rewrite interval: about five minutes, so a crash mid-session always
/// leaves a record intact up to the last flush. Tests override it.
pub(super) const DEFAULT_FLUSH_INTERVAL: Duration = Duration::from_secs(300);

pub(super) struct SessionLoggingActor {
    session_dir: PathBuf,
    // Used to report a broken record to the app, like every other actor's failure report.
    broadcast_tx: BSender<AppUpdate>,
    log: SessionLog,
    /// The zone theme index, fixed at the spawn like the maximum: the report paints its
    /// bands and bars from the theme the run started with.
    zone_theme: u8,
    flush_interval: Duration,
    /// Fixed at the first write from the frame's start — the first accepted reading: the
    /// JSON record and the HTML report share one stem, and a reconnect never re-stamps an
    /// already-named session.
    stem: Option<String>,
    /// A write failure drops this output — the popup is the report, the app keeps running,
    /// and later flushes stay quiet instead of reporting on every tick.
    output_disabled: bool,
}

impl SessionLoggingActor {
    pub(super) fn new(
        session_dir: PathBuf,
        max_bpm: u16,
        zone_theme: u8,
        broadcast_tx: BSender<AppUpdate>,
        flush_interval: Duration,
    ) -> Self {
        Self {
            session_dir,
            broadcast_tx,
            // The log accumulates from the actor spawn: one run of the app is one session,
            // and reconnects inside the run never split it. Its frame is the readings —
            // nothing is stamped up front.
            log: SessionLog::new(max_bpm),
            zone_theme,
            flush_interval,
            stem: None,
            output_disabled: false,
        }
    }

    pub(super) async fn rx_loop(
        &mut self,
        broadcast_rx: &mut BReceiver<AppUpdate>,
        cancel_token: CancellationToken,
    ) {
        let mut flush = tokio::time::interval(self.flush_interval);
        flush.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // A fresh interval's first tick completes immediately; the record starts empty,
        // so consume it before the loop.
        flush.tick().await;

        loop {
            tokio::select! {
                update = broadcast_rx.recv() => {
                    match update {
                        Ok(AppUpdate::HeartRateStatus(status)) => {
                            self.log.on_reading(&status);
                        }
                        Ok(AppUpdate::DeviceConnected { name, address }) => {
                            self.log.on_device_connected(name, address);
                        }
                        Ok(AppUpdate::ConnectionLost) => {
                            self.log.on_connection_lost(Local::now());
                        }
                        Ok(_) => {}
                        Err(RecvError::Closed) => {
                            error!("Session Logging: Channel closed");
                            return;
                        }
                        Err(RecvError::Lagged(count)) => {
                            warn!("Session Logging: Lagged! Missed {count} messages");
                        }
                    }
                }
                _ = flush.tick() => {
                    self.flush().await;
                }
                () = cancel_token.cancelled() => {
                    info!("Session Logging: finalizing the session");
                    self.finalize().await;
                    return;
                }
            }
        }
    }

    /// The periodic full rewrite: the whole record, through a temp file plus rename, so a
    /// crash mid-write always leaves the previous complete, parseable record.
    async fn flush(&mut self) {
        if self.output_disabled {
            return;
        }
        if let Err(error) = self.write_session(false).await {
            self.report_failed_output(&error);
            self.output_disabled = true;
        }
    }

    /// Finalization on the cancel token: the JSON record and the HTML report under one
    /// stem — or nothing at all when the run logged no accepted reading. The report is
    /// finalization-only: after a crash it is absent while the JSON survives.
    async fn finalize(&mut self) {
        if self.output_disabled {
            return;
        }
        if let Err(error) = self.write_session(true).await {
            self.report_failed_output(&error);
        }
    }

    /// Builds the record as of `ended_at` and writes it (plus, at finalization, the HTML
    /// report) atomically. An empty session writes nothing.
    async fn write_session(&mut self, with_html: bool) -> Result<(), AppError> {
        if self.log.readings_count() == 0 {
            // A run without readings writes no record — the directory keeps whatever
            // earlier runs left.
            return Ok(());
        }
        let stem = self
            .stem
            .get_or_insert_with(|| {
                let (started_at, _) = self
                    .log
                    .frame()
                    .expect("the reading guard above proves the frame exists");
                session_file_stem(started_at, self.log.device())
            })
            .clone();
        let record: SessionRecord = self.log.record();
        let json = serde_json::to_string_pretty(&record)?;
        self.write_atomically(
            &self.session_dir.join(format!("{stem}.json")),
            json.as_bytes(),
        )
        .await?;
        if with_html {
            let html = render_session_html(&record, hex_palette(self.zone_theme));
            self.write_atomically(
                &self.session_dir.join(format!("{stem}.html")),
                html.as_bytes(),
            )
            .await?;
        }
        Ok(())
    }

    /// Writes through `<target>.tmp` and renames over the target: a crash between the two
    /// leaves either the previous record or the new one intact, never a half-written file.
    async fn write_atomically(&self, target: &Path, contents: &[u8]) -> Result<(), AppError> {
        tokio::fs::create_dir_all(self.session_dir.as_path())
            .await
            .map_err(|source| AppError::CreateDir {
                path: self.session_dir.clone(),
                source,
            })?;
        let tmp = PathBuf::from(format!("{}.tmp", target.display()));
        tokio::fs::write(&tmp, contents)
            .await
            .map_err(|source| AppError::CreateFile {
                path: tmp.clone(),
                source,
            })?;
        tokio::fs::rename(&tmp, target)
            .await
            .map_err(|source| AppError::WriteFile {
                path: target.to_path_buf(),
                source,
            })?;
        Ok(())
    }

    /// Reports the failure as a popup the user dismisses, which is what keeps the app and
    /// the other outputs running. `ErrorPopup::detailed` would cancel every actor.
    fn report_failed_output(&self, error: &AppError) {
        error!("Session Logging error: {error}");
        broadcast!(
            self.broadcast_tx,
            ErrorPopup::UserMustDismiss(format!("Session recording stopped: {error}"))
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heart_rate::HeartRateStatus;
    use chrono::TimeZone;
    use std::path::Path;
    use std::time::Duration;

    /// A short flush interval: the periodic rewrite is observable inside a test.
    const TEST_FLUSH: Duration = Duration::from_millis(60);

    fn temp_session_dir(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!("hrlink-session-{label}-{}", std::process::id()))
    }

    /// The broadcast channel the actor reports on, with the reading subscription taken
    /// before the actor spawns so no event is lost.
    fn spawn_actor(
        session_dir: PathBuf,
        tx: BSender<AppUpdate>,
        reading_rx: BReceiver<AppUpdate>,
        cancel: CancellationToken,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            let mut actor = SessionLoggingActor::new(session_dir, 180, 0, tx, TEST_FLUSH);
            actor.rx_loop(&mut { reading_rx }, cancel).await;
        })
    }

    fn status(bpm: u16) -> HeartRateStatus {
        HeartRateStatus {
            heart_rate_bpm: bpm,
            timestamp: Local::now(),
            ..HeartRateStatus::default()
        }
    }

    /// A fixed base far from the test's own spawn moment, so a stamp assertion can tell
    /// the frame's start apart from "when the actor happened to start".
    fn at(secs: i64) -> chrono::DateTime<Local> {
        Local
            .timestamp_opt(1_765_000_000 + secs, 0)
            .single()
            .expect("a valid local test time")
    }

    fn fixed_status(secs: i64, bpm: u16) -> HeartRateStatus {
        HeartRateStatus {
            heart_rate_bpm: bpm,
            timestamp: at(secs),
            ..HeartRateStatus::default()
        }
    }

    /// Waits for a parseable session JSON in `dir` whose series holds `count` readings.
    async fn wait_for_record(dir: &Path, count: usize) -> (PathBuf, SessionRecord) {
        for _ in 0..200 {
            if let Ok(entries) = std::fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().is_some_and(|ext| ext == "json")
                        && std::fs::read_to_string(&path).is_ok_and(|contents| {
                            serde_json::from_str::<SessionRecord>(&contents)
                                .is_ok_and(|record| record.series.len() == count)
                        })
                    {
                        let contents = std::fs::read_to_string(&path).expect("readable");
                        let record: SessionRecord =
                            serde_json::from_str(&contents).expect("parseable");
                        return (path, record);
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!(
            "a session JSON with {count} readings should appear in {}",
            dir.display()
        );
    }

    async fn wait_for_popup(rx: &mut BReceiver<AppUpdate>) -> ErrorPopup {
        for _ in 0..200 {
            match rx.try_recv() {
                Ok(AppUpdate::Error(popup)) => return popup,
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::TryRecvError::Closed) => {
                    panic!("the report channel should stay open")
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(25)).await,
            }
        }
        panic!("the actor must report the failure to the app");
    }

    /// 5.1: the actor accumulates the bus story — readings, the typed connect event, the
    /// typed link loss — and the flushed JSON carries it.
    #[tokio::test]
    async fn the_actor_accumulates_readings_device_and_link_events() {
        let dir = temp_session_dir("accumulate");
        let _ = std::fs::remove_dir_all(&dir);
        let (tx, _report_rx) = tokio::sync::broadcast::channel(16);
        let reading_rx = tx.subscribe();
        let cancel = CancellationToken::new();
        let handle = spawn_actor(dir.clone(), tx.clone(), reading_rx, cancel.clone());

        tx.send(AppUpdate::DeviceConnected {
            name: "Polar H10".to_string(),
            address: "AA:BB:CC:DD:EE:FF".to_string(),
        })
        .expect("the connect event should reach the actor");
        tx.send(AppUpdate::HeartRateStatus(fixed_status(0, 142)))
            .expect("the reading should reach the actor");
        tx.send(AppUpdate::ConnectionLost)
            .expect("the loss should reach the actor");
        tx.send(AppUpdate::HeartRateStatus(fixed_status(30, 168)))
            .expect("the second reading should reach the actor");

        let (path, record) = wait_for_record(&dir, 2).await;
        assert_eq!(
            record.device.as_ref().map(|device| device.name.as_str()),
            Some("Polar H10"),
            "the record carries the device identity from the connect event"
        );
        assert_eq!(
            record.stats.disconnect_count, 1,
            "the typed loss counts once"
        );
        assert_eq!(record.stats.avg_bpm, Some(155.0));
        assert_eq!(record.settings.max_bpm, 180);
        assert!(path.display().to_string().contains("Polar-H10"));
        assert_eq!(
            record.session.started_at,
            at(0).to_rfc3339(),
            "the frame starts at the first reading, not at the actor spawn"
        );
        assert_eq!(
            record.session.ended_at,
            at(30).to_rfc3339(),
            "the frame ends at the last reading"
        );
        let expected_prefix = format!("sess-{}", at(0).format("%Y-%m-%dT%H-%M-%S"));
        assert!(
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(&expected_prefix)),
            "the stem carries the first reading's time, not the spawn moment: {}",
            path.display()
        );

        cancel.cancel();
        handle.await.expect("the actor shuts down cleanly");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 5.1: a session directory that cannot be created is a dismissible popup naming the
    /// problem — the app and the other outputs keep running, and later flushes stay quiet
    /// instead of reporting on every tick.
    #[tokio::test]
    async fn a_broken_session_directory_reports_a_dismissible_popup() {
        let dir = temp_session_dir("broken");
        let _ = std::fs::remove_dir_all(&dir);
        // A regular file where the parent directory must be: create_dir_all can never win.
        std::fs::write(&dir, "not a directory").expect("the blocker file should be writable");

        let (tx, mut report_rx) = tokio::sync::broadcast::channel(16);
        let reading_rx = tx.subscribe();
        let cancel = CancellationToken::new();
        let handle = spawn_actor(dir.clone(), tx.clone(), reading_rx, cancel.clone());

        tx.send(AppUpdate::HeartRateStatus(status(150)))
            .expect("the reading should reach the actor");

        let popup = wait_for_popup(&mut report_rx).await;
        let ErrorPopup::UserMustDismiss(message) = popup else {
            panic!("the report must be a dismissible popup, got {popup:?}")
        };
        assert!(
            message.contains("Session recording stopped"),
            "the popup must name the broken output: {message}"
        );

        // The actor keeps running; the dropped output does not report again. The channel
        // also carries the test's own readings (every send reaches every subscriber), so
        // the assertion counts error popups only, after draining whatever is queued.
        tx.send(AppUpdate::HeartRateStatus(status(163)))
            .expect("the second reading should reach the actor");
        tokio::time::sleep(TEST_FLUSH * 4).await;
        let mut extra_popups = 0;
        while let Ok(message) = report_rx.try_recv() {
            if matches!(message, AppUpdate::Error(ErrorPopup::UserMustDismiss(_))) {
                extra_popups += 1;
            }
        }
        assert_eq!(
            extra_popups, 0,
            "one broken output reports once, not on every flush"
        );
        assert!(
            !cancel.is_cancelled(),
            "a broken output must not cancel the actors"
        );
        assert!(
            !handle.is_finished(),
            "the actor keeps running after the failure"
        );

        cancel.cancel();
        handle.await.expect("the actor shuts down cleanly");
        let _ = std::fs::remove_file(&dir);
    }

    /// 5.2: the periodic rewrite overwrites the existing record through temp+rename and
    /// stays parseable between flushes; the temp file never survives.
    #[tokio::test]
    async fn the_periodic_flush_rewrites_over_the_existing_record() {
        let dir = temp_session_dir("flush");
        let _ = std::fs::remove_dir_all(&dir);
        let (tx, _report_rx) = tokio::sync::broadcast::channel(16);
        let reading_rx = tx.subscribe();
        let cancel = CancellationToken::new();
        let handle = spawn_actor(dir.clone(), tx.clone(), reading_rx, cancel.clone());

        tx.send(AppUpdate::HeartRateStatus(status(142)))
            .expect("the reading should reach the actor");
        let (path, record) = wait_for_record(&dir, 1).await;
        assert_eq!(record.series.len(), 1);
        assert_eq!(
            record.session.started_at, record.series[0].t,
            "the frame starts at the first reading"
        );

        // The next flush rewrites the same file with the grown series: rename over an
        // existing file works on Windows, and the JSON parses at every step.
        tx.send(AppUpdate::HeartRateStatus(status(168)))
            .expect("the second reading should reach the actor");
        let (_, grown) = wait_for_record(&dir, 2).await;
        assert_eq!(grown.series.len(), 2);
        assert_eq!(
            grown.session.ended_at, grown.series[1].t,
            "the frame ends at the last reading"
        );
        assert!(
            !Path::new(&format!("{}.tmp", path.display())).exists(),
            "the temp file must not survive the rename"
        );

        cancel.cancel();
        handle.await.expect("the actor shuts down cleanly");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 5.2: finalization writes the JSON and the HTML report under one stem.
    #[tokio::test]
    async fn finalization_writes_json_and_html_under_one_stem() {
        let dir = temp_session_dir("finalize");
        let _ = std::fs::remove_dir_all(&dir);
        let (tx, _report_rx) = tokio::sync::broadcast::channel(16);
        let reading_rx = tx.subscribe();
        let cancel = CancellationToken::new();
        let handle = spawn_actor(dir.clone(), tx.clone(), reading_rx, cancel.clone());

        tx.send(AppUpdate::DeviceConnected {
            name: "Polar H10".to_string(),
            address: "AA:BB".to_string(),
        })
        .expect("the connect event should reach the actor");
        tx.send(AppUpdate::HeartRateStatus(status(142)))
            .expect("the reading should reach the actor");
        let (_, record) = wait_for_record(&dir, 1).await;
        assert_eq!(
            record.session.started_at, record.series[0].t,
            "a single reading makes the frame start and end at that reading"
        );
        assert_eq!(
            record.session.started_at, record.session.ended_at,
            "the frame of one reading is zero-length"
        );

        cancel.cancel();
        handle.await.expect("the actor shuts down cleanly");

        let jsons: Vec<_> = std::fs::read_dir(&dir)
            .expect("the session dir exists")
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .collect();
        let htmls: Vec<_> = std::fs::read_dir(&dir)
            .expect("the session dir exists")
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "html"))
            .collect();
        assert_eq!(jsons.len(), 1, "exactly one record");
        assert_eq!(htmls.len(), 1, "exactly one report");
        assert_eq!(
            jsons[0].file_stem(),
            htmls[0].file_stem(),
            "the record and the report share one stem"
        );
        let html = std::fs::read_to_string(&htmls[0]).expect("the report is readable");
        assert!(html.contains("<svg"), "the report is a real chart");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 5.2: a run that logged no accepted reading writes nothing — not even the directory.
    #[tokio::test]
    async fn a_session_without_readings_writes_nothing() {
        let dir = temp_session_dir("empty");
        let _ = std::fs::remove_dir_all(&dir);
        let (tx, _report_rx) = tokio::sync::broadcast::channel(16);
        let reading_rx = tx.subscribe();
        let cancel = CancellationToken::new();
        let handle = spawn_actor(dir.clone(), tx.clone(), reading_rx, cancel.clone());

        // A link loss and zero reports: no accepted reading ever arrives.
        tx.send(AppUpdate::ConnectionLost)
            .expect("reaches the actor");
        tx.send(AppUpdate::HeartRateStatus(status(0)))
            .expect("reaches the actor");
        // Let a few flush intervals pass: an empty session stays silent.
        tokio::time::sleep(TEST_FLUSH * 4).await;

        cancel.cancel();
        handle.await.expect("the actor shuts down cleanly");
        assert!(
            !dir.exists(),
            "a session without readings must not create the directory: {}",
            dir.display()
        );
    }
}
