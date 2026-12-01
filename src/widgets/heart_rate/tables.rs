use std::time::Duration;

use ratatui::{
    Frame,
    layout::{Constraint, Rect},
    style::{Color, Modifier, Style},
    widgets::{Block, Borders, Cell, Row, Table},
};

use crate::{
    app::App,
    heart_rate::BatteryLevel,
    widgets::theme,
    zones::{Zone, dim_palette},
};

use ratatui_macros::line;

/// The status table above the BPM+RR dashboard.
pub fn render_table(f: &mut Frame, area: Rect, app: &App) {
    f.render_widget(dashboard_table(app), area);
}

/// The same table above the zone screen: no RR column, because the zone screen shows no
/// RR anywhere, and the BPM cell painted in the current zone's color - the zone screen's
/// own readout of "how hard am I working".
pub fn render_zone_table(f: &mut Frame, area: Rect, app: &App) {
    f.render_widget(zone_table(app), area);
}

fn dashboard_table(app: &App) -> Table<'static> {
    status_table(
        app,
        true,
        Some(theme::FG_CHART_BPM),
        Some(theme::FG_CHART_RR),
    )
}

fn zone_table(app: &App) -> Table<'static> {
    let zone = app.current_zone.unwrap_or(Zone::Z1);
    status_table(app, false, Some(dim_palette()[zone.index()]), None)
}

