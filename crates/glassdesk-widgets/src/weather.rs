//! Weather Widget Evaluator, Open-Meteo Forecast/Geocoding parsers, & Vietnamese WMO mapping (`WP-3.4`).
//!
//! 100% Safe Rust (`#![forbid(unsafe_code)]`) with zero network calls inside `glassdesk-widgets`.
//! Live HTTPS fetching is delegated to `glassdesk-win32::http_client` (`ADR-006`).

use chrono::{DateTime, NaiveDate, Utc};
use glassdesk_core::DomainError;
use glassdesk_core::models::{
    TemperatureUnit, WeatherCache, WidgetInstance, WidgetSettings, WidgetSizePreset, WidgetType,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::contract::{
    NextWakeHint, WidgetContext, WidgetEvaluation, WidgetEvaluator, WidgetViewModel,
};

/// Minimum scheduled weather wakeup interval (`60 seconds`).
const MIN_WAKE_MS: u64 = 60_000;

/// Maximum scheduled weather wakeup interval (`6 hours`).
const MAX_WAKE_MS: u64 = 21_600_000;

/// Semantic weather condition icon classification derived from WMO weather codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WeatherConditionIcon {
    /// Clear sky during daytime (`WMO 0`).
    ClearDay,
    /// Clear sky at night (`WMO 0`).
    ClearNight,
    /// Mainly clear / partly cloudy daytime (`WMO 1, 2`).
    PartlyCloudyDay,
    /// Mainly clear / partly cloudy night (`WMO 1, 2`).
    PartlyCloudyNight,
    /// Overcast / cloudy (`WMO 3`).
    Cloudy,
    /// Fog or depositing rime fog (`WMO 45, 48`).
    Fog,
    /// Light to dense drizzle (`WMO 51, 53, 55`).
    Drizzle,
    /// Slight or moderate rain (`WMO 61, 63`).
    Rain,
    /// Heavy rain (`WMO 65`).
    HeavyRain,
    /// Freezing drizzle or freezing rain (`WMO 56, 57, 66, 67`).
    FreezingRain,
    /// Snowfall or snow grains (`WMO 71, 73, 75, 77, 85, 86`).
    Snow,
    /// Rain showers (`WMO 80, 81, 82`).
    RainShower,
    /// Thunderstorm with or without hail (`WMO 95, 96, 99`).
    Thunderstorm,
    /// Unrecognized WMO code fallback.
    Unknown,
}

/// Vietnamese weather condition description and icon paired with a WMO code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WmoCondition {
    /// Numeric WMO weather interpretation code (`0..=99`).
    pub code: u8,
    /// Concise Vietnamese condition label.
    pub label_vi: &'static str,
    /// Semantic icon identifier.
    pub icon: WeatherConditionIcon,
}

