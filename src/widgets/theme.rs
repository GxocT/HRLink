//! The single place where the `HRLink` terminal UI palette is chosen.
//!
//! Widgets reference roles below and never write `Color::` literals. To refine the
//! look, change the color values here - no widget file needs to be touched.
//!
//! The palette is the five-zone scheme: mauve `#9C8F8C` (chrome), blue `#7FA6C4`
//! (pulse/BPM and accents), green `#93C08A` (good), orange `#F0A35E` (RR and
//! warnings), red `#E76A5E` (errors). The two grays are deliberate exceptions.

use ratatui::style::Color;

/// Mauve `#9C8F8C`.
pub const MAUVE: Color = Color::Rgb(0x9C, 0x8F, 0x8C);
/// Blue `#7FA6C4` - the pulse color.
pub const BLUE: Color = Color::Rgb(0x7F, 0xA6, 0xC4);
/// Green `#93C08A`.
pub const GREEN: Color = Color::Rgb(0x93, 0xC0, 0x8A);
/// Orange `#F0A35E` - the RR color.
pub const ORANGE: Color = Color::Rgb(0xF0, 0xA3, 0x5E);
/// Red `#E76A5E`.
pub const RED: Color = Color::Rgb(0xE7, 0x6A, 0x5E);

// Chrome and text
/// Dim, secondary text: action-bar hint rows, disabled toggles, fixed label prefixes.
pub const FG_MUTED: Color = Color::DarkGray;
/// Borders of the main tables and overlays (status table, inspect overlay).
pub const FG_FRAME: Color = MAUVE;
/// Table header rows.
pub const FG_HEADER: Color = BLUE;

// Status
/// Positive state: "on" toggles, quick-connect border, battery 60% and up.
pub const FG_OK: Color = GREEN;
/// Battery 60-79% (shares the top green: the battery ramp is three steps).
pub const FG_OK_SOFT: Color = GREEN;
/// Intermittent-warning popup, battery 30-59%.
pub const FG_WARNING: Color = ORANGE;
/// Errors: fatal popups, inline settings errors, battery 0-29% and unknown.
pub const FG_ERROR: Color = RED;
/// Notice the user must dismiss.
pub const FG_NOTICE: Color = BLUE;
/// Editable values in the settings list.
pub const FG_VALUE: Color = BLUE;

// Charts
/// BPM series line and legend entry.
pub const FG_CHART_BPM: Color = BLUE;
/// RR series line and legend entry.
pub const FG_CHART_RR: Color = ORANGE;
/// BPM axis labels of the combined chart.
pub const FG_CHART_BPM_LABEL: Color = BLUE;
/// RR axis labels of the combined chart.
pub const FG_CHART_RR_LABEL: Color = ORANGE;
/// Chart axes.
pub const FG_CHART_AXIS: Color = Color::Gray;
/// The chart frame title.
pub const FG_CHART_TITLE: Color = MAUVE;
