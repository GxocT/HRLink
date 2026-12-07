//! The session record: the domain model one session serializes to, and its JSON shape.
//! This is the persistence side of the shared entity — the HTML renderer is a separate
//! consumer of the same record. Unsupported values are `null` ("not reported"/"not
//! supported" rendered from null), never zero.

use serde_derive::{Deserialize, Serialize};

use super::log::SessionLog;

/// The energy unit the record carries. The Bluetooth Heart Rate Service (HRS v1.0)
/// defines the Energy Expended field as accumulated kilojoules since the last reset; an
/// upstream code comment claimed joules, and the manual sensor check could not arbitrate
/// because the verified sensor (H9Z) does not report the field at all. The spec wins: the
/// record stores the raw field value plus this explicit unit, so no consumer ever has to
/// guess.
pub const ENERGY_UNIT: &str = "kJ";

/// The JSON shape of one session, rewritten in full on every flush.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionRecord {
    pub session: SessionMeta,
    /// `null` when no connect event arrived (e.g. dummy mode).
    pub device: Option<DeviceRecord>,
    pub settings: SettingsSnapshot,
    pub stats: SessionStats,
    pub series: Vec<SeriesReading>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionMeta {
    /// RFC 3339 local timestamps.
    pub started_at: String,
    pub ended_at: String,
    pub duration_secs: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRecord {
    pub name: String,
    pub address: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsSnapshot {
    /// The spawn-time maximum the zone boundaries came from.
    pub max_bpm: u16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionStats {
    /// Kept for processing; the report does not show it.
    pub readings_count: usize,
    pub avg_bpm: Option<f64>,
    pub min_bpm: Option<Extreme>,
    pub max_bpm: Option<Extreme>,
    pub battery_start: Option<u8>,
    pub battery_end: Option<u8>,
    pub energy: Option<EnergyRecord>,
    /// Processing data; the report does not show it. `null` = not supported.
    pub contact_off_secs: Option<f64>,
    /// Service event; the report does not show it.
    pub disconnect_count: u32,
    pub zone_secs: ZoneSecs,
    pub hrv: HrvRecord,
}

/// An extreme BPM with the timestamp of the reading it happened at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Extreme {
    pub value: u16,
    pub at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnergyRecord {
    pub raw: u32,
    pub unit: String,
}

/// Time in each zone, Z1..Z5, in seconds.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ZoneSecs {
    pub z1: f64,
    pub z2: f64,
    pub z3: f64,
    pub z4: f64,
    pub z5: f64,
}

/// SDNN and RMSSD in milliseconds; each `null` when the sensor delivered too few RR
/// intervals to state it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct HrvRecord {
    pub sdnn_ms: Option<f64>,
    pub rmssd_ms: Option<f64>,
}

/// One accepted reading of the series. `zone` is the 1-based zone number (Z1..Z5), so the
/// record carries zone membership and later consumers never recompute it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeriesReading {
    pub t: String,
    pub bpm: u16,
    pub zone: u8,
}

