use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
};

use crate::{
    app::App,
    settings::ViewMode,
    widgets::heart_rate::{charts::ChartType, charts::render_combined_chart, tables::render_table},
    widgets::zone_view::render_zone_view,
};

// TODO Ascii Heart Beat Animation

pub const CHART_BPM_MAX_ELEMENTS: usize = 120;
pub const CHART_RR_MAX_ELEMENTS: usize = 120;
pub const CHART_BPM_VERT_MARGIN: f64 = 3.0;
pub const CHART_RR_VERT_MARGIN: f64 = 0.1;

pub fn heart_rate_display(app: &App, frame: &mut Frame, area: Rect) {
    // The zone screen keeps the status table but replaces everything below it, so it
    // takes the area as a whole. The effective view follows `tui.view_mode` alone: the
    // zone bands can be off while this screen is shown.
    if app.effective_view() == ViewMode::Zones {
        render_zone_view(frame, area, app);
        return;
    }

    let vertical = Layout::vertical([Constraint::Min(4), Constraint::Percentage(100)]);
    let horizontal_shared = Layout::horizontal([Constraint::Percentage(100)]);
    let horizontal_split =
        Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]);
    let [status_area, bottom] = vertical.areas(area);
    let [bpm_history, rr_history] = horizontal_split.areas(bottom);
    let [shared_chart] = horizontal_shared.areas(bottom);

    render_table(frame, status_area, app);
    // The BPM chart is always visible — there is no runtime toggle to hide it. Only the
    // RR chart can be switched off, which collapses the layout to a single BPM chart.
    let rr_chart = app.settings.tui.chart_rr_enabled;
    let combined = app.settings.tui.charts_combine;

    if combined && rr_chart {
        render_combined_chart(frame, shared_chart, app, ChartType::Combined);
    } else if rr_chart {
        render_combined_chart(frame, bpm_history, app, ChartType::Bpm);
        render_combined_chart(frame, rr_history, app, ChartType::Rr);
    } else {
        render_combined_chart(frame, shared_chart, app, ChartType::Bpm);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::app::App;
    use crate::args::TopLevelCmd;
    use crate::heart_rate::HeartRateStatus;
    use crate::zones::{Zone, dim_palette};
    use ratatui::{
        Terminal,
        backend::{Backend, ClearType, WindowSize},
        layout::{Position, Size},
        style::Color,
    };
    use tokio_util::sync::CancellationToken;

    /// A backend that drops every draw command: the widgets render into the terminal's
    /// buffers, and `CompletedFrame` hands the result back for inspection.
    #[derive(Debug)]
    pub(crate) struct NullBackend {
        pub size: Size,
    }

    impl Backend for NullBackend {
        type Error = std::convert::Infallible;
        fn draw<'a, I>(&mut self, _content: I) -> Result<(), Self::Error>
        where
            I: Iterator<Item = (u16, u16, &'a ratatui::buffer::Cell)>,
        {
            Ok(())
        }
        fn hide_cursor(&mut self) -> Result<(), Self::Error> {
            Ok(())
        }
        fn show_cursor(&mut self) -> Result<(), Self::Error> {
            Ok(())
        }
        fn get_cursor_position(&mut self) -> Result<Position, Self::Error> {
            Ok(Position::new(0, 0))
        }
        fn set_cursor_position<P: Into<Position>>(
            &mut self,
            _position: P,
        ) -> Result<(), Self::Error> {
            Ok(())
        }
        fn clear(&mut self) -> Result<(), Self::Error> {
            Ok(())
        }
        fn clear_region(&mut self, _clear_type: ClearType) -> Result<(), Self::Error> {
            Ok(())
        }
        fn size(&self) -> Result<Size, Self::Error> {
            Ok(self.size)
        }
        fn window_size(&mut self) -> Result<WindowSize, Self::Error> {
            Ok(WindowSize {
                columns_rows: self.size,
                pixels: Size::new(0, 0),
            })
        }
        fn flush(&mut self) -> Result<(), Self::Error> {
            Ok(())
        }
    }

    pub(crate) fn dashboard_app(name: &str) -> App {
        let args = TopLevelCmd {
            config_override: Some(
                std::env::temp_dir().join(format!("hrlink-hrdisplay-test-{name}.toml")),
            ),
            config_required: false,
            no_save: true,
            skip_prompts: true,
            subcommands: None,
        };
        let app = App::build(&args, Some(CancellationToken::new()));
        assert_eq!(app.error_message, None);
        app
    }

    fn dashboard_content(app: &App) -> String {
        let backend = NullBackend {
            size: Size::new(100, 30),
        };
        let mut terminal = Terminal::new(backend).expect("a null backend never errors");
        let frame = terminal
            .draw(|f| {
                let area = f.area();
                heart_rate_display(app, f, area);
            })
            .expect("rendering never fails on the null backend");
        let buffer = frame.buffer;
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Renders the dashboard and returns the colors of the painted series cells in column
    /// order. Both charts paint samples and segments with the `Dot` marker, so a painted cell
    /// carries `•` and keeps the color of the dataset that painted it last.
    fn painted_series_colors(app: &App) -> Vec<Color> {
        let backend = NullBackend {
            size: Size::new(100, 30),
        };
        let mut terminal = Terminal::new(backend).expect("a null backend never errors");
        let frame = terminal
            .draw(|f| {
                let area = f.area();
                heart_rate_display(app, f, area);
            })
            .expect("rendering never fails on the null backend");
        let buffer = frame.buffer;
        (0..buffer.area.height)
            .flat_map(|y| (0..buffer.area.width).map(move |x| (x, y)))
            .filter(|(x, y)| buffer[(*x, *y)].symbol() == "•")
            .map(|(x, y)| buffer[(x, y)].fg)
            .collect()
    }

    /// The dashboard layout re-derives from the RR switch every frame: the BPM chart is
    /// always visible, and hiding RR collapses the layout to a single BPM chart.
    #[test]
    fn quick_toggles_change_which_charts_are_drawn() {
        let mut app = dashboard_app("layout-toggles");
        app.bpm_dataset = vec![(0.0, 100.0), (1.0, 110.0)];
        app.rr_dataset = vec![(0.0, 0.5), (1.0, 1.5)];
        // Fixed tick values: a 3-digit BPM and a 1-decimal RR, so the combined label
        // layout ("100  0.5 ") is observable in the rendered buffer.
        app.chart_low_bpm = 100.0;
        app.chart_high_bpm = 110.0;
        app.chart_mid_bpm = 105.0;
        app.chart_low_rr = 0.5;
        app.chart_high_rr = 1.5;
        app.chart_mid_rr = 1.0;
        app.settings.tui.chart_rr_enabled = true;
        app.settings.tui.charts_combine = true;

        let content = dashboard_content(&app);
        assert!(content.contains("Histogram"), "the combined chart is drawn");
        assert!(
            content.contains("100  0.5 "),
            "combined ticks keep the 3-column BPM, the fixed gap and a blank before \
             the axis, no brackets: {content:?}"
        );

        app.toggle_rr_chart();
        let content = dashboard_content(&app);
        assert!(content.contains("Histogram"), "the BPM chart remains");
        assert!(
            content.contains(" 100 "),
            "BPM-only ticks keep blanks at both edges: {content:?}"
        );
        assert!(
            !content.contains("0.5"),
            "hiding RR removes the series and its tick values: {content:?}"
        );

        // Split mode: two charts side by side; hiding RR leaves a single BPM chart.
        app.settings.tui.chart_rr_enabled = true;
        app.settings.tui.charts_combine = false;
        let content = dashboard_content(&app);
        assert_eq!(
            content.matches("Histogram").count(),
            2,
            "both split charts are drawn"
        );

        app.toggle_rr_chart();
        let content = dashboard_content(&app);
        assert_eq!(
            content.matches("Histogram").count(),
            1,
            "hiding RR leaves a single split chart: {content:?}"
        );
        assert!(
            content.contains("Most Recent Data"),
            "the status table stays on screen"
        );

        app.stop_http();
    }

    /// The zone view takes the whole dashboard area: the dashboard's status table (minus
    /// its RR column, its BPM cell painted by zone) above a zone-painted chart, and no RR
    /// anywhere - no series, labels, or legend entries. The BPM+RR screen and its tests
    /// are untouched on the way back.
    #[test]
    fn the_zone_view_replaces_the_dashboard_and_hides_rr() {
        let mut app = dashboard_app("zone-view");
        app.bpm_dataset = vec![(0.0, 100.0), (1.0, 110.0)];
        app.rr_dataset = vec![(0.0, 0.5), (1.0, 1.5)];
        app.chart_low_bpm = 100.0;
        app.chart_mid_bpm = 110.0;
        app.chart_high_bpm = 120.0;
        app.settings.tui.view_mode = ViewMode::Zones;

        let content = dashboard_content(&app);
        assert_eq!(
            content.matches("Heart Rate").count(),
            1,
            "only the status table names Heart Rate: the zone screen has no second \
             zone block: {content:?}"
        );
        assert!(content.contains("Zones"), "the zone chart is drawn");
        assert!(
            content.contains("Z1 ["),
            "the legend names the Z1 BPM range: {content:?}"
        );
        assert!(
            content.contains("Most Recent Data"),
            "the zone screen keeps the dashboard's status table"
        );
        for column in [
            "Battery Level",
            "Session High",
            "Session Low",
            "Session Avg",
        ] {
            assert!(
                content.contains(column),
                "the status table keeps the {column} column: {content:?}"
            );
        }
        assert!(!content.contains("RR"), "no RR text anywhere: {content:?}");
        assert!(
            !content.contains("Histogram"),
            "the BPM+RR charts are not drawn"
        );
        assert!(
            !content.contains("0.5"),
            "no RR values reach the zone view: {content:?}"
        );

        // The `v` toggle brings the BPM+RR screen back with its RR content intact.
        app.toggle_zone_view();
        let content = dashboard_content(&app);
        assert!(
            content.contains("RR"),
            "the BPM+RR view keeps its RR series and labels"
        );
        assert!(
            content.contains("RR (sec)"),
            "the status table's RR column is back on the BPM+RR view"
        );
        assert!(
            content.contains("Histogram"),
            "the dashboard charts are back"
        );
    }

    /// 6.4: activating the `tui.view_mode` row in the settings screen switches the
    /// dashboard content from the next frame, with nothing restarted.
    #[test]
    fn activating_the_view_mode_row_switches_the_rendered_screen() {
        use crate::app::SETTINGS_ROW_VIEW_MODE;
        let mut app = dashboard_app("view-mode-row");
        assert!(
            dashboard_content(&app).contains("Histogram"),
            "start on BPM+RR"
        );

        app.open_settings();
        app.settings_state.select(Some(SETTINGS_ROW_VIEW_MODE));
        app.activate_settings_row();
        app.close_settings();

        let content = dashboard_content(&app);
        assert!(
            content.contains("Zones"),
            "the zone screen renders after the row"
        );
        assert!(!content.contains("Histogram"), "the BPM+RR charts are gone");
    }

    /// The first accepted reading reaches the zone chart through the bounds the app derives
    /// for it (`append_to_history` -> `update_session_stats` -> the chart's `y_bounds`), so it
    /// is painted before a second reading exists to form a segment.
    #[test]
    fn the_first_accepted_reading_paints_a_point_on_the_zone_chart() {
        let mut app = dashboard_app("first-reading");
        app.settings.zones.enabled = true;
        app.settings.zones.max_bpm = 180; // boundaries 108/126/144/162
        app.settings.tui.view_mode = ViewMode::Zones;

        app.append_to_history(&HeartRateStatus {
            heart_rate_bpm: 130,
            ..HeartRateStatus::default()
        });
        assert_eq!(app.bpm_dataset.len(), 1, "one reading, nothing to connect");
        assert!(
            app.chart_high_bpm > app.chart_low_bpm,
            "the first reading opens a non-zero tick window: {}..{}",
            app.chart_low_bpm,
            app.chart_high_bpm
        );

        assert_eq!(
            painted_series_colors(&app),
            vec![dim_palette()[Zone::Z3.index()]],
            "the lone 130 BPM reading paints exactly one Z3 point"
        );
    }

    /// The RR chart toggle belongs to the BPM+RR screen: hiding it leaves the zone chart
    /// following every accepted reading, because the BPM dataset is built regardless of the
    /// `[tui]` RR switch.
    #[test]
    fn the_zone_chart_keeps_following_readings_when_rr_is_hidden() {
        let mut app = dashboard_app("zone-chart-rr-hidden");
        app.settings.zones.enabled = true;
        app.settings.zones.max_bpm = 180; // boundaries 108/126/144/162
        app.settings.tui.view_mode = ViewMode::Zones;
        app.settings.tui.chart_rr_enabled = false;

        for bpm in [130, 150] {
            app.append_to_history(&HeartRateStatus {
                heart_rate_bpm: bpm,
                ..HeartRateStatus::default()
            });
        }

        let content = dashboard_content(&app);
        assert!(content.contains("Zones"), "the zone chart is on screen");
        let colors = painted_series_colors(&app);
        assert!(
            !colors.is_empty(),
            "hiding the RR chart leaves the zone series painted: {content:?}"
        );
        assert!(
            colors.contains(&dim_palette()[Zone::Z4.index()]),
            "the 130 -> 150 segment carries the Z4 color of its higher endpoint"
        );
    }

    /// `v` and the settings row write the same `tui.view_mode`, so there is no second view
    /// state to reconcile: after `v` has switched the dashboard, activating the row drives the
    /// view from the next frame and the row's value is what the dashboard shows.
    #[test]
    fn the_view_mode_row_drives_the_view_after_v_switched_it() {
        use crate::app::SETTINGS_ROW_VIEW_MODE;
        let mut app = dashboard_app("view-row-after-v");
        app.toggle_zone_view();
        assert!(
            dashboard_content(&app).contains("Zones"),
            "`v` reached the zone view"
        );

        app.open_settings();
        app.settings_state.select(Some(SETTINGS_ROW_VIEW_MODE));
        app.activate_settings_row();
        let draft = app.settings_draft.as_ref().expect("the screen stays open");
        assert_eq!(
            draft.view_mode,
            ViewMode::BpmRr,
            "the row flipped the stored view back"
        );
        app.close_settings();

        let content = dashboard_content(&app);
        assert!(
            content.contains("Histogram"),
            "the row's view renders from the next frame"
        );
        assert!(!content.contains("Zones"), "no zone screen is left over");
    }
}
