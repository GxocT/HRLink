//! The HTML report renderer: a pure function of the session record, and the presentation
//! side of the shared entity — the JSON writer is the other, independent consumer. One
//! self-contained file: inline SVG only, no JavaScript, no external references, one
//! `<style>` block. The report shows training results only — service events (disconnects,
//! contact-off time, reading count) stay in the JSON record.

use std::fmt::Write as _;

use chrono::{DateTime, Local};

use super::record::SessionRecord;

/// Fixed dark-theme zone palette, darkest first: the report never takes the TUI theme,
/// so the bands are these hex values and nothing else.
const ZONE_BANDS: [&str; 5] = ["#222222", "#223a4a", "#3a2a12", "#3a2222", "#3a1212"];

/// The curve color on the dark page: a soft off-white.
const CURVE_COLOR: &str = "#e8e8e8";

/// What a result the record does not carry says in place of a value: the report never
/// shows a zero that was not measured.
const NOT_REPORTED: &str = "<span class=\"null\">не заявлено</span>";

/// Chart geometry in viewBox units. The canvas extends past `PLOT_RIGHT` on purpose:
/// the zone boundary labels sit just right of the plot and need room for up to three
/// digits without being clipped by the viewBox edge.
const CHART_WIDTH: f64 = 820.0;
const CHART_HEIGHT: f64 = 320.0;
/// Left gutter kept small: the zone boundary labels live on the right edge, so the
/// plot starts near the canvas edge instead of reserving an empty axis column.
const PLOT_LEFT: f64 = 10.0;
const PLOT_RIGHT: f64 = 780.0;
const PLOT_TOP: f64 = 10.0;
const PLOT_BOTTOM: f64 = 280.0;

/// Renders the full report for one session record.
#[must_use]
pub fn render_session_html(record: &SessionRecord) -> String {
    let mut html = String::with_capacity(16 * 1024);
    html.push_str("<!DOCTYPE html>\n");
    html.push_str("<html lang=\"ru\">\n<head>\n");
    html.push_str("<meta charset=\"utf-8\">\n");
    html.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
    let _ = writeln!(
        html,
        "<title>HRLink — сессия {}</title>",
        escape(&record.session.started_at)
    );
    html.push_str("<style>\n");
    html.push_str(STYLE);
    html.push_str("</style>\n</head>\n<body>\n");
    html.push_str("<main>\n");
    html.push_str(&render_header(record));
    html.push_str(&render_chart(record));
    html.push_str(&render_zone_table(record));
    html.push_str(&render_hrv(record));
    html.push_str("</main>\n</body>\n</html>\n");
    html
}

