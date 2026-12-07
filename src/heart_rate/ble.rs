use super::{BatteryLevel, HeartRateStatus};
use crate::app::{AppUpdate, ErrorPopup};
use crate::errors::AppError;
use crate::structs::DeviceInfo;

use btleplug::api::{Characteristic, Peripheral, ValueNotification};
use futures::{Stream, StreamExt};
use std::pin::Pin;
use std::time::Duration;
use tokio::sync::broadcast::Sender as BSender;
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};
use uuid::Uuid;

use crate::broadcast;

use super::measurement::{HeartRateMeasurement, parse_hrm};
use chrono::{DateTime, Local};

pub const HEART_RATE_SERVICE_UUID: Uuid = Uuid::from_u128(0x0000180d_0000_1000_8000_00805f9b34fb); // 0000180d-0000-1000-8000-00805f9b34fb
pub const HEART_RATE_MEASUREMENT_CHARACTERISTIC_UUID: Uuid =
    Uuid::from_u128(0x00002a37_0000_1000_8000_00805f9b34fb); // 00002a37-0000-1000-8000-00805f9b34fb

pub const BATTERY_SERVICE_UUID: Uuid = Uuid::from_u128(0x0000180f_0000_1000_8000_00805f9b34fb); // 0000180f-0000-1000-8000-00805f9b34fb
pub const BATTERY_LEVEL_CHARACTERISTIC_UUID: Uuid =
    Uuid::from_u128(0x00002a19_0000_1000_8000_00805f9b34fb); // 00002a19-0000-1000-8000-00805f9b34fb

/// Pause before the next connect attempt after a fresh connection served an incomplete
/// GATT table. The sensor and the stack need seconds (not milliseconds) to settle after a
/// disconnect - re-querying the live connection never completes the table, only a fresh
/// connect after the settling time gets a complete snapshot. Field data (2026-12-01, see
/// the graceful-reconnect-loop design): below ~13 s since the disconnect the table is often
/// incomplete, by ~18-22 s it is complete; a failing attempt already burns ~8-10 s of slow
/// GATT, so 10 s puts the retry into the complete-table zone.
const GATT_RETRY_BACKOFF: Duration = Duration::from_secs(10);

struct BleMonitorActor {
    peripheral: DeviceInfo,
    rr_cooldown_amount: usize,
    no_packet_timeout: Duration,
    battery_characteristic: Option<Characteristic>,
    cancel_token: CancellationToken,

    battery_level: BatteryLevel,
    rr_left_to_burn: usize,
}

// TODO Consider letting this thread be restarted