/// Maps a WMO weather code (`0..=99`) and `is_day` flag to a Vietnamese [`WmoCondition`].
#[must_use]
pub const fn describe_wmo_code(code: u8, is_day: bool) -> WmoCondition {
    let (label_vi, icon) = match code {
        0 => (
            "Trời quang",
            if is_day {
                WeatherConditionIcon::ClearDay
            } else {
                WeatherConditionIcon::ClearNight
            },
        ),
        1 => (
            "Ít mây",
            if is_day {
                WeatherConditionIcon::PartlyCloudyDay
            } else {
                WeatherConditionIcon::PartlyCloudyNight
            },
        ),
        2 => (
            "Có mây",
            if is_day {
                WeatherConditionIcon::PartlyCloudyDay
            } else {
                WeatherConditionIcon::PartlyCloudyNight
            },
        ),
        3 => ("Nhiều mây", WeatherConditionIcon::Cloudy),
        45 => ("Sương mù", WeatherConditionIcon::Fog),
        48 => ("Sương mù giá", WeatherConditionIcon::Fog),
        51 => ("Mưa phùn nhẹ", WeatherConditionIcon::Drizzle),
        53 => ("Mưa phùn vừa", WeatherConditionIcon::Drizzle),
        55 => ("Mưa phùn dày", WeatherConditionIcon::Drizzle),
        56 => ("Mưa phùn băng nhẹ", WeatherConditionIcon::FreezingRain),
        57 => ("Mưa phùn băng dày", WeatherConditionIcon::FreezingRain),
        61 => ("Mưa nhẹ", WeatherConditionIcon::Rain),
        63 => ("Mưa vừa", WeatherConditionIcon::Rain),
        65 => ("Mưa to", WeatherConditionIcon::HeavyRain),
        66 => ("Mưa băng nhẹ", WeatherConditionIcon::FreezingRain),
        67 => ("Mưa băng nặng", WeatherConditionIcon::FreezingRain),
        71 => ("Tuyết nhẹ", WeatherConditionIcon::Snow),
        73 => ("Tuyết vừa", WeatherConditionIcon::Snow),
        75 => ("Tuyết dày", WeatherConditionIcon::Snow),
        77 => ("Hạt tuyết", WeatherConditionIcon::Snow),
        80 => ("Mưa rào nhẹ", WeatherConditionIcon::RainShower),
        81 => ("Mưa rào vừa", WeatherConditionIcon::RainShower),
        82 => ("Mưa rào lớn", WeatherConditionIcon::RainShower),
        85 => ("Mưa tuyết nhẹ", WeatherConditionIcon::Snow),
        86 => ("Mưa tuyết dày", WeatherConditionIcon::Snow),
        95 => ("Dông", WeatherConditionIcon::Thunderstorm),
        96 => ("Dông kèm mưa đá nhẹ", WeatherConditionIcon::Thunderstorm),
        99 => ("Dông kèm mưa đá lớn", WeatherConditionIcon::Thunderstorm),
        _ => ("Không xác định", WeatherConditionIcon::Unknown),
    };

    WmoCondition {
        code,
        label_vi,
        icon,
    }
}

/// Canonical metric hourly forecast point stored inside [`WeatherCache::forecast_json`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HourlyForecastPoint {
    /// ISO-8601 local timestamp returned by Open-Meteo (e.g., `"2026-12-13T14:00"`).
    pub time_iso: String,
    /// Concise hour label (`"14:00"`).
    pub hour_label: String,
    /// Temperature in degrees Celsius.
    pub temp_c: f32,
    /// WMO weather code.
    pub wmo_code: u8,
    /// `true` during daytime hours.
    pub is_day: bool,
}

/// Canonical metric daily forecast point stored inside [`WeatherCache::forecast_json`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DailyForecastPoint {
    /// ISO-8601 date (`"2026-12-13"`).
    pub date_iso: String,
    /// Concise Vietnamese weekday label (`"CN"`, `"T2"`, ...).
    pub day_label: String,
    /// Daily minimum temperature in degrees Celsius.
    pub temp_min_c: f32,
    /// Daily maximum temperature in degrees Celsius.
    pub temp_max_c: f32,
    /// WMO weather code.
    pub wmo_code: u8,
}

/// Geocoded city candidate returned by Open-Meteo Geocoding API.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeocodedCity {
    /// Localized city name.
    pub name: String,
    /// Country name, if provided.
    pub country: Option<String>,
    /// Administrative region / province, if provided.
    pub admin1: Option<String>,
    /// Latitude in decimal degrees.
    pub latitude: f64,
    /// Longitude in decimal degrees.
    pub longitude: f64,
    /// IANA timezone identifier, if provided.
    pub timezone: Option<String>,
}

/// Render-ready hourly forecast item formatted in the user's configured unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeatherHourlyView {
    /// Short hour label (`"14:00"`).
    pub hour_label: String,
    /// Formatted temperature (`"24°C"` / `"75°F"`).
    pub temp_label: String,
    /// Semantic weather icon.
    pub icon: WeatherConditionIcon,
}

