//! Offline deterministic unit & integration tests for `WP-3.4`:
//! Open-Meteo URL builders, Geocoding & Forecast JSON parsing, WMO Vietnamese mapping,
//! `°C`/`°F` conversion, offline `WeatherCache` staleness, and `NextWakeHint`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use chrono::{Duration, FixedOffset, TimeZone, Utc};
use glassdesk_core::models::{
    ClockSettings, TemperatureUnit, WeatherLocationMode, WeatherSettings, WidgetInstance,
    WidgetSettings, WidgetSizePreset, WidgetType,
};
use glassdesk_core::{Database, DomainError, WorkspaceStateStore};
use glassdesk_widgets::{
    NextWakeHint, WeatherConditionIcon, WeatherWidgetEvaluator, WidgetContext, WidgetEvaluator,
    WidgetViewModel, build_open_meteo_forecast_url, build_open_meteo_geocoding_url,
    convert_temperature, describe_wmo_code, evaluate_widget, format_temperature,
    format_vietnamese_age, max_daily_slots_for_size, max_hourly_slots_for_size,
    parse_open_meteo_forecast_to_cache, parse_open_meteo_geocoding_json,
};
use uuid::Uuid;

fn test_store() -> WorkspaceStateStore {
    let db = Database::open_in_memory().expect("in-memory db");
    WorkspaceStateStore::load_active_from_db(&db).expect("load store")
}

fn hanoi_offset() -> FixedOffset {
    FixedOffset::east_opt(7 * 3600).expect("+07:00")
}

fn make_weather_instance(
    size_preset: WidgetSizePreset,
    unit: TemperatureUnit,
    refresh_interval_min: u16,
) -> WidgetInstance {
    let (col_span, row_span) = size_preset.span();
    WidgetInstance {
        widget_id: Uuid::new_v4(),
        layout_id: Uuid::new_v4(),
        theme_override_id: None,
        widget_type: WidgetType::Weather,
        size_preset,
        grid_col: 0,
        grid_row: 0,
        col_span,
        row_span,
        settings: WidgetSettings::Weather(WeatherSettings {
            location_mode: WeatherLocationMode::Manual,
            city_name: "Hà Nội".into(),
            latitude: 21.0285,
            longitude: 105.8542,
            unit,
            refresh_interval_min,
        }),
    }
}

#[test]
fn open_meteo_url_builders_validate_coords_and_encode_vietnamese_queries() {
    let forecast_url = build_open_meteo_forecast_url(21.0285, 105.8542).expect("valid coords");
    assert!(forecast_url.starts_with("https://api.open-meteo.com/v1/forecast?"));
    assert!(forecast_url.contains("latitude=21.0285&longitude=105.8542"));
    assert!(forecast_url.contains("timezone=auto"));

    assert!(build_open_meteo_forecast_url(91.0, 0.0).is_err());
    assert!(build_open_meteo_forecast_url(0.0, -181.0).is_err());
    assert!(build_open_meteo_forecast_url(f64::NAN, 0.0).is_err());

    let geo_url = build_open_meteo_geocoding_url("Hà Nội", 50).expect("valid query");
    assert!(geo_url.starts_with("https://geocoding-api.open-meteo.com/v1/search?name="));
    assert!(geo_url.contains("H%C3%A0%20N%E1%BB%99i"));
    assert!(geo_url.contains("&count=20&language=vi&format=json"));

    assert!(build_open_meteo_geocoding_url("   ", 5).is_err());
}

#[test]
fn wmo_code_mapping_covers_day_night_rain_fog_snow_storm_and_unknown() {
    let clear_day = describe_wmo_code(0, true);
    assert_eq!(clear_day.label_vi, "Trời quang");
    assert_eq!(clear_day.icon, WeatherConditionIcon::ClearDay);

    let clear_night = describe_wmo_code(0, false);
    assert_eq!(clear_night.icon, WeatherConditionIcon::ClearNight);

    assert_eq!(
        describe_wmo_code(2, false).icon,
        WeatherConditionIcon::PartlyCloudyNight
    );
    assert_eq!(describe_wmo_code(3, true).label_vi, "Nhiều mây");
    assert_eq!(describe_wmo_code(45, true).icon, WeatherConditionIcon::Fog);
    assert_eq!(
        describe_wmo_code(53, true).icon,
        WeatherConditionIcon::Drizzle
    );
    assert_eq!(describe_wmo_code(61, true).icon, WeatherConditionIcon::Rain);
    assert_eq!(
        describe_wmo_code(65, true).icon,
        WeatherConditionIcon::HeavyRain
    );
    assert_eq!(
        describe_wmo_code(67, true).icon,
        WeatherConditionIcon::FreezingRain
    );
    assert_eq!(describe_wmo_code(73, true).icon, WeatherConditionIcon::Snow);
    assert_eq!(
        describe_wmo_code(81, true).icon,
        WeatherConditionIcon::RainShower
    );
    assert_eq!(
        describe_wmo_code(95, true).icon,
        WeatherConditionIcon::Thunderstorm
    );

    let unknown = describe_wmo_code(200, true);
    assert_eq!(unknown.label_vi, "Không xác định");
    assert_eq!(unknown.icon, WeatherConditionIcon::Unknown);
}

