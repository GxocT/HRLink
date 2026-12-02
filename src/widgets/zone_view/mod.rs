//! The zone screen: the dashboard's status table on top, its BPM cell painted in the
//! current zone's color, and the zone-painted rolling BPM chart below it. No RR data
//! appears anywhere on this screen, so the shared table keeps every column but RR.

mod zone_chart;

// `zone_ranges` is the one thing another module needs: the dashboard chart paints its
// legend from the same ranges the zone chart plots. Everything else in `zone_chart` - the
// widget itself, its legend and its run splitter - stays inside this module. `mod widgets`
// is private to the crate, so `pub` here never reaches outside it.
pub use zone_chart::zone_ranges;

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
