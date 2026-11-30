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

fn bpm_rr_legend(chart_type: &ChartType, graph_area: Rect, app: &App) -> (Paragraph<'static>, Rect) {
    let mut text: Vec<Line<'static>> = match chart_type {
        ChartType::Combined => {
            vec![
                line![span!(theme::FG_CHART_BPM; "BPM")],
                line![span!(theme::FG_CHART_RR; "RR")],
            ]
        }
        ChartType::Bpm => {
            vec![line![span!(theme::FG_CHART_BPM; "BPM")]]
        }
        ChartType::Rr => {
            vec![line![span!(theme::FG_CHART_RR; "RR")]]
        }
    };

    // Prepend zone rows when bands are enabled (not in RR-only mode) — they are wider,
    // so they go first.
    if app.settings.zones.enabled && !matches!(chart_type, ChartType::Rr) {
        let bounds = Boundaries::from_max_bpm(app.settings.zones.max_bpm);
        let pal = palette(app.settings.zones.theme.index());
        let ranges = crate::widgets::zone_view::zone_chart::zone_ranges(bounds, app.settings.zones.max_bpm);
        let mut zone_lines: Vec<Line<'static>> = [crate::zones::Zone::Z1, crate::zones::Zone::Z2, crate::zones::Zone::Z3, crate::zones::Zone::Z4, crate::zones::Zone::Z5]
            .into_iter()
            .enumerate()
            .map(|(i, zone)| {
                let (low, high) = ranges[i];
                Line::from(ratatui::text::Span::styled(
                    format!("{} [{}-{}]", zone.name(), low, high),
                    ratatui::style::Style::default().fg(pal[i]),
                ))
            })
            .collect();
        text = zone_lines.into_iter().chain(text).collect();
    }

    let max_line_length = text.iter().map(Line::width).max().unwrap_or_default();

    let legend_area = legend_rect(max_line_length as u16, text.len() as u16, graph_area);

    let legend_block = Paragraph::new(text)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .padding(Padding::horizontal(1)),
        )
        .wrap(Wrap { trim: true });
    //f.render_widget(Clear, area);
    (legend_block, legend_area)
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

