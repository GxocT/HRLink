use ratatui::{
    layout::{Constraint, HorizontalAlignment},
    style::Style,
    text::Line,
    widgets::{Cell, Row, Table},
};

use crate::settings::{ViewMode, ZoneTheme};
use crate::widgets::theme;

pub const SPINNER: [char; 4] = ['|', '/', '-', '\\'];

/// Creates a table with information about potential actions.
/// Every column is exactly as wide as the text it shows and columns sit one space
/// apart, so the spacing never shifts with the hint wording.
pub fn action_bar(
    scan_paused: bool,
    is_loading_characteristics: bool,
    frame_count: usize,
) -> Table<'static> {
    let index_slow = (frame_count / 2) % SPINNER.len();
    let index = frame_count % SPINNER.len();
    let hints = vec![
        "[q → exit]".to_string(),
        "[up/down → navigate]".to_string(),
        "[enter → open/close]".to_string(),
        if scan_paused {
            "[s → start scan]".to_string()
        } else {
            format!("[s → stop scan {}]", SPINNER[index_slow])
        },
        if is_loading_characteristics {
            format!("[c → connecting... {}]", SPINNER[index])
        } else {
            "[c → characteristics]".to_string()
        },
        "[o → settings]".to_string(),
    ];
    let mut widths: Vec<Constraint> = hints
        .iter()
        .map(|hint| Constraint::Length(hint.chars().count() as u16))
        .collect();
    widths.push(Constraint::Fill(1));
    let mut cells: Vec<Cell> = hints.into_iter().map(Cell::from).collect();
    cells.push(Cell::from(
        Line::from(env!("CARGO_PKG_VERSION")).alignment(HorizontalAlignment::Right),
    ));
    let info_rows = vec![Row::new(cells).style(Style::default().fg(theme::FG_MUTED))];

    Table::new(info_rows, widths).column_spacing(1)
}

