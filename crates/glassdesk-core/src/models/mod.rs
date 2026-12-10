//! ERD v2.1 domain models, canonical `WidgetSettings` JSON schemas, and validation rules.

pub mod group;
pub mod profile;
pub mod theme;
pub mod widget;

pub use group::{AppGroup, AppItem, AppTargetType, GroupDisplayStyle, ItemsPerPage};
pub use profile::{MonitorLayout, WorkspaceProfile};
pub use theme::GlassThemeConfig;
pub use widget::{
    CalendarEvent, CalendarEventSource, CalendarSettings, CalendarViewMode, ClockSettings,
    ClockStyle, IcsSource, NoteEntry, NotesSettings, TemperatureUnit, TimezoneEntry, WeatherCache,
    WeatherLocationMode, WeatherSettings, WeekStartDay, WidgetInstance, WidgetSettings,
    WidgetSizePreset, WidgetType,
};