/// Compute one band per zone whose BPM range intersects `[y_low, y_high]`.
/// Rows are in terminal coordinates (Y grows downward, BPM grows upward).
fn zone_bands(
    y_low: f64,
    y_high: f64,
    boundaries: &Boundaries,
    plot_height: u16,
    palette: &[Color; 5],
) -> Vec<ZoneBand> {
    let bounds = boundaries.lower_bounds();
    let mut bands = Vec::new();

    for i in 0..5u16 {
        let zone_low = if i == 0 { 0.0 } else { bounds[(i - 1) as usize] };
        let zone_high = if i == 4 { y_high } else { bounds[i as usize] };

        let band_low = zone_low.max(y_low);
        let band_high = zone_high.min(y_high);
        if band_low >= band_high {
            continue;
        }

        // Map BPM range to terminal rows (Y grows downward).
        let row_top = (((y_high - band_high) / (y_high - y_low)) * plot_height as f64).round() as u16;
        let row_bottom = (((y_high - band_low) / (y_high - y_low)) * plot_height as f64).round() as u16;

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
fn plot_area(area: Rect, label_width: u16) -> Rect {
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
    // while coloring the background underneath.
    if app.settings.zones.enabled && !matches!(chart_type, ChartType::Rr) {
        let bounds = Boundaries::from_max_bpm(app.settings.zones.max_bpm);
        let label_width = match chart_type {
            ChartType::Combined => 10,
            ChartType::Bpm => 5,
            ChartType::Rr => unreachable!(),
        };
        let plot = plot_area(area, label_width);
        let pal = palette(app.settings.zones.theme.index());
        let bands = zone_bands(bpm_bounds[0], bpm_bounds[1], &bounds, plot.height, &pal);
        let buffer = f.buffer_mut();
        paint_zone_bands(buffer, plot, &bands);

    }
    // Temporarily making our own legend while we wait for Ratatui issue #1290 (https://github.com/ratatui-org/ratatui/issues/1290)
    // to allow us to change order of legend elements
    let (legend, legend_area) = bpm_rr_legend(&chart_type, area, app);
    f.render_widget(Clear, legend_area);
    f.render_widget(legend, legend_area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::buffer::Buffer;
    use ratatui::widgets::Widget;

    /// The legend box keeps one blank cell between its border and the label text on
    /// each horizontal side.
    #[test]
    fn legend_labels_keep_padding_from_the_border() {
        let app = test_app(false);
        let (legend, area) = bpm_rr_legend(&ChartType::Bpm, Rect::new(0, 0, 60, 20), &app);
        let mut buffer = Buffer::empty(area);
        legend.render(area, &mut buffer);

        assert_eq!(
            area.width, 7,
            "two border cells plus two padding cells around the 3-char label"
        );
        assert_eq!(buffer[(area.x, 2)].symbol(), "│", "left border");
        assert_eq!(
            buffer[(area.x + 1, 2)].symbol(),
            " ",
            "the cell between the border and the label stays blank"
        );
        assert_eq!(
            buffer[(area.x + 2, 2)].symbol(),
            "B",
            "the label starts one cell in"
        );
        assert_eq!(
            buffer[(area.x + 4, 2)].symbol(),
            "M",
            "the label ends before the padding"
        );
        assert_eq!(buffer[(area.x + 5, 2)].symbol(), " ", "right padding");
        assert_eq!(buffer[(area.x + 6, 2)].symbol(), "│", "right border");
    }

    /// The combined legend names both series without brackets, sizes itself to the
    /// longer `BPM` label, and keeps the padding.
    #[test]
    fn combined_legend_keeps_padding_around_both_labels() {
        let app = test_app(false);
        let (legend, area) = bpm_rr_legend(&ChartType::Combined, Rect::new(0, 0, 60, 20), &app);
        let mut buffer = Buffer::empty(area);
        legend.render(area, &mut buffer);

        assert_eq!(
            area.width, 7,
            "three chars of label plus two border and two padding cells"
        );
        assert_eq!(
            buffer[(area.x + 1, 2)].symbol(),
            " ",
            "left padding on the BPM line"
        );
        assert_eq!(
            buffer[(area.x + 2, 2)].symbol(),
            "B",
            "the BPM label starts one cell in"
        );
        assert_eq!(
            buffer[(area.x + 1, 3)].symbol(),
            " ",
            "left padding on the RR line"
        );
        assert_eq!(
            buffer[(area.x + 2, 3)].symbol(),
            "R",
            "the RR label starts one cell in"
        );
        assert_eq!(
            buffer[(area.x + 3, 3)].symbol(),
            "R",
            "with no brackets around it"
        );
        assert_eq!(buffer[(area.x + 5, 3)].symbol(), " ", "right padding");
        assert_eq!(buffer[(area.x + 6, 3)].symbol(), "│", "right border");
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
        let bands = zone_bands(90.0, 160.0, &boundaries, 10, &pal);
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
        let bands = zone_bands(90.0, 160.0, &boundaries, plot.height, &pal);

        let mut buffer = Buffer::empty(area);
        paint_zone_bands(&mut buffer, plot, &bands);
        // Check a cell in the Z3 band (index 2)
        let z3 = &bands[2];
        let mid_row = plot.y + (z3.row_top + z3.row_bottom) / 2;
        let mid_col = plot.x + plot.width / 2;
        assert_eq!(buffer[(mid_col, mid_row)].bg, pal[2], "Z3 band bg is green");

        // A cell outside the plot area (in the label column) should be untouched
        let label_col = area.x + 1;
        assert_eq!(buffer[(label_col, mid_row)].bg, ratatui::style::Color::Reset);
    }

    fn test_app(zones_enabled: bool) -> App {
        let mut app = crate::widgets::heart_rate_display::tests::dashboard_app("zone_bg");
        app.chart_low_bpm = 90.0;
        app.chart_high_bpm = 160.0;
        app.chart_mid_bpm = 125.0;
        app.settings.zones.enabled = zones_enabled;
        app.settings.zones.max_bpm = 180;
        app.bpm_dataset = vec![(0.0, 95.0), (1.0, 115.0), (2.0, 135.0), (3.0, 150.0)];
        app
    }

    #[test]
    fn zone_background_is_painted_when_zones_enabled() {
        use crate::zones::Boundaries;
        use crate::widgets::heart_rate_display::tests::NullBackend;
        use ratatui::Terminal;
        use ratatui::backend::Backend;
        use ratatui::layout::Size;

        let app = test_app(true);

        let backend = NullBackend { size: Size::new(60, 20) };
        let mut terminal = Terminal::new(backend).expect("null backend");
        let frame = terminal
            .draw(|f| render_combined_chart(f, Rect::new(0, 0, 60, 20), &app, ChartType::Bpm))
            .expect("rendering");
        let buffer = frame.buffer;

        let pal = dim_palette();
        let boundaries = Boundaries::from_max_bpm(180);
        let plot = plot_area(Rect::new(0, 0, 60, 20), 5);
        let bands = zone_bands(90.0, 160.0, &boundaries, plot.height, &pal);

        // Z2 band (index 1): check a cell in its row range (use a column unlikely
        // to have a data point so the chart doesn't overwrite the bg)
        let z2 = &bands[1];
        let row = plot.y + (z2.row_top + z2.row_bottom) / 2;
        let col = plot.x + plot.width - 2;
        assert_eq!(
            buffer[(col, row)].bg,
            pal[1],
            "Z2 band cell has blue background"
        );

        // Z4 band (index 3): check a cell in its row range
        let z4 = &bands[3];
        let row4 = plot.y + (z4.row_top + z4.row_bottom) / 2;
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
        use ratatui::backend::Backend;
        use ratatui::layout::Size;

        let app = test_app(false);

        let backend = NullBackend { size: Size::new(60, 20) };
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

    #[test]
    fn zone_legend_present_when_zones_enabled() {
        use crate::widgets::heart_rate_display::tests::NullBackend;
        use ratatui::Terminal;
        use ratatui::backend::Backend;
        use ratatui::layout::Size;

        let app = test_app(true);

        let backend = NullBackend { size: Size::new(60, 20) };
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

    #[test]
    fn zone_legend_absent_when_zones_disabled() {
        use crate::widgets::heart_rate_display::tests::NullBackend;
        use ratatui::Terminal;
        use ratatui::backend::Backend;
        use ratatui::layout::Size;

        let app = test_app(false);

        let backend = NullBackend { size: Size::new(60, 20) };
        let mut terminal = Terminal::new(backend).expect("null backend");
        let frame = terminal
            .draw(|f| render_combined_chart(f, Rect::new(0, 0, 60, 20), &app, ChartType::Bpm))
            .expect("rendering");
        let buffer = frame.buffer;

        let content = buffer.content();
        let text: String = content
            .iter()
            .map(|cell| cell.symbol().to_string())
            .collect();
        assert!(
            !text.contains("Z1"),
            "no zone legend when zones are disabled"
        );
    }
}
