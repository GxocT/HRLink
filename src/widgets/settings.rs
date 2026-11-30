use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph, Row, Table, Wrap},
};

use crate::{
    app::{App, SETTINGS_ROW_HTTP_URL, SETTINGS_ROW_ZONES_MAX_BPM, SettingsDraft},
    settings::{ZONE_MAX_BPM_RANGE, ZoneTheme},
    widgets::theme,
    zones::{Boundaries, Zone, palette},
};

/// The editable settings slice: each row is `(key, current value, is toggle)`, in the
/// order the App methods address them by index. `zones.theme` stays absent: with one
/// theme there is nothing to choose.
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
        ("zones.enabled", toggle(draft.zones_enabled), true),
        ("zones.max_bpm", draft.zones_max_bpm.to_string(), false),
        ("tui.view_mode", draft.view_mode.as_str().to_string(), false),
    ]
}

/// The maximum BPM the zone preview follows: a valid value typed into the open
/// `zones.max_bpm` field wins while it is being edited, and anything else (invalid,
/// out of range, or the field closed) keeps the draft's committed maximum.
fn preview_max_bpm(max_field_open: bool, typed: &str, draft_max: u16) -> u16 {
    let typed_max = typed
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|value| ZONE_MAX_BPM_RANGE.contains(value));
    match (max_field_open, typed_max) {
        (true, Some(parsed)) => parsed,
        _ => draft_max,
    }
}

/// The preview's two lines: the four computed zone boundaries of the shown maximum,
/// then the five zone colors as named swatches. The preview is display only: no row
/// activates it.
fn preview_lines(max_bpm: u16, zone_theme: ZoneTheme) -> Vec<Line<'static>> {
    let boundaries = Boundaries::from_max_bpm(max_bpm);
    let bounds_text = boundaries
        .lower_bounds()
        .iter()
        .map(|bound| format!("{bound:.0}"))
        .collect::<Vec<_>>()
        .join(" / ");
    let bounds_line = Line::from(vec![
        Span::styled("Z2..Z5 start at: ", Style::default().fg(theme::FG_MUTED)),
        Span::raw(bounds_text),
    ]);

    let palette = palette(zone_theme.index());
    let mut swatches: Vec<Span<'static>> = vec![Span::styled(
        "colors: ",
        Style::default().fg(theme::FG_MUTED),
    )];
    for (i, zone) in [Zone::Z1, Zone::Z2, Zone::Z3, Zone::Z4, Zone::Z5]
        .into_iter()
        .enumerate()
    {
        if i > 0 {
            swatches.push(Span::raw(" "));
        }
        swatches.push(Span::styled(
            format!("{}\u{2588}\u{2588}", zone.name()),
            Style::default().fg(palette[zone.index()]),
        ));
    }
    vec![bounds_line, Line::from(swatches)]
}

/// Renders the settings list overlay with the non-editable zone preview below it.
/// `[misc]`, `[ble]` and `[dummy]` keys are absent by design: they are not editable in
/// this slice.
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

    // The zone preview sits under the list: the draft's boundaries and colors, tracking
    // the typed value while the `zones.max_bpm` field is open.
    let max_field_open = app.sub_state == crate::app::SubState::SettingsEdit
        && app.settings_state.selected() == Some(SETTINGS_ROW_ZONES_MAX_BPM);
    let preview_max = preview_max_bpm(
        max_field_open,
        app.settings_input.value(),
        draft.zones_max_bpm,
    );
    let preview = Paragraph::new(preview_lines(preview_max, app.settings.zones.theme))
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title("Zones (preview)")
                .border_style(Style::default().fg(theme::FG_FRAME)),
        )
        .wrap(Wrap { trim: true });

    let [list_area, preview_area] =
        Layout::vertical([Constraint::Min(0), Constraint::Length(4)]).areas(area);
    f.render_widget(Clear, area);
    f.render_stateful_widget(table, list_area, &mut app.settings_state);
    f.render_widget(preview, preview_area);
}

