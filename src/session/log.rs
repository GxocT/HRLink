//! The pure session accumulator: one run of the app is one session, and this type owns its
//! whole story — the accepted reading series, the aggregates, and the service-event counters.
//! No tokio, no BLE, no UI: every rule is a method over injected events, so the whole engine
//! is unit-testable on synthetic sequences. The JSON writer and the HTML renderer are later,
//! separate consumers of what this builds.

use chrono::{DateTime, Local};

use crate::heart_rate::{BatteryLevel, HeartRateStatus};
use crate::zones::{Boundaries, Zone};

/// One accepted reading: only reports above 0 BPM enter the series (`0` is the link-down
/// signal, consistent with the dashboard history, the file actor, and HTTP).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionReading {
    pub t: DateTime<Local>,
    pub bpm: u16,
    pub zone: Zone,
}

/// The connected sensor's identity, from the typed connect event: the name the sensor
/// reports plus its address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub name: String,
    pub address: String,
}

/// HRV statistics over the reported RR intervals, in milliseconds. Each statistic is
/// `None` when the sensor delivered too few intervals to state it ("not reported").
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hrv {
    /// Standard deviation of all reported intervals; needs at least one.
    pub sdnn_ms: Option<f64>,
    /// Root mean square of the successive differences; needs at least two.
    pub rmssd_ms: Option<f64>,
}

pub struct SessionLog {
    max_bpm: u16,
    boundaries: Boundaries,
    series: Vec<SessionReading>,
    battery_first: Option<u8>,
    battery_last: Option<u8>,
    rr_ms: Vec<f64>,
    /// A reading that reported no skin contact starts an open contact-off window; the next
    /// reading (or a link loss) closes it and integrates its length.
    contact_off_pending: Option<DateTime<Local>>,
    contact_off_secs: f64,
    /// True once any reading carried a contact flag: without it the sensor does not support
    /// detection and the contact-off time is "not supported", never zero.
    contact_reported: bool,
    disconnect_count: u32,
    /// Cumulative sensor counter deltas: the baseline resets on every (re)connect, each
    /// reading adds `max(0, energy - baseline)` and advances the baseline.
    energy_total: u32,
    energy_reported: bool,
    energy_baseline: Option<u16>,
    device: Option<DeviceInfo>,
}

impl SessionLog {
    /// An empty session accumulating readings, with the zone boundaries from the spawn-time
    /// `max_bpm` snapshot: a mid-session `[zones]` change does not re-derive earlier
    /// readings. Nothing is stamped up front — the session's frame is its reading series,
    /// see [`frame`].
    pub fn new(max_bpm: u16) -> Self {
        Self {
            max_bpm,
            boundaries: Boundaries::from_max_bpm(max_bpm),
            series: Vec::new(),
            battery_first: None,
            battery_last: None,
            rr_ms: Vec::new(),
            contact_off_pending: None,
            contact_off_secs: 0.0,
            contact_reported: false,
            disconnect_count: 0,
            energy_total: 0,
            energy_reported: false,
            energy_baseline: None,
            device: None,
        }
    }

    /// The typed connect event: it gives the record its device identity (the last connection
    /// wins, so a reconnect re-identifies the sensor) and resets the energy baseline — the
    /// sensor's counter is cumulative since connection, so a new connection counts from
    /// zero again.
    pub fn on_device_connected(&mut self, name: String, address: String) {
        self.device = Some(DeviceInfo { name, address });
        self.energy_baseline = None;
    }

    /// The typed link-loss event: exactly one disconnect per loss, however many channels
    /// observe it. An open contact-off window closes here — the time after the loss is
    /// unknown, so it does not count.
    pub fn on_connection_lost(&mut self, at: DateTime<Local>) {
        self.disconnect_count += 1;
        if let Some(opened_at) = self.contact_off_pending.take() {
            self.contact_off_secs += (at - opened_at).num_milliseconds() as f64 / 1000.0;
        }
    }

