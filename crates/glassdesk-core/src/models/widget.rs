//! Widget instance, canonical `WidgetSettings` JSON schemas, notes, calendar events,
//! and weather cache domain models (`WIDGET_INSTANCE`, `NOTE_ENTRY`, `CALENDAR_EVENT`, `WEATHER_CACHE`).

use chrono::{DateTime, NaiveDate, NaiveTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::DomainError;
use crate::models::theme::{is_valid_hex_color, is_valid_hex_rgba};

/// Supported v1.0 desktop widget types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WidgetType {
    /// Digital or analog clock widget with optional world timezones.
    Clock,
    /// Week or month calendar widget with local and `.ics` events.
    Calendar,
    /// Markdown sticky notes widget with checklist support.
    Notes,
    /// Open-Meteo weather forecast widget.
    Weather,
}

impl WidgetType {
    /// Returns the canonical database string representation.
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Clock => "Clock",
            Self::Calendar => "Calendar",
            Self::Notes => "Notes",
            Self::Weather => "Weather",
        }
    }

    /// Parses the canonical database string representation.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if the value is not a recognized widget type.
    pub fn from_db_str(value: &str) -> Result<Self, DomainError> {
        match value {
            "Clock" => Ok(Self::Clock),
            "Calendar" => Ok(Self::Calendar),
            "Notes" => Ok(Self::Notes),
            "Weather" => Ok(Self::Weather),
            other => Err(DomainError::Validation(format!(
                "invalid WidgetType: {other}"
            ))),
        }
    }
}

/// Canonical widget grid size presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WidgetSizePreset {
    /// Compact 2x2 grid cell widget.
    #[serde(rename = "Small_2x2")]
    Small2x2,
    /// Wide 4x2 grid cell widget.
    #[serde(rename = "Medium_4x2")]
    Medium4x2,
    /// Large 4x4 grid cell widget.
    #[serde(rename = "Large_4x4")]
    Large4x4,
}

impl WidgetSizePreset {
    /// Returns the `(col_span, row_span)` tuple for this size preset.
    #[must_use]
    pub const fn span(self) -> (u16, u16) {
        match self {
            Self::Small2x2 => (2, 2),
            Self::Medium4x2 => (4, 2),
            Self::Large4x4 => (4, 4),
        }
    }

    /// Returns the canonical database string representation.
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Small2x2 => "Small_2x2",
            Self::Medium4x2 => "Medium_4x2",
            Self::Large4x4 => "Large_4x4",
        }
    }

    /// Parses the canonical database string representation.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if the value is not a recognized size preset.
    pub fn from_db_str(value: &str) -> Result<Self, DomainError> {
        match value {
            "Small_2x2" => Ok(Self::Small2x2),
            "Medium_4x2" => Ok(Self::Medium4x2),
            "Large_4x4" => Ok(Self::Large4x4),
            other => Err(DomainError::Validation(format!(
                "invalid WidgetSizePreset: {other}"
            ))),
        }
    }
}

/// Visual rendering style for the Clock widget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ClockStyle {
    /// Digital numeric clock face.
    #[default]
    Digital,
    /// Analog dial clock face.
    Analog,
}

/// Secondary world-clock timezone entry inside [`ClockSettings`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimezoneEntry {
    /// Display label (e.g., `"Tokyo"`).
    pub label: String,
    /// IANA timezone identifier (e.g., `"Asia/Tokyo"`).
    pub iana_tz: String,
}

/// Canonical settings schema for the Clock widget (SADD v1.0 Section 2.3.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClockSettings {
    /// Clock face presentation style (`"Digital"` or `"Analog"`).
    pub style: ClockStyle,
    /// Whether to format time in 24-hour notation.
    pub use_24h: bool,
    /// Whether to display seconds.
    pub show_seconds: bool,
    /// Whether to display the current date line.
    pub show_date: bool,
    /// Optional additional world timezones.
    #[serde(default)]
    pub timezones: Vec<TimezoneEntry>,
}

impl Default for ClockSettings {
    fn default() -> Self {
        Self {
            style: ClockStyle::Digital,
            use_24h: true,
            show_seconds: false,
            show_date: true,
            timezones: Vec::new(),
        }
    }
}

