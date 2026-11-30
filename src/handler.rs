use std::sync::atomic::Ordering;

use crate::app::{App, ErrorPopup, SubState};
use crate::settings::ViewMode;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tui_input::backend::crossterm::EventHandler;

use tracing::{debug, error};

/// Handles the key events and updates the state of [`App`].
pub fn handle_key_events(app: &mut App, key_event: KeyEvent) {
    // Special keys
    match key_event.code {
        KeyCode::Char('c' | 'C') if key_event.modifiers == KeyModifiers::CONTROL => {
            app.cancel_app.cancel();
            return;
        }
        _ => {}
    }

    // While a settings text field is active, everything except apply/cancel/quit is text:
    // screen keys like `q`, `s` or `o` must land in the buffer instead of firing.
    if app.sub_state == SubState::SettingsEdit {
        match key_event.code {
            KeyCode::Esc => app.cancel_settings_field(),
            KeyCode::Enter => app.apply_settings_field(),
            _ => {
                app.settings_input
                    .handle_event(&crossterm::event::Event::Key(key_event));
            }
        }
        return;
    }

    // The settings list owns its own navigation while it is open.
    if app.sub_state == SubState::SettingsView {
        match key_event.code {
            KeyCode::Esc | KeyCode::Char('o') => app.close_settings(),
            KeyCode::Enter | KeyCode::Char(' ') => app.activate_settings_row(),
            KeyCode::Down | KeyCode::Char('j') => app.scroll_down(),
            KeyCode::Up | KeyCode::Char('k') => app.scroll_up(),
            _ => {}
        }
        return;
    }

    // Regardless of States
    match key_event.code {
        KeyCode::Enter => {
            app.enter_pressed();
        }
        KeyCode::Down => {
            app.scroll_down();
        }
        KeyCode::Up => {
            app.scroll_up();
        }
        _ => {}
    }

    match key_event.code {
        KeyCode::Char('e') if app.is_idle_on_ble_selection() => {
            app.error_message = Some(ErrorPopup::UserMustDismiss(
                "This is a test error message".to_string(),
            ));
            error!("This is a test error message");
        }
        KeyCode::Char('q') if app.is_idle_on_ble_selection() => {
            app.cancel_app.cancel();
        }
        KeyCode::Char('c' | 'C') if app.is_idle_on_ble_selection() => {
            app.connect_for_characteristics();
        }
        KeyCode::Char('s') if app.is_idle_on_ble_selection() => {
            let current_state = app.ble_scan_paused.load(Ordering::SeqCst);
            app.ble_scan_paused.store(!current_state, Ordering::SeqCst);
            debug!("(S) Pausing BLE scan");
        }
        KeyCode::Char('o') if app.is_idle_on_ble_selection() || app.is_on_dashboard() => {
            app.open_settings();
        }
        // `b`/`r` toggle the BPM+RR view's charts, so they only fire while that view is
        // on screen: on the zone screen, which shows no RR and no chart toggles, they are
        // inert, matching the hint line that does not name them there.
        KeyCode::Char('b') if app.is_on_dashboard() && app.effective_view() == ViewMode::BpmRr => {
            app.toggle_bpm_chart();
        }
        KeyCode::Char('r') if app.is_on_dashboard() && app.effective_view() == ViewMode::BpmRr => {
            app.toggle_rr_chart();
        }
        KeyCode::Char('z') if app.is_on_dashboard() => {
            app.toggle_zone_bg();
        }
        KeyCode::Char('t') if app.is_on_dashboard() && app.settings.zones.enabled => {
            app.cycle_zone_theme();
        }
        KeyCode::Char('v') if app.is_on_dashboard() => {
            app.toggle_zone_view();
        }
        KeyCode::Char('j') => {
            app.scroll_down();
        }
        KeyCode::Char('k') => {
            app.scroll_up();
        }
        // Other handlers you could add here.
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::AppView;
    use crate::args::TopLevelCmd;
    use tokio_util::sync::CancellationToken;
    use tui_input::Input;

    /// A state-machine-only `App` on the device-selection screen (see the `App` tests).
    fn idle_app(name: &str) -> App {
        let args = TopLevelCmd {
            config_override: Some(
                std::env::temp_dir().join(format!("hrlink-key-test-{name}.toml")),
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

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::from(code)
    }

    /// Zones: `v` switches views both ways on the dashboard, is inert on the device
    /// list, over popups, and while zones are disabled.
    #[test]
    fn v_switches_views_on_the_dashboard_and_stays_inert_elsewhere() {
        let mut app = idle_app("v-toggle");

        let initial_view = app.settings.tui.view_mode;
        handle_key_events(&mut app, key(KeyCode::Char('v')));
        assert_eq!(
            app.settings.tui.view_mode, initial_view,
            "`v` does nothing on the device list"
        );

        app.view = AppView::HeartRateView;
        handle_key_events(&mut app, key(KeyCode::Char('v')));
        assert_eq!(
            app.settings.tui.view_mode,
            ViewMode::Zones,
            "`v` switches to zones and persists"
        );
        handle_key_events(&mut app, key(KeyCode::Char('v')));
        assert_eq!(
            app.settings.tui.view_mode,
            ViewMode::BpmRr,
            "`v` switches back and persists"
        );

        app.error_message = Some(ErrorPopup::UserMustDismiss("a popup".to_string()));
        let view_before_popup = app.settings.tui.view_mode;
        handle_key_events(&mut app, key(KeyCode::Char('v')));
        assert_eq!(
            app.settings.tui.view_mode,
            view_before_popup,
            "`v` is inert over a popup"
        );
        app.error_message = None;

        app.settings.zones.enabled = false;
        let view_before_disabled = app.settings.tui.view_mode;
        handle_key_events(&mut app, key(KeyCode::Char('v')));
        assert_eq!(
            app.settings.tui.view_mode,
            view_before_disabled,
            "`v` is inert while zones are disabled"
        );
        assert_eq!(
            app.effective_view(),
            ViewMode::BpmRr,
            "disabled zones pin the view to BPM+RR"
        );
    }

    /// 3.3: `o` opens the screen from the idle list, and the open screen owns the keys:
    /// other hotkeys stay inert, `o` closes it again, Esc closes it too.
    #[test]
    fn o_opens_settings_and_the_open_screen_owns_the_keys() {
        let mut app = idle_app("o-open");

        handle_key_events(&mut app, KeyEvent::from(KeyCode::Char('o')));
        assert_eq!(app.sub_state, SubState::SettingsView);

        // Hotkeys of the device list must not fire through the open screen.
        handle_key_events(&mut app, KeyEvent::from(KeyCode::Char('s')));
        handle_key_events(&mut app, KeyEvent::from(KeyCode::Char('c')));
        assert_eq!(app.sub_state, SubState::SettingsView);
        assert!(app.settings_draft.is_some());

        // j/k navigate the list instead of the device table.
        handle_key_events(&mut app, KeyEvent::from(KeyCode::Char('j')));
        assert_eq!(app.settings_state.selected(), Some(1));

        // `q` does not quit while the screen is open; `o` and Esc close it.
        handle_key_events(&mut app, KeyEvent::from(KeyCode::Char('q')));
        assert!(
            !app.cancel_app.is_cancelled(),
            "`q` must not quit over the settings list"
        );
        handle_key_events(&mut app, KeyEvent::from(KeyCode::Char('o')));
        assert_eq!(app.sub_state, SubState::None);

        handle_key_events(&mut app, KeyEvent::from(KeyCode::Char('o')));
        assert_eq!(app.sub_state, SubState::SettingsView);
        handle_key_events(&mut app, KeyEvent::from(KeyCode::Esc));
        assert_eq!(app.sub_state, SubState::None);
    }

    /// 3.3: `o` is inert while a popup owns the screen.
    #[test]
    fn o_is_inert_over_a_popup() {
        let mut app = idle_app("o-popup");
        app.error_message = Some(ErrorPopup::UserMustDismiss("a popup".to_string()));

        handle_key_events(&mut app, KeyEvent::from(KeyCode::Char('o')));

        assert_eq!(app.sub_state, SubState::None);
        assert!(app.settings_draft.is_none());
    }

    /// 3.3: a quick connect lands on the heart rate dashboard, so `o` opens the settings
    /// over the dashboard too, and closing returns to it.
    #[test]
    fn o_opens_settings_from_the_dashboard_after_a_quick_connect() {
        let mut app = idle_app("o-dashboard");
        app.view = AppView::HeartRateView;

        handle_key_events(&mut app, KeyEvent::from(KeyCode::Char('o')));
        assert_eq!(app.sub_state, SubState::SettingsView);
        assert_eq!(app.view, AppView::HeartRateView);

        handle_key_events(&mut app, KeyEvent::from(KeyCode::Esc));
        assert_eq!(app.sub_state, SubState::None);
        assert_eq!(
            app.view,
            AppView::HeartRateView,
            "closing returns to the dashboard it opened from"
        );
    }

    /// 3.3: while a connecting overlay owns the dashboard, `o` stays inert.
    #[test]
    fn o_is_inert_over_a_connecting_dashboard() {
        let mut app = idle_app("o-connecting");
        app.view = AppView::HeartRateView;
        app.sub_state = SubState::ConnectingForHeartRate;

        handle_key_events(&mut app, KeyEvent::from(KeyCode::Char('o')));

        assert_eq!(app.sub_state, SubState::ConnectingForHeartRate);
        assert!(app.settings_draft.is_none());
    }

    /// 3.5: while the field is focused, plain keys are text: `q` lands in the buffer and
    /// does not quit, and the toggle hotkeys stay inert.
    #[test]
    fn settings_edit_sends_keys_to_the_buffer() {
        let mut app = idle_app("edit-buffer");
        app.open_settings();
        app.settings_state
            .select(Some(crate::app::SETTINGS_ROW_HTTP_URL));
        app.activate_settings_row();
        assert_eq!(app.sub_state, SubState::SettingsEdit);
        app.settings_input = Input::default();

        for code in [
            KeyCode::Char('q'),
            KeyCode::Char('1'),
            KeyCode::Char('.'),
            KeyCode::Char('/'),
        ] {
            handle_key_events(&mut app, key(code));
        }

        assert_eq!(app.settings_input.value(), "q1./");
        assert!(
            !app.cancel_app.is_cancelled(),
            "`q` in the buffer must not quit the app"
        );
        assert_eq!(app.sub_state, SubState::SettingsEdit);
        app.stop_http();
    }

    /// 3.5: Esc abandons the field with the draft untouched.
    #[test]
    fn settings_edit_escape_restores_the_previous_value() {
        let mut app = idle_app("edit-esc");
        let stored = app.settings.http.url.clone();
        app.open_settings();
        app.settings_state
            .select(Some(crate::app::SETTINGS_ROW_HTTP_URL));
        app.activate_settings_row();

        app.settings_input = Input::new("10.9.9.9:1/x".to_string());
        handle_key_events(&mut app, KeyEvent::from(KeyCode::Esc));

        assert_eq!(app.sub_state, SubState::SettingsView);
        let draft = app.settings_draft.as_ref().expect("the draft survives");
        assert_eq!(draft.http_url, stored, "Esc discards the field edit");
    }

    /// Dashboard quick toggles: `b`/`r` flip chart visibility on the dashboard only -
    /// they stay inert on the device list, over the settings screen, and under a popup.
    #[test]
    fn b_and_r_toggle_charts_on_the_dashboard_only() {
        let mut app = idle_app("br-toggle");
        let bpm_before = app.settings.tui.chart_bpm_enabled;
        let rr_before = app.settings.tui.chart_rr_enabled;

        handle_key_events(&mut app, key(KeyCode::Char('b')));
        handle_key_events(&mut app, key(KeyCode::Char('r')));
        assert_eq!(app.settings.tui.chart_bpm_enabled, bpm_before);
        assert_eq!(app.settings.tui.chart_rr_enabled, rr_before);

        app.view = AppView::HeartRateView;
        handle_key_events(&mut app, key(KeyCode::Char('b')));
        assert_ne!(
            app.settings.tui.chart_bpm_enabled, bpm_before,
            "`b` flips BPM"
        );
        handle_key_events(&mut app, key(KeyCode::Char('b')));
        assert_eq!(
            app.settings.tui.chart_bpm_enabled, bpm_before,
            "`b` flips back"
        );
        handle_key_events(&mut app, key(KeyCode::Char('r')));
        assert_ne!(app.settings.tui.chart_rr_enabled, rr_before, "`r` flips RR");

        let bpm_now = app.settings.tui.chart_bpm_enabled;
        let rr_now = app.settings.tui.chart_rr_enabled;

        // Over the settings screen the toggles stay inert.
        handle_key_events(&mut app, key(KeyCode::Char('o')));
        assert_eq!(app.sub_state, SubState::SettingsView);
        handle_key_events(&mut app, key(KeyCode::Char('b')));
        handle_key_events(&mut app, key(KeyCode::Char('r')));
        assert_eq!(app.settings.tui.chart_bpm_enabled, bpm_now);
        assert_eq!(app.settings.tui.chart_rr_enabled, rr_now);
        handle_key_events(&mut app, KeyEvent::from(KeyCode::Esc));

        // Under a popup they stay inert too.
        app.error_message = Some(ErrorPopup::UserMustDismiss("a popup".to_string()));
        handle_key_events(&mut app, key(KeyCode::Char('b')));
        handle_key_events(&mut app, key(KeyCode::Char('r')));
        assert_eq!(app.settings.tui.chart_bpm_enabled, bpm_now);
        assert_eq!(app.settings.tui.chart_rr_enabled, rr_now);
    }

    /// Zones: the chart toggles belong to the BPM+RR view, so on the zone screen `b` and
    /// `r` are inert - the hint line does not name them there - and they start working
    /// again once `v` switches back.
    #[test]
    fn b_and_r_are_inert_on_the_zone_view() {
        let mut app = idle_app("br-zones");
        app.view = AppView::HeartRateView;
        app.settings.zones.enabled = true;
        app.toggle_zone_view();
        assert_eq!(app.effective_view(), ViewMode::Zones);

        let bpm_before = app.settings.tui.chart_bpm_enabled;
        let rr_before = app.settings.tui.chart_rr_enabled;

        handle_key_events(&mut app, key(KeyCode::Char('b')));
        handle_key_events(&mut app, key(KeyCode::Char('r')));
        assert_eq!(
            app.settings.tui.chart_bpm_enabled, bpm_before,
            "`b` is inert on the zone screen"
        );
        assert_eq!(
            app.settings.tui.chart_rr_enabled, rr_before,
            "`r` is inert on the zone screen"
        );

        handle_key_events(&mut app, key(KeyCode::Char('v')));
        assert_eq!(app.effective_view(), ViewMode::BpmRr);
        handle_key_events(&mut app, key(KeyCode::Char('b')));
        handle_key_events(&mut app, key(KeyCode::Char('r')));
        assert_ne!(
            app.settings.tui.chart_bpm_enabled, bpm_before,
            "`b` works again on the BPM+RR view"
        );
        assert_ne!(
            app.settings.tui.chart_rr_enabled, rr_before,
            "`r` works again on the BPM+RR view"
        );
    }

    /// Ctrl+C still quits from anywhere, including the focused field.
    #[test]
    fn ctrl_c_still_quits_from_the_field() {
        let mut app = idle_app("edit-ctrlc");
        app.open_settings();
        app.settings_state
            .select(Some(crate::app::SETTINGS_ROW_HTTP_URL));
        app.activate_settings_row();

        handle_key_events(
            &mut app,
            KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
        );

        assert!(app.cancel_app.is_cancelled());
    }
}
