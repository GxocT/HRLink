//! The zone view's BPM chart: the same rolling window, the same axes and the same dot
//! markers as the dashboard chart, but every painted stretch carries the color of its
//! heart-rate zone. Ratatui's `Chart` styles a whole dataset at once, so the window is
//! split into maximal same-zone runs drawn in order - one dataset per run. A run keeps
//! its last sample and the next run opens with that same sample, so the segment drawn
//! later owns the shared cell, which is the rule the dashboard chart follows too. A window
//! of one sample is a one-point run: `Chart` paints the points of every dataset, so the
//! first accepted reading is visible before there is a second one to connect it to.

use ratatui::{
    Frame,
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style, Stylize},
    symbols,
    text::{Line, Span},
    widgets::{
        Axis, Block, Borders, Chart, Clear, Dataset, GraphType, Padding, Paragraph, Widget, Wrap,
    },
};
use ratatui_macros::span;

use crate::app::App;
use crate::widgets::heart_rate_display::CHART_BPM_MAX_ELEMENTS;
use crate::widgets::theme;
use crate::zones::{Boundaries, Zone, dim_palette};

/// The maximal stretches of adjacent samples whose segments all paint the same zone, in
/// draw order, each with the zone it paints. Consecutive runs share their boundary
/// sample: the earlier run ends on it and the later one starts from it, so painting the
/// runs in order leaves the later zone's color on the shared cell.
fn zone_runs(dataset: &[(f64, f64)], boundaries: Boundaries) -> Vec<(Zone, Vec<(f64, f64)>)> {
    // A lone sample has no pair to connect, but `Chart` paints the points of every dataset
    // before it walks the segments, so the first accepted reading already shows - in the
    // reading's own zone, there being no second endpoint to lift the color.
    if let [only] = dataset {
        return vec![(boundaries.zone_of(only.1), vec![*only])];
    }
    let mut runs: Vec<(Zone, Vec<(f64, f64)>)> = Vec::new();
    for pair in dataset.windows(2) {
        let zone = boundaries.segment_zone(pair[0].1, pair[1].1);
        match runs.last_mut() {
            Some((last_zone, points)) if *last_zone == zone => points.push(pair[1]),
            _ => runs.push((zone, vec![pair[0], pair[1]])),
        }
    }
    runs
}

/// The first integer BPM a boundary puts into the harder zone: a boundary is inclusive
/// for the zone above it and readings are whole numbers, so a 129.5 boundary starts that
/// zone at 130.
#[allow(clippy::cast_sign_loss)] // boundaries are percentages of a positive maximum
const fn boundary_start(boundary: f64) -> u16 {
    boundary.ceil() as u16
}

/// The whole-BPM range each zone covers, in Z1..Z5 order: every zone starts at its own
/// boundary and ends one BPM before the next zone starts, Z1 starts at 0 and Z5 ends at
/// the configured maximum.
pub const fn zone_ranges(boundaries: Boundaries, max_bpm: u16) -> [(u16, u16); 5] {
    let bounds = boundaries.lower_bounds();
    let starts = [
        0,
        boundary_start(bounds[0]),
        boundary_start(bounds[1]),
        boundary_start(bounds[2]),
        boundary_start(bounds[3]),
    ];
    [
        (starts[0], starts[1] - 1),
        (starts[1], starts[2] - 1),
        (starts[2], starts[3] - 1),
        (starts[3], starts[4] - 1),
        (starts[4], max_bpm),
    ]
}

/// The rolling BPM chart painted stretch by stretch in zone colors, with BPM-only tick
/// labels that each carry the color of the zone they name: the zone screen shows no RR,
/// so its y-axis names BPM alone.
#[derive(Debug)]
pub struct ZoneChart<'a> {
    dataset: &'a [(f64, f64)],
    y_low: f64,
    y_mid: f64,
    y_high: f64,
    boundaries: Boundaries,
}

impl<'a> ZoneChart<'a> {
    /// `y_ticks` is the rolling `(low, mid, high)` BPM bounds the chart scales against,
    /// the same values the dashboard chart feeds its axis.
    pub const fn new(
        dataset: &'a [(f64, f64)],
        y_ticks: (f64, f64, f64),
        boundaries: Boundaries,
    ) -> Self {
        Self {
            dataset,
            y_low: y_ticks.0,
            y_mid: y_ticks.1,
            y_high: y_ticks.2,
            boundaries,
        }
    }
}