#[test]
fn geocoding_and_forecast_json_parsing_and_temperature_units() {
    let geo_json = r#"{
        "results": [
            {
                "name": "Hà Nội",
                "country": "Việt Nam",
                "admin1": "Hà Nội",
                "latitude": 21.0245,
                "longitude": 105.8412,
                "timezone": "Asia/Bangkok"
            }
        ]
    }"#;
    let cities = parse_open_meteo_geocoding_json(geo_json).expect("valid geo json");
    assert_eq!(cities.len(), 1);
    assert_eq!(cities[0].name, "Hà Nội");
    assert_eq!(cities[0].country.as_deref(), Some("Việt Nam"));
    assert!(parse_open_meteo_geocoding_json("{not json").is_err());

    assert!((convert_temperature(25.0, TemperatureUnit::Celsius) - 25.0).abs() < 1e-4);
    assert!((convert_temperature(25.0, TemperatureUnit::Fahrenheit) - 77.0).abs() < 1e-4);
    assert_eq!(format_temperature(24.4, TemperatureUnit::Celsius), "24°C");
    assert_eq!(
        format_temperature(25.0, TemperatureUnit::Fahrenheit),
        "77°F"
    );

    assert_eq!(format_vietnamese_age(30), "Vừa cập nhật");
    assert_eq!(format_vietnamese_age(900), "15 phút trước");
    assert_eq!(format_vietnamese_age(7200), "2 giờ trước");
    assert_eq!(format_vietnamese_age(172_800), "2 ngày trước");
}

