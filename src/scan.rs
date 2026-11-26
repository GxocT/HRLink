use crate::app::{DeviceUpdate, ErrorPopup};
use crate::heart_rate::ble::{
    BATTERY_LEVEL_CHARACTERISTIC_UUID, BATTERY_SERVICE_UUID,
    HEART_RATE_MEASUREMENT_CHARACTERISTIC_UUID, HEART_RATE_SERVICE_UUID,
};
use crate::structs::{Characteristic, DeviceInfo};
// TODO See if this weird manager shadowing is normal
use btleplug::api::{Central, CentralEvent, Manager as _, Peripheral, ScanFilter};
use btleplug::platform::{Adapter, Manager};
use futures::StreamExt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use tracing::{debug, error, info, warn};
use uuid::Uuid;

/// Whether an inspected characteristic says something about this app's heart-rate use.
///
/// Keeps the two characteristics the app itself reads (Heart Rate Measurement, Battery Level) plus
/// everything under the Heart Rate and Battery services, so a debugging user still sees Body Sensor
/// Location or Heart Rate Control Point. Vendor and unrelated Bluetooth SIG characteristics are out.
fn is_heart_rate_relevant(characteristic_uuid: Uuid, service_uuid: Uuid) -> bool {
    characteristic_uuid == HEART_RATE_MEASUREMENT_CHARACTERISTIC_UUID
        || characteristic_uuid == BATTERY_LEVEL_CHARACTERISTIC_UUID
        || service_uuid == HEART_RATE_SERVICE_UUID
        || service_uuid == BATTERY_SERVICE_UUID
}