impl ClockSettings {
    /// Validates all fields of this clock settings payload.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if any timezone entry has an empty label or IANA zone.
    pub fn validate(&self) -> Result<(), DomainError> {
        for tz in &self.timezones {
            if tz.label.trim().is_empty() || tz.iana_tz.trim().is_empty() {
                return Err(DomainError::Validation(
                    "clock timezone entries must have non-empty label and iana_tz".into(),
                ));
            }
        }
        Ok(())
    }
}

/// Calendar widget layout mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CalendarViewMode {
    /// Seven-day week strip view.
    Week,
    /// Full monthly grid view.
    #[default]
    Month,
}

/// First day of the week in the Calendar widget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WeekStartDay {
    /// ISO-8601 week starting on Monday.
    #[default]
    Monday,
    /// Week starting on Sunday.
    Sunday,
}

/// Local read-only `.ics` file source configured on a Calendar widget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IcsSource {
    /// User-visible calendar label.
    pub label: String,
    /// Local filesystem path to the `.ics` file.
    pub path: String,
}

/// Canonical settings schema for the Calendar widget (SADD v1.0 Section 2.3.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarSettings {
    /// Calendar display mode (`"Week"` or `"Month"`).
    pub view_mode: CalendarViewMode,
    /// First day of week (`"Monday"` or `"Sunday"`).
    pub week_starts_on: WeekStartDay,
    /// Configured local `.ics` import sources.
    #[serde(default)]
    pub ics_sources: Vec<IcsSource>,
}

impl Default for CalendarSettings {
    fn default() -> Self {
        Self {
            view_mode: CalendarViewMode::Month,
            week_starts_on: WeekStartDay::Monday,
            ics_sources: Vec::new(),
        }
    }
}

impl CalendarSettings {
    /// Validates all fields of this calendar settings payload.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if any `.ics` source has an empty label or path.
    pub fn validate(&self) -> Result<(), DomainError> {
        for src in &self.ics_sources {
            if src.label.trim().is_empty() || src.path.trim().is_empty() {
                return Err(DomainError::Validation(
                    "calendar ics_sources entries must have non-empty label and path".into(),
                ));
            }
        }
        Ok(())
    }
}

/// Canonical settings schema for the Notes widget (SADD v1.0 Section 2.3.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotesSettings {
    /// Currently selected [`NoteEntry`] identifier, if any.
    pub active_note_id: Option<Uuid>,
    /// Body typography size in points (`8..=36`).
    pub font_size_pt: u16,
    /// Whether to display a checklist completion indicator.
    pub show_checkbox_progress: bool,
}

impl Default for NotesSettings {
    fn default() -> Self {
        Self {
            active_note_id: None,
            font_size_pt: 14,
            show_checkbox_progress: true,
        }
    }
}

impl NotesSettings {
    /// Validates all fields of this notes settings payload.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if `font_size_pt` is outside `8..=36`.
    pub fn validate(&self) -> Result<(), DomainError> {
        if !(8..=36).contains(&self.font_size_pt) {
            return Err(DomainError::Validation(
                "notes font_size_pt must be within 8..=36".into(),
            ));
        }
        Ok(())
    }
}

/// Privacy-respecting location resolution mode for the Weather widget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WeatherLocationMode {
    /// User-entered city and coordinates (strict privacy default).
    #[default]
    Manual,
    /// Explicit user opt-in automatic location resolution.
    OptInAuto,
}

/// Temperature unit system used by Weather settings and cached weather forecasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TemperatureUnit {
    /// Degrees Celsius (`°C`).
    #[default]
    Celsius,
    /// Degrees Fahrenheit (`°F`).
    Fahrenheit,
}

impl TemperatureUnit {
    /// Returns the canonical database string representation.
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Celsius => "Celsius",
            Self::Fahrenheit => "Fahrenheit",
        }
    }

    /// Parses the canonical database string representation.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if the value is not a recognized temperature unit.
    pub fn from_db_str(value: &str) -> Result<Self, DomainError> {
        match value {
            "Celsius" => Ok(Self::Celsius),
            "Fahrenheit" => Ok(Self::Fahrenheit),
            other => Err(DomainError::Validation(format!(
                "invalid TemperatureUnit: {other}"
            ))),
        }
    }
}

