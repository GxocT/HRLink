//! The zone screen's status area: the current BPM painted in its zone color and the
//! Z1..Z5 strip with the current zone's block highlighted. The values come straight
//! from the app's last accepted reading, so the screen freezes with the source.

use ratatui::{
    Frame,
    layout::Rect,
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph},
};

use crate::{
    app::App,
    widgets::theme,
    zones::{Zone, classic_palette},
};

/// The Z1..Z5 indicator: every block sits in its palette color when it is the current
/// zone (bold, painted in that zone's color), and muted gray otherwise.
fn zone_strip(current: Zone) -> Line<'static> {
    let palette = classic_palette();
    let mut spans: Vec<Span<'static>> = Vec::new();
    for (i, zone) in [Zone::Z1, Zone::Z2, Zone::Z3, Zone::Z4, Zone::Z5]
        .into_iter()
        .enumerate()
    {
        if i > 0 {
            spans.push(Span::raw(" "));
        }
        let style = if zone == current {
            Style::default()
                .fg(palette[zone.index()])
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme::FG_MUTED)
        };
        spans.push(Span::styled(format!("[{}]", zone.name()), style));
    }
    Line::from(spans)
}

/// The status block itself: the BPM number painted in the current zone's color above
/// the zone strip. A `None` zone (zones switched off at runtime) reads as Z1.
fn zone_status_paragraph(app: &App) -> Paragraph<'static> {
    let zone = app.current_zone.unwrap_or(Zone::Z1);
    let palette = classic_palette();
    let bpm_line = Line::from(vec![
        Span::styled("BPM ", Style::default().fg(theme::FG_MUTED)),
        Span::styled(
            app.heart_rate_status.heart_rate_bpm.to_string(),
            Style::default()
                .fg(palette[zone.index()])
                .add_modifier(Modifier::BOLD),
        ),
    ]);
    Paragraph::new(vec![bpm_line, zone_strip(zone)]).block(
        Block::default()
            .borders(Borders::ALL)
            .title("Heart Rate")
            .border_style(Style::default().fg(theme::FG_FRAME)),
    )
}

pub fn render_zone_status(f: &mut Frame, area: Rect, app: &App) {
    f.render_widget(zone_status_paragraph(app), area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        app::{AppRx, AppUpdate},
        heart_rate::HeartRateStatus,
    };
    use ratatui::{buffer::Buffer, layout::Rect, widgets::Widget};

    /// Render the status block into a small buffer.
    fn render_status(app: &App) -> Buffer {
        let area = Rect::new(0, 0, 40, 4);
        let mut buf = Buffer::empty(area);
        zone_status_paragraph(app).render(area, &mut buf);
        buf
    }

    fn dashboard_app(name: &str) -> App {
        let args = crate::args::TopLevelCmd {
            config_override: Some(
                std::env::temp_dir().join(format!("hrlink-zonestatus-test-{name}.toml")),
            ),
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

    /// Buffer text as rows joined with newlines.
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

    /// The color the strip and the number paint for a zone.
    fn zone_color(zone: Zone) -> ratatui::style::Color {
        classic_palette()[zone.index()]
    }

    /// A 130 BPM reading at a 180 maximum paints the number and the Z3 block in the
    /// Z3 color, and leaves the other zone blocks muted.
    #[test]
    fn a_z3_reading_paints_its_number_and_block() {
        let mut app = dashboard_app("z3-status");
        app.settings.zones.max_bpm = 180; // boundaries 108/126/144/162
        send_bpm(&mut app, 130);
        let buf = render_status(&app);
        let content = buffer_content(&buf);
        assert!(
            content.contains("130"),
            "the BPM number reads 130: {content:?}"
        );
        assert!(content.contains("[Z3]"), "the strip names Z3: {content:?}");

        // The number is painted Z3: the digit '3' of "130" sits inside the Z3 color.
        let number_cell = (0..buf.area.width)
            .map(|x| &buf[(x, 1)])
            .find(|cell| cell.symbol() == "3")
            .expect("the number 130 is rendered");
        assert_eq!(
            number_cell.fg,
            zone_color(Zone::Z3),
            "the number is Z3-painted"
        );

        let strip: Vec<&ratatui::buffer::Cell> =
            (0..buf.area.width).map(|x| &buf[(x, 2)]).collect();
        let z3 = zone_color(Zone::Z3);
        assert_eq!(
            strip
                .iter()
                .filter(|cell| cell.symbol() == "[" && cell.fg == z3)
                .count(),
            1,
            "the Z3 block opens in the Z3 color"
        );
        assert_eq!(
            strip
                .iter()
                .filter(|cell| cell.symbol() == "]" && cell.fg == z3)
                .count(),
            1,
            "the Z3 block closes in the Z3 color"
        );
        let first_open = strip
            .iter()
            .find(|cell| cell.symbol() == "[")
            .expect("the strip opens with Z1's bracket");
        assert_eq!(
            first_open.fg,
            theme::FG_MUTED,
            "a non-current zone block is muted"
        );
    }

    /// Before the first reading the screen reads 0 in the Z1 color with Z1 highlighted.
    #[test]
    fn before_the_first_reading_the_screen_reads_zero_in_z1() {
        let app = dashboard_app("pre-first-status");
        let buf = render_status(&app);
        let content = buffer_content(&buf);
        assert!(content.contains("BPM 0"), "the number reads 0: {content:?}");
        assert!(
            content.contains("[Z1]"),
            "Z1 is the current zone: {content:?}"
        );
        let zero_cell = (0..buf.area.width)
            .map(|x| &buf[(x, 1)])
            .find(|cell| cell.symbol() == "0")
            .expect("the number 0 is rendered");
        assert_eq!(
            zero_cell.fg,
            zone_color(Zone::Z1),
            "a pre-first-reading 0 paints the Z1 color"
        );
        let z1_bracket = (0..buf.area.width)
            .map(|x| &buf[(x, 2)])
            .find(|cell| cell.symbol() == "[" && cell.fg == zone_color(Zone::Z1))
            .expect("Z1's bracket painted in the Z1 color");
        assert!(
            z1_bracket.modifier.contains(Modifier::BOLD),
            "the current zone's block is bold"
        );
    }

    /// The screen freezes with the source: with no new reading arriving, the next
    /// frame renders the very same buffer.
    #[test]
    fn the_status_keeps_its_last_values_between_frames() {
        let mut app = dashboard_app("freeze-status");
        send_bpm(&mut app, 150);
        let first = buffer_content(&render_status(&app));
        let second = buffer_content(&render_status(&app));
        assert_eq!(first, second, "no new readings means no change on screen");
    }
}
