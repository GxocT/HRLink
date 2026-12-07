use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style, Stylize},
    symbols,
    text::Line,
    widgets::{Axis, Block, Borders, Chart, Clear, Dataset, GraphType, Padding, Paragraph, Wrap},
};

use ratatui_macros::{line, span};

use crate::{
    app::App,
    widgets::heart_rate_display::{CHART_BPM_MAX_ELEMENTS, CHART_RR_MAX_ELEMENTS},
    widgets::theme,
    zones::{Boundaries, dim_palette, palette},
};

pub enum ChartType {
    Bpm,
    Rr,
    Combined,
}

fn legend_rect(width: u16, height: u16, graph_area: Rect) -> Rect {
    // +2 border columns, +2 more for one blank cell of padding on each side.
    let popup_size = Rect {
        width: width + 4,
        height: height + 2,
        ..Rect::default()
    };
    Rect {
        x: (graph_area.x + (graph_area.width - popup_size.width)).saturating_sub(1),
        y: graph_area.y + 1,
        ..popup_size
    }
}

/// Returns `None` when no legend should be shown (zones disabled or RR-only chart).
/// Zone legend colors are always the brightest palette (`dim`) for readability.
fn zone_legend_only(graph_area: Rect, app: &App) -> Option<(Paragraph<'static>, Rect)> {
    if !app.settings.zones.enabled {
        return None;
    }
    let bounds = Boundaries::from_max_bpm(app.settings.zones.max_bpm);
    let pal = dim_palette();
    let ranges = crate::widgets::zone_view::zone_ranges(bounds, app.settings.zones.max_bpm);
    let text: Vec<Line<'static>> = crate::zones::Zone::ALL
        .into_iter()
        .zip(ranges)
        .map(|(zone, (low, high))| {
            Line::from(ratatui::text::Span::styled(
                format!("{} [{}-{}]", zone.name(), low, high),
                ratatui::style::Style::default().fg(pal[zone.index()]),
            ))
        })
        .collect();

    let max_line_length = text.iter().map(Line::width).max().unwrap_or_default();

    let legend_area = legend_rect(max_line_length as u16, text.len() as u16, graph_area);

    let legend_block = Paragraph::new(text)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .padding(Padding::horizontal(1)),
        )
        .wrap(Wrap { trim: true });
    Some((legend_block, legend_area))
}

/// One Y-axis tick label. Every mode keeps exactly one blank between the number and the
/// block border on the left and one blank before the axis column on the right. The
/// combined label has a constant total width: BPM starts at a fixed column with its
/// natural digits and the gap absorbs width changes, so when the heart rate crosses 100
/// the RR column never moves and nothing overlaps - the series are separated by color
/// plus that gap, not by brackets.
fn styled_label(bpm: f64, rr: f64, chart_type: &ChartType) -> Line<'_> {
    let bpm_label_style = (theme::FG_CHART_BPM_LABEL, Modifier::BOLD);
    let rr_label_style = (theme::FG_CHART_RR_LABEL, Modifier::BOLD);

    match chart_type {
        ChartType::Combined => {
            let bpm = format!("{bpm}");
            let rr = format!("{rr:.1}");
            // Ten columns in total: blank + up to 3 BPM + gap + 3 RR + blank. The gap
            // is two blanks for a three-digit rate and grows, never shrinks, for a
            // shorter one.
            let digits = bpm.chars().count() + rr.chars().count();
            let gap = " ".repeat(8_usize.saturating_sub(digits).max(1));
            line![
                " ",
                span!(bpm_label_style; bpm),
                gap,
                span!(rr_label_style; format!("{rr} ")),
            ]
        }
        ChartType::Bpm => {
            line![span!(bpm_label_style; format!(" {bpm:<3} "))]
        }
        ChartType::Rr => {
            line![span!(rr_label_style; format!(" {rr:.1} "))]
        }
    }
}

/// One horizontal zone band: the terminal row range and the zone's palette color.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ZoneBand {
    row_top: u16,
    row_bottom: u16,
    color: ratatui::style::Color,
}

