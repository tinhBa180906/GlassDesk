#![forbid(unsafe_code)]

//! Built-in desktop widgets for GlassDesk (Clock, Calendar, Notes, Weather).
//!
//! Strictly 100% Safe Rust with zero dependencies on `glassdesk-win32`, `glassdesk-render`,
//! or `glassdesk-app` (depends ONLY on `glassdesk-core` within the workspace).

pub mod calendar;
pub mod clock;
pub mod contract;
pub mod ics;
pub mod markdown;
pub mod notes;
pub mod weather;

use glassdesk_core::DomainError;

pub use calendar::{
    CalendarAgendaItem, CalendarDayCell, CalendarWidgetEvaluator, CalendarWidgetView,
    DEFAULT_ICS_EVENT_COLOR, DEFAULT_LOCAL_EVENT_COLOR, build_month_grid_dates,
    build_week_grid_dates, compute_midnight_next_wake, format_vietnamese_month_title,
    max_agenda_items_for_size, vietnamese_weekday_headers,
};
pub use clock::{
    AnalogClockHands, ClockWidgetEvaluator, ClockWidgetView, WorldClockItem, compute_analog_hands,
    compute_clock_next_wake, format_offset_delta_vi, format_vietnamese_date,
    max_world_clocks_for_size,
};
pub use contract::{
    NextWakeHint, WidgetContext, WidgetEvaluation, WidgetEvaluator, WidgetViewModel,
    compute_next_desktop_wake, evaluate_widget,
};
pub use ics::{
    IcsParseOutput, MAX_ICS_FILE_BYTES, ParsedIcsEvent, load_ics_file, parse_ics_str,
    unescape_ics_text, unfold_ics_lines,
};
pub use markdown::{
    ChecklistProgress, MarkdownBlock, MarkdownInlineStyle, MarkdownSpan, ParsedMarkdown,
    parse_inline_spans, parse_markdown_document,
};
pub use notes::{
    NoteTabSummary, NotesWidgetEvaluator, NotesWidgetView, max_note_tabs_for_size,
    max_visible_blocks_for_size,
};
pub use weather::{
    DailyForecastPoint, GeocodedCity, HourlyForecastPoint, WeatherConditionIcon, WeatherDailyView,
    WeatherHourlyView, WeatherWidgetEvaluator, WeatherWidgetView, WmoCondition,
    build_open_meteo_forecast_url, build_open_meteo_geocoding_url, convert_temperature,
    describe_wmo_code, format_temperature, format_vietnamese_age, max_daily_slots_for_size,
    max_hourly_slots_for_size, parse_open_meteo_forecast_to_cache, parse_open_meteo_geocoding_json,
};

/// Static metadata describing a v1.0 built-in desktop widget.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WidgetMetadata {
    /// Canonical lowercase widget identifier stored in `WIDGET_INSTANCE.widget_type`.
    pub id: &'static str,
    /// Human-readable widget display name.
    pub display_name: &'static str,
}

/// Canonical v1.0 built-in desktop widgets (Must + Should scope).
const BUILTIN_WIDGETS: [WidgetMetadata; 4] = [
    WidgetMetadata {
        id: "clock",
        display_name: "Clock",
    },
    WidgetMetadata {
        id: "calendar",
        display_name: "Calendar",
    },
    WidgetMetadata {
        id: "notes",
        display_name: "Notes",
    },
    WidgetMetadata {
        id: "weather",
        display_name: "Weather",
    },
];

/// Returns metadata for all built-in v1.0 GlassDesk widgets.
#[must_use]
pub const fn builtin_widget_metadata() -> &'static [WidgetMetadata] {
    &BUILTIN_WIDGETS
}

/// Looks up a built-in widget by its canonical identifier.
///
/// # Errors
/// Returns [`DomainError::Validation`] if `id` does not match a v1.0 widget.
pub fn find_widget_metadata(id: &str) -> Result<WidgetMetadata, DomainError> {
    BUILTIN_WIDGETS
        .iter()
        .copied()
        .find(|widget| widget.id == id)
        .ok_or_else(|| DomainError::Validation(format!("unknown widget type: {id}")))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn builtin_widgets_match_v1_scope() {
        let widgets = builtin_widget_metadata();
        assert_eq!(widgets.len(), 4);
        assert_eq!(
            find_widget_metadata("weather")
                .expect("weather widget exists")
                .display_name,
            "Weather"
        );
        assert!(find_widget_metadata("smart_stack").is_err());
    }
}
