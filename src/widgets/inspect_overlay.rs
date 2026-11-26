use std::collections::HashMap;

use ratatui::{
    layout::Constraint,
    style::{Modifier, Style},
    widgets::{Block, Borders, Row, Table},
};

use crate::structs::Characteristic;
use crate::widgets::theme;

/// Provides an overlay with the inspected device's heart-rate and battery characteristics.
///
/// `loading` is what separates an inspection that is still running from one that finished
/// without finding anything this app can use.
pub fn inspect_overlay(
    characteristics: &[Characteristic],
    scroll: usize,
    height: u16,
    loading: bool,
) -> Table<'static> {
    let mut rows: Vec<Row> = Vec::new();
    let mut services: HashMap<String, Vec<&Characteristic>> = HashMap::new();

    if characteristics.is_empty() {
        let message = if loading {
            "Loading characteristics..."
        } else {
            "No heart-rate or battery characteristics found"
        };
        rows.push(Row::new(vec![message]));
        return Table::new(rows, [Constraint::Percentage(100)])
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title("Characteristics")
                    .border_style(Style::default().fg(theme::FG_FRAME)),
            )
            .row_highlight_style(Style::default().add_modifier(Modifier::BOLD));
    }

    for characteristic in characteristics {
        let service_uuid = characteristic.service.to_string();
        services
            .entry(service_uuid)
            .or_default()
            .push(characteristic);
    }

    let mut sorted_services: Vec<_> = services.into_iter().collect();
    sorted_services.sort_by_key(|(uuid, _)| uuid.clone());

    for (service_uuid, characteristics) in sorted_services {
        rows.push(
            Row::new(vec![format!("Service: {service_uuid}")])
                .style(Style::default().add_modifier(Modifier::BOLD)),
        );

        for characteristic in characteristics {
            let properties = format!(
                "{:?}",
                characteristic
                    .properties
                    .iter_names()
                    .map(|x| x.0.to_string())
                    .collect::<Vec<String>>()
                    .join(", ")
            );

            rows.push(Row::new(vec![format!(
                "  ↳ Characteristic: {}",
                characteristic.uuid.to_string()
            )]));
            rows.push(Row::new(vec![format!("    ↳ Properties: {}", properties)]));

            for descriptor in &characteristic.descriptors {
                rows.push(Row::new(vec![format!(
                    "    ↳ Descriptor: {}",
                    descriptor.to_string()
                )]));
            }
        }
    }

    let adjusted_height = if height > 3 { height - 3 } else { height };
    let visible_rows_count = adjusted_height as usize;
    let total_rows = rows.len();
    let start_index = scroll;
    let end_index = usize::min(start_index + visible_rows_count, total_rows);
    let visible_rows = if start_index < total_rows {
        &rows[start_index..end_index]
    } else {
        &[]
    };

    Table::new(visible_rows.to_vec(), [Constraint::Percentage(100)])
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title("Characteristics")
                .border_style(Style::default().fg(theme::FG_FRAME)),
        )
        .row_highlight_style(Style::default().add_modifier(Modifier::BOLD))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::heart_rate::ble::{
        BATTERY_LEVEL_CHARACTERISTIC_UUID, BATTERY_SERVICE_UUID,
        HEART_RATE_MEASUREMENT_CHARACTERISTIC_UUID, HEART_RATE_SERVICE_UUID,
    };
    use btleplug::api::CharPropFlags;
    use ratatui::{buffer::Buffer, layout::Rect, widgets::Widget};
    use uuid::Uuid;

    // Client Characteristic Configuration Descriptor
    const CCCD_UUID: Uuid = Uuid::from_u128(0x00002902_0000_1000_8000_00805f9b34fb);

    fn characteristic(uuid: Uuid, service: Uuid, descriptors: Vec<Uuid>) -> Characteristic {
        Characteristic {
            uuid,
            properties: CharPropFlags::default(),
            descriptors,
            service,
        }
    }

    /// Renders the overlay into a buffer wide enough that no line is cut off, and returns the
    /// screen as one string so the rows can be read the way a user reads them.
    fn render_overlay(characteristics: &[Characteristic], loading: bool) -> String {
        let (width, height) = (60, 20);
        let area = Rect::new(0, 0, width, height);
        let mut buffer = Buffer::empty(area);
        inspect_overlay(characteristics, 0, height, loading).render(area, &mut buffer);
        buffer
            .content()
            .chunks(width as usize)
            .map(|line| {
                line.iter()
                    .map(ratatui::buffer::Cell::symbol)
                    .collect::<String>()
                    .trim()
                    .to_string()
            })
            .collect::<Vec<String>>()
            .join("\n")
    }

    #[test]
    fn finished_inspection_without_matches_says_so() {
        let screen = render_overlay(&[], false);
        assert!(
            screen.contains("No heart-rate or battery characteristics found"),
            "the finished and empty inspection should be explicit: {screen}"
        );
        assert!(
            !screen.contains("Loading"),
            "it is finished, not loading: {screen}"
        );
    }

    #[test]
    fn inspection_in_progress_shows_a_loading_row() {
        let screen = render_overlay(&[], true);
        assert!(
            screen.contains("Loading characteristics..."),
            "an inspection that has not finished should say so: {screen}"
        );
        assert!(
            !screen.contains("No heart-rate or battery characteristics found"),
            "the not-found row must not appear while still loading: {screen}"
        );
    }

    #[test]
    fn lists_heart_rate_and_battery_characteristics_by_service() {
        let characteristics = vec![
            characteristic(
                HEART_RATE_MEASUREMENT_CHARACTERISTIC_UUID,
                HEART_RATE_SERVICE_UUID,
                vec![CCCD_UUID],
            ),
            characteristic(
                BATTERY_LEVEL_CHARACTERISTIC_UUID,
                BATTERY_SERVICE_UUID,
                vec![],
            ),
        ];
        let screen = render_overlay(&characteristics, false);
        assert!(
            screen.contains(&HEART_RATE_SERVICE_UUID.to_string()),
            "the Heart Rate service header is missing: {screen}"
        );
        assert!(
            screen.contains(&HEART_RATE_MEASUREMENT_CHARACTERISTIC_UUID.to_string()),
            "the Heart Rate Measurement characteristic is missing: {screen}"
        );
        assert!(
            screen.contains(&BATTERY_LEVEL_CHARACTERISTIC_UUID.to_string()),
            "the Battery Level characteristic is missing: {screen}"
        );
        assert!(
            screen.contains(&CCCD_UUID.to_string()),
            "the descriptor is missing: {screen}"
        );
        assert!(
            !screen.contains("No heart-rate or battery characteristics found"),
            "a device with matches should not report none: {screen}"
        );
    }
}