const fn default_refresh_interval_min() -> u16 {
    30
}

/// Canonical settings schema for the Weather widget (SADD v1.0 Section 2.3.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeatherSettings {
    /// Location selection mode (`"Manual"` default or `"OptInAuto"`).
    #[serde(default)]
    pub location_mode: WeatherLocationMode,
    /// Display city name.
    pub city_name: String,
    /// Geographic latitude (`-90.0..=90.0`).
    pub latitude: f64,
    /// Geographic longitude (`-180.0..=180.0`).
    pub longitude: f64,
    /// Temperature display unit (`"Celsius"` or `"Fahrenheit"`).
    pub unit: TemperatureUnit,
    /// Forecast refresh cadence in minutes (`>= 5`, default `30`).
    #[serde(default = "default_refresh_interval_min")]
    pub refresh_interval_min: u16,
}

impl Default for WeatherSettings {
    fn default() -> Self {
        Self {
            location_mode: WeatherLocationMode::Manual,
            city_name: "Ho Chi Minh City".to_string(),
            latitude: 10.8231,
            longitude: 106.6297,
            unit: TemperatureUnit::Celsius,
            refresh_interval_min: default_refresh_interval_min(),
        }
    }
}

impl WeatherSettings {
    /// Validates all fields of this weather settings payload.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if coordinates or refresh interval are out of bounds.
    pub fn validate(&self) -> Result<(), DomainError> {
        if !self.latitude.is_finite() || !(-90.0..=90.0).contains(&self.latitude) {
            return Err(DomainError::Validation(
                "weather latitude must be finite and within -90.0..=90.0".into(),
            ));
        }

        if !self.longitude.is_finite() || !(-180.0..=180.0).contains(&self.longitude) {
            return Err(DomainError::Validation(
                "weather longitude must be finite and within -180.0..=180.0".into(),
            ));
        }

        if self.refresh_interval_min < 5 {
            return Err(DomainError::Validation(
                "weather refresh_interval_min must be at least 5".into(),
            ));
        }

        Ok(())
    }
}

/// Discriminated union of canonical strongly typed widget configuration payloads.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum WidgetSettings {
    /// Settings for [`WidgetType::Clock`].
    Clock(ClockSettings),
    /// Settings for [`WidgetType::Calendar`].
    Calendar(CalendarSettings),
    /// Settings for [`WidgetType::Notes`].
    Notes(NotesSettings),
    /// Settings for [`WidgetType::Weather`].
    Weather(WeatherSettings),
}

impl WidgetSettings {
    /// Returns the [`WidgetType`] corresponding to this settings variant.
    #[must_use]
    pub const fn widget_type(&self) -> WidgetType {
        match self {
            Self::Clock(_) => WidgetType::Clock,
            Self::Calendar(_) => WidgetType::Calendar,
            Self::Notes(_) => WidgetType::Notes,
            Self::Weather(_) => WidgetType::Weather,
        }
    }

    /// Validates the underlying typed settings payload.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if any setting violates its domain bounds.
    pub fn validate(&self) -> Result<(), DomainError> {
        match self {
            Self::Clock(s) => s.validate(),
            Self::Calendar(s) => s.validate(),
            Self::Notes(s) => s.validate(),
            Self::Weather(s) => s.validate(),
        }
    }

    /// Serializes the inner canonical settings struct to its SADD v1.0 JSON representation
    /// for storage in `WIDGET_INSTANCE.settings_json`.
    ///
    /// # Errors
    /// Returns [`DomainError::Config`] if JSON serialization fails.
    pub fn to_json_string(&self) -> Result<String, DomainError> {
        let json = match self {
            Self::Clock(s) => serde_json::to_string(s)?,
            Self::Calendar(s) => serde_json::to_string(s)?,
            Self::Notes(s) => serde_json::to_string(s)?,
            Self::Weather(s) => serde_json::to_string(s)?,
        };
        Ok(json)
    }