impl BleMonitorActor {
    /// Number the connect attempts in the log. Debug builds print it; release keeps the
    /// counter moving but prints nothing.
    fn count_connect_attempt(attempt: &mut u32) {
        *attempt += 1;
        #[cfg(debug_assertions)]
        info!("BLE connect diagnostics: attempt {attempt}");
    }
    #[allow(clippy::too_many_lines)]
    async fn connect(
        &mut self,
        broadcast_tx: &BSender<AppUpdate>,
        restart_tx: Sender<()>,
    ) -> Result<(), AppError> {
        let mut attempt: u32 = 0;
        'connection: loop {
            let device = self
                .peripheral
                .device
                .clone()
                .expect("Missing device object?");
            if self.cancel_token.is_cancelled() {
                break 'connection;
            }
            Self::count_connect_attempt(&mut attempt);
            info!(
                "Connecting to Heart Rate Monitor! Name: {:?} | Address: {:?}",
                self.peripheral.name, self.peripheral.address
            );
            tokio::select! {
                conn_result = device.connect() => {
                    match conn_result {
                        Ok(()) => {
                            if let Err(e) = device.discover_services().await {
                                error!("Couldn't read services from connected device: {e}");
                                continue 'connection;
                            }
                            let characteristics = device.characteristics();
                            let len = characteristics.len();
                            debug!("Found {len} characteristics");
                            // Save battery characteristic if present
                            if let Some(characteristic) = characteristics
                                .iter()
                                .find(|c| c.uuid == BATTERY_LEVEL_CHARACTERISTIC_UUID)
                            {
                                self.battery_characteristic = Some(characteristic.to_owned());
                                self.get_monitor_battery(&device).await;
                            }

                            if let Some(characteristic) = characteristics
                                .iter()
                                .find(|c| c.uuid == HEART_RATE_MEASUREMENT_CHARACTERISTIC_UUID)
                            {
                                if device.subscribe(characteristic).await.is_err() {
                                    error!("Failed to subscribe to HR service!");
                                    device.disconnect().await?;
                                    continue 'connection;
                                }
                            } else {
                                // Right after a disconnect the sensor serves an incomplete
                                // GATT table for a while, and the table is a snapshot fixed
                                // at connect time: re-querying this connection never fixes
                                // it. Drop it and wait out the settling pause so the retry
                                // takes a fresh, hopefully complete snapshot.
                                error!(
                                    "Didn't find HR service during notification setup! ({len} characteristics)"
                                );
                                device.disconnect().await?;
                                // Cancellable: the console-close handler waits ≤ 2 s for
                                // this thread, an uninterruptible pause would break shutdown.
                                tokio::select! {
                                    () = tokio::time::sleep(GATT_RETRY_BACKOFF) => {}
                                    () = self.cancel_token.cancelled() => {}
                                }
                                continue 'connection;
                            }

                            let notification_stream = match device.notifications().await {
                                Ok(stream) => stream,
                                Err(e) => {
                                    error!("Failed to get HR BLE notification stream: {}", e);
                                    device.disconnect().await?;
                                    continue 'connection;
                                }
                            };

                            // The HR link is live: the session record takes its device identity
                            // from here and resets its energy baseline; re-emitted after every
                            // reconnect. The UI's connect feedback stays on the DeviceUpdate
                            // channel.
                            broadcast!(
                                broadcast_tx,
                                AppUpdate::DeviceConnected {
                                    name: self.peripheral.name.clone(),
                                    address: self.peripheral.address.clone(),
                                }
                            );

                            self.notification_loop(broadcast_tx, notification_stream, &device).await?;

                            info!("Heart Rate Monitor stream closed!");
                            device.disconnect().await?;
                            if self.cancel_token.is_cancelled() {
                                break 'connection;
                            }
                            // Typed link-loss event for the session actors: the BLE actor owns
                            // the HR connection, so it is the single source of truth. The
                            // OS-level events in scan.rs stay UI-only, and the popup below is
                            // unchanged.
                            broadcast!(broadcast_tx, AppUpdate::ConnectionLost);
                            broadcast!(broadcast_tx, ErrorPopup::Intermittent(
                                "Connection timed out".into(),
                            ));
                        }
                        Err(e) => {
                            // The device may already be gone, which shouldn't take down the whole app
                            if let Err(disconnect_err) = device.disconnect().await {
                                debug!("Couldn't disconnect after failed connection: {disconnect_err}");
                            }

                            error!("BLE Connection error: {}", e);
                            broadcast!(broadcast_tx, ErrorPopup::Intermittent(format!(
                                "BLE Connection error: {e}"

                            )));
                            // `NotConnected` is the "Device Unreachable" error
                            // Weirdly enough, the Central manager doesn't get that error, only we do here at the HR level
                            // `DeviceNotFound` can also occur when being disconnected for a long time
                            // Telling the manager to restart its scan when these crop up help avoid needing to restart the whole app
                            match e {
                                btleplug::Error::NotConnected | btleplug::Error::DeviceNotFound => {
                                    restart_tx.send(()).await.expect("Couldn't trigger BLE Scan!");
                                },
                                _ => {}
                            }
                            tokio::time::sleep(Duration::from_secs(20)).await;
                        }
                    }
                }
                () = self.cancel_token.cancelled() => {
                    if device.is_connected().await.unwrap_or(false) {
                        device.disconnect().await?;
                    }
                    break 'connection;
                }
                () = tokio::time::sleep(self.no_packet_timeout) => {
                    error!("Connection timed out");
                    broadcast!(broadcast_tx, ErrorPopup::Intermittent(
                        "Connection timed out".into(),
                    ));
                }
            }
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
        Ok(())
    }
    async fn notification_loop(
        &mut self,
        broadcast_tx: &BSender<AppUpdate>,
        mut notification_stream: Pin<Box<dyn Stream<Item = ValueNotification> + Send>>,
        device: &btleplug::platform::Peripheral,
    ) -> Result<(), AppError> {
        let mut battery_checking_interval = tokio::time::interval(Duration::from_mins(5));
        loop {
            tokio::select! {
                // Assume we have a good connection if we keep getting updates
                // HR update received
                Some(data) = notification_stream.next() => {
                    if data.uuid == HEART_RATE_MEASUREMENT_CHARACTERISTIC_UUID {
                        let hr = self.handle_ble_hr(&data);
                        broadcast!(broadcast_tx, hr);
                    }
                }
                _ = battery_checking_interval.tick() => {
                    self.get_monitor_battery(device).await;
                }
                () = tokio::time::sleep(self.no_packet_timeout) => {
                    error!("No HR data received in {} seconds!", self.no_packet_timeout.as_secs());
                    return Ok(());
                }
                () = self.cancel_token.cancelled() => {
                    info!("Shutting down HR Notification thread!");
                    return Ok(());
                }
            }
        }
    }
    fn handle_ble_hr(&mut self, data: &ValueNotification) -> HeartRateStatus {
        let timestamp = chrono::Local::now();
        let new_hr_status = parse_hrm(&data.value);
        // An oddity I've noticed, is if we don't get an RR interval each update,
        // there's a decent chance that the next one we do get will be weirdly high.
        // So we'll just ignore the first few values we get after an empty set.
        let new_interval_count = new_hr_status.rr_intervals.len();
        let rr_intervals = if new_interval_count > self.rr_left_to_burn {
            new_hr_status.rr_intervals[self.rr_left_to_burn..].to_vec()
        } else {
            Vec::new()
        };
        self.rr_left_to_burn = if self.rr_left_to_burn == 0 && new_hr_status.rr_intervals.is_empty()
        {
            self.rr_cooldown_amount
        } else {
            self.rr_left_to_burn.saturating_sub(new_interval_count)
        };

        Self::build_status(&new_hr_status, rr_intervals, self.battery_level, timestamp)
    }
    /// Maps a parsed measurement onto the bus status. Kept apart from `handle_ble_hr`'s
    /// RR burn-off so the mapping — including the sensor contact and energy pass-through —
    /// is unit-testable without a BLE actor.
    const fn build_status(
        measurement: &HeartRateMeasurement,
        rr_intervals: Vec<Duration>,
        battery_level: BatteryLevel,
        timestamp: DateTime<Local>,
    ) -> HeartRateStatus {
        HeartRateStatus {
            heart_rate_bpm: measurement.bpm,
            rr_intervals,
            battery_level,
            timestamp,
            sensor_contact: measurement.is_sensor_contact_detected,
            energy_expended: measurement.energy_expended,
        }
    }
    async fn get_monitor_battery(&mut self, device: &btleplug::platform::Peripheral) {
        if let Some(characteristic) = self.battery_characteristic.as_ref() {
            self.battery_level = device.read(characteristic).await.map_or_else(
                |_| {
                    warn!("Failed to refresh battery level, keeping last");
                    self.battery_level
                },
                |v| BatteryLevel::Level(v[0]),
            );
        }
    }
}