impl SessionLog {
    /// The record as of the training frame: the whole series plus every aggregate, the frame
    /// running from the first to the last accepted reading. A session with no accepted
    /// reading produces no file at all — this builder is only called when finalizing a
    /// session that has readings.
    pub fn record(&self) -> SessionRecord {
        let (started_at, ended_at) = self
            .frame()
            .expect("the record is only built for a session that has readings");
        let (battery_start, battery_end) = self.battery();
        let zone_secs = self.zone_secs();
        let hrv = self.hrv();
        SessionRecord {
            session: SessionMeta {
                started_at: started_at.to_rfc3339(),
                ended_at: ended_at.to_rfc3339(),
                duration_secs: (ended_at - started_at).num_milliseconds() as f64 / 1000.0,
            },
            device: self.device().map(|device| DeviceRecord {
                name: device.name.clone(),
                address: device.address.clone(),
            }),
            settings: SettingsSnapshot {
                max_bpm: self.spawn_max_bpm(),
            },
            stats: SessionStats {
                readings_count: self.readings_count(),
                avg_bpm: self.avg_bpm(),
                min_bpm: self.min_bpm().map(|(value, at)| Extreme {
                    value,
                    at: at.to_rfc3339(),
                }),
                max_bpm: self.max_bpm().map(|(value, at)| Extreme {
                    value,
                    at: at.to_rfc3339(),
                }),
                battery_start,
                battery_end,
                energy: self.energy_total().map(|raw| EnergyRecord {
                    raw,
                    unit: ENERGY_UNIT.to_string(),
                }),
                contact_off_secs: self.contact_off_secs(),
                disconnect_count: self.disconnect_count(),
                zone_secs: ZoneSecs {
                    z1: zone_secs[0],
                    z2: zone_secs[1],
                    z3: zone_secs[2],
                    z4: zone_secs[3],
                    z5: zone_secs[4],
                },
                hrv: HrvRecord {
                    sdnn_ms: hrv.sdnn_ms,
                    rmssd_ms: hrv.rmssd_ms,
                },
            },
            series: self
                .readings()
                .iter()
                .map(|reading| SeriesReading {
                    t: reading.t.to_rfc3339(),
                    bpm: reading.bpm,
                    zone: reading.zone.index() as u8 + 1,
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heart_rate::{BatteryLevel, HeartRateStatus};
    use crate::zones::Zone;
    use chrono::{DateTime, Local, TimeZone};

    fn at(secs: i64) -> DateTime<Local> {
        Local.timestamp_opt(1_765_000_000 + secs, 0).unwrap()
    }

    fn status(secs: i64, bpm: u16) -> HeartRateStatus {
        HeartRateStatus {
            heart_rate_bpm: bpm,
            timestamp: at(secs),
            ..HeartRateStatus::default()
        }
    }

    fn sample_log() -> SessionLog {
        let mut log = SessionLog::new(180);
        log.on_device_connected("Polar H10".into(), "AA:BB:CC:DD:EE:FF".into());
        let mut first = status(0, 120);
        first.battery_level = BatteryLevel::Level(80);
        first.energy_expended = Some(100);
        log.on_reading(&first);
        let mut last = status(60, 168);
        last.battery_level = BatteryLevel::Level(78);
        last.energy_expended = Some(150);
        log.on_reading(&last);
        log
    }

    #[test]
    fn the_record_carries_every_aggregate() {
        let record = sample_log().record();
        assert_eq!(record.session.duration_secs, 60.0);
        assert_eq!(
            record.session.started_at,
            at(0).to_rfc3339(),
            "the frame starts at the first accepted reading"
        );
        assert_eq!(
            record.session.ended_at,
            at(60).to_rfc3339(),
            "the frame ends at the last accepted reading"
        );
        assert_eq!(
            record.device,
            Some(DeviceRecord {
                name: "Polar H10".into(),
                address: "AA:BB:CC:DD:EE:FF".into()
            })
        );
        assert_eq!(record.settings.max_bpm, 180);
        assert_eq!(record.stats.readings_count, 2);
        assert_eq!(record.stats.avg_bpm, Some(144.0));
        assert_eq!(
            record.stats.min_bpm,
            Some(Extreme {
                value: 120,
                at: at(0).to_rfc3339()
            })
        );
        assert_eq!(
            record.stats.max_bpm,
            Some(Extreme {
                value: 168,
                at: at(60).to_rfc3339()
            })
        );
        assert_eq!(record.stats.battery_start, Some(80));
        assert_eq!(record.stats.battery_end, Some(78));
        assert_eq!(
            record.stats.energy,
            Some(EnergyRecord {
                raw: 50,
                unit: "kJ".into()
            })
        );
        assert_eq!(record.series.len(), 2);
        assert_eq!(record.series[1].zone, Zone::Z5.index() as u8 + 1);
    }

    #[test]
    fn a_single_reading_session_has_a_zero_length_frame() {
        let mut log = SessionLog::new(180);
        log.on_reading(&status(15, 120));
        let record = log.record();
        assert_eq!(record.session.started_at, record.session.ended_at);
        assert_eq!(record.session.duration_secs, 0.0);
    }

    #[test]
    fn unsupported_values_serialize_as_null() {
        // No connect, no battery, no energy, no contact, no RR: every unsupported field
        // is null, never zero.
        let mut log = SessionLog::new(190);
        log.on_reading(&status(0, 100));
        let record = log.record();
        assert_eq!(record.device, None);
        assert_eq!(record.stats.battery_start, None);
        assert_eq!(record.stats.battery_end, None);
        assert_eq!(record.stats.energy, None);
        assert_eq!(record.stats.contact_off_secs, None);
        assert_eq!(record.stats.hrv.sdnn_ms, None);
        assert_eq!(record.stats.hrv.rmssd_ms, None);

        let json = serde_json::to_string(&record).expect("record should serialize");
        assert!(json.contains("\"device\":null"));
        assert!(json.contains("\"battery_start\":null"));
        assert!(json.contains("\"energy\":null"));
        assert!(json.contains("\"sdnn_ms\":null"));
    }

    #[test]
    fn the_record_round_trips_through_json() {
        let record = sample_log().record();
        let json = serde_json::to_string(&record).expect("record should serialize");
        let parsed: SessionRecord = serde_json::from_str(&json).expect("record should parse");
        assert_eq!(parsed, record);

        // The wire shape: the design's keys, energy with its explicit unit, zone 1-based.
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["session"]["duration_secs"], 60.0);
        assert_eq!(value["stats"]["energy"]["raw"], 50);
        assert_eq!(value["stats"]["energy"]["unit"], "kJ");
        assert_eq!(value["stats"]["zone_secs"]["z2"], 60.0);
        assert_eq!(value["series"][0]["zone"], 2); // 120 bpm at max 180 is Z2
        assert_eq!(value["settings"]["max_bpm"], 180);
    }
}