/// `bpm_color` paints the Heart Rate cell; `rr_color` paints the RR cell.
/// `None` keeps the table's plain foreground.
fn status_table(
    app: &App,
    show_rr: bool,
    bpm_color: Option<Color>,
    rr_color: Option<Color>,
) -> Table<'static> {
    let mut rows: Vec<Row> = Vec::new();

    let mut headers = vec![line!["Heart Rate"]];
    if show_rr {
        headers.push(line!["RR (sec)"]);
    }
    headers.extend(vec![
        line!["Battery Level"],
        line!["Session High"],
        line!["Session Low"],
        line!["Session Avg"],
    ]);

    let heart_rate_status = &app.heart_rate_status;

    let battery_string: String = match heart_rate_status.battery_level {
        BatteryLevel::Unknown => "???".into(),
        BatteryLevel::NotReported => "N/A".into(),
        BatteryLevel::Level(level) => format!("{level}%"),
    };

    let battery_style = match heart_rate_status.battery_level {
        BatteryLevel::Unknown => Style::default().fg(theme::FG_ERROR),
        BatteryLevel::NotReported => Style::default().fg(theme::FG_WARNING),
        BatteryLevel::Level(level) => Style::default().fg(match level {
            0..=29 => theme::FG_ERROR,
            30..=59 => theme::FG_WARNING,
            60..=79 => theme::FG_OK_SOFT,
            _ => theme::FG_OK,
        }),
    };

    let time_format = if app.settings.tui.session_stats_use_12hr {
        "%-I:%M %p"
    } else {
        "%H:%M"
    };

    let rr_string = format!(
        "{:.3?}",
        heart_rate_status
            .rr_intervals
            .iter()
            .map(Duration::as_secs_f32)
            .collect::<Vec<f32>>()
    );
    let high_string = format!(
        "{:.0} BPM @ {}",
        app.session_high_bpm.0,
        app.session_high_bpm.1.format(time_format)
    );

    let low_string = format!(
        "{:.0} BPM @ {}",
        app.session_low_bpm.0,
        app.session_low_bpm.1.format(time_format)
    );

    let avg_string = format!(
        "{:.0} BPM / {:.0} (2m)",
        app.session_avg_bpm(),
        app.recent_avg_bpm()
    );

    let bpm_cell = Cell::from(heart_rate_status.heart_rate_bpm.to_string())
        .style(bpm_color.map_or_else(Style::default, |color| Style::default().fg(color)));
    let mut content = vec![bpm_cell];
    if show_rr {
        content.push(
            Cell::from(rr_string)
                .style(rr_color.map_or_else(Style::default, |c| Style::default().fg(c))),
        );
    }
    content.extend(vec![
        Cell::from(battery_string).style(battery_style),
        Cell::from(high_string),
        Cell::from(low_string),
        Cell::from(avg_string),
    ]);

    let mut constraints = vec![Constraint::Length(15)];
    if show_rr {
        constraints.push(Constraint::Length(20));
    }
    constraints.extend(vec![
        Constraint::Length(15),
        Constraint::Length(20),
        Constraint::Length(20),
        Constraint::Length(20),
    ]);

    rows.push(Row::new(headers).style(Style::default().add_modifier(Modifier::BOLD)));
    rows.push(Row::new(content));

    let title = app.http_url.as_ref().map_or_else(
        || String::from("Most Recent Data"),
        |http_url| format!("Most Recent Data | BPM at {http_url}"),
    );

    Table::new(rows, constraints)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(title)
                .border_style(Style::default().fg(theme::FG_FRAME)),
        )
        .row_highlight_style(Style::default().add_modifier(Modifier::BOLD))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::ZoneTheme;
    use crate::zones::dim_palette;
    use crate::{
        app::{AppRx, AppUpdate},
        args::TopLevelCmd,
        heart_rate::HeartRateStatus,
    };
    use ratatui::{buffer::Buffer, layout::Rect, widgets::Widget};

    /// Render one of the two table builders into a buffer: border row 0, header row 1,
    /// value row 2.
    fn render_table_widget(table: Table<'static>) -> Buffer {
        let area = Rect::new(0, 0, 110, 4);
        let mut buf = Buffer::empty(area);
        table.render(area, &mut buf);
        buf
    }

    fn dashboard_app(name: &str) -> App {
        let args = TopLevelCmd {
            config_override: Some(std::env::temp_dir().join(format!("hrlink-tables-{name}.toml"))),
            config_required: false,
            no_save: true,
            skip_prompts: true,
            subcommands: None,
        };
        let app = App::build(&args, Some(tokio_util::sync::CancellationToken::new()));
        assert_eq!(app.error_message, None);
        app
    }

    fn send_bpm(app: &mut App, bpm: u16) {
        let status = HeartRateStatus {
            heart_rate_bpm: bpm,
            ..HeartRateStatus::default()
        };
        app.app_handlers(AppRx::AppUpdate(AppUpdate::HeartRateStatus(status)));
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

    /// The first value cell of the rendered table: the BPM the screen reads.
    fn bpm_cell(buf: &Buffer) -> &ratatui::buffer::Cell {
        &buf[(1, 2)]
    }

    /// A 130 BPM reading at a 180 maximum paints the zone table's BPM cell Z3, while the
    /// BPM+RR table keeps its plain foreground and its RR column.
    #[test]
    fn the_zone_table_paints_the_bpm_in_the_current_zone_color() {
        let mut app = dashboard_app("zone-bpm-color");
        app.settings.zones.max_bpm = 180; // boundaries 108/126/144/162
        send_bpm(&mut app, 130);

        let zone_buf = render_table_widget(zone_table(&app));
        assert_eq!(
            bpm_cell(&zone_buf).fg,
            dim_palette()[Zone::Z3.index()],
            "the zone screen's BPM cell carries the Z3 color"
        );
        let content = buffer_content(&zone_buf);
        assert!(
            content.contains("130"),
            "the BPM cell reads 130: {content:?}"
        );
        assert!(
            !content.contains("RR (sec)"),
            "the zone table has no RR column: {content:?}"
        );

        let dashboard_buf = render_table_widget(dashboard_table(&app));
        assert_eq!(
            bpm_cell(&dashboard_buf).fg,
            theme::FG_CHART_BPM,
            "the BPM+RR table paints the BPM chart color, not a zone color"
        );
        assert!(
            buffer_content(&dashboard_buf).contains("RR (sec)"),
            "the BPM+RR table keeps its RR column"
        );
    }

    /// The zone screen's BPM cell is painted from the brightest (dim) palette even when the
    /// selected theme is not dim - the zone screen is fully theme-independent.
    #[test]
    fn the_zone_table_bpm_ignores_the_selected_theme() {
        let mut app = dashboard_app("zone-bpm-theme-independent");
        app.settings.zones.max_bpm = 180; // boundaries 108/126/144/162
        app.settings.zones.theme = ZoneTheme::Darkest;
        send_bpm(&mut app, 130);

        let zone_buf = render_table_widget(zone_table(&app));
        assert_eq!(
            bpm_cell(&zone_buf).fg,
            dim_palette()[Zone::Z3.index()],
            "the zone screen's BPM cell stays in the dim palette regardless of the theme"
        );
    }

    /// Before the first reading the zone table reads 0 in the Z1 color, and with no new
    /// reading the next frame renders the same table.
    #[test]
    fn before_the_first_reading_the_zone_table_reads_zero_in_z1() {
        let app = dashboard_app("pre-first-table");
        let first = render_table_widget(zone_table(&app));
        assert_eq!(
            bpm_cell(&first).fg,
            dim_palette()[Zone::Z1.index()],
            "a pre-first-reading 0 paints the Z1 color"
        );
        let content = buffer_content(&first);
        assert!(
            content.contains("Heart Rate"),
            "the table is drawn: {content:?}"
        );

        let second = render_table_widget(zone_table(&app));
        assert_eq!(
            buffer_content(&first),
            buffer_content(&second),
            "no new readings means no change on screen"
        );
    }
}