/// Vertical plot mapping: BPM value → terminal row. Mirrors ratatui Chart's
/// (private) y-axis mapping, so zone bands painted from it stay aligned with the
/// chart's own glyphs. Rows grow downward; `high` sits at the top.
#[derive(Debug, Clone, Copy)]
struct PlotY {
    low: f64,
    high: f64,
    height: u16,
}

impl PlotY {
    /// Builds a mapping over `[low, high]`. The caller guarantees a non-degenerate
    /// axis (`high > low`); `row` would divide by zero otherwise.
    fn new(low: f64, high: f64, height: u16) -> Self {
        debug_assert!(high > low, "degenerate y-axis");
        Self { low, high, height }
    }

    /// Row of `value` within the plot, clamped to the plot edges: always in
    /// `[0, height]`, so the `u16` conversion is infallible by construction.
    fn row(&self, value: f64) -> u16 {
        let fraction = ((self.high - value) / (self.high - self.low)).clamp(0.0, 1.0);
        let row = (fraction * f64::from(self.height)).round();
        // std has no float-to-int `TryFrom`; the `i64` hop carries the rounded
        // value — always in `[0, height]`, NaN saturating to 0 like the old
        // `as u16` casts — into `try_from`, which cannot fail here.
        u16::try_from(row as i64).unwrap_or(0)
    }
}

/// Compute one band per zone whose BPM range intersects the plot's `[low, high]`.
/// Rows are in terminal coordinates (Y grows downward, BPM grows upward).
fn zone_bands(plot: PlotY, boundaries: &Boundaries, palette: &[Color; 5]) -> Vec<ZoneBand> {
    let bounds = boundaries.lower_bounds();
    let mut bands = Vec::new();

    for i in 0..5u16 {
        let zone_low = if i == 0 {
            0.0
        } else {
            bounds[(i - 1) as usize]
        };
        let zone_high = if i == 4 {
            plot.high
        } else {
            bounds[i as usize]
        };

        let band_low = zone_low.max(plot.low);
        let band_high = zone_high.min(plot.high);
        if band_low >= band_high {
            continue;
        }

        // Map BPM range to terminal rows (Y grows downward).
        let row_top = plot.row(band_high);
        let row_bottom = plot.row(band_low);

        bands.push(ZoneBand {
            row_top,
            row_bottom: row_bottom.max(row_top + 1),
            color: palette[i as usize],
        });
    }

    bands
}

/// The inner plot area: the chart `Rect` minus block borders (1 row/col each side)
/// and the Y-axis label column on the left.
const fn plot_area(area: Rect, label_width: u16) -> Rect {
    Rect {
        x: area.x + 1 + label_width + 1,
        y: area.y + 1,
        width: area.width.saturating_sub(2 + label_width + 1),
        height: area.height.saturating_sub(2),
    }
}

/// Paint zone bands into the buffer: set `bg` on every cell in each band's row range
/// across the plot width. Called before the chart widget renders, so the chart's
/// glyphs (dots, lines, axis labels) are drawn on top and keep their own fg/bg.
fn paint_zone_bands(buffer: &mut ratatui::buffer::Buffer, plot: Rect, bands: &[ZoneBand]) {
    for band in bands {
        for rel_row in band.row_top..band.row_bottom {
            let row = plot.y + rel_row;
            for col in plot.x..plot.x + plot.width {
                buffer[(col, row)].bg = band.color;
            }
        }
    }
}

