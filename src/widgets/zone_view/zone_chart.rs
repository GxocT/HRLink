//! The zone view's BPM chart: the same rolling window as the dashboard chart, but every
//! painted segment carries the color of its heart-rate zone. Ratatui's `Chart` styles a
//! whole dataset at once, so the braille grid is painted here: chart points are mapped
//! onto the 2x4 sub-cell dot grid, segments walk it with Bresenham, and each segment
//! styles the cells it touches. Where two segments share a cell, the one drawn last wins.

use ratatui::{
    Frame,
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style, Stylize},
    symbols,
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Padding, Paragraph, Widget, Wrap},
};
use ratatui_macros::span;

use crate::app::App;
use crate::widgets::heart_rate_display::CHART_BPM_MAX_ELEMENTS;
use crate::widgets::theme;
use crate::zones::{Boundaries, Zone, classic_palette};

/// The braille dot bit of a sub-pixel inside its cell. `symbols::braille::BRAILLE`
/// indexes its 256 glyphs by the row-major bit order: the cell is two dots wide and
/// four dots tall, so dot (dx, dy) is bit `dy * 2 + dx`.
const fn subpixel_bit(x: u16, y: u16) -> u8 {
    1 << ((y % 4) * 2 + (x % 2))
}

/// The braille dot grid covering a graph area: two columns and four rows of dots per
/// terminal cell. Each cell holds a dot mask plus the style of the last segment that
/// touched it, which makes the seam rule deterministic: the segment painted last owns
/// the shared cell's color.
#[derive(Debug)]
struct BrailleGrid {
    cols: u16,
    rows: u16,
    masks: Vec<u8>,
    styles: Vec<Style>,
}

impl BrailleGrid {
    fn new(cols: u16, rows: u16) -> Self {
        let cells = usize::from(cols) * usize::from(rows);
        Self {
            cols,
            rows,
            masks: vec![0; cells],
            styles: vec![Style::default(); cells],
        }
    }

    /// Walks the segment between two sub-pixel points (Bresenham, endpoints included)
    /// and paints it: every touched cell gets its dot set and its style replaced.
    fn paint_segment(&mut self, from: (u16, u16), to: (u16, u16), style: Style) {
        for (x, y) in bresenham(from, to) {
            let index = usize::from(y / 4) * usize::from(self.cols) + usize::from(x / 2);
            self.masks[index] |= subpixel_bit(x, y);
            self.styles[index] = style;
        }
    }

    /// Writes every lit cell into `buf` inside `area`: the braille glyph for its dot
    /// mask, painted with the last style that touched it.
    fn paint_into(&self, area: Rect, buf: &mut Buffer) {
        for row in 0..self.rows {
            for col in 0..self.cols {
                let index = usize::from(row) * usize::from(self.cols) + usize::from(col);
                let mask = self.masks[index];
                if mask == 0 {
                    continue;
                }
                let cell = &mut buf[(area.x + col, area.y + row)];
                cell.set_char(symbols::braille::BRAILLE[usize::from(mask)]);
                cell.set_style(self.styles[index]);
            }
        }
    }
}

/// Integer Bresenham between two sub-pixel points, endpoints included. Every returned
/// point lies between the endpoints, which are themselves inside the sub-pixel grid.
#[allow(clippy::cast_sign_loss)] // in-range endpoints keep every point non-negative
fn bresenham(from: (u16, u16), to: (u16, u16)) -> Vec<(u16, u16)> {
    let (mut x, mut y) = (i32::from(from.0), i32::from(from.1));
    let (x_end, y_end) = (i32::from(to.0), i32::from(to.1));
    let dx = (x_end - x).abs();
    let dy = -(y_end - y).abs();
    let step_x = if x < x_end { 1 } else { -1 };
    let step_y = if y < y_end { 1 } else { -1 };
    let mut err = dx + dy;
    let mut points = Vec::new();
    loop {
        points.push((x as u16, y as u16));
        if x == x_end && y == y_end {
            break;
        }
        let twice = 2 * err;
        if twice >= dy {
            err += dy;
            x += step_x;
        }
        if twice <= dx {
            err += dx;
            y += step_y;
        }
    }
    points
}

/// The sub-pixel coordinate of a chart point: `x` is the sample index (0 is the newest
/// reading, the same rolling window the dashboard chart draws), and `bpm` sits between
/// the rolling chart bounds with the low bound at the grid's bottom row. Values outside
/// the window or the bounds clamp to the nearest edge, so a bounds change mid-window
/// never skips a cell; a flat bound range puts every point on the middle row.
#[allow(clippy::cast_sign_loss)] // both scale factors are clamped into [0, 1]
fn map_point(
    x: f64,
    bpm: f64,
    y_low: f64,
    y_high: f64,
    grid_width: u16,
    grid_height: u16,
) -> (u16, u16) {
    debug_assert!(grid_width > 0 && grid_height > 0);
    let newest_to_oldest = f64::from(CHART_BPM_MAX_ELEMENTS as u16 - 1);
    let fx = (x / newest_to_oldest).clamp(0.0, 1.0);
    let fy = if y_high > y_low {
        ((bpm - y_low) / (y_high - y_low)).clamp(0.0, 1.0)
    } else {
        0.5
    };
    let sx = (fx * f64::from(grid_width - 1)).round();
    let sy = ((1.0 - fy) * f64::from(grid_height - 1)).round();
    (sx as u16, sy as u16)
}

