//! Session file naming: one stem for the JSON record and its HTML report, stable across
//! both writers. `sess-<local start>-<device>` — the timestamp with its colons replaced
//! (filesystem-safe), and the device part naming the connected sensor.

use chrono::{DateTime, Local};

use super::log::DeviceInfo;

/// The stem both the `.json` record and the `.html` report carry. The timestamp is the
/// local session start formatted without colons; the device part is the sensor's reported
/// name sanitized for the file system, its address when the name is empty or `Unknown`,
/// and `unknown` when no connect event arrived at all (dummy mode).
pub fn session_file_stem(started_at: DateTime<Local>, device: Option<&DeviceInfo>) -> String {
    let stamp = started_at.format("%Y-%m-%dT%H-%M-%S");
    let device_part = device.map_or_else(
        || "unknown".to_string(),
        |info| {
            let name = info.name.trim();
            if name.is_empty() || name.eq_ignore_ascii_case("unknown") {
                info.address.clone()
            } else {
                name.to_string()
            }
        },
    );
    let device_part = sanitize_for_fs(&device_part);
    // A device whose name sanitizes to nothing still gets a stable, honest part.
    let device_part = if device_part.is_empty() {
        "unknown".to_string()
    } else {
        device_part
    };
    format!("sess-{stamp}-{device_part}")
}

/// Replaces every character a file system may refuse (path separators, `:` in addresses,
/// quotes, control characters, anything non-alphanumeric outside `-_.`) with a dash, so
/// the stem is safe everywhere Windows and the rest agree on.
fn sanitize_for_fs(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '-'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn start() -> DateTime<Local> {
        // 2026-12-07 13:21:00 local: the stem formats whatever the machine's local zone
        // makes of it, so the expectation is the same naive wall-clock time everywhere.
        let naive = chrono::NaiveDate::from_ymd_opt(2026, 12, 7)
            .unwrap()
            .and_hms_opt(13, 21, 0)
            .unwrap();
        Local
            .from_local_datetime(&naive)
            .earliest()
            .expect("a valid local test time")
    }

    #[test]
    fn the_stem_carries_the_local_start_and_the_device_name() {
        let device = DeviceInfo {
            name: "Polar H10".into(),
            address: "AA:BB:CC:DD:EE:FF".into(),
        };
        assert_eq!(
            session_file_stem(start(), Some(&device)),
            "sess-2026-12-07T13-21-00-Polar-H10"
        );
    }

    #[test]
    fn an_empty_or_unknown_name_falls_back_to_the_address() {
        for name in ["", "   ", "Unknown", "UNKNOWN"] {
            let device = DeviceInfo {
                name: name.into(),
                address: "AA:BB:CC:DD:EE:FF".into(),
            };
            // The address keeps its colons until sanitization turns them into dashes.
            assert_eq!(
                session_file_stem(start(), Some(&device)),
                "sess-2026-12-07T13-21-00-AA-BB-CC-DD-EE-FF",
                "name {name:?} must fall back to the address"
            );
        }
    }

    #[test]
    fn file_system_unsafe_characters_become_dashes() {
        let device = DeviceInfo {
            name: "Polar/H10:*?).".into(),
            address: "AA:BB".into(),
        };
        assert_eq!(
            session_file_stem(start(), Some(&device)),
            "sess-2026-12-07T13-21-00-Polar-H10----."
        );
    }

    #[test]
    fn a_device_with_nothing_to_name_is_unknown() {
        // Empty name falls back to the address; an empty address too leaves nothing to
        // name, and the stem stays honest.
        let device = DeviceInfo {
            name: String::new(),
            address: String::new(),
        };
        assert_eq!(
            session_file_stem(start(), Some(&device)),
            "sess-2026-12-07T13-21-00-unknown"
        );
    }

    #[test]
    fn no_connect_event_means_unknown_device() {
        assert_eq!(
            session_file_stem(start(), None),
            "sess-2026-12-07T13-21-00-unknown"
        );
    }
}
