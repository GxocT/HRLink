//! The HTML report renderer: a pure function of the session record, and the presentation
//! side of the shared entity — the JSON writer is the other, independent consumer. One
//! self-contained file: inline SVG only, no JavaScript, no external references, one
//! `<style>` block. The report shows training results only — service events (disconnects,
//! contact-off time, reading count) stay in the JSON record. The report is English-only;
//! the zone palette arrives as hex strings because the record carries no theme.

use std::fmt::Write as _;

use chrono::{DateTime, Local};

use crate::zones::Boundaries;

use super::record::SessionRecord;

/// The curve color on the dark page: a soft off-white.
const CURVE_COLOR: &str = "#e8e8e8";

/// The thin separator line at every zone boundary: a whisper of white over the bands.
const BOUNDARY_LINE: &str = "rgba(255,255,255,0.08)";

/// The zone bands sit under the curve at partial opacity, so the curve stays the loudest
/// thing on the plot.
const BAND_OPACITY: &str = "0.6";

/// The plot's rounded corners: the band stack is clipped to this radius.
const PLOT_CORNER_RADIUS: f64 = 8.0;

/// The y-axis floor keeps this much breathing room below the session's minimum reading.
const Y_FLOOR_MARGIN: f64 = 10.0;

/// What a result the record does not carry says in place of a value: the report never
/// shows a zero that was not measured.
const NOT_REPORTED: &str = "<span class=\"null\">not reported</span>";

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
///
/// `palette` is the configured zone theme's five hex colors, easiest zone first — the
/// report paints its bands and bars from it and never from a list of its own.
#[must_use]
pub fn render_session_html(record: &SessionRecord, palette: [&str; 5]) -> String {
    let mut html = String::with_capacity(16 * 1024);
    html.push_str("<!DOCTYPE html>\n");
    html.push_str("<html lang=\"en\">\n<head>\n");
    html.push_str("<meta charset=\"utf-8\">\n");
    html.push_str("<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n");
    let _ = writeln!(
        html,
        "<title>HRLink — session {}</title>",
        escape(&record.session.started_at)
    );
    html.push_str("<style>\n");
    html.push_str(STYLE);
    html.push_str("</style>\n</head>\n<body>\n");
    html.push_str("<main>\n");
    html.push_str(&render_header(record));
    html.push_str(&render_chart(record, palette));
    html.push_str(&render_zone_table(record, palette));
    html.push_str(&render_hrv(record));
    html.push_str("</main>\n</body>\n</html>\n");
    html
}