/// The bottom hint row of the heart rate dashboard: the keys that actually work there
/// (`q`/`s`/`c` belong to the device list, not this screen), the chart quick toggles
/// naming the action they currently perform on the BPM+RR screen only (the zone screen
/// has no chart toggles to offer), the view switch naming its target while zones are
/// enabled (`zones_view` is the effective view, `None` with zones off), and the version,
/// which keeps its place at the right edge because these hints always leave room for it.
pub fn dashboard_action_bar(
    bpm_visible: bool,
    rr_visible: bool,
    zones_view: Option<ViewMode>,
    zones_enabled: bool,
    zone_theme: ZoneTheme,
) -> Table<'static> {
    let mut hints = vec!["[ctrl+c → exit]".to_string(), "[o → settings]".to_string()];
    if !matches!(zones_view, Some(ViewMode::Zones)) {
        hints.push(if bpm_visible {
            "[b → hide BPM]".to_string()
        } else {
            "[b → show BPM]".to_string()
        });
        hints.push(if rr_visible {
            "[r → hide RR]".to_string()
        } else {
            "[r → show RR]".to_string()
        });
    }
    if let Some(view) = zones_view {
        hints.push(if zones_enabled {
            "[z → zones bg off]".to_string()
        } else {
            "[z → zones bg on]".to_string()
        });
        if zones_enabled {
            hints.push(format!("[t → {}]", zone_theme.next().name()));
        }
        hints.push(if view == ViewMode::Zones {
            "[v → BPM+RR]".to_string()
        } else {
            "[v → zones]".to_string()
        });
    }
    let mut widths: Vec<Constraint> = hints
        .iter()
        .map(|hint| Constraint::Length(hint.chars().count() as u16))
        .collect();
    widths.push(Constraint::Fill(1));
    let mut cells: Vec<Cell> = hints.into_iter().map(Cell::from).collect();
    cells.push(Cell::from(
        Line::from(env!("CARGO_PKG_VERSION")).alignment(HorizontalAlignment::Right),
    ));
    let info_rows = vec![Row::new(cells).style(Style::default().fg(theme::FG_MUTED))];

    Table::new(info_rows, widths).column_spacing(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::buffer::Buffer;
    use ratatui::layout::Rect;
    use ratatui::widgets::Widget;

    fn render_line(widget: Table<'static>, width: u16) -> String {
        let area = Rect::new(0, 0, width, 1);
        let mut buffer = Buffer::empty(area);
        widget.render(area, &mut buffer);
        (0..area.width)
            .map(|x| buffer[(x, 0)].symbol().to_string())
            .collect::<String>()
    }

    /// The device-list hint row separates every hint by exactly one space and right-aligns
    /// the version like the dashboard row does.
    #[test]
    fn action_bar_hints_are_single_spaced_and_the_version_is_right_aligned() {
        let rendered = render_line(action_bar(false, false, 0), 130);
        let expected = format!(
            "[q → exit] [up/down → navigate] [enter → open/close] [s → stop scan |] \
             [c → characteristics] [o → settings]{:>23}",
            env!("CARGO_PKG_VERSION")
        );
        assert_eq!(rendered.trim_end(), expected);
    }

    /// The dashboard hint row advertises exactly the keys that work on that screen,
    /// with exit first - its exit key is Ctrl+C, not the device list's `q`.
    #[test]
    fn dashboard_bar_hints_the_settings_key_and_version() {
        let rendered = render_line(dashboard_action_bar(true, true, None, false, ZoneTheme::Classic), 80);
        assert!(
            rendered.contains("[ctrl+c → exit]"),
            "rendered: {rendered:?}"
        );
        assert!(
            rendered.contains("[o → settings]"),
            "rendered: {rendered:?}"
        );
        assert!(
            rendered.contains(env!("CARGO_PKG_VERSION")),
            "rendered: {rendered:?}"
        );
        assert!(
            rendered.find("[ctrl+c → exit]").unwrap() < rendered.find("[o → settings]").unwrap(),
            "exit must be hinted before settings: {rendered:?}"
        );
        assert!(
            !rendered.contains("[q →"),
            "the dashboard must not hint the device-list quit key: {rendered:?}"
        );
    }

    /// The chart-toggle hints name the action the key currently performs, and the
    /// version stays at the right edge in both states.
    #[test]
    fn dashboard_toggle_hints_flip_with_chart_visibility() {
        let shown = render_line(dashboard_action_bar(true, true, None, false, ZoneTheme::Classic), 80);
        let hidden = render_line(dashboard_action_bar(false, false, None, false, ZoneTheme::Classic), 80);
        assert!(
            shown.contains("[b → hide BPM]") && shown.contains("[r → hide RR]"),
            "visible charts are hinted to be hidden: {shown:?}"
        );
        assert!(
            hidden.contains("[b → show BPM]") && hidden.contains("[r → show RR]"),
            "hidden charts are hinted to be shown: {hidden:?}"
        );
        assert!(
            !hidden.contains("hide"),
            "no stale hide hint while the charts are hidden: {hidden:?}"
        );
        for rendered in [&shown, &hidden] {
            assert!(
                rendered.trim_end().ends_with(env!("CARGO_PKG_VERSION")),
                "the version must stay right-aligned: {rendered:?}"
            );
        }
    }

    /// The view switch is hinted by its target: the zones view from the BPM+RR screen
    /// and back from the zones screen, and the hint disappears with zones disabled.
    #[test]
    fn dashboard_hints_the_view_switch_by_its_target() {
        let bpm_view = render_line(dashboard_action_bar(true, true, Some(ViewMode::BpmRr), true, ZoneTheme::Classic), 120);
        assert!(
            bpm_view.contains("[v → zones]"),
            "the BPM+RR view hints the switch to zones: {bpm_view:?}"
        );

        let zone_view = render_line(dashboard_action_bar(true, true, Some(ViewMode::Zones), true, ZoneTheme::Classic), 120);
        assert!(
            zone_view.contains("[v → BPM+RR]"),
            "the zone view hints the switch back: {zone_view:?}"
        );
        assert!(
            !bpm_view.contains("BPM+RR]"),
            "the target hint never names the view the user is on: {bpm_view:?}"
        );
        assert!(
            bpm_view.contains("[b → hide BPM]") && bpm_view.contains("[r → hide RR]"),
            "the BPM+RR view hints its chart toggles: {bpm_view:?}"
        );
        assert!(
            !zone_view.contains("[b →") && !zone_view.contains("[r →"),
            "the zone view has no chart toggle to hint: {zone_view:?}"
        );

        let zones_off = render_line(dashboard_action_bar(true, true, None, false, ZoneTheme::Classic), 120);
        assert!(
            !zones_off.contains("[v →"),
            "no view hint while zones are disabled: {zones_off:?}"
        );
    }
}
