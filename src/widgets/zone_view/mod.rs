//! The zone screen: the BPM number painted by zone over the Z1..Z5 strip, and the
//! zone-painted rolling BPM chart. No RR data appears anywhere on this screen.

pub mod zone_chart;
mod zone_status;

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
};

use crate::app::App;

use zone_chart::render_zone_chart;
use zone_status::render_zone_status;

/// The whole zone screen: the status block on top, the chart filling the rest.
pub fn render_zone_view(f: &mut Frame, area: Rect, app: &App) {
    let [status_area, chart_area] =
        Layout::vertical([Constraint::Length(4), Constraint::Min(4)]).areas(area);
    render_zone_status(f, status_area, app);
    render_zone_chart(f, chart_area, app);
}
