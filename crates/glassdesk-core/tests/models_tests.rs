//! Unit tests for GlassDesk ERD v2.1 domain models and canonical `WidgetSettings` JSON schemas.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use chrono::{NaiveDate, NaiveTime, Utc};
use serde_json::Value;
use uuid::Uuid;

use glassdesk_core::DomainError;
use glassdesk_core::models::{
    AppGroup, AppItem, AppTargetType, CalendarEvent, CalendarEventSource, CalendarSettings,
    CalendarViewMode, ClockSettings, ClockStyle, GlassThemeConfig, GroupDisplayStyle, IcsSource,
    ItemsPerPage, MonitorLayout, NoteEntry, NotesSettings, TemperatureUnit, TimezoneEntry,
    WeatherCache, WeatherLocationMode, WeatherSettings, WeekStartDay, WidgetInstance,
    WidgetSettings, WidgetSizePreset, WidgetType, WorkspaceProfile,
};

#[test]
fn default_liquid_glass_theme_is_valid() {
    let theme = GlassThemeConfig::default_liquid_glass();
    assert!(theme.validate().is_ok());
    assert_eq!(theme.theme_name, "Liquid Glass");
    assert!(theme.adaptive_contrast);
}

#[test]
fn theme_validation_rejects_out_of_range_and_malformed_fields() {
    let base = GlassThemeConfig::default_liquid_glass();

    let mut empty_name = base.clone();
    empty_name.theme_name = "   ".into();
    assert!(matches!(
        empty_name.validate(),
        Err(DomainError::Validation(_))
    ));

    let mut long_name = base.clone();
    long_name.theme_name = "a".repeat(65);
    assert!(matches!(
        long_name.validate(),
        Err(DomainError::Validation(_))
    ));

    let mut bad_blur = base.clone();
    bad_blur.blur_radius = 40.1;
    assert!(matches!(
        bad_blur.validate(),
        Err(DomainError::Validation(_))
    ));

    let mut nan_blur = base.clone();
    nan_blur.blur_radius = f32::NAN;
    assert!(matches!(
        nan_blur.validate(),
        Err(DomainError::Validation(_))
    ));

    let mut bad_opacity = base.clone();
    bad_opacity.opacity = 0.04;
    assert!(matches!(
        bad_opacity.validate(),
        Err(DomainError::Validation(_))
    ));

    let mut bad_refraction = base.clone();
    bad_refraction.refraction_strength = 1.2;
    assert!(matches!(
        bad_refraction.validate(),
        Err(DomainError::Validation(_))
    ));

    let mut bad_specular = base.clone();
    bad_specular.specular_intensity = -0.1;
    assert!(matches!(
        bad_specular.validate(),
        Err(DomainError::Validation(_))
    ));

    let mut bad_corner = base.clone();
    bad_corner.corner_radius_px = 65;
    assert!(matches!(
        bad_corner.validate(),
        Err(DomainError::Validation(_))
    ));

    let mut bad_tint_short = base.clone();
    bad_tint_short.tint_rgba = "#FFFFFF".into();
    assert!(matches!(
        bad_tint_short.validate(),
        Err(DomainError::Validation(_))
    ));

    let mut bad_tint_hex = base;
    bad_tint_hex.tint_rgba = "#GGGGGGFF".into();
    assert!(matches!(
        bad_tint_hex.validate(),
        Err(DomainError::Validation(_))
    ));
}

#[test]
fn profile_and_monitor_layout_validation() {
    let now = Utc::now();
    let mut profile = WorkspaceProfile {
        profile_id: Uuid::new_v4(),
        name: "Work".into(),
        is_active: true,
        is_layout_locked: false,
        default_theme_id: Uuid::new_v4(),
        created_at: now,
        updated_at: now,
    };
    assert!(profile.validate().is_ok());

    profile.name = "".into();
    assert!(matches!(
        profile.validate(),
        Err(DomainError::Validation(_))
    ));

    let base_layout = MonitorLayout {
        layout_id: Uuid::new_v4(),
        profile_id: profile.profile_id,
        monitor_device_id: r"\\.\DISPLAY1".into(),
        grid_cols: 16,
        grid_rows: 9,
        cell_size_px: 96,
        hide_native_desktop_icons: true,
    };
    assert!(base_layout.validate().is_ok());

    let mut small_cols = base_layout.clone();
    small_cols.grid_cols = 3;
    assert!(matches!(
        small_cols.validate(),
        Err(DomainError::Validation(_))
    ));

    let mut small_rows = base_layout.clone();
    small_rows.grid_rows = 3;
    assert!(matches!(
        small_rows.validate(),
        Err(DomainError::Validation(_))
    ));

    let mut small_cell = base_layout.clone();
    small_cell.cell_size_px = 47;
    assert!(matches!(
        small_cell.validate(),
        Err(DomainError::Validation(_))
    ));

    let mut huge_cell = base_layout;
    huge_cell.cell_size_px = 257;
    assert!(matches!(
        huge_cell.validate(),
        Err(DomainError::Validation(_))
    ));
}

