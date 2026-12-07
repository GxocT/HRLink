use chrono::{DateTime, Local};
use ratatui::widgets::TableState;
use std::collections::VecDeque;
use std::num::Wrapping;
use std::path::PathBuf;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{
    broadcast::{self, Receiver as BReceiver, Sender as BSender},
    mpsc::{self, Receiver, Sender},
};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};
use tui_input::Input;

use crate::args::{SubCommands, TopLevelCmd};
use crate::broadcast;
use crate::errors::AppError;
use crate::heart_rate::ble::HEART_RATE_SERVICE_UUID;
use crate::heart_rate::dummy::dummy_thread;
use crate::http::http_publish_thread;
use crate::settings::{HttpUrlParts, Settings, ViewMode, ZONE_MAX_BPM_RANGE};
use crate::ui::table_state_scroll;
use crate::widgets::prompts::SavePromptChoice;
use crate::zones::{Boundaries, Zone};
use crate::{
    heart_rate::HeartRateStatus,
    heart_rate::ble::start_notification_thread,
    logging::file_logging_thread,
    logging::session_logging_thread,
    scan::{bluetooth_event_thread, get_characteristics},
    session::resolve_session_dir,
    structs::{Characteristic, DeviceInfo},
    widgets::heart_rate_display::{
        CHART_BPM_MAX_ELEMENTS, CHART_BPM_VERT_MARGIN, CHART_RR_MAX_ELEMENTS, CHART_RR_VERT_MARGIN,
    },
};

// DeviceUpdate is already large (it carries the same allow), so AppRx inherits the size difference
#[allow(clippy::large_enum_variant)]
pub enum AppRx {
    DeviceUpdate(DeviceUpdate),
    AppUpdate(AppUpdate),
}

#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
pub enum DeviceUpdate {
    ConnectedEvent(String),
    DisconnectedEvent(String),
    DeviceInfo(DeviceInfo),
    Characteristics(Vec<Characteristic>),
    Error(ErrorPopup),
}

#[derive(Debug, Clone)]
pub enum AppUpdate {
    HeartRateStatus(HeartRateStatus),
    /// The HR link was established with this device. Emitted by the BLE actor after a
    /// successful subscribe, and again after every reconnect: the session record takes
    /// its device identity from here and resets its energy baseline.
    DeviceConnected {
        name: String,
        address: String,
    },
    /// An established HR link stopped delivering data (the actor's no-data watchdog, or
    /// the notification stream ending without cancellation). The BLE actor is the single
    /// source of truth for link loss; the OS-level events in `scan.rs` stay UI-only, so a
    /// dropout is never counted twice.
    ConnectionLost,
    /// The publisher bound successfully: the canonical URL a consumer can poll.
    HttpReady(String),
    /// A replacement publisher could not bind: the app restores the previous address.
    HttpBindFailed {
        failed: String,
        previous: String,
    },
    Error(ErrorPopup),
}

impl From<HeartRateStatus> for AppUpdate {
    fn from(hr: HeartRateStatus) -> Self {
        Self::HeartRateStatus(hr)
    }
}

impl From<ErrorPopup> for AppUpdate {
    fn from(error: ErrorPopup) -> Self {
        Self::Error(error)
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum AppView {
    BleDeviceSelection,
    HeartRateView,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy, Default)]
pub enum SubState {
    #[default]
    None,
    ConnectingForCharacteristics,
    CharacteristicView,
    SaveDevicePrompt,
    ConnectingForHeartRate,
    /// The settings list is open; screen keys navigate it.
    SettingsView,
    /// A settings text field has focus; keys go to the field.
    SettingsEdit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorPopup {
    Intermittent(String),
    UserMustDismiss(String),
    Fatal(String),
    FatalDetailed(String, String),
}

impl ErrorPopup {
    #[allow(clippy::needless_pass_by_value)]
    pub fn detailed(message: &str, error: AppError) -> Self {
        Self::FatalDetailed(message.to_owned(), error.to_string())
    }
    // pub fn detailed_str(message: &str, error: &str) -> Self {
    //     Self::FatalDetailed(message.to_owned(), error.to_owned())
    // }
}

/// The settings the settings screen offers for editing, as an editable copy of the live
/// ones. `[misc]`, `[ble]` and `[dummy]` are deliberately absent: they need actor
/// restarts this change does not provide.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsDraft {
    pub http_enabled: bool,
    pub http_url: String,
    pub session_stats_use_12hr: bool,
    pub chart_rr_enabled: bool,
    pub charts_combine: bool,
    pub chart_rr_clamp_high: bool,
    pub chart_rr_clamp_low: bool,
    pub chart_rr_max: f64,
    pub zones_enabled: bool,
    pub zones_max_bpm: u16,
    pub view_mode: ViewMode,
}

/// Editable row indices within the settings list.
pub const SETTINGS_ROW_HTTP_ENABLED: usize = 0;
pub const SETTINGS_ROW_HTTP_URL: usize = 1;
/// Rows 2..=6 are the `[tui]` toggles; row 7 is `tui.chart_rr_max`, rows 8..=10 the zone
/// switch, the maximum heart rate field, and the start-view row. There is no BPM toggle:
/// the BPM chart is always visible.
pub const SETTINGS_ROW_CHART_RR_MAX: usize = 7;
pub const SETTINGS_ROW_ZONES_ENABLED: usize = 8;
pub const SETTINGS_ROW_ZONES_MAX_BPM: usize = 9;
pub const SETTINGS_ROW_VIEW_MODE: usize = 10;
pub const SETTINGS_ROWS: usize = 11;

// How far back the dashboard's "(2m)" recent-average window reaches, in seconds.
// Deliberately a time window, not CHART_BPM_MAX_ELEMENTS samples: the BLE notification
// rate is device-chosen and dummy mode's bpm_speed is configurable, so a sample-count
// window would not keep the "(2m)" promise.
pub const SESSION_AVG_WINDOW_SECS: f64 = 120.0;

pub struct App {
    // Devices as found by the BLE thread
    pub ble_rx: Receiver<DeviceUpdate>,
    pub ble_tx: Sender<DeviceUpdate>,
    // A Sender that can be used to trigger the BLE thread to restart it's objects from other threads
    ble_restart_tx: Option<Sender<()>>,
    // (Usually) Status updates from the heart rate monitor
    // Can also be errors from other actors
    pub broadcast_rx: BReceiver<AppUpdate>,
    pub broadcast_tx: BSender<AppUpdate>,
    pub error_message: Option<ErrorPopup>,
    pub ble_scan_paused: Arc<AtomicBool>,
    /// The id of the device this process connected to (set in the `ConnectedEvent`
    /// handler for the selected device), or `None` if it never did. Debug-only
    /// diagnostic: it is what lets the disconnect log tell a stale event (the OS
    /// delivering a previous session's teardown) from a real one. Never reset while
    /// the process lives, so a follow-up teardown after a real disconnect still
    /// reads as real.
    pub connected_device_id_in_session: Option<String>,
    pub view: AppView,
    pub sub_state: SubState,
    pub table_state: TableState,
    pub prompt_state: TableState,
    pub should_save_ble_device: bool,
    pub allow_modifying_config: bool,
    // devices with the heart rate service
    // UI references this using table_state as the index
    pub discovered_devices: Vec<DeviceInfo>,
    pub quick_connect_ui: bool,
    pub characteristic_scroll: usize,
    pub selected_characteristics: Vec<Characteristic>,
    // True from pressing the inspect key until that inspection's characteristics arrive,
    // which is what tells the overlay "still loading" from "nothing relevant found".
    pub inspection_in_progress: bool,
    pub frame_count: Wrapping<usize>,
    pub settings: Settings,
    pub heart_rate_status: HeartRateStatus,
    /// The zone of the latest reading, `None` while `zones.enabled` is false. Recomputed
    /// whenever a reading is accepted or the `[zones]` settings change.
    pub current_zone: Option<Zone>,
    pub cancel_app: CancellationToken,
    pub cancel_actors: CancellationToken,
    pub ble_thread_handle: Option<JoinHandle<()>>,
    pub hr_thread_handle: Option<JoinHandle<()>>,
    pub file_logging_handle: Option<JoinHandle<()>>,
    pub session_logging_handle: Option<JoinHandle<()>>,
    pub dummy_thread_handle: Option<JoinHandle<()>>,
    pub http_thread_handle: Option<JoinHandle<()>>,
    // Per-actor cancellation so the HTTP publisher can be stopped and re-spawned at
    // runtime when the published address changes.
    http_cancel: Option<CancellationToken>,
    // Completion signal for the Windows console-control handler (`console_ctrl`): sent by
    // `join_threads` once the BLE thread has been joined, i.e. the link is down. The receiver
    // is handed to the handler in `run_tui`.
    pub shutdown_done_tx: Option<std::sync::mpsc::Sender<()>>,
    pub shutdown_done_rx: Option<std::sync::mpsc::Receiver<()>>,
    // Raw histories
    pub heart_rate_history: VecDeque<f64>,
    pub rr_history: VecDeque<f64>,
    // Used for the graphs in the heart rate view
    pub bpm_dataset: Vec<(f64, f64)>,
    pub rr_dataset: Vec<(f64, f64)>,
    pub session_high_bpm: (f64, DateTime<Local>),
    pub session_low_bpm: (f64, DateTime<Local>),
    // Mean over every accepted reading this session (sum/count), plus the rolling
    // time window behind the "(2m)" average in the Session Avg column.
    pub session_bpm_sum: f64,
    pub session_bpm_count: u64,
    pub bpm_window: VecDeque<(Instant, f64)>,
    // Usually same as session but can have a margin applied
    pub chart_high_bpm: f64,
    pub chart_mid_bpm: f64,
    pub chart_low_bpm: f64,
    pub chart_high_rr: f64,
    pub chart_mid_rr: f64,
    pub chart_low_rr: f64,
    ignore_margins_for_vhs: bool,
    pub http_url: Option<String>,
    pub config_path: PathBuf,
    // Editable copy of the settings slice the settings screen offers; present while
    // SubState is SettingsView/SettingsEdit, discarded when the screen closes.
    pub settings_draft: Option<SettingsDraft>,
    // Row cursor within the settings list.
    pub settings_state: TableState,
    // Buffer for the settings text field while SubState is SettingsEdit.
    pub settings_input: Input,
    // Last apply-validation failure, shown inside the settings overlay.
    pub settings_error: Option<String>,
}

impl App {
    pub fn build(arg_config: &TopLevelCmd, parent_token: Option<CancellationToken>) -> Self {
        let (ble_tx, ble_rx) = mpsc::channel(50);
        let (broadcast_tx, broadcast_rx) = broadcast::channel::<AppUpdate>(50);

        let exe_path = std::env::current_exe().expect("Failed to get executable path");

        let config_path = arg_config.config_override.clone().unwrap_or_else(|| {
            let config_name = exe_path.with_extension("toml");
            let config_name = config_name
                .file_name()
                .expect("Failed to build config name");
            PathBuf::from(config_name)
        });

        let mut table_state = TableState::default();
        let mut prompt_state = TableState::default();
        table_state.select(Some(0));
        prompt_state.select(Some(0));

        let cancel_app = parent_token.unwrap_or_default();
        let cancel_actors = cancel_app.child_token();
        let (shutdown_done_tx, shutdown_done_rx) = std::sync::mpsc::channel::<()>();

        let allow_modifying_config = !arg_config.no_save;
        let settings = match Settings::load(config_path.clone(), arg_config.config_required) {
            Ok(settings) => settings,
            // 0.x beta: an invalid configuration is not an error the user has to fix — it is
            // reset to defaults. `Settings::load` still detects and names the problem; the
            // reaction is a warn log and a fresh default file, unless `-n` forbids the write.
            Err(e) => {
                warn!("Configuration invalid ({}); starting with defaults", e);
                if allow_modifying_config
                    && let Err(write_err) = Settings::defaults().save(&config_path)
                {
                    error!("Failed to write the default configuration: {}", write_err);
                }
                Settings::defaults()
            }
        };
        // The zone view paints from the first frame: with zones on, the pre-first-reading
        // state is the 0 BPM reading's zone.
        let initial_zone = if settings.zones.enabled {
            Some(Boundaries::from_max_bpm(settings.zones.max_bpm).zone_of(0.0))
        } else {
            None
        };
        Self {
            ble_tx,
            ble_rx,
            ble_restart_tx: None,
            broadcast_rx,
            broadcast_tx,
            ble_scan_paused: Arc::new(AtomicBool::default()),
            connected_device_id_in_session: None,
            view: AppView::BleDeviceSelection,
            sub_state: SubState::None,
            table_state,
            prompt_state,
            should_save_ble_device: false,
            allow_modifying_config,
            discovered_devices: Vec::new(),
            quick_connect_ui: false,
            characteristic_scroll: 0,
            selected_characteristics: Vec::new(),
            inspection_in_progress: false,
            frame_count: Wrapping::default(),
            error_message: None,
            settings,
            heart_rate_status: HeartRateStatus::default(),
            current_zone: initial_zone,
            heart_rate_history: VecDeque::with_capacity(CHART_BPM_MAX_ELEMENTS),
            rr_history: VecDeque::with_capacity(CHART_RR_MAX_ELEMENTS),
            bpm_dataset: Vec::with_capacity(CHART_BPM_MAX_ELEMENTS),
            rr_dataset: Vec::with_capacity(CHART_RR_MAX_ELEMENTS),
            cancel_app,
            cancel_actors,
            ble_thread_handle: None,
            hr_thread_handle: None,
            file_logging_handle: None,
            session_logging_handle: None,
            dummy_thread_handle: None,
            http_thread_handle: None,
            http_cancel: None,
            shutdown_done_tx: Some(shutdown_done_tx),
            shutdown_done_rx: Some(shutdown_done_rx),
            session_high_bpm: (0.0, Local::now()),
            session_low_bpm: (0.0, Local::now()),
            session_bpm_sum: 0.0,
            session_bpm_count: 0,
            bpm_window: VecDeque::new(),
            chart_high_bpm: 0.0,
            chart_low_bpm: 0.0,
            chart_mid_bpm: 0.0,
            chart_high_rr: 0.0,
            chart_low_rr: 0.0,
            chart_mid_rr: 0.0,
            ignore_margins_for_vhs: false,
            http_url: None,
            config_path,
            settings_draft: None,
            settings_state: TableState::default(),
            settings_input: Input::default(),
            settings_error: None,
        }
    }