    /// Deserializes a canonical `WIDGET_INSTANCE.settings_json` payload according to `widget_type`.
    ///
    /// # Errors
    /// Returns [`DomainError::Config`] if JSON deserialization fails.
    pub fn from_json_str(widget_type: WidgetType, json: &str) -> Result<Self, DomainError> {
        let settings = match widget_type {
            WidgetType::Clock => Self::Clock(serde_json::from_str(json)?),
            WidgetType::Calendar => Self::Calendar(serde_json::from_str(json)?),
            WidgetType::Notes => Self::Notes(serde_json::from_str(json)?),
            WidgetType::Weather => Self::Weather(serde_json::from_str(json)?),
        };
        Ok(settings)
    }
}

/// Placed widget instance on a [`crate::models::MonitorLayout`] (`WIDGET_INSTANCE`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WidgetInstance {
    /// Unique identifier for this widget instance.
    pub widget_id: Uuid,
    /// Owning [`crate::models::MonitorLayout`] identifier.
    pub layout_id: Uuid,
    /// Optional per-widget Liquid Glass theme override.
    pub theme_override_id: Option<Uuid>,
    /// Widget type discriminant (`Clock`, `Calendar`, `Notes`, or `Weather`).
    pub widget_type: WidgetType,
    /// Canonical size preset (`Small_2x2`, `Medium_4x2`, or `Large_4x4`).
    pub size_preset: WidgetSizePreset,
    /// Zero-based grid column origin.
    pub grid_col: u16,
    /// Zero-based grid row origin.
    pub grid_row: u16,
    /// Width in grid columns (`>= 1`).
    pub col_span: u16,
    /// Height in grid rows (`>= 1`).
    pub row_span: u16,
    /// Strongly typed widget settings matching `widget_type`.
    pub settings: WidgetSettings,
}

impl WidgetInstance {
    /// Validates all ERD v2.1 domain invariants for this widget instance.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if `widget_type` does not match `settings`,
    /// spans are zero, or the nested settings payload is invalid.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.widget_type != self.settings.widget_type() {
            return Err(DomainError::Validation(format!(
                "widget_type ({:?}) does not match settings variant ({:?})",
                self.widget_type,
                self.settings.widget_type()
            )));
        }

        if self.col_span == 0 || self.row_span == 0 {
            return Err(DomainError::Validation(
                "widget col_span and row_span must be at least 1".into(),
            ));
        }

        self.settings.validate()
    }
}

/// Individual markdown note attached to a Notes [`WidgetInstance`] (`NOTE_ENTRY`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteEntry {
    /// Unique identifier for this note entry.
    pub note_id: Uuid,
    /// Owning Notes [`WidgetInstance`] identifier.
    pub widget_id: Uuid,
    /// Note title (non-empty).
    pub title: String,
    /// Markdown body content (supports checklists and UTF-8 Vietnamese/Emoji text).
    pub markdown_body: String,
    /// Optional accent tint color in `#RRGGBBAA` hex format.
    pub accent_tint_rgba: Option<String>,
    /// Whether this note is pinned to the top of the list.
    pub is_pinned: bool,
    /// UTC timestamp of the last modification.
    pub updated_at: DateTime<Utc>,
}

impl NoteEntry {
    /// Validates all ERD v2.1 domain invariants for this note entry.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if `title` is empty or `accent_tint_rgba` is malformed.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.title.trim().is_empty() {
            return Err(DomainError::Validation(
                "note title must be non-empty".into(),
            ));
        }

        if let Some(ref tint) = self.accent_tint_rgba
            && !is_valid_hex_rgba(tint)
        {
            return Err(DomainError::Validation(
                "note accent_tint_rgba must match #RRGGBBAA hex format".into(),
            ));
        }

        Ok(())
    }
}

/// Origin source of a [`CalendarEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CalendarEventSource {
    /// Created locally by the user inside GlassDesk (included in TOML profile exports).
    Local,
    /// Imported read-only from a local `.ics` file (excluded from TOML profile exports).
    IcsImport,
}

impl CalendarEventSource {
    /// Returns the canonical database string representation.
    #[must_use]
    pub const fn as_db_str(self) -> &'static str {
        match self {
            Self::Local => "Local",
            Self::IcsImport => "IcsImport",
        }
    }

    /// Parses the canonical database string representation.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if the value is not a recognized event source.
    pub fn from_db_str(value: &str) -> Result<Self, DomainError> {
        match value {
            "Local" => Ok(Self::Local),
            "IcsImport" => Ok(Self::IcsImport),
            other => Err(DomainError::Validation(format!(
                "invalid CalendarEventSource: {other}"
            ))),
        }
    }
}