impl Widget for ZoneChart<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let palette = dim_palette();
        let runs = zone_runs(self.dataset, self.boundaries);
        let datasets: Vec<Dataset> = runs
            .iter()
            .map(|(zone, points)| {
                Dataset::default()
                    .graph_type(GraphType::Line)
                    .marker(symbols::Marker::Dot)
                    .style(Style::default().fg(palette[zone.index()]))
                    .data(points.as_slice())
            })
            .collect();

        // The tick labels reuse the dashboard BPM tick shape: one blank off the border,
        // the number padded to three columns, one blank before the axis column. Each
        // number is painted in the dim (brightest) palette's zone color for readability.
        let dim_pal = dim_palette();
        let labels: Vec<Line> = [self.y_low, self.y_mid, self.y_high]
            .into_iter()
            .map(|bpm| {
                let style = (
                    dim_pal[self.boundaries.zone_of(bpm).index()],
                    Modifier::BOLD,
                );
                Line::from(span!(style; format!(" {:<3} ", bpm)))
            })
            .collect();
        let axis_style = Style::default().fg(theme::FG_CHART_AXIS);

        Chart::new(datasets)
            .block(Block::bordered().title("Zones".bold().fg(theme::FG_CHART_TITLE)))
            .x_axis(
                Axis::default()
                    .style(axis_style)
                    .bounds([0.0, f64::from(CHART_BPM_MAX_ELEMENTS as u32)]),
            )
            .y_axis(
                Axis::default()
                    .style(axis_style)
                    .labels(labels)
                    .bounds([self.y_low, self.y_high]),
            )
            .legend_position(None)
            .render(area, buf);
    }
}

/// The Z1..Z5 legend: a vertical popup in the chart's top-right corner, one zone per
/// line as `Z3 [126-143]` - the zone's own BPM range for the configured maximum - each
/// line painted in that zone's color. Same popup shape as the dashboard chart's BPM/RR
/// legend.
pub fn zone_legend(
    chart_area: Rect,
    boundaries: Boundaries,
    max_bpm: u16,
) -> (Paragraph<'static>, Rect) {
    // Always use the dim (brightest) palette for readability, regardless of selected theme.
    let palette = dim_palette();
    let labels: Vec<Line<'static>> = [Zone::Z1, Zone::Z2, Zone::Z3, Zone::Z4, Zone::Z5]
        .into_iter()
        .zip(zone_ranges(boundaries, max_bpm))
        .map(|(zone, (low, high))| {
            Line::from(Span::styled(
                format!("{} [{}-{}]", zone.name(), low, high),
                Style::default().fg(palette[zone.index()]),
            ))
        })
        .collect();
    let label_width = labels.iter().map(Line::width).max().unwrap_or_default();

    // +2 border columns, +2 more for one blank cell of padding on each side; the height
    // is one zone per line plus the +2 border rows.
    let popup = Rect {
        width: label_width as u16 + 4,
        height: labels.len() as u16 + 2,
        ..Rect::default()
    };
    let legend_area = Rect {
        x: (chart_area.x + chart_area.width.saturating_sub(popup.width)).saturating_sub(1),
        y: chart_area.y + 1,
        ..popup
    };
    let legend = Paragraph::new(labels)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .padding(Padding::horizontal(1)),
        )
        .wrap(Wrap { trim: true });
    (legend, legend_area)
}