    pub fn init(&mut self, arg_config: &TopLevelCmd) {
        // Return early if error is present
        if let Some(error) = self.error_message.take() {
            self.handle_error_update(error);
            return;
        }
        // Or if initial config save failed
        if !self.try_save_settings() {
            return;
        }
        self.start_logging_threads();
        self.start_http_thread(None);
        // HR source selection
        if let Some(subcommands) = arg_config.subcommands.as_ref() {
            match subcommands {
                SubCommands::Ble(_) => self.start_bluetooth_event_thread(),
                SubCommands::Dummy(dummy) => {
                    self.ignore_margins_for_vhs = dummy.vhs;
                    self.start_dummy_thread(dummy.speed, dummy.vhs);
                }
            }
            return;
        }

        if self.settings.dummy.enabled {
            self.start_dummy_thread(None, false);
        } else {
            self.start_bluetooth_event_thread();
        }
    }

    // Had to break this apart into two functions, since the parent
    // tokio::select could cancel any concurrent handling if a terminal event came in
    pub async fn app_receivers(&mut self) -> AppRx {
        tokio::select! {
            // Check for updates from BLE Thread
            Some(new_device_info) = self.ble_rx.recv() => {
                // debug!("ble: {new_device_info:?}");
                AppRx::DeviceUpdate(new_device_info)
            }
            // HR Notification Updates
            Ok(hr_data) = self.broadcast_rx.recv() => {
                // debug!("broadcast: {hr_data:?}");
                AppRx::AppUpdate(hr_data)
            }
        }
    }

    pub fn app_handlers(&mut self, data: AppRx) {
        match data {
            AppRx::DeviceUpdate(new_device_info) => self.device_info_callback(new_device_info),
            AppRx::AppUpdate(hr_data) => {
                match hr_data {
                    AppUpdate::HeartRateStatus(data) => {
                        if data.heart_rate_bpm > 0 || !data.rr_intervals.is_empty() {
                            // Assume we have proper data now
                            self.view = AppView::HeartRateView;
                            if self.sub_state == SubState::ConnectingForHeartRate {
                                self.sub_state = SubState::None;
                            }
                            // Dismiss intermittent errors if we just got a notification packet
                            if let Some(ErrorPopup::Intermittent(_)) = self.error_message {
                                self.error_message = None;
                            }
                            self.append_to_history(&data);
                        }
                        self.heart_rate_status = data;
                        self.recompute_zone();
                    }
                    AppUpdate::DeviceConnected { .. } | AppUpdate::ConnectionLost => {
                        // Typed link events for the session actors; the UI's disconnect
                        // feedback comes from the popups the BLE actor broadcasts itself.
                    }
                    AppUpdate::Error(error) => self.handle_error_update(error),
                    AppUpdate::HttpReady(url) => {
                        self.http_url = Some(url);
                    }
                    AppUpdate::HttpBindFailed { failed, previous } => {
                        error!("HTTP re-bind to {failed} failed, restoring {previous}");
                        // The new address never took effect: restore the stored value,
                        // re-spawn the previous publisher, and tell the user.
                        self.settings.http.url = previous;
                        self.try_save_settings();
                        self.start_http_thread(None);
                        self.handle_error_update(ErrorPopup::UserMustDismiss(format!(
                            "Could not listen on {failed}.\nPublishing stays at http://{}",
                            self.settings.http.url
                        )));
                    }
                }
            }
        }
    }

    // TODO Proper actor/handle structures for threads
    // This is a bit much
    pub fn start_bluetooth_event_thread(&mut self) {
        let pause_signal_clone = Arc::clone(&self.ble_scan_paused);
        let app_tx_clone = self.ble_tx.clone();
        let shutdown_requested_clone = self.cancel_actors.clone();
        let (restart_tx, restart_rx) = mpsc::channel(1);
        self.ble_restart_tx = Some(restart_tx);
        debug!("Spawning Bluetooth CentralEvent thread");
        self.ble_thread_handle = Some(tokio::spawn(async move {
            bluetooth_event_thread(
                app_tx_clone,
                restart_rx,
                pause_signal_clone,
                shutdown_requested_clone,
            )
            .await
        }));
    }

    pub fn connect_for_characteristics(&mut self) {
        let Some(selected_device) = self.get_selected_device() else {
            return;
        };

        debug!("(C) Pausing BLE scan");
        self.ble_scan_paused.store(true, Ordering::SeqCst);

        let device = selected_device.clone();
        let app_tx_clone = self.ble_tx.clone();

        debug!("Spawning characteristics thread");
        self.inspection_in_progress = true;
        // Drop the previous inspection's rows, so the overlay can say it is still loading
        // instead of showing a stale list.
        self.selected_characteristics = Vec::new();
        self.characteristic_scroll = 0;
        self.sub_state = SubState::ConnectingForCharacteristics;
        // TODO make this not another thread maybe
        tokio::spawn(async move { get_characteristics(app_tx_clone, device).await });
    }

    pub fn connect_for_hr(&mut self, quick_connect_device: Option<&DeviceInfo>) {
        if self.hr_thread_handle.is_some() {
            debug!("Not spawning extra notification thread");
            return;
        }
        let selected_device = if let Some(device) = quick_connect_device {
            device
        } else {
            if self.discovered_devices.is_empty() {
                return;
            }
            // Let's check if we're okay asking to saving this device
            if !self.settings.ble.never_ask_to_save
                && self.allow_modifying_config
                && self.sub_state != SubState::SaveDevicePrompt
                // Skip the prompt if we know the device
                && !self.is_device_saved(None)
            {
                debug!("Asking to save device");
                self.prompt_state.select(Some(0));
                self.sub_state = SubState::SaveDevicePrompt;
                return;
            }

            let selected_index = self.table_state.selected().unwrap_or(0);
            self.discovered_devices
                .get(selected_index)
                .expect("Chosen device missing")
        };

        debug!("(HR) Pausing BLE scan");
        self.ble_scan_paused.store(true, Ordering::SeqCst);
        self.sub_state = SubState::ConnectingForHeartRate;

        let device = selected_device.clone();
        let hr_tx_clone = self.broadcast_tx.clone();
        let restart_tx_clone = self.ble_restart_tx.clone().expect("BLE Restart TX missing");
        let shutdown_requested_clone = self.cancel_actors.clone();
        let ble_packet_timeout = self.settings.ble.packet_timeout_secs;
        let ble_packet_timeout = if ble_packet_timeout == 0 {
            Duration::from_secs(30)
        } else {
            Duration::from_secs(self.settings.ble.packet_timeout_secs.into())
        };
        // Not leaving as Duration as it's being used to check an abs difference
        let rr_ignore_after_empty = self.settings.ble.rr_ignore_after_empty as usize;
        debug!("Spawning notification thread, AppView: {:?}", self.view);
        self.hr_thread_handle = Some(tokio::spawn(async move {
            start_notification_thread(
                hr_tx_clone,
                restart_tx_clone,
                device,
                rr_ignore_after_empty,
                ble_packet_timeout,
                shutdown_requested_clone,
            )
            .await
        }));
    }