/// Scans for Bluetooth devices and sends the information to the provided `mpsc::Sender`.
/// The scan can be paused by setting the `pause_signal` to `true`.
#[allow(clippy::too_many_lines)]
pub async fn bluetooth_event_thread(
    tx: mpsc::Sender<DeviceUpdate>,
    mut restart_signal: mpsc::Receiver<()>,
    pause_signal: Arc<AtomicBool>,
    cancel_token: CancellationToken,
) {
    info!("Bluetooth CentralEvent thread started!");
    // If no event is heard in this period,
    // the manager and adapter will be recreated
    // (if the scan isn't paused)
    let duration = Duration::from_secs(30);

    let manager = match Manager::new().await {
        Ok(manager) => manager,
        Err(e) => {
            error!("Failed to create manager: {}", e);
            tx.send(DeviceUpdate::Error(ErrorPopup::detailed(
                "Failed to create manager: ",
                e.into(),
            )))
            .await
            .expect("Failed to send error message");
            return;
        }
    };

    let central: Adapter;

    'adapter: loop {
        if cancel_token.is_cancelled() {
            info!("Shutting down Bluetooth CentralEvent thread!");
            return;
        }
        match manager.adapters().await.and_then(|adapters| {
            debug!("Found adapters: {adapters:#?}");
            adapters
                .into_iter()
                .next()
                .ok_or(btleplug::Error::DeviceNotFound)
        }) {
            Ok(adapter) => {
                central = adapter;
                break 'adapter;
            }
            Err(e) => {
                error!("No Bluetooth adapters found! ({e})");
                tx.send(DeviceUpdate::Error(ErrorPopup::UserMustDismiss(
                    "No Bluetooth adapters found! Make sure it's plugged in and enabled."
                        .to_string(),
                )))
                .await
                .expect("Failed to send error message");
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        }
    }

    if let Err(e) = central.start_scan(ScanFilter::default()).await {
        error!("Scanning failure: {e}");
        tx.send(DeviceUpdate::Error(ErrorPopup::Fatal(format!(
            "Scanning failure: {e}"
        ))))
        .await
        .expect("Failed to send error message");
        // tokio::time::sleep(Duration::from_secs(10)).await;
        return;
    }

    let mut events = match central.events().await {
        Ok(e) => e,
        Err(e) => {
            error!("BLE failure: {e}");
            tx.send(DeviceUpdate::Error(ErrorPopup::Fatal(format!(
                "BLE failure: {e}"
            ))))
            .await
            .expect("Failed to send error message");
            // tokio::time::sleep(Duration::from_secs(5)).await;
            return;
        }
    };
    info!("Inital scanning started!");
    let mut scanning = true;

    'events: loop {
        if pause_signal.load(Ordering::SeqCst) {
            if scanning {
                info!("Pausing scan");
                central.stop_scan().await.expect("Failed to stop scan!");
                scanning = false;
            }
        } else if !scanning {
            info!("Resuming scan");
            if let Err(e) = central.start_scan(ScanFilter::default()).await {
                error!("Failed to resume scanning: {e}");
                tx.send(DeviceUpdate::Error(ErrorPopup::UserMustDismiss(format!(
                    "Failed to resume scanning: {e}"
                ))))
                .await
                .expect("Failed to send error message");
                break 'events;
            }
            scanning = true;
        }

        tokio::select! {
            Some(event) = events.next() => {
                // debug!("{:?}", event);
                match event {
                    CentralEvent::DeviceDiscovered(id) | CentralEvent::DeviceUpdated(id) => {
                        if let Ok(device) = central.peripheral(&id).await {
                            let properties = device
                                .properties()
                                .await
                                .unwrap()
                                .unwrap_or_default();

                            if properties.services.is_empty() {
                                continue 'events;
                            }

                            // Add the device's information to the discovered list
                            let device = DeviceInfo::new(
                                device.id().to_string(),
                                properties.local_name,
                                properties.tx_power_level,
                                properties.address.to_string(),
                                properties.rssi,
                                properties.manufacturer_data,
                                properties.services,
                                properties.service_data,
                                device.clone(),
                            );

                            // Send a clone of the accumulated device information so far
                            if tx.send(DeviceUpdate::DeviceInfo(device)).await.is_err() {
                                error!("Couldn't send device info update!");
                                break 'events;
                            }
                        }
                    }
                    CentralEvent::DeviceDisconnected(id) => {
                        warn!("Device disconnected: {}", id);
                        if tx.send(DeviceUpdate::DisconnectedEvent(id.to_string())).await.is_err() {
                            error!("Couldn't send DisconnectedEvent!");
                            break 'events;
                        }
                    }
                    CentralEvent::DeviceConnected(id) => {
                        info!("Device connected: {}", id);
                        if tx.send(DeviceUpdate::ConnectedEvent(id.to_string())).await.is_err() {
                            error!("Couldn't send ConnectedEvent!");
                            break 'events;
                        }
                    }
                    _ => {}
                }
            }
            () = cancel_token.cancelled() => {
                info!("Shutting down Bluetooth CentralEvent thread!");
                break 'events;
            }
            () = tokio::time::sleep(duration) => {
                debug!("CentralEvent timeout");
                if !pause_signal.load(Ordering::SeqCst) {
                    warn!("Restarting scan!");
                    if scanning {
                        if let Err(e) = central.stop_scan().await {
                            warn!("Error stopping scan: {e}");
                        }
                        scanning = false;
                    }
                }
            }
            Some(()) = restart_signal.recv() => {
                warn!("Got signal to restart scan from HR Notif thread!");
                // debug!("Central State was: {central:#?}");
                pause_signal.store(false, Ordering::SeqCst);
            }
        }
    }
}