#[test]
fn app_group_and_app_item_validation_enforces_erd_invariants() {
    assert_eq!(ItemsPerPage::Nine.count(), 9);
    assert_eq!(ItemsPerPage::Sixteen.count(), 16);
    assert_eq!(ItemsPerPage::try_from(9u8).unwrap(), ItemsPerPage::Nine);
    assert_eq!(ItemsPerPage::try_from(16u8).unwrap(), ItemsPerPage::Sixteen);
    assert!(ItemsPerPage::try_from(12u8).is_err());

    let group = AppGroup {
        group_id: Uuid::new_v4(),
        layout_id: Uuid::new_v4(),
        theme_override_id: None,
        title: "Dev Tools".into(),
        display_style: GroupDisplayStyle::AppLibraryTile,
        grid_col: 0,
        grid_row: 0,
        col_span: 2,
        row_span: 2,
        items_per_page: ItemsPerPage::Nine,
        show_label: true,
        auto_collapse_on_launch: true,
        auto_sort_by_usage: false,
    };
    assert!(group.validate().is_ok());

    // Standalone item with coordinates is valid.
    let mut item = AppItem {
        item_id: Uuid::new_v4(),
        layout_id: group.layout_id,
        group_id: None,
        label: "Terminal".into(),
        target_type: AppTargetType::StoreAppAumid,
        target_path_or_aumid: "Microsoft.WindowsTerminal_8wekyb3d8bbwe!App".into(),
        launch_arguments: None,
        icon_cache_path: Some(r"C:\cache\icons\wt.png".into()),
        custom_icon_path: None,
        grid_col: Some(2),
        grid_row: Some(1),
        sort_order: 0,
        launch_count: 5,
        last_launched_at: Some(Utc::now()),
    };
    assert!(item.validate().is_ok());

    // Standalone item missing grid_row MUST fail.
    item.grid_row = None;
    assert!(matches!(item.validate(), Err(DomainError::Validation(_))));

    // Grouped item without coordinates is valid.
    item.group_id = Some(group.group_id);
    item.grid_col = None;
    item.grid_row = None;
    assert!(item.validate().is_ok());

    // Empty target path fails.
    item.target_path_or_aumid = "  ".into();
    assert!(matches!(item.validate(), Err(DomainError::Validation(_))));
}

#[test]
fn canonical_widget_settings_json_matches_sadd_v1_exact_field_names() {
    // 1. ClockSettings
    let clock = WidgetSettings::Clock(ClockSettings {
        style: ClockStyle::Analog,
        use_24h: true,
        show_seconds: true,
        show_date: true,
        timezones: vec![TimezoneEntry {
            label: "Tokyo".into(),
            iana_tz: "Asia/Tokyo".into(),
        }],
    });
    let clock_json = clock.to_json_string().unwrap();
    let v: Value = serde_json::from_str(&clock_json).unwrap();
    assert_eq!(v["style"], "Analog");
    assert_eq!(v["use_24h"], true);
    assert_eq!(v["show_seconds"], true);
    assert_eq!(v["show_date"], true);
    assert_eq!(v["timezones"][0]["label"], "Tokyo");
    assert_eq!(v["timezones"][0]["iana_tz"], "Asia/Tokyo");
    assert_eq!(
        WidgetSettings::from_json_str(WidgetType::Clock, &clock_json).unwrap(),
        clock
    );

    // 2. CalendarSettings
    let calendar = WidgetSettings::Calendar(CalendarSettings {
        view_mode: CalendarViewMode::Week,
        week_starts_on: WeekStartDay::Sunday,
        ics_sources: vec![IcsSource {
            label: "Team".into(),
            path: r"C:\Users\Dev\team.ics".into(),
        }],
    });
    let cal_json = calendar.to_json_string().unwrap();
    let v: Value = serde_json::from_str(&cal_json).unwrap();
    assert_eq!(v["view_mode"], "Week");
    assert_eq!(v["week_starts_on"], "Sunday");
    assert_eq!(v["ics_sources"][0]["label"], "Team");
    assert_eq!(v["ics_sources"][0]["path"], r"C:\Users\Dev\team.ics");
    assert_eq!(
        WidgetSettings::from_json_str(WidgetType::Calendar, &cal_json).unwrap(),
        calendar
    );

    // 3. NotesSettings
    let note_id = Uuid::new_v4();
    let notes = WidgetSettings::Notes(NotesSettings {
        active_note_id: Some(note_id),
        font_size_pt: 16,
        show_checkbox_progress: true,
    });
    let notes_json = notes.to_json_string().unwrap();
    let v: Value = serde_json::from_str(&notes_json).unwrap();
    assert_eq!(v["active_note_id"], note_id.to_string());
    assert_eq!(v["font_size_pt"], 16);
    assert_eq!(v["show_checkbox_progress"], true);
    assert_eq!(
        WidgetSettings::from_json_str(WidgetType::Notes, &notes_json).unwrap(),
        notes
    );

    // 4. WeatherSettings
    let weather = WidgetSettings::Weather(WeatherSettings {
        location_mode: WeatherLocationMode::Manual,
        city_name: "Ho Chi Minh City".into(),
        latitude: 10.8231,
        longitude: 106.6297,
        unit: TemperatureUnit::Celsius,
        refresh_interval_min: 30,
    });
    let weather_json = weather.to_json_string().unwrap();
    let v: Value = serde_json::from_str(&weather_json).unwrap();
    assert_eq!(v["location_mode"], "Manual");
    assert_eq!(v["city_name"], "Ho Chi Minh City");
    assert_eq!(v["latitude"], 10.8231);
    assert_eq!(v["longitude"], 106.6297);
    assert_eq!(v["unit"], "Celsius");
    assert_eq!(v["refresh_interval_min"], 30);
    assert_eq!(
        WidgetSettings::from_json_str(WidgetType::Weather, &weather_json).unwrap(),
        weather
    );
}