    fn is_device_saved(&self, given_device: Option<&DeviceInfo>) -> bool {
        if self.settings.ble.saved_name.is_empty() && self.settings.ble.saved_address.is_empty() {
            return false;
        }

        let device = given_device.unwrap_or_else(|| self.get_selected_device().unwrap());

        device.name == self.settings.ble.saved_name
            || device.address == self.settings.ble.saved_address
    }

    pub fn start_logging_threads(&mut self) {
        let file_logging_enabled =
            self.settings.misc.write_bpm_to_file || self.settings.misc.write_rr_to_file;
        if file_logging_enabled {
            let misc_settings_clone = self.settings.misc.clone();
            let shutdown_requested_clone = self.cancel_actors.clone();
            let broadcast_rx = self.broadcast_tx.subscribe();
            let broadcast_tx = self.broadcast_tx.clone();

            debug!("Spawning Data Logging thread");
            self.file_logging_handle = Some(tokio::spawn(async move {
                file_logging_thread(
                    broadcast_rx,
                    broadcast_tx,
                    misc_settings_clone,
                    shutdown_requested_clone,
                )
                .await
            }));
        }

        // The session actor spawns once per run: one app run is one session, and its
        // boundaries (start time, zone maximum) are fixed here, not by later settings.
        if self.settings.session.enabled {
            let config_dir = self
                .config_path
                .parent()
                .unwrap_or_else(|| std::path::Path::new("."));
            let session_dir = resolve_session_dir(&self.settings.session.dir, config_dir);
            let max_bpm = self.settings.zones.max_bpm;
            let zone_theme = self.settings.zones.theme.index();
            let shutdown_requested_clone = self.cancel_actors.clone();
            let broadcast_rx = self.broadcast_tx.subscribe();
            let broadcast_tx = self.broadcast_tx.clone();

            debug!("Spawning Session Logging thread");
            self.session_logging_handle = Some(tokio::spawn(async move {
                session_logging_thread(
                    broadcast_rx,
                    broadcast_tx,
                    session_dir,
                    max_bpm,
                    zone_theme,
                    shutdown_requested_clone,
                )
                .await;
            }));
        }
    }

    pub fn start_dummy_thread(&mut self, seconds_override: Option<f32>, vhs_prefill: bool) {
        let broadcast_tx = self.broadcast_tx.clone();
        let shutdown_requested_clone = self.cancel_actors.clone();
        let dummy_settings_clone = self.settings.dummy.clone();
        debug!("Spawning Dummy thread");
        self.view = AppView::HeartRateView;
        self.chart_high_rr = self.settings.tui.chart_rr_max;
        self.dummy_thread_handle = Some(tokio::spawn(async move {
            dummy_thread(
                broadcast_tx,
                dummy_settings_clone,
                seconds_override,
                vhs_prefill,
                shutdown_requested_clone,
            )
            .await
        }));
    }

    pub fn start_http_thread(&mut self, previous_url: Option<String>) {
        self.stop_http();
        if !self.settings.http.enabled {
            return;
        }
        let broadcast_tx = self.broadcast_tx.clone();
        let cancel = self.cancel_actors.child_token();
        self.http_cancel = Some(cancel.clone());
        let http_settings_clone = self.settings.http.clone();
        debug!("Spawning HTTP publisher thread");
        self.http_thread_handle = Some(tokio::spawn(async move {
            http_publish_thread(broadcast_tx, http_settings_clone, previous_url, cancel).await;
        }));
    }

    /// Stops the HTTP publisher (if running) and clears the published URL. The per-actor
    /// token lets other actors keep running untouched.
    pub fn stop_http(&mut self) {
        if let Some(token) = self.http_cancel.take() {
            token.cancel();
        }
        self.http_thread_handle = None;
        self.http_url = None;
    }

    /// Re-spawns the HTTP publisher for an applied settings change, telling the new actor
    /// the address to fall back to if its bind fails.
    pub fn restart_http(&mut self, previous_url: String) {
        self.start_http_thread(Some(previous_url));
    }

    pub async fn join_threads(&mut self) {
        let duration = Duration::from_secs(3);
        info!("Sending shutdown signal to threads!");
        self.cancel_app.cancel();

        if let Some(handle) = self.ble_thread_handle.take() {
            debug!("Joining BLE thread");
            if let Err(err) = timeout(duration, handle).await {
                error!("Failed to join BLE thread: {:?}", err);
            }
        }

        if let Some(handle) = self.hr_thread_handle.take() {
            debug!("Joining HR thread");
            if let Err(err) = timeout(duration, handle).await {
                error!("Failed to join HR thread: {:?}", err);
            }
        }

        if let Some(handle) = self.file_logging_handle.take() {
            debug!("Joining File Logging thread");
            if let Err(err) = timeout(duration, handle).await {
                error!("Failed to join File Logging thread: {:?}", err);
            }
        }

        if let Some(handle) = self.session_logging_handle.take() {
            debug!("Joining Session Logging thread");
            if let Err(err) = timeout(duration, handle).await {
                error!("Failed to join Session Logging thread: {:?}", err);
            }
        }

        // The BLE link is down (or its join timed out) and the session record has landed:
        // tell the console-control handler it can let the process go. It used to fire right
        // after the BLE join, which raced the session actor's finalization write — the
        // handler's `process::exit` could land mid-record.
        if let Some(tx) = self.shutdown_done_tx.take() {
            let _ = tx.send(());
        }

        if let Some(handle) = self.dummy_thread_handle.take() {
            debug!("Joining Dummy thread");
            if let Err(err) = timeout(duration, handle).await {
                error!("Failed to join Dummy thread: {:?}", err);
            }
        }

        if let Some(handle) = self.http_thread_handle.take() {
            debug!("Joining HTTP publisher thread");
            if let Err(err) = timeout(duration, handle).await {
                error!("Failed to join HTTP publisher thread: {:?}", err);
            }
        }
    }

    /// Wrapper for `save_settings` that handles errors and returns just a success bool
    pub fn try_save_settings(&mut self) -> bool {
        if let Err(e) = self.save_settings() {
            error!("Couldn't save settings! {}", e);
            self.handle_error_update(ErrorPopup::detailed("Couldn't save settings!", e));

            false
        } else {
            true
        }
    }

    fn save_settings(&self) -> Result<(), AppError> {
        if self.allow_modifying_config
        // && !self.cancel_actors.is_cancelled()
        {
            self.settings.save(&self.config_path)
        } else {
            Ok(())
        }
    }

    pub fn try_save_device(&mut self, given_device: Option<&DeviceInfo>) {
        if self.should_save_ble_device && self.allow_modifying_config
        // && !self.cancel_actors.is_cancelled()
        {
            let device = given_device.unwrap_or_else(|| self.get_selected_device().unwrap());

            let new_id = device.get_id();
            let new_name = device.name.clone();

            if new_id.is_empty() || new_name.is_empty() {
                return;
            }

            let damaged = self.settings.ble.saved_address != new_id
                || self.settings.ble.saved_name != new_name;

            // TODO See if I can find a way to get "Unknown" programatically,
            // not a fan of hardcoding it (and it's "" in the ::default())
            // Maybe do a .new() and supply a None?
            if damaged && new_name != "Unknown" {
                self.settings.ble.saved_address.clone_from(&new_id);
                self.settings.ble.saved_name.clone_from(&new_name);
                info!("Updating saved device! Name: {} MAC: {}", new_name, new_id);
                self.try_save_settings();
            }
        }
    }

    pub fn get_selected_device(&self) -> Option<&DeviceInfo> {
        self.table_state
            .selected()
            .and_then(|selected_index| self.discovered_devices.get(selected_index))
    }

    /// Record what this process connected to (the selected device, regardless of the
    /// view), so the disconnect diagnostics can later tell a stale event from a real one.
    fn record_session_connection(&mut self, id: &str) {
        if self
            .get_selected_device()
            .is_some_and(|device| device.id == id)
        {
            self.connected_device_id_in_session = Some(id.to_string());
        }
    }

    /// Debug-only diagnostics for a disconnect event: stale (this process never connected
    /// to that device, e.g. the OS delivering a previous session's teardown) or real (it
    /// did). Release builds compile this out entirely.
    #[cfg(debug_assertions)]
    fn log_disconnect_diagnostics(&self, disconnected_id: &str) {
        let connected_id = self.connected_device_id_in_session.as_deref();
        let is_real = connected_id == Some(disconnected_id);
        info!(
            "BLE disconnect diagnostics: event for device {:?}, current view {:?}, this process connected to {:?} => event is {}",
            disconnected_id,
            self.view,
            connected_id.unwrap_or("<none>"),
            if is_real {
                "REAL (a connection was established in this session)"
            } else {
                "STALE (no connection was established in this session)"
            }
        );
    }

    pub fn is_idle_on_ble_selection(&self) -> bool {
        self.error_message.is_none()
            && self.view == AppView::BleDeviceSelection
            && self.sub_state == SubState::None
    }

    /// The settings screen opens from either screen — the device list or, after a quick
    /// connect, the heart rate dashboard — as long as nothing else owns the screen.
    pub fn can_open_settings(&self) -> bool {
        self.error_message.is_none()
            && self.sub_state == SubState::None
            && matches!(
                self.view,
                AppView::BleDeviceSelection | AppView::HeartRateView
            )
    }

    /// True while the heart rate dashboard owns the screen, so its quick keys
    /// (`b`/`r`, `o`) are live: no popup, no overlay, no settings screen on top.
    pub fn is_on_dashboard(&self) -> bool {
        self.error_message.is_none()
            && self.view == AppView::HeartRateView
            && self.sub_state == SubState::None
    }

    /// The dashboard's `r` quick toggle: show/hide the RR chart for this run only.
    /// Deliberately in-memory: it never writes the config file, the settings screen
    /// stays the only place that persists the `[tui]` chart options. The BPM chart has
    /// no counterpart toggle — it is always visible.
    pub const fn toggle_rr_chart(&mut self) {
        self.settings.tui.chart_rr_enabled = !self.settings.tui.chart_rr_enabled;
    }

    /// The dashboard's `z` quick toggle: show/hide the zone background bands.
    pub const fn toggle_zone_bg(&mut self) {
        self.settings.zones.enabled = !self.settings.zones.enabled;
    }

    /// The `t` key: cycle the zone color palette to the next one and persist the choice,
    /// so a restart restores the selected theme (mirrors `toggle_zone_view`).
    pub fn cycle_zone_theme(&mut self) {
        self.settings.zones.theme = self.settings.zones.theme.next();
        let _ = self.save_settings();
    }

