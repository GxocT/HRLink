//! The five heart-rate zones: boundaries derived from the user-set maximum, reading and
//! segment membership, and the zone color palette. Everything here is pure - no UI state,
//! no BLE, no config access - so the whole rules engine is unit-testable on its own.

use ratatui::style::Color;

/// The five training zones, ordered from easiest to hardest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    Z1,
    Z2,
    Z3,
    Z4,
    Z5,
}

impl Zone {
    /// Every zone, easiest to hardest. The order is the contract the legends, the settings
    /// preview and the palette index all rely on, so the call sites iterate this instead of
    /// spelling the five out.
    pub const ALL: [Self; 5] = [Self::Z1, Self::Z2, Self::Z3, Self::Z4, Self::Z5];

    /// The zone's zero-based position: the index into a zone palette.
    pub const fn index(self) -> usize {
        match self {
            Self::Z1 => 0,
            Self::Z2 => 1,
            Self::Z3 => 2,
            Self::Z4 => 3,
            Self::Z5 => 4,
        }
    }

    /// The zone's display name, as the chart legend and the zone strip label it.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Z1 => "Z1",
            Self::Z2 => "Z2",
            Self::Z3 => "Z3",
            Self::Z4 => "Z4",
            Self::Z5 => "Z5",
        }
    }
}

/// The BPM where each of Z2..Z5 starts, ascending. Z1 has no lower boundary: every
/// reading below the Z2 boundary, including a 0 reading, is Z1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Boundaries([f64; 4]);

impl Boundaries {
    /// Boundaries at 60, 70, 80, and 90 percent of the user-set maximum heart rate.
    /// The `max * pct / 100.0` form keeps integer boundaries exact: the product of two
    /// small integers is exact in f64, and the division is correctly rounded, so a
    /// boundary that is a whole number compares equal to it.
    pub fn from_max_bpm(max_bpm: u16) -> Self {
        let max = f64::from(max_bpm);
        Self([
            max * 60.0 / 100.0,
            max * 70.0 / 100.0,
            max * 80.0 / 100.0,
            max * 90.0 / 100.0,
        ])
    }

    /// The lower bounds of Z2..Z5, ascending: the settings preview, the zone legend and
    /// the zone view name these numbers.
    pub const fn lower_bounds(&self) -> &[f64; 4] {
        &self.0
    }

    /// The zone containing `bpm`: each zone starts at its lower bound inclusive,
    /// everything below the Z2 bound is Z1, and everything at or above the Z5 bound is
    /// Z5 even when it exceeds the configured maximum.
    pub fn zone_of(&self, bpm: f64) -> Zone {
        if bpm < self.0[0] {
            Zone::Z1
        } else if bpm < self.0[1] {
            Zone::Z2
        } else if bpm < self.0[2] {
            Zone::Z3
        } else if bpm < self.0[3] {
            Zone::Z4
        } else {
            Zone::Z5
        }
    }

    /// The zone a painted chart segment carries: the zone of the segment's
    /// higher-valued endpoint, so a segment crossing into a harder zone already reads
    /// as that zone.
    pub fn segment_zone(&self, first: f64, second: f64) -> Zone {
        self.zone_of(first.max(second))
    }
}

/// Dim palette: muted versions of the classic hues, suited to dark backgrounds.
pub const fn dim_palette() -> [Color; 5] {
    [
        Color::Rgb(0x4a, 0x4a, 0x4a),
        Color::Rgb(0x4a, 0x6a, 0x7a),
        Color::Rgb(0x4a, 0x6a, 0x4a),
        Color::Rgb(0x6a, 0x5a, 0x3a),
        Color::Rgb(0x6a, 0x4a, 0x4a),
    ]
}

/// Darker palette: one step darker than dim.
pub const fn darker_palette() -> [Color; 5] {
    [
        Color::Rgb(0x3a, 0x3a, 0x3a),
        Color::Rgb(0x3a, 0x5a, 0x6a),
        Color::Rgb(0x3a, 0x5a, 0x3a),
        Color::Rgb(0x5a, 0x4a, 0x2a),
        Color::Rgb(0x5a, 0x3a, 0x3a),
    ]
}

/// Darkest palette: very dark, barely visible bands.
pub const fn darkest_palette() -> [Color; 5] {
    [
        Color::Rgb(0x2a, 0x2a, 0x2a),
        Color::Rgb(0x2a, 0x4a, 0x5a),
        Color::Rgb(0x2a, 0x4a, 0x2a),
        Color::Rgb(0x4a, 0x3a, 0x1a),
        Color::Rgb(0x4a, 0x2a, 0x2a),
    ]
}

/// Ghost palette: the faintest, a subtle hint of color.
pub const fn ghost_palette() -> [Color; 5] {
    [
        Color::Rgb(0x22, 0x22, 0x22),
        Color::Rgb(0x22, 0x3a, 0x4a),
        Color::Rgb(0x22, 0x3a, 0x22),
        Color::Rgb(0x3a, 0x2a, 0x12),
        Color::Rgb(0x3a, 0x22, 0x22),
    ]
}