/// Render-ready daily forecast item formatted in the user's configured unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeatherDailyView {
    /// Concise Vietnamese weekday (`"H.nay"`, `"T2"`, ...).
    pub day_label: String,
    /// Vietnamese condition label.
    pub condition_label: String,
    /// Semantic weather icon.
    pub icon: WeatherConditionIcon,
    /// Formatted low temperature (`"18°C"`).
    pub min_temp_label: String,
    /// Formatted high temperature (`"26°C"`).
    pub max_temp_label: String,
}

/// OS-neutral, render-ready view model for the Weather widget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeatherWidgetView {
    /// Display location name.
    pub location_name: String,
    /// `true` when cached weather data is available.
    pub has_data: bool,
    /// `true` when cached data exceeds `max(refresh_interval_min * 2, 60)` minutes.
    pub is_stale: bool,
    /// Vietnamese freshness / offline status label.
    pub freshness_label: String,
    /// Formatted current temperature (`"24°C"` or `"--°"`).
    pub current_temp_label: String,
    /// Formatted apparent ("feels like") temperature, if available.
    pub apparent_temp_label: Option<String>,
    /// Vietnamese WMO condition label.
    pub condition_label: String,
    /// Semantic weather condition icon.
    pub condition_icon: WeatherConditionIcon,
    /// Formatted relative humidity (`"72%"`), if available.
    pub humidity_label: Option<String>,
    /// Formatted wind speed (`"12 km/h"`), if available.
    pub wind_speed_label: Option<String>,
    /// Today's high/low summary (`"C:27° T:20°"`), if daily forecast is available.
    pub today_high_low_label: Option<String>,
    /// Upcoming hourly slots capped by `WidgetSizePreset`.
    pub hourly: Vec<WeatherHourlyView>,
    /// Upcoming daily slots capped by `WidgetSizePreset`.
    pub daily: Vec<WeatherDailyView>,
    /// `true` if cache is missing or `age >= refresh_interval_min`.
    pub needs_refresh: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredForecastPayload {
    apparent_temp_c: f32,
    wind_speed_kmh: f32,
    is_day: bool,
    hourly: Vec<HourlyForecastPoint>,
    daily: Vec<DailyForecastPoint>,
}

/// Builds the HTTPS-only Open-Meteo Forecast API URL in metric Celsius (`km/h`) for `latitude, longitude`.
///
/// # Errors
/// Returns [`DomainError::Validation`] if coordinates are non-finite or out of range.
pub fn build_open_meteo_forecast_url(latitude: f64, longitude: f64) -> Result<String, DomainError> {
    if !latitude.is_finite() || !(-90.0..=90.0).contains(&latitude) {
        return Err(DomainError::Validation(
            "weather latitude must be finite and within -90.0..=90.0".into(),
        ));
    }
    if !longitude.is_finite() || !(-180.0..=180.0).contains(&longitude) {
        return Err(DomainError::Validation(
            "weather longitude must be finite and within -180.0..=180.0".into(),
        ));
    }

    Ok(format!(
        "https://api.open-meteo.com/v1/forecast?latitude={latitude:.4}&longitude={longitude:.4}&current=temperature_2m,relative_humidity_2m,apparent_temperature,is_day,weather_code,wind_speed_10m&hourly=temperature_2m,weather_code,is_day&daily=weather_code,temperature_2m_max,temperature_2m_min&timezone=auto&forecast_days=7"
    ))
}

/// Builds the HTTPS-only Open-Meteo Geocoding API URL with UTF-8 percent-encoded query.
///
/// # Errors
/// Returns [`DomainError::Validation`] if `query` is empty after trimming.
pub fn build_open_meteo_geocoding_url(query: &str, count: u8) -> Result<String, DomainError> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Err(DomainError::Validation(
            "weather geocoding query must be non-empty".into(),
        ));
    }
    let clamped_count = count.clamp(1, 20);
    let encoded = percent_encode_utf8(trimmed);
    Ok(format!(
        "https://geocoding-api.open-meteo.com/v1/search?name={encoded}&count={clamped_count}&language=vi&format=json"
    ))
}