    /// Re-derives the painted zone from the latest reading and the `[zones]` settings.
    /// While zones are disabled there is no zone to paint, so the value is `None`; the zone
    /// view itself stays reachable through `v`, and its chart paints from `zone_of` anyway.
    /// Called on every accepted reading and whenever the `[zones]` settings change.
    pub fn recompute_zone(&mut self) {
        if !self.settings.zones.enabled {
            self.current_zone = None;
            return;
        }
        let boundaries = Boundaries::from_max_bpm(self.settings.zones.max_bpm);
        self.current_zone =
            Some(boundaries.zone_of(f64::from(self.heart_rate_status.heart_rate_bpm)));
    }

    /// The dashboard screen to render: `tui.view_mode` is the only source, written both by
    /// the `v` quick toggle and by the settings row. `zones.enabled` does not pin it - the
    /// zone screen stays reachable while the background bands are off.
    pub const fn effective_view(&self) -> ViewMode {
        self.settings.tui.view_mode
    }

    /// The dashboard's `v` toggle: switches between the BPM+RR and zone views by writing
    /// `tui.view_mode`, and persists the choice to the config file. Never inert - `v` is a
    /// screen switch, independent of the zone background bands.
    pub fn toggle_zone_view(&mut self) {
        self.settings.tui.view_mode = if self.effective_view() == ViewMode::Zones {
            ViewMode::BpmRr
        } else {
            ViewMode::Zones
        };
        let _ = self.save_settings();
    }

    /// Opens the settings screen with a fresh draft, only from an idle screen (never
    /// over popups or other overlays).
    pub fn open_settings(&mut self) {
        if !self.can_open_settings() {
            return;
        }
        let tui = &self.settings.tui;
        self.settings_draft = Some(SettingsDraft {
            http_enabled: self.settings.http.enabled,
            http_url: self.settings.http.url.clone(),
            session_stats_use_12hr: tui.session_stats_use_12hr,
            chart_rr_enabled: tui.chart_rr_enabled,
            charts_combine: tui.charts_combine,
            chart_rr_clamp_high: tui.chart_rr_clamp_high,
            chart_rr_clamp_low: tui.chart_rr_clamp_low,
            chart_rr_max: tui.chart_rr_max,
            zones_enabled: self.settings.zones.enabled,
            zones_max_bpm: self.settings.zones.max_bpm,
            view_mode: tui.view_mode,
        });
        self.settings_state.select(Some(0));
        self.settings_error = None;
        self.sub_state = SubState::SettingsView;
    }

    /// Closes the settings screen, discarding any un-applied draft.
    pub fn close_settings(&mut self) {
        self.settings_draft = None;
        self.settings_error = None;
        self.sub_state = SubState::None;
    }

    /// Activates the selected settings row: toggles (and the view-mode row) flip and
    /// commit immediately, text rows open the field for editing.
    pub fn activate_settings_row(&mut self) {
        if self.settings_draft.is_none() {
            return;
        }
        let row = self.settings_state.selected().unwrap_or(0);
        match row {
            SETTINGS_ROW_HTTP_URL | SETTINGS_ROW_CHART_RR_MAX | SETTINGS_ROW_ZONES_MAX_BPM => {
                let draft = self.settings_draft.as_ref().expect("checked above");
                let value = match row {
                    SETTINGS_ROW_HTTP_URL => draft.http_url.clone(),
                    SETTINGS_ROW_ZONES_MAX_BPM => draft.zones_max_bpm.to_string(),
                    _ => draft.chart_rr_max.to_string(),
                };
                self.settings_input = Input::new(value);
                self.settings_error = None;
                self.sub_state = SubState::SettingsEdit;
            }
            SETTINGS_ROW_VIEW_MODE => {
                if let Some(draft) = self.settings_draft.as_mut() {
                    draft.view_mode = if draft.view_mode == ViewMode::Zones {
                        ViewMode::BpmRr
                    } else {
                        ViewMode::Zones
                    };
                }
                self.commit_settings_draft();
            }
            SETTINGS_ROW_HTTP_ENABLED | SETTINGS_ROW_ZONES_ENABLED | 2..=6 => {
                if let Some(draft) = self.settings_draft.as_mut() {
                    match row {
                        SETTINGS_ROW_HTTP_ENABLED => draft.http_enabled = !draft.http_enabled,
                        SETTINGS_ROW_ZONES_ENABLED => {
                            draft.zones_enabled = !draft.zones_enabled;
                        }
                        2 => draft.session_stats_use_12hr = !draft.session_stats_use_12hr,
                        3 => draft.chart_rr_enabled = !draft.chart_rr_enabled,
                        4 => draft.charts_combine = !draft.charts_combine,
                        5 => draft.chart_rr_clamp_high = !draft.chart_rr_clamp_high,
                        6 => draft.chart_rr_clamp_low = !draft.chart_rr_clamp_low,
                        _ => {}
                    }
                }
                self.commit_settings_draft();
            }
            _ => {}
        }
    }

    /// Abandons the active text field: the draft keeps its previous value.
    pub fn cancel_settings_field(&mut self) {
        self.settings_error = None;
        self.sub_state = SubState::SettingsView;
    }

    /// Applies the active text field into the draft, then commits the draft when the value
    /// parses. A parse failure keeps the field editable with the error shown.
    pub fn apply_settings_field(&mut self) {
        let row = self.settings_state.selected().unwrap_or(0);
        let value = self.settings_input.value().trim().to_owned();

        let new_value: Result<String, String> = if row == SETTINGS_ROW_HTTP_URL {
            HttpUrlParts::parse_field(&value)
                .map(|parts| parts.stored())
                .map_err(|err| err.to_string())
        } else if row == SETTINGS_ROW_ZONES_MAX_BPM {
            // A whole number inside the accepted range, or an inline error naming the
            // rejected value; the previous maximum and the painted zone stay untouched.
            value
                .parse::<u16>()
                .ok()
                .filter(|value| ZONE_MAX_BPM_RANGE.contains(value))
                .map(|value| value.to_string())
                .ok_or_else(|| {
                    format!(
                        "expected a whole number of BPM in the range {}-{}, got {value}",
                        ZONE_MAX_BPM_RANGE.start(),
                        ZONE_MAX_BPM_RANGE.end()
                    )
                })
        } else {
            value
                .parse::<f64>()
                .ok()
                .filter(|value| value.is_finite() && *value > 0.0)
                .map(|value| value.to_string())
                .ok_or_else(|| "expected a number greater than 0".to_string())
        };

        let new_value = match new_value {
            Ok(value) => value,
            Err(message) => {
                error!("Settings apply rejected {value:?}: {message}");
                self.settings_error = Some(message);
                return;
            }
        };

        if let Some(draft) = self.settings_draft.as_mut() {
            if row == SETTINGS_ROW_HTTP_URL {
                draft.http_url = new_value;
            } else if row == SETTINGS_ROW_ZONES_MAX_BPM {
                draft.zones_max_bpm = new_value.parse::<u16>().unwrap_or(draft.zones_max_bpm);
            } else if let Ok(parsed) = new_value.parse::<f64>() {
                draft.chart_rr_max = parsed;
            }
        }
        self.settings_error = None;
        self.commit_settings_draft();
    }

    /// Commits the draft into the live settings: persist through the usual save rules and
    /// restart the HTTP publisher when its address changed. `[tui]` values take effect on
    /// the next frame; nothing else is restarted.
    pub fn commit_settings_draft(&mut self) {
        let Some(draft) = self.settings_draft.clone() else {
            self.sub_state = SubState::SettingsView;
            return;
        };
        let previous_http_url = self.settings.http.url.clone();
        let http_changed =
            draft.http_enabled != self.settings.http.enabled || draft.http_url != previous_http_url;

        self.settings.http.enabled = draft.http_enabled;
        self.settings.http.url = draft.http_url;
        let tui = &mut self.settings.tui;
        tui.session_stats_use_12hr = draft.session_stats_use_12hr;
        tui.chart_rr_enabled = draft.chart_rr_enabled;
        tui.charts_combine = draft.charts_combine;
        tui.chart_rr_clamp_high = draft.chart_rr_clamp_high;
        tui.chart_rr_clamp_low = draft.chart_rr_clamp_low;
        tui.chart_rr_max = draft.chart_rr_max;
        tui.view_mode = draft.view_mode;

        let zones = &mut self.settings.zones;
        zones.enabled = draft.zones_enabled;
        zones.max_bpm = draft.zones_max_bpm;

        // The painted zone depends on `[zones]`: re-derive it from the latest reading.
        self.recompute_zone();

        self.try_save_settings();
        if http_changed {
            self.restart_http(previous_http_url);
        }
        self.sub_state = SubState::SettingsView;
    }

    fn datasets_empty(&self) -> bool {
        self.heart_rate_history.is_empty() && self.rr_history.is_empty()
    }

    /// Push a reading into the recent-BPM window and drop entries older than
    /// `SESSION_AVG_WINDOW_SECS`. `at` is a parameter so tests can run a fake clock;
    /// callers pass monotonically non-decreasing timestamps.
    fn push_bpm_window(window: &mut VecDeque<(Instant, f64)>, at: Instant, bpm: f64) {
        window.push_back((at, bpm));
        while let Some(&(t, _)) = window.front() {
            if at.duration_since(t).as_secs_f64() > SESSION_AVG_WINDOW_SECS {
                window.pop_front();
            } else {
                break;
            }
        }
    }

    /// Mean BPM of every accepted reading this session; 0.0 before the first one.
    pub fn session_avg_bpm(&self) -> f64 {
        if self.session_bpm_count == 0 {
            0.0
        } else {
            self.session_bpm_sum / self.session_bpm_count as f64
        }
    }

    /// Mean BPM of the readings inside the recent window; 0.0 while it is empty.
    /// Entries only leave the window as readings arrive, so the value freezes along
    /// with the rest of the table when the source goes quiet.
    pub fn recent_avg_bpm(&self) -> f64 {
        if self.bpm_window.is_empty() {
            0.0
        } else {
            self.bpm_window.iter().map(|&(_, bpm)| bpm).sum::<f64>() / self.bpm_window.len() as f64
        }
    }