/// The style a chart segment is painted with: the zone of its higher-valued endpoint,
/// in that zone's palette color.
fn segment_style(boundaries: Boundaries, first: f64, second: f64) -> Style {
    let zone = boundaries.segment_zone(first, second);
    Style::default().fg(classic_palette()[zone.index()])
}

/// The rolling BPM chart painted segment by segment in zone colors, with BPM-only
/// tick labels: the zone screen shows no RR, so its y-axis names BPM alone.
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
        let block = Block::bordered().title("Zones".bold().fg(theme::FG_CHART_TITLE));
        let inner = block.inner(area);
        block.render(area, buf);
        if inner.width == 0 || inner.height == 0 {
            return;
        }

        // The tick labels reuse the dashboard BPM tick shape: one blank off the border,
        // the number padded to three columns, one blank before the series area.
        let low_label = format!(" {:<3} ", self.y_low);
        let mid_label = format!(" {:<3} ", self.y_mid);
        let high_label = format!(" {:<3} ", self.y_high);
        let axis_width = low_label
            .chars()
            .count()
            .max(mid_label.chars().count())
            .max(high_label.chars().count()) as u16;
        if inner.width <= axis_width {
            return;
        }
        let graph = Rect {
            x: inner.x + axis_width,
            width: inner.width - axis_width,
            ..inner
        };

        let label_style = (theme::FG_CHART_BPM_LABEL, Modifier::BOLD);
        for (label, y) in [
            (high_label.as_str(), inner.y),
            (mid_label.as_str(), inner.y + inner.height / 2),
            (low_label.as_str(), inner.y + inner.height - 1),
        ] {
            let label_area = Rect {
                x: inner.x,
                y,
                width: axis_width,
                height: 1,
            };
            Line::from(span!(label_style; label)).render(label_area, buf);
        }

        let grid_width = graph.width.saturating_mul(2);
        let grid_height = graph.height.saturating_mul(4);
        let mut grid = BrailleGrid::new(graph.width, graph.height);
        for pair in self.dataset.windows(2) {
            let (x_first, y_first) = pair[0];
            let (x_second, y_second) = pair[1];
            grid.paint_segment(
                map_point(
                    x_first,
                    y_first,
                    self.y_low,
                    self.y_high,
                    grid_width,
                    grid_height,
                ),
                map_point(
                    x_second,
                    y_second,
                    self.y_low,
                    self.y_high,
                    grid_width,
                    grid_height,
                ),
                segment_style(self.boundaries, y_first, y_second),
            );
        }
        grid.paint_into(graph, buf);
    }
}