pub async fn start_notification_thread(
    broadcast_tx: BSender<AppUpdate>,
    restart_tx: Sender<()>,
    peripheral: DeviceInfo,
    rr_cooldown_amount: usize,
    no_packet_timeout: Duration,
    cancel_token: CancellationToken,
) {
    let battery_level = BatteryLevel::NotReported;
    let mut ble_monitor = BleMonitorActor {
        peripheral,
        no_packet_timeout,
        battery_characteristic: None,
        cancel_token,
        battery_level,
        rr_cooldown_amount,
        rr_left_to_burn: rr_cooldown_amount,
    };

    if let Err(e) = ble_monitor.connect(&broadcast_tx, restart_tx).await {
        error!("Fatal BLE Error: {e}");
        let message = "Fatal BLE Error";
        broadcast!(broadcast_tx, ErrorPopup::detailed(message, e));
    }
}

#[cfg(test)]
mod tests {
    use super::{BatteryLevel, BleMonitorActor, HeartRateMeasurement};
    use crate::heart_rate::HeartRateStatus;
    use std::time::Duration;

    #[test]
    fn build_status_passes_through_contact_and_energy() {
        let measurement = HeartRateMeasurement {
            bpm: 132,
            is_sensor_contact_detected: Some(true),
            energy_expended: Some(523),
            rr_intervals: vec![Duration::from_millis(900)],
        };
        let timestamp = chrono::Local::now();
        let status: HeartRateStatus = BleMonitorActor::build_status(
            &measurement,
            vec![Duration::from_millis(900)],
            BatteryLevel::Level(80),
            timestamp,
        );
        assert_eq!(status.heart_rate_bpm, 132);
        assert_eq!(status.sensor_contact, Some(true));
        assert_eq!(status.energy_expended, Some(523));
        assert_eq!(status.rr_intervals.len(), 1);
        assert_eq!(status.battery_level, BatteryLevel::Level(80));
        assert_eq!(status.timestamp, timestamp);
    }

    #[test]
    fn build_status_keeps_unsupported_fields_as_none() {
        let measurement = HeartRateMeasurement {
            bpm: 70,
            is_sensor_contact_detected: None,
            energy_expended: None,
            rr_intervals: vec![],
        };
        let status = BleMonitorActor::build_status(
            &measurement,
            vec![],
            BatteryLevel::NotReported,
            chrono::Local::now(),
        );
        assert_eq!(status.sensor_contact, None);
        assert_eq!(status.energy_expended, None);
    }
}