    /// One heart-rate report. Only `bpm > 0` enters the series; a `0` report is handled
    /// elsewhere as a link event and contributes nothing here.
    pub fn on_reading(&mut self, status: &HeartRateStatus) {
        if status.heart_rate_bpm == 0 {
            return;
        }

        // Contact-off integration: close the open window (if any) at this reading's time,
        // then open a new one when this reading reports no contact.
        if let Some(opened_at) = self.contact_off_pending.take() {
            self.contact_off_secs +=
                (status.timestamp - opened_at).num_milliseconds() as f64 / 1000.0;
        }
        if let Some(contact) = status.sensor_contact {
            self.contact_reported = true;
            if !contact {
                self.contact_off_pending = Some(status.timestamp);
            }
        }

        let zone = self.boundaries.zone_of(f64::from(status.heart_rate_bpm));
        self.series.push(SessionReading {
            t: status.timestamp,
            bpm: status.heart_rate_bpm,
            zone,
        });

        if let BatteryLevel::Level(level) = status.battery_level {
            self.battery_first.get_or_insert(level);
            self.battery_last = Some(level);
        }

        for rr in &status.rr_intervals {
            self.rr_ms.push(rr.as_secs_f64() * 1000.0);
        }

        if let Some(energy) = status.energy_expended {
            self.energy_reported = true;
            if let Some(baseline) = self.energy_baseline {
                // A decrease without a reconnect is a glitch, not a refund: it adds 0.
                self.energy_total += u32::from(energy).saturating_sub(u32::from(baseline));
            }
            self.energy_baseline = Some(energy);
        }
    }

    /// The training frame: the first and last accepted reading's timestamps — the session's
    /// start and end. `None` while the series is empty: a session without readings has no
    /// frame, and the dead air before the first reading or after the last one belongs to
    /// nobody.
    pub fn frame(&self) -> Option<(DateTime<Local>, DateTime<Local>)> {
        Some((self.series.first()?.t, self.series.last()?.t))
    }

    /// The spawn-time maximum heart rate the zone boundaries were derived from.
    pub const fn spawn_max_bpm(&self) -> u16 {
        self.max_bpm
    }

    pub const fn device(&self) -> Option<&DeviceInfo> {
        self.device.as_ref()
    }

    pub fn readings(&self) -> &[SessionReading] {
        &self.series
    }

    pub const fn readings_count(&self) -> usize {
        self.series.len()
    }

    pub fn avg_bpm(&self) -> Option<f64> {
        if self.series.is_empty() {
            return None;
        }
        let sum: u32 = self.series.iter().map(|r| u32::from(r.bpm)).sum();
        Some(f64::from(sum) / self.series.len() as f64)
    }

    /// The extreme readings with their timestamps: `(bpm, at)`.
    pub fn min_bpm(&self) -> Option<(u16, DateTime<Local>)> {
        self.series
            .iter()
            .min_by_key(|r| r.bpm)
            .map(|r| (r.bpm, r.t))
    }

    pub fn max_bpm(&self) -> Option<(u16, DateTime<Local>)> {
        self.series
            .iter()
            .max_by_key(|r| r.bpm)
            .map(|r| (r.bpm, r.t))
    }

    /// Battery at session start and end: the first and last reported levels. `None` when
    /// the sensor never reported a battery level ("not reported", never zero).
    pub const fn battery(&self) -> (Option<u8>, Option<u8>) {
        (self.battery_first, self.battery_last)
    }

    /// Time in each zone, Z1..Z5. Each accepted reading holds its zone until the next
    /// reading arrives; the last reading's window is unknown and counts nowhere. Gaps read
    /// as the holding zone's time — the timeline shows them as long segments.
    pub fn zone_secs(&self) -> [f64; 5] {
        let mut secs = [0.0; 5];
        for pair in self.series.windows(2) {
            let elapsed = (pair[1].t - pair[0].t).num_milliseconds() as f64 / 1000.0;
            secs[pair[0].zone.index()] += elapsed;
        }
        secs
    }

    /// Time without skin contact, or `None` when the sensor never reported a contact flag
    /// ("not supported", never zero).
    pub fn contact_off_secs(&self) -> Option<f64> {
        self.contact_reported.then_some(self.contact_off_secs)
    }

    pub const fn disconnect_count(&self) -> u32 {
        self.disconnect_count
    }

    /// HRV over the reported RR intervals: SDNN needs one interval, RMSSD needs a
    /// successive difference, so with a single interval only SDNN is stated. No intervals
    /// at all states neither — "not reported", never zero.
    pub fn hrv(&self) -> Hrv {
        if self.rr_ms.is_empty() {
            return Hrv {
                sdnn_ms: None,
                rmssd_ms: None,
            };
        }
        let mean = self.rr_ms.iter().sum::<f64>() / self.rr_ms.len() as f64;
        let variance = self
            .rr_ms
            .iter()
            .map(|rr| (rr - mean) * (rr - mean))
            .sum::<f64>()
            / self.rr_ms.len() as f64;
        let sdnn_ms = Some(variance.sqrt());

        let rmssd_ms = if self.rr_ms.len() < 2 {
            None
        } else {
            let diffs: Vec<f64> = self.rr_ms.windows(2).map(|w| w[1] - w[0]).collect();
            let mean_sq = diffs.iter().map(|d| d * d).sum::<f64>() / diffs.len() as f64;
            Some(mean_sq.sqrt())
        };
        Hrv { sdnn_ms, rmssd_ms }
    }