const STYLE: &str = "\
:root { color-scheme: dark; }
body { background: #16161a; color: #e8e8e8; font-family: system-ui, sans-serif; margin: 0; padding: 24px; }
main { max-width: 860px; margin: 0 auto; }
h1 { font-size: 1.4em; margin: 0 0 4px; }
h2 { font-size: 1.1em; margin: 28px 0 8px; color: #b8b8c0; }
p.sub { color: #8a8a92; margin: 0 0 20px; }
table { border-collapse: collapse; width: 100%; }
th, td { text-align: left; padding: 6px 10px; border-bottom: 1px solid #2a2a30; }
th { color: #8a8a92; font-weight: normal; width: 45%; }
td.num { font-variant-numeric: tabular-nums; }
svg { width: 100%; height: auto; background: #1b1b20; border-radius: 8px; }
.axis { fill: #8a8a92; font-size: 11px; }
.bar-row td { padding: 4px 10px; }
.bar { background: #3a2a12; height: 10px; border-radius: 5px; }
.null { color: #6a6a72; font-style: italic; }
";

fn render_header(record: &SessionRecord) -> String {
    let mut s = String::new();
    s.push_str("<h1>Тренировочная сессия</h1>\n");
    let _ = writeln!(
        s,
        "<p class=\"sub\">{} — {}</p>",
        format_time(&record.session.started_at),
        format_time(&record.session.ended_at)
    );
    s.push_str("<table>\n");

    let device = match &record.device {
        Some(device) if !device.name.is_empty() => {
            format!("{} ({})", escape(&device.name), escape(&device.address))
        }
        Some(device) => escape(&device.address),
        None => NOT_REPORTED.to_string(),
    };
    s.push_str(&row("Устройство", &device));

    s.push_str(&row(
        "Длительность",
        &format_duration(record.session.duration_secs),
    ));
    s.push_str(&row("Средний пульс", &format_bpm(record.stats.avg_bpm)));
    s.push_str(&row(
        "Минимум",
        &format_extreme(record.stats.min_bpm.as_ref()),
    ));
    s.push_str(&row(
        "Максимум",
        &format_extreme(record.stats.max_bpm.as_ref()),
    ));
    s.push_str(&row(
        "Энергия",
        &record.stats.energy.as_ref().map_or_else(
            || NOT_REPORTED.to_string(),
            |energy| format!("{} {}", energy.raw, escape(&energy.unit)),
        ),
    ));
    s.push_str(&row("Батарея", &format_battery(record)));
    s.push_str("</table>\n");
    s
}

fn row(label: &str, value: &str) -> String {
    format!("<tr><th>{label}</th><td class=\"num\">{value}</td></tr>\n")
}

fn format_battery(record: &SessionRecord) -> String {
    match (record.stats.battery_start, record.stats.battery_end) {
        (Some(start), Some(end)) => {
            let delta = i32::from(end) - i32::from(start);
            format!("{start}% → {end}% ({delta:+}%)")
        }
        _ => NOT_REPORTED.to_string(),
    }
}

fn format_extreme(extreme: Option<&super::record::Extreme>) -> String {
    extreme.map_or_else(
        || NOT_REPORTED.to_string(),
        |extreme| format!("{} уд/мин ({})", extreme.value, format_time(&extreme.at)),
    )
}

fn format_bpm(avg: Option<f64>) -> String {
    avg.map_or_else(
        || NOT_REPORTED.to_string(),
        |avg| format!("{:.1} уд/мин", avg.max(0.0)),
    )
}

/// The BPM-over-time chart: zone bands behind the curve, the curve spanning the full
/// session duration so a period without readings reads as a long segment, no error
/// annotations.
fn render_chart(record: &SessionRecord) -> String {
    let mut s = String::new();
    s.push_str("<h2>Пульс по времени</h2>\n");
    let _ = writeln!(
        s,
        "<svg viewBox=\"0 0 {CHART_WIDTH} {CHART_HEIGHT}\" role=\"img\" aria-label=\"Пульс по времени с зональными полосами\">"
    );

    let y_max = chart_y_max(record);
    let started = parse_time(&record.session.started_at);
    let ended = parse_time(&record.session.ended_at);

    // Zone bands: horizontal bands at the configured boundaries, painted behind the curve.
    // Z5 spans the top boundary up to the ceiling; Z1 the floor up to the first boundary.
    let bounds = zone_boundaries(record.settings.max_bpm);
    for (index, band) in ZONE_BANDS.iter().enumerate() {
        let bottom_bpm = if index == 0 { 0.0 } else { bounds[index - 1] };
        let top_bpm = if index == ZONE_BANDS.len() - 1 {
            y_max
        } else {
            bounds[index]
        };
        let y_bottom = y_for(bottom_bpm, y_max);
        let y_top = y_for(top_bpm, y_max);
        let height = y_bottom - y_top;
        if height > 0.0 {
            let _ = writeln!(
                s,
                "<rect x=\"{PLOT_LEFT}\" y=\"{y_top:.1}\" width=\"{width:.1}\" height=\"{height:.1}\" fill=\"{band}\"/>",
                width = PLOT_RIGHT - PLOT_LEFT,
            );
        }
    }

    // Boundary labels at the configured positions.
    for bound in &bounds {
        let y = y_for(*bound, y_max);
        let _ = writeln!(
            s,
            "<text class=\"axis\" x=\"{x:.1}\" y=\"{y:.1}\">{bound:.0}</text>",
            x = PLOT_RIGHT + 4.0,
        );
    }

    // The curve: one point per accepted reading, x proportional to time across the full
    // session, so gaps read as long segments.
    let span = ended.saturating_sub(started);
    let points: Vec<String> = record
        .series
        .iter()
        .map(|reading| {
            let t = parse_time(&reading.t);
            let x = if span <= 0 {
                PLOT_LEFT
            } else {
                // mul_add folds the ratio and the plot width into one fused operation.
                ((t - started) as f64 / span as f64).mul_add(PLOT_RIGHT - PLOT_LEFT, PLOT_LEFT)
            };
            let y = y_for(f64::from(reading.bpm), y_max);
            format!("{x:.1},{y:.1}")
        })
        .collect();
    let _ = writeln!(
        s,
        "<polyline fill=\"none\" stroke=\"{CURVE_COLOR}\" stroke-width=\"2\" points=\"{}\"/>",
        points.join(" ")
    );

    // Time axis labels: the session start and end.
    let _ = writeln!(
        s,
        "<text class=\"axis\" x=\"{PLOT_LEFT}\" y=\"300\">{}</text>",
        escape(&format_time_short(&record.session.started_at))
    );
    let _ = writeln!(
        s,
        "<text class=\"axis\" x=\"{PLOT_RIGHT}\" y=\"300\" text-anchor=\"end\">{}</text>",
        escape(&format_time_short(&record.session.ended_at))
    );
    s.push_str("</svg>\n");
    s
}

fn render_zone_table(record: &SessionRecord) -> String {
    let mut s = String::new();
    s.push_str("<h2>Время в зонах</h2>\n<table>\n");
    let zones = [
        ("Z1", record.stats.zone_secs.z1),
        ("Z2", record.stats.zone_secs.z2),
        ("Z3", record.stats.zone_secs.z3),
        ("Z4", record.stats.zone_secs.z4),
        ("Z5", record.stats.zone_secs.z5),
    ];
    let total: f64 = zones.iter().map(|(_, secs)| secs).sum();
    for (name, secs) in zones {
        let share = if total > 0.0 {
            secs / total * 100.0
        } else {
            0.0
        };
        let _ = writeln!(
            s,
            "<tr class=\"bar-row\"><th>{name}</th><td class=\"num\">{} ({share:.0}%)</td></tr>",
            format_duration(secs)
        );
    }
    s.push_str("</table>\n");
    s
}

fn render_hrv(record: &SessionRecord) -> String {
    let mut s = String::new();
    s.push_str("<h2>Вариабельность пульса</h2>\n<table>\n");
    s.push_str(&row(
        "SDNN",
        &record
            .stats
            .hrv
            .sdnn_ms
            .map_or_else(|| NOT_REPORTED.to_string(), |sdnn| format!("{sdnn:.1} мс")),
    ));
    s.push_str(&row(
        "RMSSD",
        &record.stats.hrv.rmssd_ms.map_or_else(
            || NOT_REPORTED.to_string(),
            |rmssd| format!("{rmssd:.1} мс"),
        ),
    ));
    s.push_str("</table>\n");
    s
}

/// The zone boundaries at 60, 70, 80, and 90 percent of the configured maximum, the same
/// rule the dashboard uses.
fn zone_boundaries(max_bpm: u16) -> [f64; 4] {
    let max = f64::from(max_bpm);
    [
        max * 60.0 / 100.0,
        max * 70.0 / 100.0,
        max * 80.0 / 100.0,
        max * 90.0 / 100.0,
    ]
}

/// The chart's BPM ceiling: the highest reading and the configured maximum, so the whole
/// curve and every band fit.
fn chart_y_max(record: &SessionRecord) -> f64 {
    let highest_reading = record
        .series
        .iter()
        .map(|reading| f64::from(reading.bpm))
        .fold(0.0f64, f64::max);
    highest_reading
        .max(f64::from(record.settings.max_bpm))
        .max(1.0)
}

/// The y coordinate of a BPM value: the plot bottom is 0, the top is `y_max`.
fn y_for(bpm: f64, y_max: f64) -> f64 {
    // mul_add folds the scale and the offset into one fused operation.
    (bpm / y_max).mul_add(-(PLOT_BOTTOM - PLOT_TOP), PLOT_BOTTOM)
}

fn parse_time(value: &str) -> i64 {
    DateTime::parse_from_rfc3339(value)
        .map(|time| time.timestamp())
        .unwrap_or_default()
}

fn format_time(value: &str) -> String {
    DateTime::parse_from_rfc3339(value).map_or_else(
        |_| escape(value),
        |time| {
            time.with_timezone(&Local)
                .format("%d.%m.%Y %H:%M")
                .to_string()
        },
    )
}

fn format_time_short(value: &str) -> String {
    DateTime::parse_from_rfc3339(value).map_or_else(
        |_| escape(value),
        |time| time.with_timezone(&Local).format("%d.%m %H:%M").to_string(),
    )
}

/// A duration as `Ч:ММ:СС` over an hour and `ММ:СС` below it.
fn format_duration(secs: f64) -> String {
    let total = secs.max(0.0) as i64;
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let seconds = total % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

/// Escapes the few characters that would break the markup: device names are user data.
fn escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::record::ZoneSecs;
    use crate::session::record::{DeviceRecord, EnergyRecord, SeriesReading, SessionMeta};
    use crate::session::record::{Extreme, HrvRecord, SessionStats, SettingsSnapshot};

    fn record() -> SessionRecord {
        SessionRecord {
            session: SessionMeta {
                started_at: "2026-12-07T13:00:00+03:00".to_string(),
                ended_at: "2026-12-07T14:02:00+03:00".to_string(),
                duration_secs: 3720.0,
            },
            device: Some(DeviceRecord {
                name: "Polar H10".to_string(),
                address: "AA:BB:CC:DD:EE:FF".to_string(),
            }),
            settings: SettingsSnapshot { max_bpm: 180 },
            stats: SessionStats {
                readings_count: 2,
                avg_bpm: Some(144.0),
                min_bpm: Some(Extreme {
                    value: 120,
                    at: "2026-12-07T13:00:00+03:00".to_string(),
                }),
                max_bpm: Some(Extreme {
                    value: 168,
                    at: "2026-12-07T14:02:00+03:00".to_string(),
                }),
                battery_start: Some(80),
                battery_end: Some(78),
                energy: Some(EnergyRecord {
                    raw: 5230,
                    unit: "kJ".to_string(),
                }),
                contact_off_secs: Some(42.0),
                disconnect_count: 1,
                zone_secs: ZoneSecs {
                    z1: 100.0,
                    z2: 400.0,
                    z3: 1200.0,
                    z4: 900.0,
                    z5: 300.0,
                },
                hrv: HrvRecord {
                    sdnn_ms: Some(45.2),
                    rmssd_ms: Some(38.7),
                },
            },
            series: vec![
                SeriesReading {
                    t: "2026-12-07T13:00:00+03:00".to_string(),
                    bpm: 120,
                    zone: 2,
                },
                SeriesReading {
                    t: "2026-12-07T14:02:00+03:00".to_string(),
                    bpm: 168,
                    zone: 5,
                },
            ],
        }
    }

    #[test]
    fn the_report_is_self_contained_svg_without_scripts() {
        let html = render_session_html(&record());
        assert!(html.contains("<svg"), "the chart is inline SVG");
        assert!(html.contains("<polyline"), "the curve is a polyline");
        assert!(!html.contains("<script"), "no JavaScript");
        assert!(!html.contains("src="), "no external references");
        assert!(!html.contains("href="), "no external references");
        assert!(html.contains("<meta charset=\"utf-8\">"));
        // Exactly one style block.
        assert_eq!(html.matches("<style>").count(), 1);
    }

    #[test]
    fn the_report_shows_results_only() {
        let html = render_session_html(&record());
        // Training results are present.
        assert!(html.contains("Polar H10"));
        assert!(html.contains("144.0"));
        assert!(html.contains("5230 kJ"));
        assert!(html.contains("80% → 78%"));
        // Service events are absent: no disconnect count, no contact-off time, no reading
        // count — under any of their names.
        for forbidden in [
            "разрыв",
            "Разрыв",
            "контакт",
            "Контакт",
            "показан",
            "Показан",
            "disconnect",
            "contact",
        ] {
            assert!(
                !html.contains(forbidden),
                "the report must not show service events ({forbidden})"
            );
        }
    }

    #[test]
    fn zone_bands_sit_at_the_configured_boundaries() {
        let html = render_session_html(&record());
        // max 180: boundaries 108/126/144/162; the y mapping is the chart's own.
        let y_max = chart_y_max(&record());
        assert_eq!(y_max, 180.0);
        for boundary in [108.0, 126.0, 144.0, 162.0] {
            let y = y_for(boundary, y_max);
            assert!(
                html.contains(&format!("y=\"{y:.1}\"")),
                "the band boundary {boundary} must sit at y={y}"
            );
        }
    }

    #[test]
    fn the_curve_spans_the_full_session() {
        let html = render_session_html(&record());
        // First reading at the plot's left edge, last at the right: the x-axis spans the
        // whole session, so a gap would read as a long segment. y_for(120, 180) = 100,
        // y_for(168, 180) = 28.
        assert!(html.contains("points=\"10.0,100.0 780.0,28.0\""));
    }

    #[test]
    fn numbers_format_predictably() {
        assert_eq!(format_duration(62.0), "01:02");
        assert_eq!(format_duration(3720.0), "1:02:00");
        assert_eq!(format_duration(0.0), "00:00");
        assert_eq!(format_bpm(Some(144.0)), "144.0 уд/мин");
        assert_eq!(format_bpm(None), "<span class=\"null\">не заявлено</span>");
    }

    #[test]
    fn device_names_are_escaped() {
        let mut rec = record();
        rec.device = Some(DeviceRecord {
            name: "Evil<script>alert(1)</script>".to_string(),
            address: "AA:BB".to_string(),
        });
        let html = render_session_html(&rec);
        assert!(
            !html.contains("<script>"),
            "a device name cannot inject a script"
        );
        assert!(html.contains("&lt;script&gt;"));
    }

    // ---- Task 4.2: degenerate inputs ----

    /// A session of a single reading: the chart still renders (one point, no span), the
    /// header states the one value, nothing divides by zero.
    #[test]
    fn a_single_reading_renders() {
        let mut rec = record();
        rec.session.ended_at = rec.session.started_at.clone();
        rec.session.duration_secs = 0.0;
        rec.series.truncate(1);
        rec.stats.avg_bpm = Some(120.0);
        rec.stats.max_bpm = rec.stats.min_bpm.clone();
        let html = render_session_html(&rec);
        assert!(html.contains("<svg"));
        assert!(
            html.contains("points=\"10.0,"),
            "the single point sits at the plot edge"
        );
        assert!(html.contains("120.0"));
    }

    /// No RR intervals: the HRV section says "не заявлено", never zero.
    #[test]
    fn missing_hrv_is_not_reported() {
        let mut rec = record();
        rec.stats.hrv = HrvRecord {
            sdnn_ms: None,
            rmssd_ms: None,
        };
        let html = render_session_html(&rec);
        assert!(html.contains("SDNN"));
        assert!(html.contains("RMSSD"));
        let hrv_section = html.split("Вариабельность пульса").nth(1).unwrap();
        assert_eq!(
            hrv_section.matches("не заявлено").count(),
            2,
            "both HRV statistics state they are not reported"
        );
    }

    /// No energy and no battery: both header entries say "не заявлено".
    #[test]
    fn missing_energy_and_battery_are_not_reported() {
        let mut rec = record();
        rec.stats.energy = None;
        rec.stats.battery_start = None;
        rec.stats.battery_end = None;
        let html = render_session_html(&rec);
        assert!(html.contains("Энергия"));
        assert!(html.contains("Батарея"));
        let header = html.split("<h2>").next().unwrap();
        assert_eq!(
            header.matches("не заявлено").count(),
            2,
            "energy and battery state they are not reported"
        );
    }
}