fn percent_encode_utf8(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(*byte, b'-' | b'_' | b'.' | b'~') {
            out.push(*byte as char);
        } else if *byte == b' ' {
            out.push_str("%20");
        } else {
            out.push('%');
            out.push(hex_nibble(*byte >> 4));
            out.push(hex_nibble(*byte & 0x0F));
        }
    }
    out
}

const fn hex_nibble(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        _ => (b'A' + (n - 10)) as char,
    }
}

#[derive(Debug, Deserialize)]
struct OpenMeteoGeocodingResponse {
    #[serde(default)]
    results: Vec<OpenMeteoGeoResult>,
}

#[derive(Debug, Deserialize)]
struct OpenMeteoGeoResult {
    name: String,
    country: Option<String>,
    admin1: Option<String>,
    latitude: f64,
    longitude: f64,
    timezone: Option<String>,
}

/// Parses an Open-Meteo Geocoding JSON response into [`GeocodedCity`] results.
///
/// # Errors
/// Returns [`DomainError::Validation`] if the JSON is malformed.
pub fn parse_open_meteo_geocoding_json(json_str: &str) -> Result<Vec<GeocodedCity>, DomainError> {
    let parsed: OpenMeteoGeocodingResponse = serde_json::from_str(json_str).map_err(|err| {
        DomainError::Validation(format!("invalid Open-Meteo geocoding JSON: {err}"))
    })?;
    Ok(parsed
        .results
        .into_iter()
        .map(|r| GeocodedCity {
            name: r.name,
            country: r.country,
            admin1: r.admin1,
            latitude: r.latitude,
            longitude: r.longitude,
            timezone: r.timezone,
        })
        .collect())
}

#[derive(Debug, Deserialize)]
struct OpenMeteoForecastResponse {
    current: OpenMeteoCurrentBlock,
    #[serde(default)]
    hourly: Option<OpenMeteoHourlyBlock>,
    #[serde(default)]
    daily: Option<OpenMeteoDailyBlock>,
}

#[derive(Debug, Deserialize)]
struct OpenMeteoCurrentBlock {
    #[serde(default)]
    time: String,
    temperature_2m: f64,
    relative_humidity_2m: f64,
    apparent_temperature: f64,
    #[serde(default = "default_is_day")]
    is_day: u8,
    weather_code: u8,
    wind_speed_10m: f64,
}

const fn default_is_day() -> u8 {
    1
}

#[derive(Debug, Deserialize)]
struct OpenMeteoHourlyBlock {
    #[serde(default)]
    time: Vec<String>,
    #[serde(default)]
    temperature_2m: Vec<f32>,
    #[serde(default)]
    weather_code: Vec<u8>,
    #[serde(default)]
    is_day: Vec<u8>,
}

#[derive(Debug, Deserialize)]
struct OpenMeteoDailyBlock {
    #[serde(default)]
    time: Vec<String>,
    #[serde(default)]
    weather_code: Vec<u8>,
    #[serde(default)]
    temperature_2m_max: Vec<f32>,
    #[serde(default)]
    temperature_2m_min: Vec<f32>,
}