/// The Z1..Z5 color legend: a vertical bordered popup in the chart's top-right corner,
/// one zone per line, the same popup shape as the dashboard chart's BPM/RR legend.
fn zone_legend(chart_area: Rect) -> (Paragraph<'static>, Rect) {
    let palette = classic_palette();
    let labels: Vec<Line<'static>> = [Zone::Z1, Zone::Z2, Zone::Z3, Zone::Z4, Zone::Z5]
        .into_iter()
        .map(|zone| {
            Line::from(Span::styled(
                zone.name().to_owned(),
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
/// and the Z1..Z5 color popup.
pub fn render_zone_chart(f: &mut Frame, area: Rect, app: &App) {
    let chart = ZoneChart::new(
        &app.bpm_dataset,
        (app.chart_low_bpm, app.chart_mid_bpm, app.chart_high_bpm),
        Boundaries::from_max_bpm(app.settings.zones.max_bpm),
    );
    f.render_widget(chart, area);
    let (legend, legend_area) = zone_legend(area);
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

    /// A 10 x 5 cell graph is a 20 x 20 sub-pixel grid: the newest reading sits at the
    /// left edge, index 119 at the right, the low bound on the bottom row, and the
    /// high bound on the top row.
    #[test]
    fn mapped_points_use_the_full_sub_pixel_grid() {
        assert_eq!(map_point(0.0, 110.0, 100.0, 120.0, 20, 20), (0, 10));
        assert_eq!(map_point(119.0, 110.0, 100.0, 120.0, 20, 20), (19, 10));
        assert_eq!(map_point(60.0, 100.0, 100.0, 120.0, 20, 20), (10, 19));
        assert_eq!(map_point(60.0, 120.0, 100.0, 120.0, 20, 20), (10, 0));
    }

    #[test]
    fn out_of_range_readings_clamp_and_flat_bounds_reach_the_middle_row() {
        assert_eq!(map_point(0.0, 300.0, 100.0, 120.0, 20, 20), (0, 0));
        assert_eq!(map_point(0.0, 0.0, 100.0, 120.0, 20, 20), (0, 19));
        assert_eq!(map_point(0.0, 0.0, 0.0, 0.0, 20, 20), (0, 10));
    }

    #[test]
    fn bresenham_covers_both_endpoints_and_every_step() {
        assert_eq!(
            bresenham((0, 0), (4, 0)),
            vec![(0, 0), (1, 0), (2, 0), (3, 0), (4, 0)]
        );
        assert_eq!(bresenham((2, 2), (2, 2)), vec![(2, 2)]);
        let diagonal = bresenham((0, 0), (3, 6));
        assert_eq!(diagonal.first(), Some(&(0, 0)));
        assert_eq!(diagonal.last(), Some(&(3, 6)));
    }

    /// The color rule per segment: a crossing into a harder zone paints the whole
    /// segment with the higher endpoint's zone.
    #[test]
    fn segment_style_uses_the_higher_endpoints_zone() {
        let palette = classic_palette();
        assert_eq!(
            segment_style(boundaries_180(), 105.0, 120.0).fg,
            Some(palette[Zone::Z2.index()])
        );
        assert_eq!(
            segment_style(boundaries_180(), 130.0, 127.0).fg,
            Some(palette[Zone::Z3.index()])
        );
    }

    /// The seam rule inside the grid: a cell touched by two segments keeps the style of
    /// the one painted last.
    #[test]
    fn a_shared_cell_keeps_the_last_segments_style() {
        let mut grid = BrailleGrid::new(1, 1);
        grid.paint_segment((0, 0), (1, 1), Style::default().fg(Color::Red));
        grid.paint_segment((1, 1), (0, 3), Style::default().fg(Color::Blue));
        assert_eq!(grid.styles[0].fg, Some(Color::Blue));
        assert_eq!(grid.masks[0] & subpixel_bit(1, 1), subpixel_bit(1, 1));
        assert_eq!(grid.masks[0] & subpixel_bit(0, 0), subpixel_bit(0, 0));
    }

    /// The seam rule in the painted buffer: a Z1 segment and a Z3 segment share the
    /// cell of their common endpoint, and the segment drawn last owns the cell color.
    #[test]
    fn the_segment_drawn_last_wins_a_shared_cell() {
        let dataset = [(0.0, 100.0), (1.0, 105.0), (2.0, 130.0)];
        let chart = ZoneChart::new(&dataset, (100.0, 115.0, 130.0), boundaries_180());
        let mut buf = Buffer::empty(Rect::new(0, 0, 40, 12));
        chart.render(buf.area, &mut buf);

        // The 40 x 12 block leaves a 38 x 10 inner area; 5-wide tick labels push the
        // graph to (6, 1), a 33 x 10 cell grid. The shared point (index 1, 105 BPM)
        // lands on sub-pixel (1, 33): graph cell (6, 9).
        let cell = &buf[(6, 9)];
        let symbol = cell.symbol();
        assert!(
            ('\u{2800}'..='\u{28ff}').contains(&symbol.chars().next().unwrap_or(' ')),
            "the shared cell holds a braille glyph: {symbol:?}"
        );
        assert_eq!(
            cell.fg,
            classic_palette()[Zone::Z3.index()],
            "the Z3 segment was drawn after the Z1 segment"
        );
    }

    /// The chart block names itself, the BPM ticks keep the padded dashboard shape,
    /// and the legend carries all five zone entries in their palette colors.
    #[test]
    fn the_chart_shows_bpm_ticks_and_the_zone_legend() {
        let dataset = [(0.0, 110.0), (1.0, 112.0)];
        let chart = ZoneChart::new(&dataset, (100.0, 115.0, 130.0), boundaries_180());
        let mut buf = Buffer::empty(Rect::new(0, 0, 40, 12));
        chart.render(buf.area, &mut buf);
        let (legend, legend_area) = zone_legend(buf.area);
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
        for zone in [Zone::Z1, Zone::Z2, Zone::Z3, Zone::Z4, Zone::Z5] {
            assert!(
                content.contains(zone.name()),
                "the legend names {}: {content:?}",
                zone.name()
            );
        }

        // The legend is a vertical popup in the chart's top-right corner: one zone per
        // row, Z1 on top, the label one border plus one padding cell inside the popup.
        let label_x = legend_area.x + 2;
        for (i, color) in classic_palette().iter().enumerate() {
            let row = legend_area.y + 1 + u16::try_from(i).unwrap();
            assert_eq!(
                buf[(label_x, row)].fg,
                *color,
                "legend entry {} keeps its palette color on its own row",
                i + 1
            );
        }
        assert_eq!(
            legend_area.height, 7,
            "five zone rows plus two border rows: {legend_area:?}"
        );
        assert!(
            legend_area.width <= 8,
            "a vertical popup is as wide as its longest label plus its frame: \
             {legend_area:?}"
        );
        let second_row = (legend_area.x..legend_area.x + legend_area.width)
            .map(|x| buf[(x, legend_area.y + 2)].symbol())
            .collect::<String>();
        assert!(
            second_row.contains("Z2") && !second_row.contains("Z1"),
            "the legend lists one zone per row: {second_row:?}"
        );
    }

    /// Before the first reading there is nothing to connect: the chart keeps its frame
    /// and labels but paints no series.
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
        assert!(content.contains("Zones"), "the chart frame is still drawn");
    }
}