/// Renders the text field overlay: a static `http://` label in front of the editable
/// address (the scheme is display, never part of the value), plus the inline apply error.
pub fn render_settings_input(app: &App, f: &mut Frame, area: Rect) {
    let row = app.settings_state.selected().unwrap_or(0);
    let is_url_row = row == SETTINGS_ROW_HTTP_URL;

    let block = Block::default().borders(Borders::ALL).title(match row {
        SETTINGS_ROW_HTTP_URL => " http.url (enter apply, esc cancel) ",
        SETTINGS_ROW_ZONES_MAX_BPM => " zones.max_bpm (enter apply, esc cancel) ",
        _ => " tui.chart_rr_max (enter apply, esc cancel) ",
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
    use crate::zones::dim_palette;

    fn sample_draft() -> SettingsDraft {
        SettingsDraft {
            http_enabled: true,
            http_url: "127.0.0.1:62151/bpm".to_string(),
            session_stats_use_12hr: false,
            chart_bpm_enabled: true,
            chart_rr_enabled: false,
            charts_combine: true,
            chart_rr_clamp_high: false,
            chart_rr_clamp_low: false,
            chart_rr_max: 2.0,
            zones_enabled: true,
            zones_max_bpm: 180,
            view_mode: crate::settings::ViewMode::BpmRr,
        }
    }

    /// 3.4/6.1: the listed rows are exactly the editable slice; the deferred sections
    /// (`[misc]`, `[ble]`, `[dummy]`) and the lone-valued `zones.theme` are absent.
    #[test]
    fn listed_rows_are_exactly_the_editable_slice() {
        let draft = sample_draft();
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
                "zones.enabled",
                "zones.max_bpm",
                "tui.view_mode",
            ]
        );
        assert_eq!(rows.len(), crate::app::SETTINGS_ROWS);
        for deferred in ["misc", "ble", "dummy"] {
            assert!(
                !keys.iter().any(|key| key.starts_with(deferred)),
                "the deferred `{deferred}` keys must not be listed"
            );
        }
        assert!(!keys.contains(&"zones.theme"));
        assert_eq!(rows[0].1, "on");
        assert_eq!(rows[4].1, "off");
        assert_eq!(rows[1].1, draft.http_url);
        assert_eq!(rows[8].1, "2");
        assert_eq!(rows[9].1, "on");
        assert_eq!(rows[10].1, "180");
        assert_eq!(rows[11].1, "bpm_rr");
    }

    /// 6.3: the preview names the four boundaries of the shown maximum and all five
    /// zone colors, each swatch painted in its palette color.
    #[test]
    fn the_preview_names_boundaries_and_five_zone_swatches() {
        let lines = preview_lines(180, ZoneTheme::Dim);
        let text: String = lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.content.to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("108 / 126 / 144 / 162"),
            "a 180 maximum names its boundaries: {text}"
        );
        for zone in [Zone::Z1, Zone::Z2, Zone::Z3, Zone::Z4, Zone::Z5] {
            assert!(
                text.contains(zone.name()),
                "the preview names {}: {text}",
                zone.name()
            );
        }

        let palette = dim_palette();
        for (i, zone) in [Zone::Z1, Zone::Z2, Zone::Z3, Zone::Z4, Zone::Z5]
            .into_iter()
            .enumerate()
        {
            let swatch = &lines[1].spans[i * 2 + 1];
            assert_eq!(
                swatch.style.fg,
                Some(palette[zone.index()]),
                "the {} swatch keeps its palette color",
                zone.name()
            );
            assert!(
                swatch.content.to_string().contains('\u{2588}'),
                "the swatch is a block glyph"
            );
        }
    }

    /// 6.3: while the max field is open a valid typed value drives the preview; an
    /// invalid or out-of-range value, or a closed field, keeps the draft maximum.
    #[test]
    fn the_preview_follows_a_valid_typed_maximum() {
        assert_eq!(preview_max_bpm(true, "200", 190), 200);
        assert_eq!(preview_max_bpm(true, " 175 ", 190), 175);
        assert_eq!(
            preview_max_bpm(true, "300", 190),
            190,
            "out of range keeps the draft"
        );
        assert_eq!(
            preview_max_bpm(true, "nope", 190),
            190,
            "unparseable keeps the draft"
        );
        assert_eq!(
            preview_max_bpm(true, "", 190),
            190,
            "an empty field keeps the draft"
        );
        assert_eq!(
            preview_max_bpm(false, "200", 190),
            190,
            "a closed field keeps the draft"
        );
    }
}