/// Gets the characteristics of a Bluetooth device and returns them as a `Vec<Characteristic>`.
/// The device is identified by its address or UUID.
pub async fn get_characteristics(tx: mpsc::Sender<DeviceUpdate>, peripheral: DeviceInfo) {
    let duration = Duration::from_secs(10);
    if let Some(device) = &peripheral.device {
        match timeout(duration, device.connect()).await {
            Ok(Ok(())) => {
                if let Some(device) = &peripheral.device {
                    // An inspection reaches whatever device is highlighted, which may not be a sensor
                    // at all, so a failed discovery is a dismissible message rather than a panic.
                    if let Err(e) = device.discover_services().await {
                        error!("Characteristics: service discovery error: {e}");
                        tx.send(DeviceUpdate::Error(ErrorPopup::Intermittent(format!(
                            "Service discovery error: {e}"
                        ))))
                        .await
                        .expect("Failed to send error message");
                        return;
                    }
                    let characteristics = device.characteristics();
                    let discovered = characteristics.len();
                    let mut result = Vec::new();
                    for characteristic in characteristics {
                        if is_heart_rate_relevant(characteristic.uuid, characteristic.service_uuid)
                        {
                            result.push(Characteristic {
                                uuid: characteristic.uuid,
                                properties: characteristic.properties,
                                descriptors: characteristic
                                    .descriptors
                                    .into_iter()
                                    .map(|d| d.uuid)
                                    .collect(),
                                service: characteristic.service_uuid,
                            });
                        }
                    }
                    debug!(
                        "Characteristics: showing {} of {} discovered characteristics",
                        result.len(),
                        discovered
                    );
                    tx.send(DeviceUpdate::Characteristics(result))
                        .await
                        .expect("Failed to send error message");
                }
            }
            Ok(Err(e)) => {
                error!("Characteristics: connection error: {e}");
                tx.send(DeviceUpdate::Error(ErrorPopup::Intermittent(format!(
                    "Connection error: {e}"
                ))))
                .await
                .expect("Failed to send error message");
            }
            Err(_timeout) => {
                error!("Characteristics: connection timed out");
                tx.send(DeviceUpdate::Error(ErrorPopup::Intermittent(
                    "Connection timed out".to_string(),
                )))
                .await
                .expect("Failed to send error message");
            }
        }
    } else {
        error!("Characteristics: device not found");
        tx.send(DeviceUpdate::Error(ErrorPopup::Fatal(
            "Device not found".to_string(),
        )))
        .await
        .expect("Failed to send error message");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Bluetooth SIG 16-bit UUIDs, in the same form the constants in `src/heart_rate/ble.rs` use.
    const BODY_SENSOR_LOCATION_UUID: Uuid = Uuid::from_u128(0x00002a38_0000_1000_8000_00805f9b34fb); // 00002a38-0000-1000-8000-00805f9b34fb
    const HEART_RATE_CONTROL_POINT_UUID: Uuid =
        Uuid::from_u128(0x00002a39_0000_1000_8000_00805f9b34fb); // 00002a39-0000-1000-8000-00805f9b34fb
    const DEVICE_INFORMATION_UUID: Uuid = Uuid::from_u128(0x00002a29_0000_1000_8000_00805f9b34fb); // 00002a29-0000-1000-8000-00805f9b34fb
    const GENERIC_ACCESS_UUID: Uuid = Uuid::from_u128(0x00001800_0000_1000_8000_00805f9b34fb); // 00001800-0000-1000-8000-00805f9b34fb
    const VENDOR_CHARACTERISTIC_UUID: Uuid =
        Uuid::from_u128(0x0000fee1_0000_1000_8000_00805f9b34fb); // 0000fee1-0000-1000-8000-00805f9b34fb
    const VENDOR_SERVICE_UUID: Uuid = Uuid::from_u128(0x00008aef_0000_1000_8000_00805f9b34fb); // 00008aef-0000-1000-8000-00805f9b34fb

    #[test]
    fn keeps_heart_rate_and_battery_characteristics() {
        assert!(is_heart_rate_relevant(
            HEART_RATE_MEASUREMENT_CHARACTERISTIC_UUID,
            HEART_RATE_SERVICE_UUID
        ));
        assert!(is_heart_rate_relevant(
            BODY_SENSOR_LOCATION_UUID,
            HEART_RATE_SERVICE_UUID
        ));
        assert!(is_heart_rate_relevant(
            HEART_RATE_CONTROL_POINT_UUID,
            HEART_RATE_SERVICE_UUID
        ));
        assert!(is_heart_rate_relevant(
            BATTERY_LEVEL_CHARACTERISTIC_UUID,
            BATTERY_SERVICE_UUID
        ));
    }

    /// Some stacks report a characteristic without its parent service, so the characteristic UUIDs
    /// alone must keep the two characteristics this app reads.
    #[test]
    fn keeps_app_relevant_characteristics_without_their_service() {
        assert!(is_heart_rate_relevant(
            HEART_RATE_MEASUREMENT_CHARACTERISTIC_UUID,
            GENERIC_ACCESS_UUID
        ));
        assert!(is_heart_rate_relevant(
            BATTERY_LEVEL_CHARACTERISTIC_UUID,
            GENERIC_ACCESS_UUID
        ));
    }

    #[test]
    fn drops_vendor_and_unrelated_characteristics() {
        assert!(!is_heart_rate_relevant(
            VENDOR_CHARACTERISTIC_UUID,
            VENDOR_SERVICE_UUID
        ));
        assert!(!is_heart_rate_relevant(
            DEVICE_INFORMATION_UUID,
            GENERIC_ACCESS_UUID
        ));
    }
}