pub fn render_combined_chart(f: &mut Frame, area: Rect, app: &App, mut chart_type: ChartType) {
    let mut datasets = Vec::new();

    let rr_bounds = [app.chart_low_rr, app.chart_high_rr];
    let mid_rr = app.chart_mid_rr;
    let bpm_bounds = [app.chart_low_bpm, app.chart_high_bpm];
    let mid_bpm = app.chart_mid_bpm;

    // Don't render combined chart if we don't have RR data.
    if matches!(chart_type, ChartType::Combined) && app.rr_dataset.is_empty() {
        chart_type = ChartType::Bpm;
    }

    if (matches!(chart_type, ChartType::Combined)) || matches!(chart_type, ChartType::Rr) {
        datasets.push(
            Dataset::default()
                .name("RR")
                .graph_type(GraphType::Line)
                .marker(symbols::Marker::Dot)
                .style(Style::default().fg(theme::FG_CHART_RR))
                .data(&app.rr_dataset),
        );
    }

    if matches!(chart_type, ChartType::Combined) || matches!(chart_type, ChartType::Bpm) {
        datasets.push(
            Dataset::default()
                .name("BPM")
                .graph_type(GraphType::Line)
                .marker(symbols::Marker::Dot)
                .style(Style::default().fg(theme::FG_CHART_BPM))
                .data(&app.bpm_dataset),
        );
    }

    let labels = vec![
        styled_label(bpm_bounds[0], rr_bounds[0], &chart_type),
        styled_label(mid_bpm, mid_rr, &chart_type),
        styled_label(bpm_bounds[1], rr_bounds[1], &chart_type),
    ];

    let y_bounds = match chart_type {
        ChartType::Combined | ChartType::Bpm => bpm_bounds,
        ChartType::Rr => rr_bounds,
    };

    let x_bound_top = match chart_type {
        ChartType::Combined => CHART_BPM_MAX_ELEMENTS.max(CHART_RR_MAX_ELEMENTS),
        ChartType::Bpm => CHART_BPM_MAX_ELEMENTS,
        ChartType::Rr => CHART_RR_MAX_ELEMENTS,
    };

    let chart = Chart::new(datasets)
        .block(Block::bordered().title("Histogram".bold().fg(theme::FG_CHART_TITLE)))
        .x_axis(
            Axis::default()
                .style(Style::default().fg(theme::FG_CHART_AXIS))
                .bounds([0.0, x_bound_top as f64]),
        )
        .y_axis(
            Axis::default()
                .style(Style::default().fg(theme::FG_CHART_AXIS))
                .labels(labels)
                .bounds(y_bounds),
        )
        .legend_position(None);

    f.render_widget(chart, area);

    // Paint zone background bands after the chart widget. Setting `bg` on every
    // cell in the band rows preserves the chart's fg (dots, lines, axis labels)
    // while coloring the background underneath. A degenerate BPM axis (before
    // the first reading, low == high == 0.0) has no bands to paint, and skipping
    // it keeps PlotY's non-degenerate precondition.
    if app.settings.zones.enabled
        && !matches!(chart_type, ChartType::Rr)
        && bpm_bounds[1] > bpm_bounds[0]
    {
        let bounds = Boundaries::from_max_bpm(app.settings.zones.max_bpm);
        let label_width = match chart_type {
            ChartType::Combined => 10,
            ChartType::Bpm => 5,
            ChartType::Rr => unreachable!(),
        };
        let plot = plot_area(area, label_width);
        let pal = palette(app.settings.zones.theme.index());
        let bands = zone_bands(
            PlotY::new(bpm_bounds[0], bpm_bounds[1], plot.height),
            &bounds,
            &pal,
        );
        let buffer = f.buffer_mut();
        paint_zone_bands(buffer, plot, &bands);
    }
    if let Some((legend, legend_area)) = zone_legend_only(area, app) {
        f.render_widget(Clear, legend_area);
        f.render_widget(legend, legend_area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::buffer::Buffer;
    use ratatui::widgets::Widget;

    /// The legend box keeps one blank cell between its border and the label text on
    /// each horizontal side.
    #[test]
    fn zone_legend_keeps_padding_from_the_border() {
        let app = test_app(true);
        let (legend, area) = zone_legend_only(Rect::new(0, 0, 60, 20), &app).unwrap();
        let mut buffer = Buffer::empty(area);
        legend.render(area, &mut buffer);

        // Longest row is like "Z2 [108-125]" — 12 chars wide.
        assert_eq!(area.width, 16, "two border + two padding + 12-char label");
        // First content row is at area.y + 1 (one row below the top border).
        let row = area.y + 1;
        assert_eq!(buffer[(area.x, row)].symbol(), "│", "left border");
        assert_eq!(
            buffer[(area.x + 1, row)].symbol(),
            " ",
            "the cell between the border and the label stays blank"
        );
        assert_eq!(
            buffer[(area.x + 2, row)].symbol(),
            "Z",
            "the label starts one cell in"
        );
    }

    #[test]
    fn zone_legend_absent_when_zones_disabled() {
        let app = test_app(false);
        assert!(
            zone_legend_only(Rect::new(0, 0, 60, 20), &app).is_none(),
            "no legend when zones are disabled"
        );
    }

    /// Tick label columns: exactly one blank at each horizontal edge in every mode,
    /// and a constant total width in combined mode - a two-digit BPM keeps the single
    /// leading blank and grows the gap instead, so the RR column never moves.
    #[test]
    fn tick_labels_hold_their_columns_with_single_edge_blanks() {
        let spans = |line: Line| -> Vec<String> {
            line.spans
                .iter()
                .map(|s| s.content.as_ref().to_owned())
                .collect()
        };

        assert_eq!(
            spans(styled_label(70.0, 0.5, &ChartType::Combined)),
            vec![" ", "70", "   ", "0.5 "],
            "a two-digit rate keeps the single leading blank and widens the gap"
        );
        assert_eq!(
            spans(styled_label(100.0, 0.5, &ChartType::Combined)),
            vec![" ", "100", "  ", "0.5 "],
            "a three-digit rate gets the plain two-blank gap"
        );
        for bpm in [70.0, 100.0] {
            assert_eq!(
                spans(styled_label(bpm, 0.5, &ChartType::Combined))
                    .iter()
                    .flat_map(|s| s.chars())
                    .count(),
                10,
                "the combined label width is constant across the 100 boundary: {bpm}"
            );
        }
        assert_eq!(
            spans(styled_label(70.0, 0.5, &ChartType::Bpm)),
            vec![" 70  "],
            "BPM-only keeps the single leading blank"
        );
        assert_eq!(
            spans(styled_label(70.0, 0.5, &ChartType::Rr)),
            vec![" 0.5 "],
            "RR-only keeps one blank at each edge"
        );
    }

    #[test]
    fn zone_bands_cover_intersecting_zones_with_correct_rows() {
        use crate::zones::Boundaries;
        let boundaries = Boundaries::from_max_bpm(180);
        // y_low=90, y_high=160, plot_height=10
        // Z1: 0..108 ∩ 90..160 = 90..108
        // Z2: 108..126
        // Z3: 126..144
        // Z4: 144..160 (clipped, Z4 upper is 162)
        // Z5: 162..∞ — outside window, skipped
        let pal = dim_palette();
        let bands = zone_bands(PlotY::new(90.0, 160.0, 10), &boundaries, &pal);
        assert_eq!(bands.len(), 4, "Z1 clipped, Z2, Z3, Z4");
        assert_eq!(bands[0].color, pal[0], "Z1 gray");
        assert_eq!(bands[1].color, pal[1], "Z2 blue");
        assert_eq!(bands[2].color, pal[2], "Z3 green");
        assert_eq!(bands[3].color, pal[3], "Z4 orange");

        // Z4 is the top band: row_top should be 0 (bpm=160 maps to row 0)
        assert_eq!(bands[3].row_top, 0);
        // Z1 is the bottom band: row_bottom should be 10 (bpm=90 maps to row 10)
        assert_eq!(bands[0].row_bottom, 10);
        // Bands are contiguous: each lower band's top meets the band above's bottom
        assert_eq!(bands[0].row_top, bands[1].row_bottom, "Z1 top = Z2 bottom");
        assert_eq!(bands[1].row_top, bands[2].row_bottom, "Z2 top = Z3 bottom");
        assert_eq!(bands[2].row_top, bands[3].row_bottom, "Z3 top = Z4 bottom");
    }

    #[test]
    fn plot_area_excludes_borders_label_and_axis_line() {
        let area = Rect::new(0, 0, 60, 20);
        let plot = plot_area(area, 5);
        assert_eq!(plot.x, 7, "1 border + 5 label + 1 axis line");
        assert_eq!(plot.y, 1, "1 border");
        assert_eq!(plot.width, 52, "60 - 2 borders - 5 label - 1 axis line");
        assert_eq!(plot.height, 18, "20 - 2 borders");
    }

    #[test]
    fn paint_zone_bands_sets_background_color_in_band_rows() {
        use crate::zones::Boundaries;
        let area = Rect::new(0, 0, 20, 10);
        let plot = plot_area(area, 5);
        let boundaries = Boundaries::from_max_bpm(180);
        let pal = dim_palette();
        let bands = zone_bands(PlotY::new(90.0, 160.0, plot.height), &boundaries, &pal);

        let mut buffer = Buffer::empty(area);
        paint_zone_bands(&mut buffer, plot, &bands);
        // Check a cell in the Z3 band (index 2)
        let z3 = &bands[2];
        let mid_row = plot.y + u16::midpoint(z3.row_top, z3.row_bottom);
        let mid_col = plot.x + plot.width / 2;
        assert_eq!(buffer[(mid_col, mid_row)].bg, pal[2], "Z3 band bg is green");

        // A cell outside the plot area (in the label column) should be untouched
        let label_col = area.x + 1;
        assert_eq!(
            buffer[(label_col, mid_row)].bg,
            ratatui::style::Color::Reset
        );
    }

    /// The plot mapping pins ratatui's private value-to-row behaviour: top edge at
    /// row 0, bottom edge at `height`, midpoint in between, out-of-range values
    /// clamped to the edges.
    #[test]
    fn plot_y_maps_edges_midpoint_and_clamps() {
        let plot = PlotY::new(90.0, 160.0, 10);
        assert_eq!(plot.row(160.0), 0, "y_high maps to the top row");
        assert_eq!(plot.row(90.0), 10, "y_low maps to the bottom row");
        assert_eq!(plot.row(125.0), 5, "the midpoint maps to the midpoint row");
        assert_eq!(plot.row(200.0), 0, "above the axis clamps to the top");
        assert_eq!(plot.row(50.0), 10, "below the axis clamps to the bottom");
    }

    /// Halfway rows round away from zero, matching `f64::round` (not banker's
    /// rounding): 142.5 is a quarter of the way down [90, 160] (0.25 * 10 = 2.5 →
    /// 3), 107.5 is three quarters down (0.75 * 10 = 7.5 → 8).
    #[test]
    fn plot_y_rounds_halfway_rows_away_from_zero() {
        let plot = PlotY::new(90.0, 160.0, 10);
        assert_eq!(plot.row(142.5), 3);
        assert_eq!(plot.row(107.5), 8);
    }

    fn test_app(zones_enabled: bool) -> App {
        let mut app = crate::widgets::heart_rate_display::tests::dashboard_app("zone_bg");
        app.chart_low_bpm = 90.0;
        app.chart_high_bpm = 160.0;
        app.chart_mid_bpm = 125.0;
        app.settings.zones.enabled = zones_enabled;
        app.settings.zones.max_bpm = 180;
        // The band-color tests expect the dim palette, so pin the theme rather than
        // inheriting whatever the shipped default happens to be.
        app.settings.zones.theme = crate::settings::ZoneTheme::Dim;
        app.bpm_dataset = vec![(0.0, 95.0), (1.0, 115.0), (2.0, 135.0), (3.0, 150.0)];
        app
    }

    #[test]
    fn zone_background_is_painted_when_zones_enabled() {
        use crate::widgets::heart_rate_display::tests::NullBackend;
        use crate::zones::Boundaries;
        use ratatui::Terminal;
        use ratatui::layout::Size;

        let app = test_app(true);

        let backend = NullBackend {
            size: Size::new(60, 20),
        };
        let mut terminal = Terminal::new(backend).expect("null backend");
        let frame = terminal
            .draw(|f| render_combined_chart(f, Rect::new(0, 0, 60, 20), &app, ChartType::Bpm))
            .expect("rendering");
        let buffer = frame.buffer;

        let pal = dim_palette();
        let boundaries = Boundaries::from_max_bpm(180);
        let plot = plot_area(Rect::new(0, 0, 60, 20), 5);
        let bands = zone_bands(PlotY::new(90.0, 160.0, plot.height), &boundaries, &pal);

        // Z2 band (index 1): check a cell in its row range (use a column unlikely
        // to have a data point so the chart doesn't overwrite the bg)
        let z2 = &bands[1];
        let row = plot.y + u16::midpoint(z2.row_top, z2.row_bottom);
        let col = plot.x + plot.width - 2;
        assert_eq!(
            buffer[(col, row)].bg,
            pal[1],
            "Z2 band cell has blue background"
        );

        // Z4 band (index 3): check a cell in its row range
        let z4 = &bands[3];
        let row4 = plot.y + u16::midpoint(z4.row_top, z4.row_bottom);
        let col4 = plot.x + 5;
        assert_eq!(
            buffer[(col4, row4)].bg,
            pal[3],
            "Z4 band cell has orange background"
        );
    }

    #[test]
    fn zone_background_disabled_no_bands() {
        use crate::widgets::heart_rate_display::tests::NullBackend;
        use ratatui::Terminal;
        use ratatui::layout::Size;

        let app = test_app(false);

        let backend = NullBackend {
            size: Size::new(60, 20),
        };
        let mut terminal = Terminal::new(backend).expect("null backend");
        let frame = terminal
            .draw(|f| render_combined_chart(f, Rect::new(0, 0, 60, 20), &app, ChartType::Bpm))
            .expect("rendering");
        let buffer = frame.buffer;

        let plot = plot_area(Rect::new(0, 0, 60, 20), 5);
        for row in plot.y..plot.y + plot.height {
            for col in plot.x..plot.x + plot.width {
                assert_eq!(
                    buffer[(col, row)].bg,
                    ratatui::style::Color::Reset,
                    "no zone band at ({col}, {row}) when zones are disabled"
                );
            }
        }
    }

    /// Before the first reading the BPM axis is degenerate (`0.0..0.0`). The
    /// guard in `render_combined_chart` skips band painting explicitly, so no
    /// cell gets a band background — the same result the old intersection
    /// filter produced emergently, now declared and pinned.
    #[test]
    fn zone_bands_absent_on_degenerate_axis() {
        use crate::widgets::heart_rate_display::tests::NullBackend;
        use ratatui::Terminal;
        use ratatui::layout::Size;

        let mut app = test_app(true);
        app.chart_low_bpm = 0.0;
        app.chart_high_bpm = 0.0;
        app.chart_mid_bpm = 0.0;

        let backend = NullBackend {
            size: Size::new(60, 20),
        };
        let mut terminal = Terminal::new(backend).expect("null backend");
        let frame = terminal
            .draw(|f| render_combined_chart(f, Rect::new(0, 0, 60, 20), &app, ChartType::Bpm))
            .expect("rendering");
        let buffer = frame.buffer;

        let plot = plot_area(Rect::new(0, 0, 60, 20), 5);
        for row in plot.y..plot.y + plot.height {
            for col in plot.x..plot.x + plot.width {
                assert_eq!(
                    buffer[(col, row)].bg,
                    ratatui::style::Color::Reset,
                    "no zone band at ({col}, {row}) on a degenerate axis"
                );
            }
        }
    }

    #[test]
    fn zone_legend_present_when_zones_enabled() {
        use crate::widgets::heart_rate_display::tests::NullBackend;
        use ratatui::Terminal;
        use ratatui::layout::Size;

        let app = test_app(true);

        let backend = NullBackend {
            size: Size::new(60, 20),
        };
        let mut terminal = Terminal::new(backend).expect("null backend");
        let frame = terminal
            .draw(|f| render_combined_chart(f, Rect::new(0, 0, 60, 20), &app, ChartType::Bpm))
            .expect("rendering");
        let buffer = frame.buffer;

        // The legend renders "Z1" text somewhere in the top-right area.
        let content = buffer.content();
        let text: String = content
            .iter()
            .map(|cell| cell.symbol().to_string())
            .collect();
        assert!(
            text.contains("Z1"),
            "zone legend should show Z1 when zones are enabled"
        );
        assert!(
            text.contains("Z5"),
            "zone legend should show Z5 when zones are enabled"
        );
    }
}
