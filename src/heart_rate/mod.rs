pub mod ble;
pub mod dummy;
pub mod measurement;

use std::time::Duration;

use chrono::{DateTime, Local};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BatteryLevel {
    #[default]
    Unknown,
    NotReported,
    Level(u8),
}

impl From<BatteryLevel> for u8 {
    fn from(level: BatteryLevel) -> Self {
        match level {
            BatteryLevel::Level(battery) => battery,
            _ => 0,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct HeartRateStatus {
    pub heart_rate_bpm: u16,
    pub rr_intervals: Vec<Duration>,
    pub battery_level: BatteryLevel,
    pub timestamp: DateTime<Local>,
    /// Skin-contact detection from the measurement status byte: `None` when the sensor
    /// does not support detection (or in dummy mode).
    pub sensor_contact: Option<bool>,
    /// Energy expenditure from the measurement flags: cumulative since connection, in the
    /// sensor's reported unit; `None` when the sensor does not report it.
    pub energy_expended: Option<u16>,
}

// Only used as a backup if the HRM doesn't support
// sending RR intervals
// (Or when mimicking)
pub fn rr_from_bpm(bpm: u16) -> Duration {
    // Make sure it's at least 1 to prevent a potential divide by zero
    let bpm = bpm.max(1);
    Duration::from_secs_f32(60.0 / f32::from(bpm))
}

// #[derive(Error, Debug)]
// pub enum MonitorError {
//     #[error("Device is missing HR service")]
//     BLEError(#[from] btleplug::Error),
// }