/// The selected palette as CSS hex strings, for consumers that cannot carry ratatui
/// types - the HTML report paints its chart bands and zone bars from this mirror.
///
/// The order and the fallback arm match [`palette`] exactly, and the mirror test below
/// pins the two together colour for colour.
#[must_use]
pub const fn hex_palette(theme: u8) -> [&'static str; 5] {
    match theme {
        0 => ["#222222", "#223a4a", "#223a22", "#3a2a12", "#3a2222"],
        1 => ["#2a2a2a", "#2a4a5a", "#2a4a2a", "#4a3a1a", "#4a2a2a"],
        2 => ["#3a3a3a", "#3a5a6a", "#3a5a3a", "#5a4a2a", "#5a3a3a"],
        // `3` is `dim`, and anything past it stays on the readable palette too.
        _ => ["#4a4a4a", "#4a6a7a", "#4a6a4a", "#6a5a3a", "#6a4a4a"],
    }
}

/// The palette selected by the `ZoneTheme` index: `0 = ghost` (the darkest) through
/// `3 = dim` (the brightest). Everything the first three arms do not name - the legitimate
/// `3` and any impossible out-of-range value - gets the brightest palette, so a future
/// bug stays readable instead of painting the faintest one.
pub const fn palette(theme: u8) -> [Color; 5] {
    match theme {
        0 => ghost_palette(),
        1 => darkest_palette(),
        2 => darker_palette(),
        // `3` is `dim`, and anything past it stays on the readable palette too.
        _ => dim_palette(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boundaries_180() -> Boundaries {
        Boundaries::from_max_bpm(180)
    }

    #[test]
    fn boundaries_are_percentages_of_the_maximum() {
        assert_eq!(
            boundaries_180().lower_bounds(),
            &[108.0, 126.0, 144.0, 162.0]
        );
        assert_eq!(
            Boundaries::from_max_bpm(200).lower_bounds(),
            &[120.0, 140.0, 160.0, 180.0]
        );
    }

    #[test]
    fn membership_starts_at_the_lower_bound_inclusive() {
        let b = boundaries_180();
        assert_eq!(b.zone_of(107.0), Zone::Z1);
        assert_eq!(b.zone_of(108.0), Zone::Z2);
        assert_eq!(b.zone_of(126.0), Zone::Z3);
        assert_eq!(b.zone_of(144.0), Zone::Z4);
        assert_eq!(b.zone_of(162.0), Zone::Z5);
    }

    #[test]
    fn everything_below_z2_is_z1() {
        let b = boundaries_180();
        assert_eq!(b.zone_of(0.0), Zone::Z1);
        assert_eq!(b.zone_of(1.0), Zone::Z1);
    }

    #[test]
    fn readings_above_the_configured_maximum_are_z5() {
        let b = boundaries_180();
        assert_eq!(b.zone_of(180.0), Zone::Z5);
        assert_eq!(b.zone_of(250.0), Zone::Z5);
    }

    #[test]
    fn a_boundary_crossing_segment_uses_its_higher_endpoint() {
        let b = boundaries_180();
        // 105 sits in Z1, 120 in Z2: the whole segment reads Z2.
        assert_eq!(b.segment_zone(105.0, 120.0), Zone::Z2);
        assert_eq!(b.segment_zone(120.0, 105.0), Zone::Z2);
    }

    #[test]
    fn a_segment_inside_one_zone_uses_that_zone() {
        let b = boundaries_180();
        assert_eq!(b.segment_zone(127.0, 143.0), Zone::Z3);
    }

    #[test]
    fn dim_palette_has_five_distinct_colors() {
        let palette = dim_palette();
        for (a, color_a) in palette.iter().enumerate() {
            for (b, color_b) in palette.iter().enumerate() {
                if a != b {
                    assert_ne!(color_a, color_b, "palette entries must differ");
                }
            }
        }
    }

    /// The theme index is the `ZoneTheme` order: darkest palette first, brightest last.
    /// An out-of-range index cannot come from `ZoneTheme::index` and stays readable.
    #[test]
    fn palette_indexes_follow_the_theme_order() {
        assert_eq!(palette(0), ghost_palette(), "index 0 is the darkest theme");
        assert_eq!(palette(1), darkest_palette());
        assert_eq!(palette(2), darker_palette());
        assert_eq!(
            palette(3),
            dim_palette(),
            "the last index is the brightest theme"
        );
        assert_eq!(
            palette(4),
            dim_palette(),
            "an unreachable out-of-range index falls back to the readable palette"
        );
    }

    /// The hex mirror must match the ratatui palettes colour for colour, for every theme
    /// index and the out-of-range fallback, so the HTML report can never drift from the
    /// TUI theme it claims to paint.
    #[test]
    fn the_hex_mirror_matches_the_ratatui_palettes() {
        for theme in [0u8, 1, 2, 3, 4] {
            let hex = hex_palette(theme);
            for (index, color) in palette(theme).iter().enumerate() {
                let Color::Rgb(r, g, b) = *color else {
                    panic!("every palette entry is an RGB color")
                };
                assert_eq!(
                    hex[index],
                    format!("#{r:02x}{g:02x}{b:02x}"),
                    "theme {theme}, zone {index}"
                );
            }
        }
    }
}