    fn update_session_stats(&mut self, new_bpm: f64, new_rr: Option<&Duration>) {
        let now = Instant::now();
        self.session_bpm_sum += new_bpm;
        self.session_bpm_count += 1;
        Self::push_bpm_window(&mut self.bpm_window, now, new_bpm);
        if self.session_low_bpm.0 == 0.0 || self.session_high_bpm.0 == 0.0 {
            let margin = if self.ignore_margins_for_vhs {
                0.0
            } else {
                CHART_BPM_VERT_MARGIN
            };
            self.chart_low_bpm = new_bpm - margin;
            self.chart_high_bpm = new_bpm + margin;
            self.session_low_bpm = (new_bpm, Local::now());
            self.session_high_bpm = (new_bpm, Local::now());
        } else if new_bpm > self.session_high_bpm.0 {
            self.session_high_bpm = (new_bpm, Local::now());
        } else if new_bpm < self.session_low_bpm.0 {
            self.session_low_bpm = (new_bpm, Local::now());
        }
        self.chart_high_bpm = self.chart_high_bpm.max(new_bpm);
        self.chart_low_bpm = self.chart_low_bpm.min(new_bpm);
        self.chart_mid_bpm = f64::midpoint(self.chart_low_bpm, self.chart_high_bpm).ceil();

        if let Some(rr) = new_rr {
            let rr_secs = rr.as_secs_f64();
            let rr_max = self.settings.tui.chart_rr_max;
            if self.chart_high_rr == 0.0 {
                self.chart_low_rr = (rr_secs - CHART_RR_VERT_MARGIN).max(rr_secs);
                self.chart_high_rr = (rr_secs + CHART_RR_VERT_MARGIN).min(rr_max);
            }
            if self.settings.tui.chart_rr_clamp_high && !self.settings.dummy.enabled {
                self.chart_high_rr = *self
                    .rr_history
                    .iter()
                    .reduce(|a, b| if a > b { a } else { b })
                    .unwrap_or(&0.0);
            } else {
                self.chart_high_rr = self.chart_high_rr.max(rr_secs);
            }
            if self.settings.tui.chart_rr_clamp_low {
                self.chart_high_rr = *self
                    .rr_history
                    .iter()
                    .reduce(|a, b| if a < b { a } else { b })
                    .unwrap_or(&0.0);
            } else {
                self.chart_low_rr = self.chart_low_rr.min(rr_secs);
            }

            self.chart_mid_rr = f64::midpoint(self.chart_low_rr, self.chart_high_rr);
        }
    }

    fn update_chart_data(&mut self) {
        // The BPM chart is always visible: the BPM dataset is always built, and RR
        // normalization for the combined chart depends only on `charts_combine`.
        let rr_enabled = self.settings.tui.chart_rr_enabled;
        let combine = self.settings.tui.charts_combine;
        if rr_enabled {
            self.rr_dataset = self
                .rr_history
                .iter()
                .rev()
                .enumerate()
                .map(|(i, &x)| {
                    if combine {
                        let normalized = x
                            .algebraic_sub(self.chart_low_rr)
                            .algebraic_div(self.chart_high_rr.algebraic_sub(self.chart_low_rr));
                        let scaled = normalized
                            .algebraic_mul(self.chart_high_bpm.algebraic_sub(self.chart_low_bpm))
                            .algebraic_add(self.chart_low_bpm);
                        (i as f64, scaled)
                    } else {
                        (i as f64, x)
                    }
                })
                .collect();
        }

        self.bpm_dataset = self
            .heart_rate_history
            .iter()
            .rev()
            .enumerate()
            .map(|(i, &x)| (i as f64, x))
            .collect();
    }

    pub fn append_to_history(&mut self, hr_data: &HeartRateStatus) {
        let bpm = f64::from(hr_data.heart_rate_bpm);
        let rr_max = self.settings.tui.chart_rr_max;
        if bpm > 0.0 {
            self.update_session_stats(bpm, hr_data.rr_intervals.last());

            self.heart_rate_history.push_back(bpm);
            if self.heart_rate_history.len() > CHART_BPM_MAX_ELEMENTS {
                self.heart_rate_history.pop_front();
            }
            for rr in &hr_data.rr_intervals {
                if rr.as_secs_f64() > rr_max {
                    continue;
                }
                self.rr_history.push_back(rr.as_secs_f64());
                if self.rr_history.len() > CHART_RR_MAX_ELEMENTS {
                    self.rr_history.pop_front();
                }
            }

            self.update_chart_data();
        }
    }

    pub fn handle_error_update(&mut self, error: ErrorPopup) {
        // Never override a fatal error popup
        if let Some(ErrorPopup::Fatal(_) | ErrorPopup::FatalDetailed(_, _)) = self.error_message {
            return;
        }
        match error {
            ErrorPopup::Fatal(_) | ErrorPopup::FatalDetailed(_, _) => {
                self.error_message = Some(error);
                // Tell actors to stop, but let user close UI
                self.cancel_actors.cancel();
                // Just for the UI, "stop" the scan
                self.ble_scan_paused.store(true, Ordering::SeqCst);
            }

            ErrorPopup::UserMustDismiss(_) => self.error_message = Some(error),

            // Don't let an intermittent error override a "UserMustDismiss" error
            ErrorPopup::Intermittent(_) => match self.error_message {
                Some(ErrorPopup::UserMustDismiss(_)) => {}
                _ => self.error_message = Some(error),
            },
        }
    }

    /// Terminal interval tick
    pub fn term_tick(&mut self) {
        self.frame_count += Wrapping(1);
    }

    pub fn scroll_up(&mut self) {
        match self.sub_state {
            SubState::CharacteristicView => {
                self.characteristic_scroll = self.characteristic_scroll.saturating_sub(1);
            }
            SubState::SaveDevicePrompt => {
                table_state_scroll(true, &mut self.prompt_state, 3);
            }
            SubState::SettingsView => {
                table_state_scroll(true, &mut self.settings_state, SETTINGS_ROWS);
            }
            _ => {}
        }
        match self.view {
            AppView::BleDeviceSelection if self.is_idle_on_ble_selection() => {
                table_state_scroll(true, &mut self.table_state, self.discovered_devices.len());
            }
            _ => {}
        }
    }
    pub fn scroll_down(&mut self) {
        match self.sub_state {
            SubState::CharacteristicView => {
                self.characteristic_scroll = self.characteristic_scroll.wrapping_add(1);
            }
            SubState::SaveDevicePrompt => {
                table_state_scroll(false, &mut self.prompt_state, 3);
            }
            SubState::SettingsView => {
                table_state_scroll(false, &mut self.settings_state, SETTINGS_ROWS);
            }
            _ => {}
        }
        match self.view {
            AppView::BleDeviceSelection if self.is_idle_on_ble_selection() => {
                table_state_scroll(false, &mut self.table_state, self.discovered_devices.len());
            }
            _ => {}
        }
    }
    pub fn enter_pressed(&mut self) {
        // Dismiss error message if present
        if self.error_message.is_some() {
            match self.error_message.as_ref().unwrap() {
                ErrorPopup::UserMustDismiss(_) | ErrorPopup::Intermittent(_) => {
                    self.error_message = None;
                }
                ErrorPopup::Fatal(_) | ErrorPopup::FatalDetailed(_, _) => {
                    self.cancel_app.cancel();
                }
            }
            // Skip other checks if we dismissed an error.
            return;
        }

        match self.sub_state {
            SubState::CharacteristicView => {
                self.sub_state = SubState::None;
                return;
            }
            SubState::SettingsView => {
                self.activate_settings_row();
                return;
            }
            SubState::SaveDevicePrompt => {
                let chosen_option = self.prompt_state.selected().unwrap_or(0);
                match SavePromptChoice::from(chosen_option as u8) {
                    SavePromptChoice::Yes => {
                        self.should_save_ble_device = true;
                        self.try_save_settings();
                    }
                    SavePromptChoice::No => {}
                    SavePromptChoice::Never => {
                        self.settings.ble.never_ask_to_save = true;
                        self.try_save_settings();
                    }
                }
                debug!(
                    "Connecting from save prompt | Chosen option: {}",
                    chosen_option
                );
                self.connect_for_hr(None);
                return;
            }
            _ => {}
        }
        match self.view {
            AppView::BleDeviceSelection => {
                // app_state changed by method
                debug!("Connecting from main menu");
                self.connect_for_hr(None);
            }
            AppView::HeartRateView => {}
        }
    }

