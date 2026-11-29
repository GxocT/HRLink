//! The zone screen: the dashboard's status table on top, its BPM cell painted in the
//! current zone's color, and the zone-painted rolling BPM chart below it. No RR data
//! appears anywhere on this screen, so the shared table keeps every column but RR.

pub mod zone_chart;

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
};

use crate::app::App;
use crate::widgets::heart_rate::tables::render_zone_table;

use zone_chart::render_zone_chart;

/// The whole zone screen: the status table takes four rows, the chart fills the rest.
pub fn render_zone_view(f: &mut Frame, area: Rect, app: &App) {
    let [table_area, chart_area] =
        Layout::vertical([Constraint::Length(4), Constraint::Min(4)]).areas(area);
    render_zone_table(f, table_area, app);
    render_zone_chart(f, chart_area, app);
}
