use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::Span,
    widgets::{Block, Borders, Clear, Paragraph, Row, Table},
};

use crate::{
    app::{App, SettingsDraft},
    widgets::theme,
};

/// The editable settings slice: each row is `(key, current value, is toggle)`, in the
/// order the App methods address them by index.
pub fn settings_rows(draft: &SettingsDraft) -> Vec<(&'static str, String, bool)> {
    let toggle = |value: bool| (if value { "on" } else { "off" }).to_string();
    vec![
        ("http.enabled", toggle(draft.http_enabled), true),
        ("http.url", draft.http_url.clone(), false),
        (
            "tui.session_stats_use_12hr",
            toggle(draft.session_stats_use_12hr),
            true,
        ),
        (
            "tui.chart_bpm_enabled",
            toggle(draft.chart_bpm_enabled),
            true,
        ),
        ("tui.chart_rr_enabled", toggle(draft.chart_rr_enabled), true),
        ("tui.charts_combine", toggle(draft.charts_combine), true),
        (
            "tui.chart_rr_clamp_high",
            toggle(draft.chart_rr_clamp_high),
            true,
        ),
        (
            "tui.chart_rr_clamp_low",
            toggle(draft.chart_rr_clamp_low),
            true,
        ),
        ("tui.chart_rr_max", draft.chart_rr_max.to_string(), false),
    ]
}

/// Renders the settings list overlay. `[misc]`, `[ble]` and `[dummy]` keys are absent by
/// design: they are not editable in this slice.
pub fn render_settings(app: &mut App, f: &mut Frame, area: Rect) {
    let Some(draft) = app.settings_draft.as_ref() else {
        return;
    };
    let rows: Vec<Row> = settings_rows(draft)
        .into_iter()
        .map(|(key, value, is_toggle)| {
            let value_style = if is_toggle {
                if value == "on" {
                    Style::default().fg(theme::FG_OK)
                } else {
                    Style::default().fg(theme::FG_MUTED)
                }
            } else {
                Style::default().fg(theme::FG_VALUE)
            };
            Row::new(vec![
                key.to_string(),
                Span::styled(value, value_style).to_string(),
            ])
        })
        .collect();

    let table = Table::new(rows, [Constraint::Length(26), Constraint::Fill(1)])
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title("Settings (enter toggle/edit, esc close)"),
        )
        .row_highlight_style(Style::default().add_modifier(Modifier::REVERSED))
        .highlight_symbol(">> ");

    f.render_widget(Clear, area);
    f.render_stateful_widget(table, area, &mut app.settings_state);
}

/// Renders the text field overlay: a static `http://` label in front of the editable
/// value (the scheme is display, never part of the value), plus the inline apply error.
pub fn render_settings_input(app: &App, f: &mut Frame, area: Rect) {
    let row = app.settings_state.selected().unwrap_or(0);
    let is_url_row = row == crate::app::SETTINGS_ROW_HTTP_URL;

    let block = Block::default().borders(Borders::ALL).title(if is_url_row {
        " http.url (enter apply, esc cancel) "
    } else {
        " tui.chart_rr_max (enter apply, esc cancel) "
    });
    f.render_widget(Clear, area);
    f.render_widget(&block, area);
    let inner = block.inner(area);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Min(0)])
        .split(inner);
    let field_area = chunks[0];

    let (label_area, value_area) = if is_url_row {
        let split = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(8), Constraint::Fill(1)])
            .split(field_area);
        (Some(split[0]), split[1])
    } else {
        (None, field_area)
    };

    if let Some(label_area) = label_area {
        f.render_widget(
            Paragraph::new(Span::styled(
                "http://",
                Style::default().fg(theme::FG_MUTED),
            )),
            label_area,
        );
    }

    let width = value_area.width.max(1) as usize;
    let scroll = app.settings_input.visual_scroll(width);
    f.render_widget(
        Paragraph::new(app.settings_input.value().to_string()).scroll((0, scroll as u16)),
        value_area,
    );

    let visual = app.settings_input.visual_cursor();
    let column = u16::try_from(visual.max(scroll) - scroll).unwrap_or(u16::MAX);
    f.set_cursor_position((
        (value_area.x + column).min(value_area.right().saturating_sub(1)),
        value_area.y,
    ));

    if let Some(error) = app.settings_error.clone() {
        f.render_widget(
            Paragraph::new(error).style(Style::default().fg(theme::FG_ERROR)),
            chunks[1],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::SettingsDraft;

    /// 3.4: the listed rows are exactly the editable slice, and the deferred sections
    /// (`[misc]`, `[ble]`, `[dummy]`) are absent.
    #[test]
    fn listed_rows_are_exactly_the_editable_slice() {
        let draft = SettingsDraft {
            http_enabled: true,
            http_url: "127.0.0.1:62151/bpm".to_string(),
            session_stats_use_12hr: false,
            chart_bpm_enabled: true,
            chart_rr_enabled: false,
            charts_combine: true,
            chart_rr_clamp_high: false,
            chart_rr_clamp_low: false,
            chart_rr_max: 2.0,
        };
        let rows = settings_rows(&draft);
        let keys: Vec<&str> = rows.iter().map(|(key, _, _)| *key).collect();
        assert_eq!(
            keys,
            [
                "http.enabled",
                "http.url",
                "tui.session_stats_use_12hr",
                "tui.chart_bpm_enabled",
                "tui.chart_rr_enabled",
                "tui.charts_combine",
                "tui.chart_rr_clamp_high",
                "tui.chart_rr_clamp_low",
                "tui.chart_rr_max",
            ]
        );
        assert_eq!(rows.len(), crate::app::SETTINGS_ROWS);
        for deferred in ["misc", "ble", "dummy"] {
            assert!(
                !keys.iter().any(|key| key.starts_with(deferred)),
                "the deferred `{deferred}` keys must not be listed"
            );
        }
        assert_eq!(rows[0].1, "on");
        assert_eq!(rows[4].1, "off");
        assert_eq!(rows[1].1, draft.http_url);
        assert_eq!(rows[8].1, "2");
    }
}
