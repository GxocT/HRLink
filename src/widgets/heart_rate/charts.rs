use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style, Stylize},
    symbols,
    text::Line,
    widgets::{Axis, Block, Borders, Chart, Clear, Dataset, GraphType, Padding, Paragraph, Wrap},
};

use ratatui_macros::{line, span};

use crate::{
    app::App,
    widgets::heart_rate_display::{CHART_BPM_MAX_ELEMENTS, CHART_RR_MAX_ELEMENTS},
    widgets::theme,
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

fn bpm_rr_legend(chart_type: &ChartType, graph_area: Rect) -> (Paragraph<'_>, Rect) {
    let text = match chart_type {
        ChartType::Combined => {
            vec![
                line![span!(theme::FG_CHART_BPM; "BPM")],
                line![span!(theme::FG_CHART_RR; "(RR)")],
            ]
        }
        ChartType::Bpm => {
            vec![line![span!(theme::FG_CHART_BPM; "BPM")]]
        }
        ChartType::Rr => {
            vec![line![span!(theme::FG_CHART_RR; "(RR)")]]
        }
    };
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

fn styled_label(bpm: f64, rr: f64, chart_type: &ChartType, allow_space: bool) -> Line<'_> {
    let bpm_label_style = (theme::FG_CHART_BPM_LABEL, Modifier::BOLD);
    let rr_label_style = (theme::FG_CHART_RR_LABEL, Modifier::BOLD);
    let rr = format!("({rr:.1})");
    // Not a fan of this, need to ask Ratatui peeps
    let spaces = if allow_space && bpm <= 99.0 {
        "  "
    } else {
        " "
    };

    match chart_type {
        ChartType::Combined => {
            line![
                span!(bpm_label_style; bpm),
                spaces,
                span!(rr_label_style; rr),
            ]
        }
        ChartType::Bpm => {
            line![span!(bpm_label_style; bpm)]
        }
        ChartType::Rr => {
            line![span!(rr_label_style; rr)]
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
                .name("(RR)")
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

    let allow_space = bpm_bounds[0] <= 99.0 && bpm_bounds[1] >= 100.0;

    let labels = vec![
        styled_label(bpm_bounds[0], rr_bounds[0], &chart_type, allow_space),
        styled_label(mid_bpm, mid_rr, &chart_type, allow_space),
        styled_label(bpm_bounds[1], rr_bounds[1], &chart_type, allow_space),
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
    // Temporarily making our own legend while we wait for Ratatui issue #1290 (https://github.com/ratatui-org/ratatui/issues/1290)
    // to allow us to change order of legend elements
    let (legend, legend_area) = bpm_rr_legend(&chart_type, area);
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
        let (legend, area) = bpm_rr_legend(&ChartType::Bpm, Rect::new(0, 0, 60, 20));
        let mut buffer = Buffer::empty(area);
        legend.render(area, &mut buffer);

        assert_eq!(area.width, 7, "two border cells plus two padding cells around the 3-char label");
        assert_eq!(buffer[(area.x, 2)].symbol(), "│", "left border");
        assert_eq!(
            buffer[(area.x + 1, 2)].symbol(),
            " ",
            "the cell between the border and the label stays blank"
        );
        assert_eq!(buffer[(area.x + 2, 2)].symbol(), "B", "the label starts one cell in");
        assert_eq!(buffer[(area.x + 4, 2)].symbol(), "M", "the label ends before the padding");
        assert_eq!(buffer[(area.x + 5, 2)].symbol(), " ", "right padding");
        assert_eq!(buffer[(area.x + 6, 2)].symbol(), "│", "right border");
    }

    /// The combined legend sizes itself to the longer `(RR)` label and keeps the padding.
    #[test]
    fn combined_legend_keeps_padding_around_the_longer_label() {
        let (legend, area) = bpm_rr_legend(&ChartType::Combined, Rect::new(0, 0, 60, 20));
        let mut buffer = Buffer::empty(area);
        legend.render(area, &mut buffer);

        assert_eq!(area.width, 8, "four chars of label plus two border and two padding cells");
        assert_eq!(buffer[(area.x + 1, 2)].symbol(), " ", "left padding on the BPM line");
        assert_eq!(buffer[(area.x + 2, 2)].symbol(), "B", "the BPM label starts one cell in");
        assert_eq!(buffer[(area.x + 1, 3)].symbol(), " ", "left padding on the RR line");
        assert_eq!(buffer[(area.x + 2, 3)].symbol(), "(", "the (RR) label starts one cell in");
        assert_eq!(buffer[(area.x + 6, 3)].symbol(), " ", "right padding");
        assert_eq!(buffer[(area.x + 7, 3)].symbol(), "│", "right border");
    }
}