#[test]
fn offline_weather_cache_evaluation_covers_missing_fresh_stale_units_and_size_caps() {
    assert_eq!(max_hourly_slots_for_size(WidgetSizePreset::Small2x2), 0);
    assert_eq!(max_hourly_slots_for_size(WidgetSizePreset::Medium4x2), 4);
    assert_eq!(max_hourly_slots_for_size(WidgetSizePreset::Large4x4), 5);
    assert_eq!(max_daily_slots_for_size(WidgetSizePreset::Small2x2), 0);
    assert_eq!(max_daily_slots_for_size(WidgetSizePreset::Medium4x2), 0);
    assert_eq!(max_daily_slots_for_size(WidgetSizePreset::Large4x4), 5);
    assert_eq!(WeatherWidgetEvaluator.widget_type(), WidgetType::Weather);

    let mut store = test_store();
    let now = Utc
        .with_ymd_and_hms(2026, 12, 13, 4, 0, 0)
        .single()
        .unwrap();
    let inst_large =
        make_weather_instance(WidgetSizePreset::Large4x4, TemperatureUnit::Celsius, 30);

    // 1. Missing cache -> clean empty state + needs_refresh = true + 60s wake.
    let ctx_empty = WidgetContext {
        store: &store,
        now_utc: now,
        local_offset: hanoi_offset(),
    };
    let eval_empty = evaluate_widget(&inst_large, &ctx_empty).expect("empty evaluates");
    assert_eq!(
        eval_empty.next_wake,
        NextWakeHint::AtInterval { delay_ms: 60_000 }
    );
    let WidgetViewModel::Weather(v_empty) = eval_empty.view else {
        panic!("expected Weather");
    };
    assert!(!v_empty.has_data);
    assert!(v_empty.needs_refresh);
    assert_eq!(v_empty.freshness_label, "Chưa có dữ liệu thời tiết");
    assert_eq!(v_empty.current_temp_label, "--°");

    // 2. Parse realistic Open-Meteo forecast JSON into WeatherCache.
    let sample_json = r#"{
        "current": {
            "time": "2026-12-13T11:00",
            "temperature_2m": 25.0,
            "relative_humidity_2m": 72,
            "apparent_temperature": 26.2,
            "is_day": 1,
            "weather_code": 2,
            "wind_speed_10m": 12.4
        },
        "hourly": {
            "time": [
                "2026-12-13T10:00",
                "2026-12-13T11:00",
                "2026-12-13T12:00",
                "2026-12-13T13:00",
                "2026-12-13T14:00",
                "2026-12-13T15:00",
                "2026-12-13T16:00"
            ],
            "temperature_2m": [23.0, 25.0, 26.0, 27.0, 26.5, 25.5, 24.0],
            "weather_code": [1, 2, 2, 3, 61, 61, 3],
            "is_day": [1, 1, 1, 1, 1, 1, 1]
        },
        "daily": {
            "time": ["2026-12-13", "2026-12-14", "2026-12-15", "2026-12-16", "2026-12-17", "2026-12-18"],
            "weather_code": [2, 61, 3, 0, 1, 95],
            "temperature_2m_max": [27.0, 24.0, 23.0, 26.0, 28.0, 25.0],
            "temperature_2m_min": [20.0, 19.0, 18.0, 17.0, 19.0, 20.0]
        }
    }"#;
    let cache = parse_open_meteo_forecast_to_cache(
        inst_large.widget_id,
        "Hà Nội",
        21.0285,
        105.8542,
        sample_json,
        now - Duration::minutes(10),
    )
    .expect("parse forecast");
    store.weather_caches.insert(inst_large.widget_id, cache);

    // Fresh cache (10 min old < 30 min refresh): remaining 20 min = 1,200,000 ms.
    let ctx_fresh = WidgetContext {
        store: &store,
        now_utc: now,
        local_offset: hanoi_offset(),
    };
    let eval_fresh = evaluate_widget(&inst_large, &ctx_fresh).expect("fresh evaluates");
    assert_eq!(
        eval_fresh.next_wake,
        NextWakeHint::AtInterval {
            delay_ms: 1_200_000
        }
    );
    let WidgetViewModel::Weather(v_fresh) = eval_fresh.view else {
        panic!("expected Weather");
    };
    assert!(v_fresh.has_data);
    assert!(!v_fresh.is_stale);
    assert!(!v_fresh.needs_refresh);
    assert_eq!(v_fresh.freshness_label, "10 phút trước");
    assert_eq!(v_fresh.current_temp_label, "25°C");
    assert_eq!(v_fresh.condition_label, "Có mây");
    assert_eq!(v_fresh.humidity_label.as_deref(), Some("72%"));
    assert_eq!(v_fresh.wind_speed_label.as_deref(), Some("12 km/h"));
    assert_eq!(v_fresh.today_high_low_label.as_deref(), Some("C:27° T:20°"));
    assert_eq!(v_fresh.hourly.len(), 5);
    assert_eq!(v_fresh.hourly[0].hour_label, "11:00");
    assert_eq!(v_fresh.daily.len(), 5);
    assert_eq!(v_fresh.daily[0].day_label, "H.nay");

    // Fahrenheit + Medium4x2 -> 4 hourly, 0 daily, 77°F.
    let mut inst_med_f = inst_large.clone();
    inst_med_f.size_preset = WidgetSizePreset::Medium4x2;
    inst_med_f.settings = WidgetSettings::Weather(WeatherSettings {
        location_mode: WeatherLocationMode::Manual,
        city_name: "Hà Nội".into(),
        latitude: 21.0285,
        longitude: 105.8542,
        unit: TemperatureUnit::Fahrenheit,
        refresh_interval_min: 30,
    });
    let WidgetViewModel::Weather(v_med) = evaluate_widget(&inst_med_f, &ctx_fresh).unwrap().view
    else {
        panic!("expected Weather");
    };
    assert_eq!(v_med.current_temp_label, "77°F");
    assert_eq!(v_med.hourly.len(), 4);
    assert_eq!(v_med.daily.len(), 0);

    // Stale cache (90 min old > 60 min threshold) -> is_stale = true, "(Ngoại tuyến)" suffix.
    let ctx_stale = WidgetContext {
        store: &store,
        now_utc: now + Duration::minutes(80),
        local_offset: hanoi_offset(),
    };
    let eval_stale = evaluate_widget(&inst_large, &ctx_stale).unwrap();
    assert_eq!(
        eval_stale.next_wake,
        NextWakeHint::AtInterval { delay_ms: 60_000 }
    );
    let WidgetViewModel::Weather(v_stale) = eval_stale.view else {
        panic!("expected Weather");
    };
    assert!(v_stale.is_stale);
    assert!(v_stale.needs_refresh);
    assert_eq!(v_stale.freshness_label, "1 giờ trước (Ngoại tuyến)");

    // Mismatched type/settings rejected cleanly.
    let bad = WidgetInstance {
        widget_id: Uuid::new_v4(),
        layout_id: Uuid::new_v4(),
        theme_override_id: None,
        widget_type: WidgetType::Weather,
        size_preset: WidgetSizePreset::Small2x2,
        grid_col: 0,
        grid_row: 0,
        col_span: 2,
        row_span: 2,
        settings: WidgetSettings::Clock(ClockSettings::default()),
    };
    assert!(matches!(
        WeatherWidgetEvaluator.evaluate(&bad, &ctx_stale),
        Err(DomainError::Validation(_))
    ));
}