const STYLE: &str = "\
:root { color-scheme: dark; }
body { background: #0e0e11; color: #e8e8e8; font-family: system-ui, sans-serif; margin: 0; padding: 24px; }
main { max-width: 860px; margin: 0 auto; }
h1 { font-size: 1.4em; margin: 0 0 4px; }
h2 { font-size: 1.1em; margin: 28px 0 8px; color: #b8b8c0; }
table { border-collapse: collapse; width: 100%; }
th, td { text-align: left; padding: 6px 10px; border-bottom: 1px solid #2a2a30; }
th { color: #8a8a92; font-weight: normal; width: 45%; }
td.num { font-variant-numeric: tabular-nums; }
svg { width: 100%; height: auto; }
.axis { fill: #8a8a92; font-size: 11px; }
.bar-row td { padding: 4px 10px; }
.bar { display: inline-block; height: 10px; border-radius: 5px; }
.null { color: #6a6a72; font-style: italic; }
";

fn render_header(record: &SessionRecord) -> String {
    let mut s = String::new();
    s.push_str("<h1>Training session</h1>\n");
    s.push_str("<table>\n");

    s.push_str(&row(
        "Session time",
        &format!(
            "{} — {}",
            format_time(&record.session.started_at),
            format_time(&record.session.ended_at)
        ),
    ));

    let device = match &record.device {
        Some(device) if !device.name.is_empty() => {
            format!("{} ({})", escape(&device.name), escape(&device.address))
        }
        Some(device) => escape(&device.address),
        None => NOT_REPORTED.to_string(),
    };
    s.push_str(&row("Device", &device));

    s.push_str(&row(
        "Duration",
        &format_duration(record.session.duration_secs),
    ));
    s.push_str(&row(
        "Average heart rate",
        &format_bpm(record.stats.avg_bpm),
    ));
    s.push_str(&row(
        "Minimum",
        &format_extreme(record.stats.min_bpm.as_ref()),
    ));
    s.push_str(&row(
        "Maximum",
        &format_extreme(record.stats.max_bpm.as_ref()),
    ));
    s.push_str(&row(
        "Energy",
        &record.stats.energy.as_ref().map_or_else(
            || NOT_REPORTED.to_string(),
            |energy| format!("{} {}", energy.raw, escape(&energy.unit)),
        ),
    ));
    s.push_str(&row("Battery", &format_battery(record)));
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
        |extreme| format!("{} bpm ({})", extreme.value, format_time(&extreme.at)),
    )
}

fn format_bpm(avg: Option<f64>) -> String {
    avg.map_or_else(
        || NOT_REPORTED.to_string(),
        |avg| format!("{:.1} bpm", avg.max(0.0)),
    )
}

/// The BPM-over-time chart: zone bands behind the curve, the curve spanning the full
/// session duration so a period without readings reads as a long segment, no error
/// annotations. The y axis starts at the session's minimum minus a margin, so the curve
/// uses the plot instead of floating above an empty floor.
fn render_chart(record: &SessionRecord, palette: [&str; 5]) -> String {
    let mut s = String::new();
    s.push_str("<h2>Heart rate over time</h2>\n");
    let _ = writeln!(
        s,
        "<svg viewBox=\"0 0 {CHART_WIDTH} {CHART_HEIGHT}\" role=\"img\" aria-label=\"Heart rate over time with zone bands\">"
    );
    let _ = writeln!(
        s,
        "<defs><clipPath id=\"plot-round\"><rect x=\"{x}\" y=\"{y}\" width=\"{width}\" height=\"{height}\" rx=\"{r}\"/></clipPath></defs>",
        x = PLOT_LEFT,
        y = PLOT_TOP,
        width = PLOT_RIGHT - PLOT_LEFT,
        height = PLOT_BOTTOM - PLOT_TOP,
        r = PLOT_CORNER_RADIUS,
    );

    let y_min = chart_y_min(record);
    let y_max = chart_y_max(record);
    let started = parse_time(&record.session.started_at);
    let ended = parse_time(&record.session.ended_at);

    // Zone bands: horizontal bands at the configured boundaries, painted behind the
    // curve in the configured theme's colors, clipped to the rounded plot. Z5 spans the
    // top boundary up to the ceiling; Z1 the floor up to the first boundary.
    let boundaries = Boundaries::from_max_bpm(record.settings.max_bpm);
    let bounds = boundaries.lower_bounds();
    s.push_str("<g clip-path=\"url(#plot-round)\">\n");
    for (index, band) in palette.iter().enumerate() {
        let bottom_bpm = if index == 0 { y_min } else { bounds[index - 1] };
        let top_bpm = if index == palette.len() - 1 {
            y_max
        } else {
            bounds[index]
        };
        let y_bottom = y_for(bottom_bpm, y_min, y_max);
        let y_top = y_for(top_bpm, y_min, y_max);
        let height = y_bottom - y_top;
        if height > 0.0 {
            let _ = writeln!(
                s,
                "<rect x=\"{PLOT_LEFT}\" y=\"{y_top:.1}\" width=\"{width:.1}\" height=\"{height:.1}\" fill=\"{band}\" fill-opacity=\"{BAND_OPACITY}\"/>",
                width = PLOT_RIGHT - PLOT_LEFT,
            );
        }
    }
    s.push_str("</g>\n");

    // Boundary separators and labels at the configured positions, above the bands and
    // below the curve. A boundary under the y floor is off the plot and stays unsaid.
    for bound in bounds {
        if *bound < y_min || *bound > y_max {
            continue;
        }
        let y = y_for(*bound, y_min, y_max);
        let _ = writeln!(
            s,
            "<line x1=\"{PLOT_LEFT}\" y1=\"{y:.1}\" x2=\"{PLOT_RIGHT}\" y2=\"{y:.1}\" stroke=\"{BOUNDARY_LINE}\" stroke-width=\"1\"/>"
        );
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
            let y = y_for(f64::from(reading.bpm), y_min, y_max);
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
        format_time(&record.session.started_at)
    );
    let _ = writeln!(
        s,
        "<text class=\"axis\" x=\"{PLOT_RIGHT}\" y=\"300\" text-anchor=\"end\">{}</text>",
        format_time(&record.session.ended_at)
    );
    s.push_str("</svg>\n");
    s
}

fn render_zone_table(record: &SessionRecord, palette: [&str; 5]) -> String {
    let mut s = String::new();
    s.push_str("<h2>Time in zones</h2>\n<table>\n");

    // The derivation maximum leads the section, without a bar.
    let _ = writeln!(
        s,
        "<tr class=\"bar-row\"><th>HR Max</th><td class=\"num\">{} bpm</td><td></td></tr>",
        record.settings.max_bpm
    );

    let zones = [
        ("Z1", record.stats.zone_secs.z1),
        ("Z2", record.stats.zone_secs.z2),
        ("Z3", record.stats.zone_secs.z3),
        ("Z4", record.stats.zone_secs.z4),
        ("Z5", record.stats.zone_secs.z5),
    ];
    let total: f64 = zones.iter().map(|(_, secs)| secs).sum();
    let shares: Vec<f64> = zones
        .iter()
        .map(|(_, secs)| {
            if total > 0.0 {
                secs / total * 100.0
            } else {
                0.0
            }
        })
        .collect();
    let largest = shares.iter().copied().fold(0.0f64, f64::max);
    let labels = zone_range_labels(record.settings.max_bpm);
    for (((index, (_, secs)), share), label) in zones.iter().enumerate().zip(shares).zip(labels) {
        // The bar scales to the largest zone's share: the leader fills the column.
        let bar_pct = if largest > 0.0 {
            share / largest * 100.0
        } else {
            0.0
        };
        let _ = writeln!(
            s,
            "<tr class=\"bar-row\"><th>{label}</th><td class=\"num\" style=\"width:1%;white-space:nowrap\">{dur} ({share:.0}%)</td><td style=\"width:35%;padding-left:0\"><span class=\"bar\" style=\"width:{bar_pct:.0}%;background:{color}\"></span></td></tr>",
            dur = format_duration(*secs),
            color = palette[index],
        );
    }
    s.push_str("</table>\n");
    s
}

fn render_hrv(record: &SessionRecord) -> String {
    let mut s = String::new();
    s.push_str("<h2>Heart rate variability</h2>\n<table>\n");
    s.push_str(&row(
        "SDNN",
        &record
            .stats
            .hrv
            .sdnn_ms
            .map_or_else(|| NOT_REPORTED.to_string(), |sdnn| format!("{sdnn:.1} ms")),
    ));
    s.push_str(&row(
        "RMSSD",
        &record.stats.hrv.rmssd_ms.map_or_else(
            || NOT_REPORTED.to_string(),
            |rmssd| format!("{rmssd:.1} ms"),
        ),
    ));
    s.push_str("</table>\n");
    s
}

/// The zone row labels: the zone name plus the integer BPM range the zone covers, from
/// the same boundaries the chart bands use. Readings are whole BPM and a zone starts at
/// its lower bound inclusive, so `ceil(bound)` is the first whole reading inside the
/// zone; the top zone is open-ended.
fn zone_range_labels(max_bpm: u16) -> [String; 5] {
    let boundaries = Boundaries::from_max_bpm(max_bpm);
    let bounds = boundaries.lower_bounds();
    [
        format!("Z1 [0–{}]", (bounds[0].ceil() - 1.0) as i64),
        format!(
            "Z2 [{}–{}]",
            bounds[0].ceil() as i64,
            (bounds[1].ceil() - 1.0) as i64
        ),
        format!(
            "Z3 [{}–{}]",
            bounds[1].ceil() as i64,
            (bounds[2].ceil() - 1.0) as i64
        ),
        format!(
            "Z4 [{}–{}]",
            bounds[2].ceil() as i64,
            (bounds[3].ceil() - 1.0) as i64
        ),
        format!("Z5 [{}+]", bounds[3].ceil() as i64),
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

/// The chart's BPM floor: the lowest accepted reading minus the margin, clamped at zero
/// so a low-intensity session keeps a sane scale. The configured maximum always lifts
/// the ceiling above it, so even a single reading never collapses the axis.
fn chart_y_min(record: &SessionRecord) -> f64 {
    let lowest = record
        .series
        .iter()
        .map(|reading| f64::from(reading.bpm))
        .fold(f64::INFINITY, f64::min);
    if lowest.is_infinite() {
        // No readings: a report is never written for one, but the renderer stays sane.
        0.0
    } else {
        (lowest - Y_FLOOR_MARGIN).max(0.0)
    }
}

/// The y coordinate of a BPM value: the plot bottom is `y_min`, the top is `y_max`.
fn y_for(bpm: f64, y_min: f64, y_max: f64) -> f64 {
    // mul_add folds the scale and the offset into one fused operation.
    ((bpm - y_min) / (y_max - y_min)).mul_add(-(PLOT_BOTTOM - PLOT_TOP), PLOT_BOTTOM)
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
                .format("%Y-%m-%d %H:%M")
                .to_string()
        },
    )
}

/// A duration as `H:MM:SS` over an hour and `MM:SS` below it.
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
    use crate::zones::hex_palette;

    /// The approved ghost palette: the report's default paint for bands and bars.
    fn ghost() -> [&'static str; 5] {
        hex_palette(0)
    }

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
                    value: 98,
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
                    bpm: 98,
                    zone: 1,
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
        let html = render_session_html(&record(), ghost());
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
        let html = render_session_html(&record(), ghost());
        // Training results are present.
        assert!(html.contains("Polar H10"));
        assert!(html.contains("144.0"));
        assert!(html.contains("5230 kJ"));
        assert!(html.contains("80% → 78%"));
        // Service events are absent: no disconnect count, no contact-off time, no reading
        // count — under any of their names.
        for forbidden in ["disconnect", "contact"] {
            assert!(
                !html.contains(forbidden),
                "the report must not show service events ({forbidden})"
            );
        }
    }

    /// The report is English-only: no Cyrillic character anywhere in the output.
    #[test]
    fn the_report_is_english() {
        let html = render_session_html(&record(), ghost());
        assert!(html.contains("<html lang=\"en\">"));
        assert!(
            !html.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c)),
            "no Cyrillic text may remain in the report"
        );
        for expected in [
            "Training session",
            "Session time",
            "Heart rate over time",
            "Time in zones",
            "Heart rate variability",
        ] {
            assert!(html.contains(expected), "the report shows {expected:?}");
        }
    }

    /// The session times lead the header table and the subtitle is gone.
    #[test]
    fn the_session_time_leads_the_header_table() {
        let html = render_session_html(&record(), ghost());
        let start = html.find("<tr").expect("the header table leads the body");
        let end = html.find("</tr>").expect("the first row closes") + "</tr>".len();
        let first_row = &html[start..end];
        assert!(
            first_row.contains("Session time"),
            "the first row is the session time: {first_row}"
        );
        assert!(
            !html.contains("class=\"sub\""),
            "the subtitle markup is gone"
        );
    }

    #[test]
    fn zone_bands_sit_at_the_configured_boundaries() {
        let html = render_session_html(&record(), ghost());
        // max 180: boundaries 108/126/144/162; the y mapping is the chart's own.
        let y_min = chart_y_min(&record());
        let y_max = chart_y_max(&record());
        assert_eq!(y_min, 88.0, "the floor is the minimum reading minus 10");
        assert_eq!(y_max, 180.0);
        for boundary in [108.0, 126.0, 144.0, 162.0] {
            let y = y_for(boundary, y_min, y_max);
            assert!(
                html.contains(&format!("y=\"{y:.1}\"")),
                "the band boundary {boundary} must sit at y={y}"
            );
        }
    }

    /// Five band rects at 0.6 opacity and a 1-pixel separator at every boundary, from
    /// the same Boundaries instance the bands use.
    #[test]
    fn the_bands_carry_the_opacity_and_the_boundaries_get_separators() {
        let html = render_session_html(&record(), ghost());
        assert_eq!(
            html.matches(&format!("fill-opacity=\"{BAND_OPACITY}\""))
                .count(),
            5,
            "every band rect carries the opacity"
        );
        let y_min = chart_y_min(&record());
        let y_max = chart_y_max(&record());
        for boundary in Boundaries::from_max_bpm(180).lower_bounds() {
            let y = y_for(*boundary, y_min, y_max);
            assert!(
                html.contains(&format!(
                    "<line x1=\"10\" y1=\"{y:.1}\" x2=\"780\" y2=\"{y:.1}\" stroke=\"{BOUNDARY_LINE}\" stroke-width=\"1\"/>"
                )),
                "a separator sits at the boundary {boundary}"
            );
        }
    }

    /// A configured maximum other than 180 moves the separators with its boundaries.
    #[test]
    fn the_separators_follow_a_different_maximum() {
        let mut rec = record();
        rec.settings.max_bpm = 200;
        let html = render_session_html(&rec, ghost());
        let y_min = chart_y_min(&rec);
        let y_max = chart_y_max(&rec);
        assert_eq!(y_max, 200.0);
        for boundary in [120.0, 140.0, 160.0, 180.0] {
            let y = y_for(boundary, y_min, y_max);
            assert!(
                html.contains(&format!("y1=\"{y:.1}\"")),
                "a separator sits at the boundary {boundary} of a 200 bpm maximum"
            );
        }
    }

    /// The y floor clamps at zero: a session below the margin still renders a sane axis.
    #[test]
    fn the_y_floor_clamps_at_zero() {
        let mut rec = record();
        rec.series[0].bpm = 5;
        assert_eq!(chart_y_min(&rec), 0.0, "a 5 bpm minimum floors at 0");
        let html = render_session_html(&rec, ghost());
        assert!(html.contains("<svg"), "the clamped chart still renders");
    }

    #[test]
    fn the_curve_spans_the_full_session() {
        let html = render_session_html(&record(), ghost());
        // First reading at the plot's left edge, last at the right: the x-axis spans the
        // whole session, so a gap would read as a long segment. With the floor at 88 and
        // the ceiling at 180: y_for(98) = 250.7, y_for(168) = 45.2.
        assert!(html.contains("points=\"10.0,250.7 780.0,45.2\""));
    }

    /// The band stack is clipped to the rounded plot; the curve and the axis labels are
    /// outside the clip, so no data is cut at the corners.
    #[test]
    fn the_plot_is_rounded_and_container_less() {
        let html = render_session_html(&record(), ghost());
        assert!(html.contains("<clipPath id=\"plot-round\">"));
        assert!(html.contains(&format!("rx=\"{PLOT_CORNER_RADIUS}\"")));
        assert!(html.contains("<g clip-path=\"url(#plot-round)\">"));
        let curve_pos = html
            .find("<polyline")
            .expect("the curve renders after the clipped bands");
        let clip_end = html
            .find("</g>")
            .expect("the clip group closes before the curve");
        assert!(clip_end < curve_pos, "the curve is not clipped");
        assert!(
            !html.contains("#1b1b20"),
            "the svg carries no container background"
        );
        assert!(
            html.contains("body { background: #0e0e11"),
            "the page is dark"
        );
    }

    /// The zone table: HR Max leads, range-labelled rows, and bars scaled to the largest
    /// zone's share.
    #[test]
    fn the_zone_table_has_range_labels_and_scaled_bars() {
        let mut rec = record();
        // Shares display as 5/31/34/26/5 %; bars scale to the 34 % leader.
        rec.stats.zone_secs = ZoneSecs {
            z1: 5.0,
            z2: 31.0,
            z3: 34.0,
            z4: 26.0,
            z5: 5.0,
        };
        let html = render_session_html(&rec, ghost());
        let zone_section = html.split("Time in zones").nth(1).unwrap();
        let rows: Vec<&str> = zone_section
            .split("<tr class=\"bar-row\">")
            .skip(1)
            .collect();
        assert_eq!(rows.len(), 6, "HR Max plus the five zones");
        assert!(rows[0].starts_with("<th>HR Max</th>"));
        assert!(rows[0].contains("180 bpm"));
        for (row, label) in rows[1..].iter().zip([
            "Z1 [0–107]",
            "Z2 [108–125]",
            "Z3 [126–143]",
            "Z4 [144–161]",
            "Z5 [162+]",
        ]) {
            assert!(row.starts_with(&format!("<th>{label}</th>")), "row {label}");
        }
        for (row, width) in rows[1..].iter().zip(["15%", "91%", "100%", "76%", "15%"]) {
            assert!(
                row.contains(&format!("width:{width};background:")),
                "the bar of the row carries width {width}: {row}"
            );
        }
    }

    /// Fractional boundaries still label whole-number ranges, matching `zone_of`.
    #[test]
    fn fractional_boundaries_stay_whole_number_ranges() {
        let labels = zone_range_labels(185);
        assert_eq!(labels[0], "Z1 [0–110]");
        assert_eq!(labels[1], "Z2 [111–129]");
        assert_eq!(labels[2], "Z3 [130–147]");
        assert_eq!(labels[3], "Z4 [148–166]");
        assert_eq!(labels[4], "Z5 [167+]");
    }

    /// The report paints the configured theme, not a fixed list.
    #[test]
    fn the_bands_and_bars_follow_the_configured_theme() {
        let html = render_session_html(&record(), hex_palette(3));
        assert!(
            html.contains("fill=\"#4a4a4a\""),
            "the brightest theme's Z1 color paints the bands"
        );
        assert!(
            html.contains("background:#6a5a3a"),
            "the brightest theme's Z4 color paints the bars"
        );
        assert!(
            !html.contains("#222222"),
            "the ghost palette does not leak into a dim report"
        );
    }

    #[test]
    fn numbers_format_predictably() {
        assert_eq!(format_duration(62.0), "01:02");
        assert_eq!(format_duration(3720.0), "1:02:00");
        assert_eq!(format_duration(0.0), "00:00");
        assert_eq!(format_bpm(Some(144.0)), "144.0 bpm");
        assert_eq!(format_bpm(None), "<span class=\"null\">not reported</span>");
    }

    #[test]
    fn device_names_are_escaped() {
        let mut rec = record();
        rec.device = Some(DeviceRecord {
            name: "Evil<script>alert(1)</script>".to_string(),
            address: "AA:BB".to_string(),
        });
        let html = render_session_html(&rec, ghost());
        assert!(
            !html.contains("<script>"),
            "a device name cannot inject a script"
        );
        assert!(html.contains("&lt;script&gt;"));
    }

    // ---- Degenerate inputs ----

    /// A session of a single reading: the chart still renders (one point, no span, no
    /// collapsed scale), the header states the one value, nothing divides by zero.
    #[test]
    fn a_single_reading_renders() {
        let mut rec = record();
        rec.session.ended_at = rec.session.started_at.clone();
        rec.session.duration_secs = 0.0;
        rec.series.truncate(1);
        rec.stats.avg_bpm = Some(98.0);
        rec.stats.max_bpm = rec.stats.min_bpm.clone();
        let html = render_session_html(&rec, ghost());
        assert!(html.contains("<svg"));
        assert!(
            html.contains("points=\"10.0,"),
            "the single point sits at the plot edge"
        );
        assert!(html.contains("98 bpm"), "the one value states itself");
        assert!(
            html.contains("<rect"),
            "the configured maximum still lifts the ceiling, so the bands render"
        );
    }

    /// No RR intervals: the HRV section says "not reported", never zero.
    #[test]
    fn missing_hrv_is_not_reported() {
        let mut rec = record();
        rec.stats.hrv = HrvRecord {
            sdnn_ms: None,
            rmssd_ms: None,
        };
        let html = render_session_html(&rec, ghost());
        assert!(html.contains("SDNN"));
        assert!(html.contains("RMSSD"));
        let hrv_section = html.split("Heart rate variability").nth(1).unwrap();
        assert_eq!(
            hrv_section.matches("not reported").count(),
            2,
            "both HRV statistics state they are not reported"
        );
    }

    /// No energy and no battery: both header entries say "not reported".
    #[test]
    fn missing_energy_and_battery_are_not_reported() {
        let mut rec = record();
        rec.stats.energy = None;
        rec.stats.battery_start = None;
        rec.stats.battery_end = None;
        let html = render_session_html(&rec, ghost());
        assert!(html.contains("Energy"));
        assert!(html.contains("Battery"));
        let header = html.split("<h2>").next().unwrap();
        assert_eq!(
            header.matches("not reported").count(),
            2,
            "energy and battery state they are not reported"
        );
    }
}