    /// Callback to handle new/updated devices found by the BLE scan thread
    // The whole device-update state machine lives in one match; splitting it is a
    // separate refactor, not this change's job.
    #[allow(clippy::too_many_lines)]
    pub fn device_info_callback(&mut self, new_device_info: DeviceUpdate) {
        match new_device_info {
            DeviceUpdate::DeviceInfo(device) => {
                // If the device is already in the list, update it
                if let Some(existing_device) = self
                    .discovered_devices
                    .iter_mut()
                    .find(|d| d.id == device.id)
                {
                    *existing_device = device.clone();
                    //self.discovered_devices[existing_device_index] = device.clone();
                } else {
                    // If the device is not in the list, add it
                    // but only if it has the heart rate service
                    // (We don't use the ScanFilter from btleplug to allow quicker connection to saved devices,
                    // and since it reports only "Unknown" names for some reason)
                    // TODO: Raise issue about it
                    if device.services.contains(&HEART_RATE_SERVICE_UUID) {
                        self.discovered_devices.push(device.clone());
                    }
                    // This filter used to be in scan.rs, but doing it here
                    // lets us connect to saved devices without checking their services (i.e. quicker)
                }

                // If the device is saved, connect to it
                if self.is_device_saved(Some(&device)) && self.is_idle_on_ble_selection() {
                    self.quick_connect_ui = true;
                    // I'm going to assume that if we find a set saved device,
                    // they're always going to want to update the value in case Name/MAC changes,
                    // even if they're weird and have set `never_ask_to_save` to true
                    self.should_save_ble_device = true;
                    // Adding device to UI list so other parts of the app that check the selected device
                    // get the expected result
                    if !self.discovered_devices.iter().any(|d| d.id == device.id) {
                        self.discovered_devices.push(device.clone());
                    }
                    self.table_state.select(
                        self.discovered_devices
                            .iter()
                            .position(|d| d.id == device.id),
                    );
                    self.try_save_device(Some(&device));
                    debug!("Connecting to saved device, AppView: {:?}", self.view);
                    // app_state changed by method
                    self.connect_for_hr(Some(&device));
                } else {
                    self.try_save_device(None);
                }
            }
            DeviceUpdate::Characteristics(characteristics) => {
                self.inspection_in_progress = false;
                self.selected_characteristics = characteristics;
                self.sub_state = SubState::CharacteristicView
            }
            DeviceUpdate::Error(error) => {
                error!("BLE Thread Error: {:?}", error);
                if self.view == AppView::HeartRateView && self.datasets_empty() {
                    // Ignoring the intermittent ones when we're in the inbetween state
                } else {
                    // Don't override a fatal error
                    if !matches!(self.error_message, Some(ErrorPopup::Fatal(_))) {
                        self.error_message = Some(error);
                    }
                }
                if self.view == AppView::HeartRateView
                    || self.sub_state == SubState::ConnectingForHeartRate
                {
                    broadcast!(
                        self.broadcast_tx,
                        HeartRateStatus::default(),
                        "Failed to send 0BPM on BLE Error"
                    );
                }
                if self.inspection_in_progress {
                    // The inspection is over, even though it failed. Staying in the overlay would
                    // leave it on "loading" forever, and the inspect key only works when idle.
                    self.sub_state = SubState::None;
                    self.selected_characteristics = Vec::new();
                    // Inspecting paused the scan, so put the device list back to work.
                    self.ble_scan_paused.store(false, Ordering::SeqCst);
                }
                self.inspection_in_progress = false;
            }
            DeviceUpdate::ConnectedEvent(id) => {
                if self.sub_state == SubState::ConnectingForCharacteristics {
                    self.sub_state = SubState::CharacteristicView;
                } else {
                    // If it wasn't for characteristics, it's probably for HR
                    self.view = AppView::HeartRateView;
                }

                self.record_session_connection(&id);

                if self.view == AppView::HeartRateView {
                    if id == self.get_selected_device().unwrap().id {
                        info!("Connected to device {:?}, stopping BLE scan", id);
                        self.ble_scan_paused.store(true, Ordering::SeqCst);
                    }
                    self.try_save_device(None);
                }
            }
            DeviceUpdate::DisconnectedEvent(disconnected_id) => {
                #[cfg(debug_assertions)]
                self.log_disconnect_diagnostics(&disconnected_id);
                if self.sub_state == SubState::ConnectingForHeartRate {
                    // Still connecting: any disconnect now is the BLE actor's own retry
                    // (incomplete GATT table), not a lost session - the spinner is feedback.
                } else {
                    self.error_message = Some(ErrorPopup::Intermittent(
                        "Disconnected from device!".to_string(),
                    ));
                }
                if (self.view == AppView::HeartRateView || self.is_idle_on_ble_selection())
                    && disconnected_id == self.get_selected_device().unwrap().id
                {
                    info!(
                        "Disconnected from device {:?}, resuming BLE scan",
                        disconnected_id
                    );
                    broadcast!(
                        self.broadcast_tx,
                        HeartRateStatus::default(),
                        "Failed to send 0BPM on BLE DC"
                    );
                    self.ble_scan_paused.store(false, Ordering::SeqCst);
                }
            }
        }

        if self.table_state.selected().is_none() {
            self.table_state.select(Some(0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::ZoneTheme;

    fn temp_config_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("hrlink-app-test-{name}.toml"))
    }

    /// An `App` on the device-selection screen, with no threads started and no terminal,
    /// so only the state machine is under test.
    fn build_test_app(name: &str) -> App {
        let args = TopLevelCmd {
            config_override: Some(temp_config_path(name)),
            config_required: false,
            no_save: true,
            skip_prompts: true,
            subcommands: None,
        };
        let app = App::build(&args, Some(CancellationToken::new()));
        assert_eq!(
            app.error_message, None,
            "the test config should load cleanly"
        );
        app
    }

    /// 10.1: a corrupt config (unknown key) is reset to defaults at startup — the app runs
    /// with the built-in defaults, no error popup, and the file on disk is rewritten with
    /// the default configuration (which itself loads cleanly).
    #[test]
    fn invalid_config_is_reset_to_defaults() {
        let path = temp_config_path("invalid-reset");
        std::fs::write(&path, "[tui]\nbogus_key = true\n").unwrap();

        let args = TopLevelCmd {
            config_override: Some(path.clone()),
            config_required: true,
            no_save: false,
            skip_prompts: true,
            subcommands: None,
        };
        let app = App::build(&args, Some(CancellationToken::new()));

        assert!(
            app.error_message.is_none(),
            "the reset is quiet: no error popup"
        );
        assert_eq!(app.settings, Settings::defaults());

        let on_disk = Settings::load(path, true).expect("the rewritten file must be valid");
        assert_eq!(on_disk, Settings::defaults());
    }

    /// 10.1: with `no_save` the corrupt file is not touched at all — byte-identical.
    #[test]
    fn invalid_config_with_no_save_leaves_the_file_untouched() {
        let path = temp_config_path("invalid-nosave");
        let corrupt = "[tui]\nbogus_key = true\n";
        std::fs::write(&path, corrupt).unwrap();

        let args = TopLevelCmd {
            config_override: Some(path.clone()),
            config_required: true,
            no_save: true,
            skip_prompts: true,
            subcommands: None,
        };
        let app = App::build(&args, Some(CancellationToken::new()));

        assert!(app.error_message.is_none());
        assert_eq!(app.settings, Settings::defaults());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            corrupt,
            "the file must be byte-identical to the corrupt input"
        );
    }

    fn app_with_one_device(name: &str) -> App {
        let mut app = build_test_app(name);
        app.discovered_devices = vec![DeviceInfo {
            id: "test-device".to_string(),
            name: "Test Sensor".to_string(),
            ..DeviceInfo::default()
        }];
        app.table_state.select(Some(0));
        app
    }

    #[test]
    fn failed_inspection_leaves_the_loading_state() {
        let mut app = app_with_one_device("inspect-error");
        // What pressing the inspect key does before the failure comes back.
        app.sub_state = SubState::ConnectingForCharacteristics;
        app.inspection_in_progress = true;
        app.ble_scan_paused.store(true, Ordering::SeqCst);

        app.device_info_callback(DeviceUpdate::Error(ErrorPopup::Intermittent(
            "Service discovery error: host is not running".to_string(),
        )));

        assert!(
            !app.cancel_app.is_cancelled(),
            "a failed inspection must not exit the app"
        );
        assert!(
            matches!(app.error_message, Some(ErrorPopup::Intermittent(_))),
            "the inspection failure must be reported to the user"
        );
        assert_eq!(app.sub_state, SubState::None);
        assert!(!app.inspection_in_progress);
        assert!(app.selected_characteristics.is_empty());
        assert!(
            !app.ble_scan_paused.load(Ordering::SeqCst),
            "the device list must keep scanning after a failed inspection"
        );

        // Dismissing the popup lands back on the device list, where inspecting or
        // connecting to the same device is possible again.
        app.enter_pressed();
        assert!(app.error_message.is_none());
        assert!(app.is_idle_on_ble_selection());
    }

    #[test]
    fn finished_inspection_without_matches_is_not_loading() {
        let mut app = app_with_one_device("inspect-empty");
        app.sub_state = SubState::ConnectingForCharacteristics;
        app.inspection_in_progress = true;

        app.device_info_callback(DeviceUpdate::Characteristics(Vec::new()));

        assert!(
            !app.inspection_in_progress,
            "an empty result is a finished inspection, not a loading one"
        );
        assert_eq!(app.sub_state, SubState::CharacteristicView);
        assert!(app.selected_characteristics.is_empty());
    }

    /// 1.1: a `ConnectedEvent` for the selected device records its id, so the disconnect
    /// diagnostics can later call a teardown "real".
    #[test]
    fn connected_event_records_the_device_id_in_session() {
        let mut app = app_with_one_device("session-flag-connect");

        assert!(app.connected_device_id_in_session.is_none());

        app.device_info_callback(DeviceUpdate::ConnectedEvent("test-device".to_string()));

        assert_eq!(
            app.connected_device_id_in_session.as_deref(),
            Some("test-device"),
            "a connection to the selected device must be recorded for the session"
        );
    }

    /// 1.1: a `ConnectedEvent` for a device that is not the selected one must not record
    /// it, so a later disconnect of the selected device still reads as stale.
    #[test]
    fn connected_event_for_another_device_is_not_recorded() {
        let mut app = app_with_one_device("session-flag-other");

        app.device_info_callback(DeviceUpdate::ConnectedEvent("other-device".to_string()));

        assert!(
            app.connected_device_id_in_session.is_none(),
            "only the selected device's connection counts for the session"
        );
    }

    /// 1.2: the field starts `None` at app construction and the disconnect path never
    /// resets it, so a follow-up teardown after a real disconnect still reads as real.
    #[test]
    fn disconnect_does_not_reset_the_session_device_id() {
        let mut app = app_with_one_device("session-flag-disconnect");

        app.device_info_callback(DeviceUpdate::ConnectedEvent("test-device".to_string()));
        app.device_info_callback(DeviceUpdate::DisconnectedEvent("test-device".to_string()));

        assert_eq!(
            app.connected_device_id_in_session.as_deref(),
            Some("test-device"),
            "a disconnect must not clear the record of what this session connected to"
        );
    }

    /// A self-initiated disconnect inside the HR connect loop (incomplete GATT table
    /// retry) happens before any reading, so no "Disconnected" warning may pop up.
    #[test]
    fn disconnect_while_connecting_for_hr_shows_no_popup() {
        let mut app = app_with_one_device("connecting-dc");
        app.device_info_callback(DeviceUpdate::ConnectedEvent("test-device".to_string()));
        // The state the app sits in while the BLE actor retries the connection.
        app.sub_state = SubState::ConnectingForHeartRate;

        app.device_info_callback(DeviceUpdate::DisconnectedEvent("test-device".to_string()));

        assert!(
            app.error_message.is_none(),
            "a self-initiated disconnect during connection setup must not warn"
        );
    }

    /// The same disconnect once the connecting state is cleared (an established session)
    /// must still warn, per "lost sensor connections stay visible".
    #[test]
    fn disconnect_after_established_session_shows_the_popup() {
        let mut app = app_with_one_device("established-dc");
        app.device_info_callback(DeviceUpdate::ConnectedEvent("test-device".to_string()));

        app.device_info_callback(DeviceUpdate::DisconnectedEvent("test-device".to_string()));

        assert!(
            matches!(app.error_message, Some(ErrorPopup::Intermittent(_))),
            "losing an established connection must warn"
        );
    }

    /// The device vanished between scanning and inspecting, which is the same code path the
    /// inspect key takes, without needing a Bluetooth adapter.
    #[tokio::test]
    async fn inspecting_an_unreachable_device_reports_and_resets() {
        let mut app = app_with_one_device("inspect-unreachable");

        app.connect_for_characteristics();
        assert!(app.inspection_in_progress);
        assert_eq!(app.sub_state, SubState::ConnectingForCharacteristics);
        assert!(app.selected_characteristics.is_empty());
        assert!(
            app.ble_scan_paused.load(Ordering::SeqCst),
            "inspecting pauses the scan so the list stops moving while connected"
        );

        let update = tokio::time::timeout(Duration::from_secs(10), app.ble_rx.recv())
            .await
            .expect("the inspection should report back")
            .expect("the inspection should send an update");
        app.device_info_callback(update);

        assert!(
            matches!(app.error_message, Some(ErrorPopup::Fatal(_))),
            "the unreachable device should be reported, not left on \"loading\""
        );
        assert_eq!(app.sub_state, SubState::None);
        assert!(!app.inspection_in_progress);
        assert!(
            !app.ble_scan_paused.load(Ordering::SeqCst),
            "a failed inspection must not leave the device list paused"
        );
    }

    /// 3.2: opening initializes the draft from the live settings, closing discards it,
    /// and the open state passes the idle gate so no other hotkey fires underneath.
    #[test]
    fn settings_open_from_idle_with_a_fresh_draft_and_close_discards_it() {
        let mut app = build_test_app("settings-open");
        let committed_url = app.settings.http.url.clone();

        app.open_settings();
        assert_eq!(app.sub_state, SubState::SettingsView);
        let draft = app.settings_draft.as_ref().expect("opening builds a draft");
        assert_eq!(draft.http_url, committed_url);
        assert_eq!(draft.http_enabled, app.settings.http.enabled);
        assert_eq!(draft.chart_rr_max, app.settings.tui.chart_rr_max);

        // A row is edited but the screen closes without applying: nothing was committed.
        app.settings_state.select(Some(SETTINGS_ROW_HTTP_URL));
        app.activate_settings_row();
        assert_eq!(app.sub_state, SubState::SettingsEdit);
        app.settings_input = Input::new("10.1.2.3:7000/new".to_string());
        app.close_settings();

        assert_eq!(app.sub_state, SubState::None);
        assert!(app.settings_draft.is_none(), "closing discards the draft");
        assert_eq!(app.settings.http.url, committed_url);
    }

    /// The screen opens only from the idle device selection state: never over a popup.
    #[test]
    fn settings_do_not_open_over_a_popup() {
        let mut app = build_test_app("settings-over-popup");
        app.error_message = Some(ErrorPopup::UserMustDismiss("a popup".to_string()));

        app.open_settings();

        assert_eq!(app.sub_state, SubState::None);
        assert!(app.settings_draft.is_none());
    }

    /// 3.2/3.4: activating a toggle row flips it in place and commits the draft without
    /// touching the HTTP actor.
    #[test]
    fn settings_toggle_rows_flip_in_place_and_commit() {
        let mut app = build_test_app("settings-toggle");
        let http_handle_before = app.http_thread_handle.is_none();

        app.open_settings();
        app.settings_state.select(Some(3));
        app.activate_settings_row();

        let draft = app.settings_draft.as_ref().expect("the screen stays open");
        assert!(
            !app.settings.tui.chart_rr_enabled,
            "activating the row flips the committed toggle (the default is on)"
        );
        assert!(
            !draft.chart_rr_enabled,
            "the draft mirrors the committed toggle"
        );
        assert_eq!(app.sub_state, SubState::SettingsView);
        assert_eq!(
            app.http_thread_handle.is_none(),
            http_handle_before,
            "a [tui] toggle must not restart the HTTP publisher"
        );
    }

    /// The dashboard quick toggles flip the in-memory chart switches but never write the
    /// config file - contrast with the settings screen, which does persist.
    #[test]
    fn quick_chart_toggles_do_not_write_the_config_file() {
        let path = temp_config_path("quick-toggle");
        let args = TopLevelCmd {
            config_override: Some(path.clone()),
            config_required: false,
            // Saving is allowed for this app: the quick toggles must still not write.
            no_save: false,
            skip_prompts: true,
            subcommands: None,
        };
        let mut app = App::build(&args, Some(CancellationToken::new()));
        assert_eq!(app.error_message, None);
        std::fs::write(&path, "# untouched\n").expect("seed the config file");

        let rr_before = app.settings.tui.chart_rr_enabled;
        app.toggle_rr_chart();
        assert_ne!(app.settings.tui.chart_rr_enabled, rr_before, "rr flips");

        assert_eq!(
            std::fs::read_to_string(&path).expect("the file still exists"),
            "# untouched\n",
            "a quick toggle must not touch the config file"
        );

        // Contrast: the settings screen commits through the usual save rules.
        app.open_settings();
        app.settings_state.select(Some(3));
        app.activate_settings_row();
        assert_ne!(
            std::fs::read_to_string(&path).expect("the file still exists"),
            "# untouched\n",
            "the settings screen does persist, proving the check above is not vacuous"
        );

        app.stop_http();
        let _ = std::fs::remove_file(&path);
    }

    /// 3.6: apply rejects an invalid address, names the failing component inside the
    /// overlay, and keeps the field editable with the draft intact.
    #[test]
    fn settings_apply_rejects_a_bad_url_and_keeps_the_field_editable() {
        let mut app = build_test_app("settings-apply-bad");
        app.open_settings();
        app.settings_state.select(Some(SETTINGS_ROW_HTTP_URL));
        app.activate_settings_row();

        app.settings_input = Input::new("https://127.0.0.1:62151/bpm".to_string());
        app.apply_settings_field();

        assert_eq!(
            app.sub_state,
            SubState::SettingsEdit,
            "a rejected apply keeps the field editable"
        );
        let error = app
            .settings_error
            .as_ref()
            .expect("the failure is shown inline");
        assert!(
            error.contains("https"),
            "the error names the scheme: {error}"
        );
        let draft = app.settings_draft.as_ref().expect("the draft survives");
        assert_eq!(
            draft.http_url, app.settings.http.url,
            "the draft keeps the previous value"
        );
    }

    /// 3.6: apply accepts a browser-pasted address, canonicalizes the stored value, and
    /// commits it into the live settings.
    #[tokio::test]
    async fn settings_apply_accepts_a_pasted_url_and_canonicalizes_it() {
        let mut app = build_test_app("settings-apply-paste");
        app.open_settings();
        app.settings_state.select(Some(SETTINGS_ROW_HTTP_URL));
        app.activate_settings_row();

        app.settings_input = Input::new("http://127.0.0.1:63001/game".to_string());
        app.apply_settings_field();

        assert_eq!(app.sub_state, SubState::SettingsView);
        assert!(app.settings_error.is_none());
        assert_eq!(app.settings.http.url, "127.0.0.1:63001/game");
        let draft = app.settings_draft.as_ref().expect("the screen stays open");
        assert_eq!(draft.http_url, "127.0.0.1:63001/game");
        app.stop_http();
    }

    /// 3.6: the number row applies a fresh `chart_rr_max` and rejects non-numbers.
    #[test]
    fn settings_apply_validates_the_number_field() {
        let mut app = build_test_app("settings-apply-number");
        app.open_settings();
        app.settings_state.select(Some(7));
        app.activate_settings_row();

        app.settings_input = Input::new("nope".to_string());
        app.apply_settings_field();
        assert_eq!(app.sub_state, SubState::SettingsEdit);
        assert!(app.settings_error.is_some());
        assert_eq!(app.settings.tui.chart_rr_max, 2.0, "the default survives");

        app.settings_input = Input::new("1.5".to_string());
        app.apply_settings_field();
        assert_eq!(app.sub_state, SubState::SettingsView);
        assert_eq!(app.settings.tui.chart_rr_max, 1.5);
    }

    /// 6.1: the `zones.enabled` row is a toggle that commits through the usual rules: the
    /// painted zone disappears, and the row leaves `tui.view_mode` alone - the zone bands
    /// and the dashboard view are independent.
    #[test]
    fn the_zones_enabled_row_toggles_and_leaves_the_view_alone() {
        let mut app = build_test_app("settings-zones-toggle");
        app.settings.tui.view_mode = ViewMode::Zones;
        app.open_settings();
        app.settings_state.select(Some(SETTINGS_ROW_ZONES_ENABLED));
        app.activate_settings_row();

        assert!(!app.settings.zones.enabled, "the toggle committed off");
        let draft = app.settings_draft.as_ref().expect("the screen stays open");
        assert!(!draft.zones_enabled, "the draft mirrors the toggle");
        assert_eq!(app.current_zone, None, "disabled zones paint no zone");
        assert_eq!(
            app.settings.tui.view_mode,
            ViewMode::Zones,
            "turning the bands off does not pin the view: the zone screen stays reachable"
        );
        assert_eq!(
            app.effective_view(),
            ViewMode::Zones,
            "the rendered view follows `tui.view_mode` alone"
        );
    }

    /// 6.2: the `zones.max_bpm` field applies whole numbers in 100-250 and refuses
    /// everything else with an error naming the value, keeping the previous maximum.
    #[test]
    fn the_zones_max_bpm_field_validates_and_applies() {
        let mut app = build_test_app("settings-zones-max");
        let max_before = app.settings.zones.max_bpm;
        app.open_settings();
        app.settings_state.select(Some(SETTINGS_ROW_ZONES_MAX_BPM));
        app.activate_settings_row();
        assert_eq!(
            app.sub_state,
            SubState::SettingsEdit,
            "the row opens a field"
        );

        for rejected in ["300", "99", "15.5", "nope", ""] {
            app.settings_input = Input::new(rejected.to_string());
            app.apply_settings_field();
            assert_eq!(
                app.sub_state,
                SubState::SettingsEdit,
                "the rejected {rejected:?} value keeps the field editable"
            );
            let error = app
                .settings_error
                .clone()
                .expect("the failure is shown inline");
            if !rejected.is_empty() {
                assert!(
                    error.contains(rejected),
                    "the error names {rejected:?}: {error}"
                );
            }
            assert_eq!(
                app.settings.zones.max_bpm, max_before,
                "the rejected {rejected:?} value keeps the previous maximum"
            );
        }

        app.settings_input = Input::new("185".to_string());
        app.apply_settings_field();
        assert_eq!(
            app.sub_state,
            SubState::SettingsView,
            "a valid value commits"
        );
        assert_eq!(app.settings.zones.max_bpm, 185);
        let draft = app.settings_draft.as_ref().expect("the screen stays open");
        assert_eq!(
            draft.zones_max_bpm, 185,
            "the draft follows the applied value"
        );
    }

    /// 6.4: activating the `tui.view_mode` row switches the view from the next frame and
    /// persists through the usual save rules, so a restart starts on the applied view.
    #[test]
    fn the_view_mode_row_switches_the_view_and_persists() {
        let path = temp_config_path("settings-view-mode");
        let args = TopLevelCmd {
            config_override: Some(path.clone()),
            config_required: false,
            no_save: false,
            skip_prompts: true,
            subcommands: None,
        };
        let mut app = App::build(&args, Some(CancellationToken::new()));
        assert_eq!(app.error_message, None);

        app.open_settings();
        app.settings_state.select(Some(SETTINGS_ROW_VIEW_MODE));
        app.activate_settings_row();

        assert_eq!(
            app.settings.tui.view_mode,
            ViewMode::Zones,
            "the row committed"
        );
        assert_eq!(
            app.effective_view(),
            ViewMode::Zones,
            "the dashboard switches from the next frame"
        );
        let draft = app.settings_draft.as_ref().expect("the screen stays open");
        assert_eq!(
            draft.view_mode,
            ViewMode::Zones,
            "the draft mirrors the row"
        );

        let reloaded = Settings::load(path.clone(), true).expect("the applied value was saved");
        assert_eq!(
            reloaded.tui.view_mode,
            ViewMode::Zones,
            "a restart starts on the applied view"
        );

        app.settings_state.select(Some(SETTINGS_ROW_VIEW_MODE));
        app.activate_settings_row();
        assert_eq!(
            app.settings.tui.view_mode,
            ViewMode::BpmRr,
            "the row flips back"
        );

        app.stop_http();
        let _ = std::fs::remove_file(&path);
    }

    /// 2.2: the publisher reports the canonical URL and the title takes it as-is.
    #[test]
    fn http_ready_sets_the_canonical_url_for_the_title() {
        let mut app = build_test_app("settings-http-ready");

        app.app_handlers(AppRx::AppUpdate(AppUpdate::HttpReady(
            "http://127.0.0.1:63002/game".to_string(),
        )));

        assert_eq!(app.http_url.as_deref(), Some("http://127.0.0.1:63002/game"));
    }

    /// 2.4: a failed re-bind restores the previous stored address and shows a dismissible
    /// popup naming both addresses; the app keeps running.
    #[tokio::test]
    async fn http_bind_failure_restores_the_previous_address() {
        let mut app = build_test_app("settings-http-restore");
        let previous = app.settings.http.url.clone();

        app.app_handlers(AppRx::AppUpdate(AppUpdate::HttpBindFailed {
            failed: "http://127.0.0.1:63999/taken".to_string(),
            previous: previous.clone(),
        }));

        assert_eq!(
            app.settings.http.url, previous,
            "the stored value is restored"
        );
        match &app.error_message {
            Some(ErrorPopup::UserMustDismiss(message)) => {
                assert!(
                    message.contains("63999"),
                    "the popup names the failure: {message}"
                );
                assert!(
                    message.contains(&previous),
                    "the popup names the fallback: {message}"
                );
            }
            other => panic!("expected a dismissible popup, got {other:?}"),
        }
        assert!(
            !app.cancel_app.is_cancelled(),
            "a failed re-bind must not exit the app"
        );
        app.stop_http();
    }

    /// 2.3: toggling `http.enabled` off stops the publisher and clears the URL, and on
    /// spawns it again; the other actors are untouched.
    #[tokio::test]
    async fn toggling_http_enabled_stops_and_respawns_the_publisher() {
        let mut app = build_test_app("settings-http-toggle");
        app.start_http_thread(None);
        assert!(app.http_thread_handle.is_some());

        app.open_settings();
        app.settings_state.select(Some(SETTINGS_ROW_HTTP_ENABLED));
        app.activate_settings_row();

        assert!(!app.settings.http.enabled);
        assert!(
            app.http_thread_handle.is_none(),
            "toggling off stops the publisher"
        );
        assert!(app.http_url.is_none());

        app.activate_settings_row();
        assert!(app.settings.http.enabled);
        assert!(
            app.http_thread_handle.is_some(),
            "toggling on spawns the publisher again"
        );
        app.stop_http();
    }

    /// 3.7: committed `[tui]` toggles change the chart data from the next reading on,
    /// with no actor respawn.
    #[test]
    fn committed_chart_toggles_take_effect_without_respawning() {
        let mut app = build_test_app("settings-chart-toggle");
        app.open_settings();
        app.settings_state.select(Some(3));
        app.activate_settings_row();
        assert!(
            !app.settings.tui.chart_rr_enabled,
            "the default is on, so activating turns it off"
        );

        app.append_to_history(&HeartRateStatus {
            heart_rate_bpm: 120,
            rr_intervals: vec![std::time::Duration::from_millis(500)],
            ..HeartRateStatus::default()
        });

        assert_eq!(app.rr_history.len(), 1);
        assert!(
            app.rr_dataset.is_empty(),
            "the disabled RR chart does not fill its dataset"
        );

        app.activate_settings_row();
        assert!(app.settings.tui.chart_rr_enabled);
        app.append_to_history(&HeartRateStatus {
            heart_rate_bpm: 121,
            rr_intervals: vec![std::time::Duration::from_millis(490)],
            ..HeartRateStatus::default()
        });
        assert!(
            !app.rr_dataset.is_empty(),
            "the re-enabled RR chart fills its dataset from the next reading"
        );
    }

    #[test]
    fn bpm_window_prunes_by_time_not_sample_count() {
        let base = Instant::now();
        let mut window = VecDeque::new();
        // 1 Hz for two minutes plus one reading: 121 entries, the oldest exactly at
        // the window edge, so none is strictly older than 120 s yet.
        for i in 0..=120u32 {
            App::push_bpm_window(
                &mut window,
                base + Duration::from_secs(u64::from(i)),
                60.0 + f64::from(i),
            );
        }
        assert_eq!(window.len(), 121);

        // One second later the base reading is 121 s old and falls out; everything
        // from base+1s stays inside the 120-second window.
        App::push_bpm_window(&mut window, base + Duration::from_secs(121), 99.0);
        assert_eq!(window.len(), 121);
        assert_eq!(window.front(), Some(&(base + Duration::from_secs(1), 61.0)));

        // A 2 Hz source (dummy bpm_speed = 2.0): 120 readings span only a minute,
        // so they all fit in the window even though that is CHART_BPM_MAX_ELEMENTS
        // worth of samples.
        let mut fast = VecDeque::new();
        for i in 0..120u32 {
            App::push_bpm_window(
                &mut fast,
                base + Duration::from_millis(500 * u64::from(i)),
                70.0,
            );
        }
        assert_eq!(
            fast.len(),
            120,
            "one minute of 2 Hz data fits inside 120 seconds"
        );

        // A jump far ahead empties the whole time window even though 120 samples
        // would still have been "enough" for a sample-count window.
        App::push_bpm_window(&mut fast, base + Duration::from_secs(181), 80.0);
        assert_eq!(
            fast.len(),
            1,
            "every stored reading is more than 120 s old at 181 s, only the new one remains"
        );
    }

    #[test]
    fn session_and_recent_averages_track_accepted_readings() {
        let mut app = build_test_app("session-avg");
        assert_eq!(app.session_avg_bpm(), 0.0, "no readings yet means 0 BPM");
        assert_eq!(app.recent_avg_bpm(), 0.0, "an empty window means 0 BPM");

        for bpm in [60.0, 70.0, 80.0] {
            app.update_session_stats(bpm, None);
        }
        assert_eq!(app.session_avg_bpm(), 70.0);
        assert_eq!(
            app.recent_avg_bpm(),
            70.0,
            "the whole session fits in two minutes, so both averages agree"
        );
    }

    /// The painted zone follows every delivered reading (a 0 reading is Z1), and
    /// disabled zones leave no zone at all.
    #[test]
    fn current_zone_follows_readings_and_the_zones_switch() {
        let mut app = build_test_app("current-zone");
        app.settings.zones.max_bpm = 180; // boundaries 108/126/144/162

        let status = HeartRateStatus {
            heart_rate_bpm: 130,
            ..HeartRateStatus::default()
        };
        app.app_handlers(AppRx::AppUpdate(AppUpdate::HeartRateStatus(status)));
        assert_eq!(
            app.current_zone,
            Some(Zone::Z3),
            "130 BPM at a 180 maximum sits in Z3"
        );

        let zero = HeartRateStatus {
            heart_rate_bpm: 0,
            ..HeartRateStatus::default()
        };
        app.app_handlers(AppRx::AppUpdate(AppUpdate::HeartRateStatus(zero)));
        assert_eq!(
            app.current_zone,
            Some(Zone::Z1),
            "a 0 BPM reading still reads Z1"
        );

        app.settings.zones.enabled = false;
        app.recompute_zone();
        assert_eq!(app.current_zone, None, "disabled zones paint no zone");
    }

    /// `v` switches views and persists the choice to `tui.view_mode`; disabled zones
    /// pin the view to BPM+RR and make `v` inert.
    #[test]
    fn view_toggle_persists_the_choice() {
        let mut app = build_test_app("view-toggle");
        assert_eq!(
            app.effective_view(),
            ViewMode::BpmRr,
            "the default start view"
        );

        app.settings.tui.view_mode = ViewMode::Zones;
        assert_eq!(
            app.effective_view(),
            ViewMode::Zones,
            "the setting alone starts the zone view"
        );

        app.toggle_zone_view();
        assert_eq!(app.effective_view(), ViewMode::BpmRr, "`v` switches back");
        assert_eq!(
            app.settings.tui.view_mode,
            ViewMode::BpmRr,
            "`v` persists the choice"
        );

        app.toggle_zone_view();
        assert_eq!(
            app.effective_view(),
            ViewMode::Zones,
            "`v` switches to the zones view"
        );
        assert_eq!(
            app.settings.tui.view_mode,
            ViewMode::Zones,
            "`v` persists the choice"
        );
    }

    /// `t` cycles the zone theme and persists the choice to `zones.theme`, so a restart
    /// restores the selected theme (mirrors the `v` view-toggle persistence).
    #[test]
    fn zone_theme_cycle_persists_the_choice() {
        let path = temp_config_path("theme-save");
        let _ = std::fs::remove_file(&path); // start from a clean (default) config
        let args = TopLevelCmd {
            config_override: Some(path.clone()),
            config_required: false,
            no_save: false,
            skip_prompts: true,
            subcommands: None,
        };
        let mut app = App::build(&args, Some(CancellationToken::new()));
        assert_eq!(
            app.error_message, None,
            "the test config should load cleanly"
        );

        assert_eq!(
            app.settings.zones.theme,
            ZoneTheme::Ghost,
            "the default theme is the darkest palette"
        );
        app.cycle_zone_theme();
        assert_eq!(
            app.settings.zones.theme,
            ZoneTheme::Darkest,
            "`t` lightens one step from the darkest palette"
        );

        let on_disk = Settings::load(path, true).expect("the saved file must be valid");
        assert_eq!(
            on_disk.zones.theme,
            ZoneTheme::Darkest,
            "`t` persists the theme to zones.theme"
        );
    }

    /// With `-n` (`allow_modifying_config` false) a `t` press advances the in-memory theme but
    /// leaves the config file untouched.
    #[test]
    fn zone_theme_cycle_respects_no_save() {
        let path = temp_config_path("theme-nosave");
        // Seed the file with a non-default theme so we can prove `t` does not overwrite it.
        let mut seeded = Settings::defaults();
        seeded.zones.theme = ZoneTheme::Dim;
        seeded.save(&path).expect("seed the config file");

        let mut app = build_test_app("theme-nosave"); // no_save: true
        assert_eq!(app.settings.zones.theme, ZoneTheme::Dim, "the seeded theme");

        app.cycle_zone_theme();
        assert_eq!(
            app.settings.zones.theme,
            ZoneTheme::Ghost,
            "`t` still advances the in-memory theme, wrapping the brightest back to the darkest"
        );

        let on_disk = Settings::load(path, true).expect("the file must still be valid");
        assert_eq!(
            on_disk.zones.theme,
            ZoneTheme::Dim,
            "`-n` leaves the config file untouched"
        );
    }
}