    /// The session energy total, or `None` when the sensor never reported energy
    /// ("not reported", never zero). The unit lives with the record (see
    /// [`super::record::ENERGY_UNIT`]): the sensor's own unit, confirmed against a real
    /// sensor before release.
    pub fn energy_total(&self) -> Option<u32> {
        self.energy_reported.then_some(self.energy_total)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heart_rate::BatteryLevel;
    use chrono::TimeZone;
    use std::time::Duration;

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

    fn log() -> SessionLog {
        SessionLog::new(180)
    }

    #[test]
    fn only_nonzero_readings_enter_the_series() {
        let mut log = log();
        log.on_reading(&status(0, 142));
        log.on_reading(&status(5, 0)); // link-down signal: not a reading
        log.on_reading(&status(10, 62));
        assert_eq!(log.readings_count(), 2);
        assert_eq!(log.readings()[0].bpm, 142);
        assert_eq!(log.readings()[1].bpm, 62);
    }

    #[test]
    fn the_frame_runs_from_the_first_to_the_last_reading() {
        let mut log = log();
        log.on_reading(&status(0, 142));
        log.on_reading(&status(5, 0)); // link-down: not a reading, the frame ignores it
        log.on_reading(&status(30, 168));
        assert_eq!(log.frame(), Some((at(0), at(30))));
    }

    #[test]
    fn a_single_reading_makes_a_zero_length_frame() {
        let mut log = log();
        log.on_reading(&status(15, 120));
        assert_eq!(log.frame(), Some((at(15), at(15))));
    }

    #[test]
    fn zones_come_from_the_spawn_time_boundaries() {
        let mut log = log(); // max 180: bounds 108/126/144/162
        log.on_reading(&status(0, 107));
        log.on_reading(&status(5, 142));
        log.on_reading(&status(10, 170));
        assert_eq!(log.readings()[0].zone, Zone::Z1);
        assert_eq!(log.readings()[1].zone, Zone::Z3);
        assert_eq!(log.readings()[2].zone, Zone::Z5);
    }

    #[test]
    fn extremes_carry_their_timestamps() {
        let mut log = log();
        log.on_reading(&status(0, 120));
        log.on_reading(&status(10, 168));
        log.on_reading(&status(20, 62));
        assert_eq!(log.avg_bpm(), Some((120.0 + 168.0 + 62.0) / 3.0));
        assert_eq!(log.min_bpm(), Some((62, at(20))));
        assert_eq!(log.max_bpm(), Some((168, at(10))));
    }

    #[test]
    fn an_empty_session_states_nothing() {
        let log = log();
        assert_eq!(log.frame(), None);
        assert_eq!(log.avg_bpm(), None);
        assert_eq!(log.min_bpm(), None);
        assert_eq!(log.max_bpm(), None);
        assert_eq!(log.battery(), (None, None));
        assert_eq!(log.contact_off_secs(), None);
        assert_eq!(log.energy_total(), None);
        assert_eq!(
            log.hrv(),
            Hrv {
                sdnn_ms: None,
                rmssd_ms: None
            }
        );
        assert_eq!(log.device(), None);
    }

    #[test]
    fn battery_keeps_first_and_last_reported_levels() {
        let mut log = log();
        let mut first = status(0, 100);
        first.battery_level = BatteryLevel::Level(80);
        log.on_reading(&first);
        // NotReported/Unknown readings do not overwrite the story.
        let mut mid = status(5, 100);
        mid.battery_level = BatteryLevel::NotReported;
        log.on_reading(&mid);
        let mut last = status(10, 100);
        last.battery_level = BatteryLevel::Level(78);
        log.on_reading(&last);
        assert_eq!(log.battery(), (Some(80), Some(78)));
    }

    #[test]
    fn zone_time_holds_each_reading_until_the_next() {
        let mut log = log();
        log.on_reading(&status(0, 100)); // Z1
        log.on_reading(&status(10, 142)); // Z3, holds until the next reading
        log.on_reading(&status(25, 142)); // Z3 again; the last reading holds nowhere
        let secs = log.zone_secs();
        assert_eq!(secs[Zone::Z1.index()], 10.0);
        assert_eq!(secs[Zone::Z3.index()], 15.0);
        assert_eq!(secs[Zone::Z2.index()], 0.0);
        assert_eq!(secs[Zone::Z4.index()], 0.0);
        assert_eq!(secs[Zone::Z5.index()], 0.0);
    }

    #[test]
    fn contact_off_integrates_between_reports() {
        let mut log = log();
        let mut off = status(0, 120);
        off.sensor_contact = Some(false);
        log.on_reading(&off);
        let mut on = status(30, 120);
        on.sensor_contact = Some(true);
        log.on_reading(&on);
        assert_eq!(log.contact_off_secs(), Some(30.0));
    }

    #[test]
    fn a_link_loss_closes_the_open_contact_window() {
        let mut log = log();
        let mut off = status(0, 120);
        off.sensor_contact = Some(false);
        log.on_reading(&off);
        // No further reading: the loss at +20 s closes the window, the rest is unknown.
        log.on_connection_lost(at(20));
        assert_eq!(log.contact_off_secs(), Some(20.0));
        assert_eq!(log.disconnect_count(), 1);
    }

    #[test]
    fn a_sensor_without_contact_detection_is_not_supported_not_zero() {
        let mut log = log();
        log.on_reading(&status(0, 120)); // sensor_contact: None (dummy)
        log.on_reading(&status(10, 120));
        assert_eq!(log.contact_off_secs(), None);
    }

    #[test]
    fn every_link_loss_counts_exactly_once() {
        let mut log = log();
        log.on_connection_lost(at(5));
        log.on_connection_lost(at(10));
        assert_eq!(log.disconnect_count(), 2);
    }

    #[test]
    fn energy_accumulates_nonnegative_deltas() {
        let mut log = log();
        log.on_device_connected("Polar H10".into(), "AA:BB".into());
        let mut first = status(0, 100);
        first.energy_expended = Some(100);
        log.on_reading(&first); // baseline: contributes nothing
        let mut second = status(5, 100);
        second.energy_expended = Some(150);
        log.on_reading(&second);
        let mut third = status(10, 100);
        third.energy_expended = Some(140); // glitch: a decrease adds 0, not a refund
        log.on_reading(&third);
        assert_eq!(log.energy_total(), Some(50));
    }

    #[test]
    fn the_energy_baseline_resets_on_reconnect() {
        let mut log = log();
        log.on_device_connected("Polar H10".into(), "AA:BB".into());
        let mut high = status(0, 100);
        high.energy_expended = Some(500);
        log.on_reading(&high);
        log.on_connection_lost(at(5));
        // Reconnect: the counter starts over, the old total stands, the new baseline is
        // the first reading of the new connection.
        log.on_device_connected("Polar H10".into(), "AA:BB".into());
        let mut low = status(10, 100);
        low.energy_expended = Some(10);
        log.on_reading(&low);
        let mut grown = status(15, 100);
        grown.energy_expended = Some(60);
        log.on_reading(&grown);
        assert_eq!(log.energy_total(), Some(50));
    }

    #[test]
    fn a_sensor_without_energy_reporting_is_not_reported_not_zero() {
        let mut log = log();
        log.on_reading(&status(0, 120));
        assert_eq!(log.energy_total(), None);
    }

    #[test]
    fn hrv_comes_from_the_reported_rr_intervals() {
        let mut log = log();
        let mut reading = status(0, 120);
        reading.rr_intervals = vec![
            Duration::from_millis(500),
            Duration::from_millis(600),
            Duration::from_millis(700),
        ];
        log.on_reading(&reading);
        let hrv = log.hrv();
        // SDNN: std dev of [500, 600, 700] = sqrt(20000/3).
        assert!(
            (hrv.sdnn_ms.expect("three intervals state an SDNN") - (20000.0f64 / 3.0).sqrt()).abs()
                < 1e-9
        );
        // RMSSD: diffs [-100, 100] -> sqrt(10000) = 100.
        assert!((hrv.rmssd_ms.expect("three intervals state an RMSSD") - 100.0).abs() < 1e-9);
    }

    #[test]
    fn a_single_rr_interval_states_sdnn_only() {
        let mut log = log();
        let mut reading = status(0, 120);
        reading.rr_intervals = vec![Duration::from_millis(500)];
        log.on_reading(&reading);
        let hrv = log.hrv();
        assert_eq!(hrv.sdnn_ms, Some(0.0));
        assert_eq!(hrv.rmssd_ms, None, "a lone interval has no difference");
    }

    #[test]
    fn the_device_identity_comes_from_the_connect_event() {
        let mut log = log();
        log.on_device_connected("Polar H10".into(), "AA:BB:CC".into());
        assert_eq!(
            log.device(),
            Some(&DeviceInfo {
                name: "Polar H10".into(),
                address: "AA:BB:CC".into()
            })
        );
        // A reconnect re-identifies the sensor.
        log.on_device_connected("Wahoo TICKR".into(), "DD:EE".into());
        assert_eq!(log.device().unwrap().name, "Wahoo TICKR");
    }
}