#[test]
fn widget_size_preset_spans_and_serialization() {
    assert_eq!(WidgetSizePreset::Small2x2.span(), (2, 2));
    assert_eq!(WidgetSizePreset::Medium4x2.span(), (4, 2));
    assert_eq!(WidgetSizePreset::Large4x4.span(), (4, 4));
    assert_eq!(
        serde_json::to_string(&WidgetSizePreset::Small2x2).unwrap(),
        "\"Small_2x2\""
    );
    assert_eq!(
        serde_json::to_string(&WidgetSizePreset::Medium4x2).unwrap(),
        "\"Medium_4x2\""
    );
    assert_eq!(
        serde_json::to_string(&WidgetSizePreset::Large4x4).unwrap(),
        "\"Large_4x4\""
    );
}

#[test]
fn widget_type_mismatch_and_child_validations() {
    let mismatched = WidgetInstance {
        widget_id: Uuid::new_v4(),
        layout_id: Uuid::new_v4(),
        theme_override_id: None,
        widget_type: WidgetType::Clock,
        size_preset: WidgetSizePreset::Small2x2,
        grid_col: 0,
        grid_row: 0,
        col_span: 2,
        row_span: 2,
        settings: WidgetSettings::Notes(NotesSettings::default()),
    };
    assert!(matches!(
        mismatched.validate(),
        Err(DomainError::Validation(_))
    ));

    let bad_notes = NotesSettings {
        active_note_id: None,
        font_size_pt: 7,
        show_checkbox_progress: true,
    };
    assert!(matches!(
        bad_notes.validate(),
        Err(DomainError::Validation(_))
    ));

    let bad_weather = WeatherSettings {
        refresh_interval_min: 4,
        ..WeatherSettings::default()
    };
    assert!(matches!(
        bad_weather.validate(),
        Err(DomainError::Validation(_))
    ));

    let bad_note_entry = NoteEntry {
        note_id: Uuid::new_v4(),
        widget_id: Uuid::new_v4(),
        title: "Todo".into(),
        markdown_body: "- [ ] ship".into(),
        accent_tint_rgba: Some("#123".into()),
        is_pinned: false,
        updated_at: Utc::now(),
    };
    assert!(matches!(
        bad_note_entry.validate(),
        Err(DomainError::Validation(_))
    ));

    let valid_event = CalendarEvent {
        event_id: Uuid::new_v4(),
        widget_id: Uuid::new_v4(),
        title: "Standup".into(),
        event_date: NaiveDate::from_ymd_opt(2026, 12, 10).unwrap(),
        start_time: NaiveTime::from_hms_opt(9, 30, 0),
        color_hex: Some("#33AAFF".into()),
        source_type: CalendarEventSource::Local,
    };
    assert!(valid_event.validate().is_ok());

    let bad_weather_cache = WeatherCache {
        cache_id: Uuid::new_v4(),
        widget_id: Uuid::new_v4(),
        location_name: "HCMC".into(),
        latitude: 10.8,
        longitude: 106.6,
        unit_system: TemperatureUnit::Celsius,
        current_temp: 31.5,
        humidity_pct: 75,
        condition_code: "clear".into(),
        forecast_json: "{not valid json".into(),
        fetched_at: Utc::now(),
    };
    assert!(matches!(
        bad_weather_cache.validate(),
        Err(DomainError::Validation(_))
    ));
}
