use std::time::Duration;

use ratatui::{
    Frame,
    layout::{Constraint, Rect},
    style::{Modifier, Style},
    widgets::{Block, Borders, Cell, Row, Table},
};

use crate::{app::App, heart_rate::BatteryLevel, widgets::theme};

use ratatui_macros::line;

pub fn render_table(f: &mut Frame, area: Rect, app: &App) {
    let mut rows: Vec<Row> = Vec::new();

    let headers = vec![
        line!["Heart Rate"],
        line!["RR (sec)"],
        line!["Battery Level"],
        line!["Session High"],
        line!["Session Low"],
        line!["Session Avg"],
    ];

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

    let content = vec![
        Cell::from(heart_rate_status.heart_rate_bpm.to_string()),
        Cell::from(rr_string),
        Cell::from(battery_string).style(battery_style),
        Cell::from(high_string),
        Cell::from(low_string),
        Cell::from(avg_string),
    ];

    let constraints = vec![
        Constraint::Length(15),
        Constraint::Length(20),
        Constraint::Length(15),
        Constraint::Length(20),
        Constraint::Length(20),
        Constraint::Length(20),
    ];

    rows.push(Row::new(headers).style(Style::default().add_modifier(Modifier::BOLD)));
    rows.push(Row::new(content));

    let title = app.http_url.as_ref().map_or_else(
        || String::from("Most Recent Data"),
        |http_url| format!("Most Recent Data | BPM at {http_url}"),
    );

    let table = Table::new(rows.clone(), constraints)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(title)
                .border_style(Style::default().fg(theme::FG_FRAME)),
        )
        .row_highlight_style(Style::default().add_modifier(Modifier::BOLD));

    f.render_widget(table, area);
}
