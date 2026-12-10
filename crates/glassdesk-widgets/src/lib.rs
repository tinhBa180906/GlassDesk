#![forbid(unsafe_code)]

//! Built-in desktop widgets for GlassDesk (Clock, Calendar, Notes, Weather).

use glassdesk_core::DomainError;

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