/// Parses an Open-Meteo Forecast JSON payload into a validated metric [`WeatherCache`] row.
///
/// # Errors
/// Returns [`DomainError::Validation`] if the JSON is malformed or violates [`WeatherCache`] invariants.
pub fn parse_open_meteo_forecast_to_cache(
    widget_id: Uuid,
    location_name: impl Into<String>,
    latitude: f64,
    longitude: f64,
    json_str: &str,
    fetched_at: DateTime<Utc>,
) -> Result<WeatherCache, DomainError> {
    let resp: OpenMeteoForecastResponse = serde_json::from_str(json_str).map_err(|err| {
        DomainError::Validation(format!("invalid Open-Meteo forecast JSON: {err}"))
    })?;

    let current_time_prefix = resp.current.time.as_str();
    let hourly = resp
        .hourly
        .map(|h| {
            let count = h
                .time
                .len()
                .min(h.temperature_2m.len())
                .min(h.weather_code.len());
            let start_idx = if current_time_prefix.is_empty() {
                0
            } else {
                h.time
                    .iter()
                    .position(|t| t.as_str() >= current_time_prefix)
                    .unwrap_or(0)
            };
            (start_idx..count)
                .take(24)
                .map(|i| {
                    let time_iso = h.time[i].clone();
                    let hour_label = time_iso
                        .split_once('T')
                        .map_or_else(|| time_iso.clone(), |(_, hhmm)| hhmm.to_string());
                    HourlyForecastPoint {
                        time_iso,
                        hour_label,
                        temp_c: h.temperature_2m[i],
                        wmo_code: h.weather_code[i],
                        is_day: h.is_day.get(i).copied().unwrap_or(1) != 0,
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    let daily = resp
        .daily
        .map(|d| {
            let count = d
                .time
                .len()
                .min(d.weather_code.len())
                .min(d.temperature_2m_max.len())
                .min(d.temperature_2m_min.len());
            (0..count)
                .take(7)
                .map(|i| {
                    let date_iso = d.time[i].clone();
                    let day_label = format_iso_date_vi_short(&date_iso, i == 0);
                    DailyForecastPoint {
                        date_iso,
                        day_label,
                        temp_min_c: d.temperature_2m_min[i],
                        temp_max_c: d.temperature_2m_max[i],
                        wmo_code: d.weather_code[i],
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    let payload = StoredForecastPayload {
        apparent_temp_c: resp.current.apparent_temperature as f32,
        wind_speed_kmh: resp.current.wind_speed_10m as f32,
        is_day: resp.current.is_day != 0,
        hourly,
        daily,
    };
    let forecast_json = serde_json::to_string(&payload)?;

    let cache = WeatherCache {
        cache_id: Uuid::new_v4(),
        widget_id,
        location_name: location_name.into(),
        latitude,
        longitude,
        unit_system: TemperatureUnit::Celsius,
        current_temp: resp.current.temperature_2m,
        humidity_pct: resp.current.relative_humidity_2m.round().clamp(0.0, 100.0) as u8,
        condition_code: resp.current.weather_code.to_string(),
        forecast_json,
        fetched_at,
    };
    cache.validate()?;
    Ok(cache)
}

fn format_iso_date_vi_short(date_iso: &str, is_today_idx: bool) -> String {
    if is_today_idx {
        return "H.nay".to_string();
    }
    let Ok(date) = NaiveDate::parse_from_str(date_iso, "%Y-%m-%d") else {
        return date_iso.to_string();
    };
    use chrono::Datelike;
    match date.weekday() {
        chrono::Weekday::Mon => "T2",
        chrono::Weekday::Tue => "T3",
        chrono::Weekday::Wed => "T4",
        chrono::Weekday::Thu => "T5",
        chrono::Weekday::Fri => "T6",
        chrono::Weekday::Sat => "T7",
        chrono::Weekday::Sun => "CN",
    }
    .to_string()
}

/// Converts a Celsius temperature into `unit`.
#[must_use]
pub const fn convert_temperature(temp_c: f32, unit: TemperatureUnit) -> f32 {
    match unit {
        TemperatureUnit::Celsius => temp_c,
        TemperatureUnit::Fahrenheit => temp_c * 1.8 + 32.0,
    }
}

/// Formats a Celsius temperature rounded cleanly in `unit` (e.g., `"24°C"` or `"75°F"`).
#[must_use]
pub fn format_temperature(temp_c: f32, unit: TemperatureUnit) -> String {
    let val = convert_temperature(temp_c, unit).round() as i32;
    let suffix = match unit {
        TemperatureUnit::Celsius => "°C",
        TemperatureUnit::Fahrenheit => "°F",
    };
    format!("{val}{suffix}")
}

/// Formats a cache age in seconds into a concise Vietnamese relative age label.
#[must_use]
pub fn format_vietnamese_age(age_secs: i64) -> String {
    let clamped = age_secs.max(0);
    if clamped < 60 {
        "Vừa cập nhật".to_string()
    } else if clamped < 3600 {
        format!("{} phút trước", clamped / 60)
    } else if clamped < 86_400 {
        format!("{} giờ trước", clamped / 3600)
    } else {
        format!("{} ngày trước", clamped / 86_400)
    }
}

/// Returns the maximum hourly forecast slots displayed for `size`.
#[must_use]
pub const fn max_hourly_slots_for_size(size: WidgetSizePreset) -> usize {
    match size {
        WidgetSizePreset::Small2x2 => 0,
        WidgetSizePreset::Medium4x2 => 4,
        WidgetSizePreset::Large4x4 => 5,
    }
}

/// Returns the maximum daily forecast slots displayed for `size`.
#[must_use]
pub const fn max_daily_slots_for_size(size: WidgetSizePreset) -> usize {
    match size {
        WidgetSizePreset::Small2x2 | WidgetSizePreset::Medium4x2 => 0,
        WidgetSizePreset::Large4x4 => 5,
    }
}

/// Pure evaluator for [`WidgetType::Weather`] reading offline [`WeatherCache`] from `WorkspaceStateStore`.
#[derive(Debug, Clone, Copy, Default)]
pub struct WeatherWidgetEvaluator;

impl WidgetEvaluator for WeatherWidgetEvaluator {
    fn widget_type(&self) -> WidgetType {
        WidgetType::Weather
    }

    fn evaluate(
        &self,
        instance: &WidgetInstance,
        ctx: &WidgetContext<'_>,
    ) -> Result<WidgetEvaluation, DomainError> {
        let WidgetSettings::Weather(ref cfg) = instance.settings else {
            return Err(DomainError::Validation(format!(
                "WeatherWidgetEvaluator expected WidgetSettings::Weather, got {:?}",
                instance.settings.widget_type()
            )));
        };
        if instance.widget_type != WidgetType::Weather {
            return Err(DomainError::Validation(format!(
                "WeatherWidgetEvaluator expected WidgetType::Weather, got {:?}",
                instance.widget_type
            )));
        }
        cfg.validate()?;

        let Some(cache) = ctx.store.weather_caches.get(&instance.widget_id) else {
            return Ok(WidgetEvaluation {
                widget_id: instance.widget_id,
                size_preset: instance.size_preset,
                view: WidgetViewModel::Weather(WeatherWidgetView {
                    location_name: cfg.city_name.clone(),
                    has_data: false,
                    is_stale: true,
                    freshness_label: "Chưa có dữ liệu thời tiết".to_string(),
                    current_temp_label: "--°".to_string(),
                    apparent_temp_label: None,
                    condition_label: "Chưa cập nhật".to_string(),
                    condition_icon: WeatherConditionIcon::Unknown,
                    humidity_label: None,
                    wind_speed_label: None,
                    today_high_low_label: None,
                    hourly: Vec::new(),
                    daily: Vec::new(),
                    needs_refresh: true,
                }),
                next_wake: NextWakeHint::AtInterval {
                    delay_ms: MIN_WAKE_MS,
                },
            });
        };

        let age_secs = ctx
            .now_utc
            .signed_duration_since(cache.fetched_at)
            .num_seconds()
            .max(0);
        let refresh_secs = i64::from(cfg.refresh_interval_min) * 60;
        let stale_threshold_secs =
            i64::from(cfg.refresh_interval_min.saturating_mul(2).max(60)) * 60;
        let is_stale = age_secs > stale_threshold_secs;
        let needs_refresh = age_secs >= refresh_secs;

        let base_age = format_vietnamese_age(age_secs);
        let freshness_label = if is_stale {
            format!("{base_age} (Ngoại tuyến)")
        } else {
            base_age
        };

        let payload: Option<StoredForecastPayload> =
            serde_json::from_str(&cache.forecast_json).ok();
        let is_day = payload.as_ref().is_none_or(|p| p.is_day);
        let wmo_code = cache.condition_code.trim().parse::<u8>().unwrap_or(255);
        let cond = describe_wmo_code(wmo_code, is_day);

        let current_temp_c = match cache.unit_system {
            TemperatureUnit::Celsius => cache.current_temp as f32,
            TemperatureUnit::Fahrenheit => ((cache.current_temp - 32.0) / 1.8) as f32,
        };

        let hourly_cap = max_hourly_slots_for_size(instance.size_preset);
        let daily_cap = max_daily_slots_for_size(instance.size_preset);

        let hourly = payload
            .as_ref()
            .map(|p| {
                p.hourly
                    .iter()
                    .take(hourly_cap)
                    .map(|pt| WeatherHourlyView {
                        hour_label: pt.hour_label.clone(),
                        temp_label: format_temperature(pt.temp_c, cfg.unit),
                        icon: describe_wmo_code(pt.wmo_code, pt.is_day).icon,
                    })
                    .collect()
            })
            .unwrap_or_default();

        let daily = payload
            .as_ref()
            .map(|p| {
                p.daily
                    .iter()
                    .take(daily_cap)
                    .map(|d| {
                        let d_cond = describe_wmo_code(d.wmo_code, true);
                        WeatherDailyView {
                            day_label: d.day_label.clone(),
                            condition_label: d_cond.label_vi.to_string(),
                            icon: d_cond.icon,
                            min_temp_label: format_temperature(d.temp_min_c, cfg.unit),
                            max_temp_label: format_temperature(d.temp_max_c, cfg.unit),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();

        let today_high_low_label = payload.as_ref().and_then(|p| p.daily.first()).map(|today| {
            let hi = convert_temperature(today.temp_max_c, cfg.unit).round() as i32;
            let lo = convert_temperature(today.temp_min_c, cfg.unit).round() as i32;
            format!("C:{hi}° T:{lo}°")
        });

        let remaining_secs = refresh_secs.saturating_sub(age_secs);
        let delay_ms = if needs_refresh {
            MIN_WAKE_MS
        } else {
            ((remaining_secs as u64) * 1000).clamp(MIN_WAKE_MS, MAX_WAKE_MS)
        };

        let view = WeatherWidgetView {
            location_name: if cache.location_name.trim().is_empty() {
                cfg.city_name.clone()
            } else {
                cache.location_name.clone()
            },
            has_data: true,
            is_stale,
            freshness_label,
            current_temp_label: format_temperature(current_temp_c, cfg.unit),
            apparent_temp_label: payload
                .as_ref()
                .map(|p| format_temperature(p.apparent_temp_c, cfg.unit)),
            condition_label: cond.label_vi.to_string(),
            condition_icon: cond.icon,
            humidity_label: Some(format!("{}%", cache.humidity_pct)),
            wind_speed_label: payload
                .as_ref()
                .map(|p| format!("{} km/h", p.wind_speed_kmh.round() as i32)),
            today_high_low_label,
            hourly,
            daily,
            needs_refresh,
        };

        Ok(WidgetEvaluation {
            widget_id: instance.widget_id,
            size_preset: instance.size_preset,
            view: WidgetViewModel::Weather(view),
            next_wake: NextWakeHint::AtInterval { delay_ms },
        })
    }
}
