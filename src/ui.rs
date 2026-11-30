use ratatui::{
    Frame,
    widgets::{Clear, TableState},
};

use crate::{
    app::{App, AppView, SubState},
    widgets::prompts::{connecting_popup, render_error_popup},
};

use crate::structs::DeviceInfo;
use crate::utils::centered_rect;
use crate::widgets::action_bar::{action_bar, dashboard_action_bar};
use crate::widgets::detail_table::detail_table;
use crate::widgets::device_table::device_table;
use crate::widgets::heart_rate_display::heart_rate_display;
use crate::widgets::inspect_overlay::inspect_overlay;
use crate::widgets::prompts::save_prompt;
use crate::widgets::settings::{render_settings, render_settings_input};

use ratatui::layout::{Constraint, Direction, Layout};

use std::sync::atomic::Ordering;

/// Renders the user interface widgets.
#[allow(clippy::too_many_lines)]
pub fn render(app: &mut App, f: &mut Frame) {
    //app.frame_count = f.count();
    // The hint line owns the very last terminal row; the tables keep their margin above it.
    let [body, hint_row] =
        Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(f.area());
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .vertical_margin(1)
        .constraints([Constraint::Percentage(70), Constraint::Percentage(30)].as_ref())
        .split(body);

    let device_binding = &DeviceInfo::default();
    // Causes a borrow issue, strange.
    // I think it's due to the .get() in .get_selected_device()
    // let selected_device = app.get_selected_device().unwrap_or(device_binding);
    let selected_device = app
        .discovered_devices
        .get(app.table_state.selected().unwrap_or(0))
        .unwrap_or(device_binding);

    match app.view {
        AppView::BleDeviceSelection => {
            // Draw the device table
            let device_table = device_table(app.table_state.selected(), &app.discovered_devices);
            f.render_stateful_widget(device_table, chunks[0], &mut app.table_state);

            // Draw the detail table
            let detail_table = detail_table(selected_device);
            f.render_widget(detail_table, chunks[1]);

            // Draw the info table
            let info_table: ratatui::widgets::Table<'_> = action_bar(
                app.ble_scan_paused.load(Ordering::SeqCst),
                app.sub_state == SubState::ConnectingForCharacteristics,
                app.frame_count.0,
            );
            f.render_widget(info_table, hint_row);
        }
        AppView::HeartRateView => {
            // The dashboard keeps its own split so the bottom row stays free for the
            // hint line, the way the device list keeps its action bar.
            let [hr_area, hint_area] =
                Layout::vertical([Constraint::Min(0), Constraint::Length(1)]).areas(f.area());
            heart_rate_display(app, f, hr_area);
            f.render_widget(
                dashboard_action_bar(
                    app.settings.tui.chart_bpm_enabled,
                    app.settings.tui.chart_rr_enabled,
                    app.settings.zones.enabled.then(|| app.effective_view()),
                    app.settings.zones.enabled,
                    app.settings.zones.theme,
                ),
                hint_area,
            );
        }
    }

    // Overlays/substates
    match app.sub_state {
        SubState::CharacteristicView | SubState::ConnectingForCharacteristics => {
            let area = centered_rect(60, 60, f.area());
            let inspect_overlay = inspect_overlay(
                &app.selected_characteristics,
                app.characteristic_scroll,
                area.height,
                app.inspection_in_progress,
            );
            f.render_widget(Clear, area);
            f.render_widget(inspect_overlay, area);
        }
        SubState::SaveDevicePrompt => {
            let area = centered_rect(30, 30, f.area());
            let save_device_prompt = save_prompt();
            f.render_stateful_widget(save_device_prompt, area, &mut app.prompt_state);
        }
        SubState::ConnectingForHeartRate => {
            let area = centered_rect(50, 50, f.area());
            let connecting_block = connecting_popup(
                &selected_device.name,
                &selected_device.get_id(),
                app.quick_connect_ui,
            );
            f.render_widget(Clear, area);
            f.render_widget(connecting_block, area);
        }
        SubState::SettingsView => {
            let area = centered_rect(70, 70, f.area());
            render_settings(app, f, area);
        }
        SubState::SettingsEdit => {
            let area = centered_rect(70, 70, f.area());
            render_settings(app, f, area);
            let field_area = centered_rect(70, 12, f.area());
            render_settings_input(app, f, field_area);
        }
        SubState::None => {}
    }

    // Draw the error overlay if the string is not empty
    render_error_popup(app, f);
}

pub fn table_state_scroll(up: bool, state: &mut TableState, table_len: usize) {
    if table_len == 0 {
        return;
    }
    let next = state.selected().map_or(0, |selected| {
        if up {
            (selected + table_len - 1) % table_len
        } else {
            (selected + 1) % table_len
        }
    });
    state.select(Some(next));
}