/// The zone view's BPM chart with its legend: the zone-painted series, the BPM ticks,
/// and the Z1..Z5 popup naming each zone's BPM range.
pub fn render_zone_chart(f: &mut Frame, area: Rect, app: &App) {
    let boundaries = Boundaries::from_max_bpm(app.settings.zones.max_bpm);
    let chart = ZoneChart::new(
        &app.bpm_dataset,
        (app.chart_low_bpm, app.chart_mid_bpm, app.chart_high_bpm),
        boundaries,
    );
    f.render_widget(chart, area);
    let (legend, legend_area) = zone_legend(area, boundaries, app.settings.zones.max_bpm);
    f.render_widget(Clear, legend_area);
    f.render_widget(legend, legend_area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::buffer::Buffer;
    use ratatui::style::Color;
    use ratatui::widgets::Widget;

    fn boundaries_180() -> Boundaries {
        Boundaries::from_max_bpm(180) // 108 / 126 / 144 / 162
    }

    fn buffer_content(buf: &Buffer) -> String {
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The painted series cells in column order. The chart paints samples and segments with
    /// the `Dot` marker, so every painted cell carries `•` and keeps the color of the dataset
    /// that painted it last.
    fn painted_series(buf: &Buffer) -> Vec<(u16, u16, Color)> {
        let mut dots: Vec<(u16, u16, Color)> = (0..buf.area.height)
            .flat_map(|y| {
                (0..buf.area.width)
                    .map(move |x| (x, y, buf[(x, y)].fg))
                    .filter(|(x, y, _)| buf[(*x, *y)].symbol() == "•")
            })
            .collect();
        dots.sort_by_key(|(x, y, _)| (*x, *y));
        dots
    }

    /// One stretch per same-zone group, in order, and a run boundary splits a crossing
    /// pair into two stretches that share their boundary sample - the seam rule: the run
    /// drawn later repaints the shared point.
    #[test]
    fn the_window_splits_into_runs_at_the_zone_boundaries() {
        let dataset = [(0.0, 100.0), (1.0, 105.0), (2.0, 130.0), (3.0, 132.0)];
        let runs = zone_runs(&dataset, boundaries_180());
        assert_eq!(runs.len(), 2, "one Z1 stretch and one Z3 stretch");
        assert_eq!(runs[0].0, Zone::Z1);
        assert_eq!(runs[1].0, Zone::Z3);
        assert_eq!(runs[0].1, vec![(0.0, 100.0), (1.0, 105.0)]);
        assert_eq!(runs[1].1, vec![(1.0, 105.0), (2.0, 130.0), (3.0, 132.0)]);
    }

    /// Inside one zone the whole window stays a single dataset, an empty window has no run,
    /// and a lone sample is a one-point run in its own zone.
    #[test]
    fn one_zone_one_run_and_an_empty_window_has_none() {
        let dataset = [(0.0, 109.0), (1.0, 120.0), (2.0, 115.0)];
        let runs = zone_runs(&dataset, boundaries_180());
        assert_eq!(runs.len(), 1, "one Z2 stretch");
        assert_eq!(runs[0].0, Zone::Z2);
        assert_eq!(runs[0].1.len(), 3);

        assert_eq!(
            zone_runs(&[], boundaries_180()),
            [],
            "an empty window has no run"
        );
        assert_eq!(
            zone_runs(&[(0.0, 150.0)], boundaries_180()),
            [(Zone::Z4, vec![(0.0, 150.0)])],
            "a lone sample is a one-point run in the zone it belongs to"
        );
    }

    /// The color rule per segment: a crossing into a harder zone paints the whole
    /// segment with the higher endpoint's zone.
    #[test]
    fn a_segment_takes_the_higher_endpoints_zone() {
        let boundaries = boundaries_180();
        assert_eq!(boundaries.segment_zone(105.0, 120.0), Zone::Z2);
        assert_eq!(boundaries.segment_zone(130.0, 127.0), Zone::Z3);
    }

    /// A lone accepted reading is already a series: `Chart` paints the points of every
    /// dataset before it walks the segments, so a single sample shows as one dot in the
    /// color of its own zone - and the next reading turns that point into a segment. The
    /// tick window brackets the samples on purpose: the fix is about painting the point,
    /// not about how a degenerate `[bpm, bpm]` window maps it.
    #[test]
    fn one_reading_paints_a_point_and_the_next_a_segment() {
        // 130 BPM at an 180 maximum sits in Z3.
        let dataset = [(0.0, 130.0)];
        let chart = ZoneChart::new(&dataset, (120.0, 130.0, 140.0), boundaries_180());
        let mut buf = Buffer::empty(Rect::new(0, 0, 40, 12));
        chart.render(buf.area, &mut buf);
        let content = buffer_content(&buf);

        let series = painted_series(&buf);
        assert_eq!(
            series.len(),
            1,
            "the lone reading paints exactly one cell: {content:?}"
        );
        assert_eq!(
            series[0].2,
            dim_palette()[Zone::Z3.index()],
            "the point carries the reading's own zone color: {content:?}"
        );

        // The next reading turns the point into a segment: the pair is one run, painted in
        // the zone of its higher endpoint (130 is Z3, 150 is Z4 at an 180 maximum).
        let dataset = [(0.0, 130.0), (1.0, 150.0)];
        let chart = ZoneChart::new(&dataset, (120.0, 135.0, 150.0), boundaries_180());
        let mut buf = Buffer::empty(Rect::new(0, 0, 40, 12));
        chart.render(buf.area, &mut buf);
        let content = buffer_content(&buf);

        let series = painted_series(&buf);
        assert!(
            series.len() > 1,
            "the second reading turns the point into a segment: {content:?}"
        );
        assert!(
            series
                .iter()
                .all(|(_, _, fg)| *fg == dim_palette()[Zone::Z4.index()]),
            "the segment paints the higher endpoint's zone: {content:?}"
        );
    }

    /// The seam rule read back out of the buffer at a fixed geometry: the two runs share
    /// their boundary sample, and the run painted later owns that cell. The cells of the
    /// three samples are asserted one by one, so a `ratatui` upgrade that maps samples to
    /// cells differently fails here instead of quietly repainting the picture.
    #[test]
    fn the_later_run_keeps_the_shared_cell() {
        // 105 -> 110 is a Z2 stretch, 110 -> 130 crosses into Z3: two runs that share the
        // `(20.0, 110.0)` sample.
        let dataset = [(0.0, 105.0), (20.0, 110.0), (40.0, 130.0)];
        let chart = ZoneChart::new(&dataset, (100.0, 115.0, 130.0), boundaries_180());
        let mut buf = Buffer::empty(Rect::new(0, 0, 40, 12));
        chart.render(buf.area, &mut buf);
        let content = buffer_content(&buf);
        let dim = dim_palette();
        let series = painted_series(&buf);

        // Each sample keeps a cell of its own, in increasing columns.
        for (x, y) in [(7_u16, 9_u16), (12, 7), (17, 1)] {
            assert_eq!(
                buf[(x, y)].symbol(),
                "•",
                "the sample painted at ({x}, {y}) keeps its own cell: {content:?}"
            );
        }

        assert_eq!(
            buf[(11, 7)].fg,
            dim[Zone::Z2.index()],
            "the Z2 run paints up to the boundary sample: {content:?}"
        );
        assert_eq!(
            buf[(12, 7)].fg,
            dim[Zone::Z3.index()],
            "the shared boundary cell carries the Z3 run painted after it: {content:?}"
        );
        let last_z2_column = series
            .iter()
            .filter(|(_, _, fg)| *fg == dim[Zone::Z2.index()])
            .map(|(x, _, _)| *x)
            .max();
        assert_eq!(
            last_z2_column,
            Some(11),
            "no Z2 color survives at or past the seam cell: {content:?}"
        );
    }

    /// The chart block names itself, the BPM ticks keep the padded dashboard shape, the
    /// plot area keeps the vertical axis line the dashboard chart draws, and the series
    /// is painted in the zones' colors.
    #[test]
    fn the_chart_shows_bpm_ticks_and_the_zone_legend() {
        let dataset = [(0.0, 100.0), (1.0, 105.0), (2.0, 130.0)];
        let chart = ZoneChart::new(&dataset, (100.0, 115.0, 130.0), boundaries_180());
        let mut buf = Buffer::empty(Rect::new(0, 0, 40, 12));
        chart.render(buf.area, &mut buf);
        let (legend, legend_area) = zone_legend(buf.area, boundaries_180(), 180);
        Clear.render(legend_area, &mut buf);
        legend.render(legend_area, &mut buf);

        let content = buffer_content(&buf);
        assert!(
            content.contains("Zones"),
            "the chart names itself: {content:?}"
        );
        assert!(content.contains(" 100 "), "the low BPM tick is labeled");
        assert!(content.contains(" 115 "), "the middle BPM tick is labeled");
        assert!(content.contains(" 130 "), "the high BPM tick is labeled");
        assert!(!content.contains("RR"), "the zone chart carries no RR text");

        // The five-wide tick column puts the y-axis line at column 6 over the ten inner
        // rows: the plot area is separated from the ticks the way the dashboard chart
        // separates them, and the series is painted with the dashboard's dot marker.
        for y in 1..=10 {
            assert_eq!(
                buf[(6, y)].symbol(),
                "│",
                "the plot area keeps the vertical axis line: {content:?}"
            );
        }
        assert!(
            content.contains('•'),
            "the series uses the same dot marker as the dashboard chart: {content:?}"
        );

        // Each tick number carries the color of its own zone: 100 is Z1, 115 is Z2 and
        // 130 is Z3 at an 180 maximum.
        for (row, zone) in [(1_u16, Zone::Z3), (6, Zone::Z2), (10, Zone::Z1)] {
            assert_eq!(
                buf[(3, row)].fg,
                dim_palette()[zone.index()],
                "the {} BPM tick label is painted {}: {content:?}",
                buf[(3, row)].symbol(),
                zone.name()
            );
        }

        let mut painted: Vec<Color> = Vec::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                painted.push(buf[(x, y)].fg);
            }
        }
        for zone in [Zone::Z1, Zone::Z3] {
            assert!(
                painted.contains(&dim_palette()[zone.index()]),
                "the series paints the {} color somewhere: {content:?}",
                zone.name()
            );
        }

        // The popup spans (23, 1)..(38, 7): five rows plus two border rows, wide enough
        // for the longest label.
        for (i, color) in dim_palette().iter().enumerate() {
            let row = legend_area.y + 1 + u16::try_from(i).unwrap();
            assert_eq!(
                buf[(legend_area.x + 2, row)].fg,
                *color,
                "legend entry {} keeps its palette color on its own row",
                i + 1
            );
        }
        assert_eq!(
            legend_area.height, 7,
            "five zone rows plus two border rows: {legend_area:?}"
        );
        for (zone, range) in [
            (Zone::Z1, "Z1 [0-107]"),
            (Zone::Z2, "Z2 [108-125]"),
            (Zone::Z3, "Z3 [126-143]"),
            (Zone::Z4, "Z4 [144-161]"),
            (Zone::Z5, "Z5 [162-180]"),
        ] {
            assert!(
                content.contains(range),
                "the legend names {}'s BPM range as {range}: {content:?}",
                zone.name()
            );
        }
        let second_row = (legend_area.x..legend_area.x + legend_area.width)
            .map(|x| buf[(x, legend_area.y + 2)].symbol())
            .collect::<String>();
        assert!(
            second_row.contains("Z2") && !second_row.contains("Z1"),
            "the legend lists one zone per row: {second_row:?}"
        );
    }

    /// The series (the per-zone line) is always painted in the brightest (`dim`) palette:
    /// the `theme` field no longer exists, so no selected theme can recolor it. Every dot
    /// marker (the series) must carry a dim color, never a darker/ghost theme color.
    #[test]
    fn the_series_is_always_painted_in_the_brightest_palette() {
        // At an 180 maximum (boundaries 108/126/144/162) the points sit in Z1 and Z3.
        let dataset = [(0.0, 100.0), (1.0, 130.0)];
        let chart = ZoneChart::new(&dataset, (90.0, 115.0, 140.0), boundaries_180());
        let mut buf = Buffer::empty(Rect::new(0, 0, 40, 12));
        chart.render(buf.area, &mut buf);

        let dim = dim_palette();
        let mut dots = 0;
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                if buf[(x, y)].symbol() == "•" {
                    dots += 1;
                    assert!(
                        dim.iter().any(|c| *c == buf[(x, y)].fg),
                        "a series dot is painted in a non-dim (non-brightest) color: {:?}",
                        buf[(x, y)].fg
                    );
                }
            }
        }
        assert!(dots > 0, "the dataset produces a visible series of dots");
    }

    /// The legend ranges follow the zone boundaries: every zone starts at its boundary
    /// rounded up and ends one BPM before the next one starts, Z1 starts at 0 and Z5
    /// ends at the configured maximum. A fractional boundary belongs to the harder zone.
    #[test]
    fn the_zone_ranges_cover_the_bpm_scale_once_each() {
        assert_eq!(
            zone_ranges(boundaries_180(), 180),
            [(0, 107), (108, 125), (126, 143), (144, 161), (162, 180)]
        );
        // A 185 maximum: boundaries 111 / 129.5 / 148 / 166.5.
        assert_eq!(
            zone_ranges(Boundaries::from_max_bpm(185), 185),
            [(0, 110), (111, 129), (130, 147), (148, 166), (167, 185)]
        );
        let boundaries_185 = Boundaries::from_max_bpm(185);
        assert_eq!(boundaries_185.zone_of(129.0), Zone::Z2);
        assert_eq!(boundaries_185.zone_of(130.0), Zone::Z3);
    }

    /// Before the first reading there is nothing to connect: the chart keeps its frame
    /// and labels but paints no series. The dot check is the one that matters here - this
    /// chart paints with `Marker::Dot`, so a Braille-only check would not see a stray point.
    #[test]
    fn no_readings_means_an_empty_chart() {
        let chart = ZoneChart::new(&[], (0.0, 0.0, 0.0), boundaries_180());
        let mut buf = Buffer::empty(Rect::new(0, 0, 40, 12));
        chart.render(buf.area, &mut buf);
        let content = buffer_content(&buf);
        assert!(
            !content
                .chars()
                .any(|c| ('\u{2800}'..='\u{28ff}').contains(&c)),
            "the chart holds no segments before the first reading: {content:?}"
        );
        assert!(
            painted_series(&buf).is_empty(),
            "the chart holds no point markers before the first reading: {content:?}"
        );
        assert!(content.contains("Zones"), "the chart frame is still drawn");
    }
}