/// Calendar event entry attached to a Calendar [`WidgetInstance`] (`CALENDAR_EVENT`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarEvent {
    /// Unique identifier for this calendar event.
    pub event_id: Uuid,
    /// Owning Calendar [`WidgetInstance`] identifier.
    pub widget_id: Uuid,
    /// Event title (non-empty).
    pub title: String,
    /// Calendar date stored in SQLite as `YYYY-MM-DD`.
    pub event_date: NaiveDate,
    /// Optional start time stored in SQLite as `HH:MM`.
    pub start_time: Option<NaiveTime>,
    /// Optional display badge color in `#RRGGBB` or `#RRGGBBAA` hex format.
    pub color_hex: Option<String>,
    /// Event origin (`Local` or `IcsImport`).
    pub source_type: CalendarEventSource,
}

impl CalendarEvent {
    /// Validates all ERD v2.1 domain invariants for this calendar event.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if `title` is empty or `color_hex` is malformed.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.title.trim().is_empty() {
            return Err(DomainError::Validation(
                "calendar event title must be non-empty".into(),
            ));
        }

        if let Some(ref color) = self.color_hex
            && !is_valid_hex_color(color)
        {
            return Err(DomainError::Validation(
                "calendar event color_hex must match #RRGGBB or #RRGGBBAA hex format".into(),
            ));
        }

        Ok(())
    }
}

/// Transient cached weather forecast attached 1-to-1 to a Weather [`WidgetInstance`] (`WEATHER_CACHE`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeatherCache {
    /// Unique identifier for this cache row.
    pub cache_id: Uuid,
    /// Owning Weather [`WidgetInstance`] identifier (unique 1-to-1).
    pub widget_id: Uuid,
    /// Human-readable location name.
    pub location_name: String,
    /// Geographic latitude (`-90.0..=90.0`).
    pub latitude: f64,
    /// Geographic longitude (`-180.0..=180.0`).
    pub longitude: f64,
    /// Unit system of `current_temp` and forecast payload.
    pub unit_system: TemperatureUnit,
    /// Current temperature value.
    pub current_temp: f64,
    /// Relative humidity percentage (`0..=100`).
    pub humidity_pct: u8,
    /// Provider weather condition code (non-empty).
    pub condition_code: String,
    /// Validated JSON string containing hourly/daily forecast data.
    pub forecast_json: String,
    /// UTC timestamp when the forecast was fetched.
    pub fetched_at: DateTime<Utc>,
}

impl WeatherCache {
    /// Validates all ERD v2.1 domain invariants for this weather cache record.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if coordinates, humidity, required strings,
    /// or `forecast_json` are invalid.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.location_name.trim().is_empty() {
            return Err(DomainError::Validation(
                "weather cache location_name must be non-empty".into(),
            ));
        }

        if !self.latitude.is_finite() || !(-90.0..=90.0).contains(&self.latitude) {
            return Err(DomainError::Validation(
                "weather cache latitude must be finite and within -90.0..=90.0".into(),
            ));
        }

        if !self.longitude.is_finite() || !(-180.0..=180.0).contains(&self.longitude) {
            return Err(DomainError::Validation(
                "weather cache longitude must be finite and within -180.0..=180.0".into(),
            ));
        }

        if !self.current_temp.is_finite() {
            return Err(DomainError::Validation(
                "weather cache current_temp must be finite".into(),
            ));
        }

        if self.humidity_pct > 100 {
            return Err(DomainError::Validation(
                "weather cache humidity_pct must be within 0..=100".into(),
            ));
        }

        if self.condition_code.trim().is_empty() {
            return Err(DomainError::Validation(
                "weather cache condition_code must be non-empty".into(),
            ));
        }

        serde_json::from_str::<serde_json::Value>(&self.forecast_json).map_err(|err| {
            DomainError::Validation(format!(
                "weather cache forecast_json must be valid JSON: {err}"
            ))
        })?;

        Ok(())
    }
}
