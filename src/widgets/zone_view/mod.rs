//! The zone screen: the dashboard's status table on top, then the BPM number painted by
//! zone over the Z1..Z5 strip, then the zone-painted rolling BPM chart. No RR data
//! appears anywhere on this screen, so the shared table keeps every column but RR.

pub mod zone_chart;
mod zone_status;

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
};

use crate::app::App;
use crate::widgets::heart_rate::tables::render_table_without_rr;

use zone_chart::render_zone_chart;
use zone_status::render_zone_status;

/// The whole zone screen: the status table and the status block take four rows each,
/// the chart fills the rest.
pub fn render_zone_view(f: &mut Frame, area: Rect, app: &App) {
    let [table_area, status_area, chart_area] = Layout::vertical([
        Constraint::Length(4),
        Constraint::Length(4),
        Constraint::Min(4),
    ])
    .areas(area);
    render_table_without_rr(f, table_area, app);
    render_zone_status(f, status_area, app);
    render_zone_chart(f, chart_area, app);
}
