//! Integration tests for GlassDesk SQLite WAL repository, constraints, and atomic TOML persistence.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{NaiveDate, NaiveTime, Utc};
use rusqlite::Connection;
use uuid::Uuid;

use glassdesk_core::models::{
    AppGroup, AppItem, AppTargetType, CalendarEvent, CalendarEventSource, CalendarSettings,
    CalendarViewMode, ClockSettings, ClockStyle, GlassThemeConfig, GroupDisplayStyle, IcsSource,
    ItemsPerPage, MonitorLayout, NoteEntry, NotesSettings, TemperatureUnit, TimezoneEntry,
    WeatherCache, WeatherLocationMode, WeatherSettings, WeekStartDay, WidgetInstance,
    WidgetSettings, WidgetSizePreset, WidgetType, WorkspaceProfile,
};
use glassdesk_core::{
    CURRENT_SCHEMA_VERSION, Database, DomainError, export_profile_to_toml, import_profile_from_toml,
};

static TEMP_DIR_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> Self {
        let seq = TEMP_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let path = std::env::temp_dir().join(format!("glassdesk_wp02_{label}_{pid}_{seq}"));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[test]
fn file_backed_db_uses_wal_pragmas_and_idempotent_migrations() {
    let dir = TempDirGuard::new("wal_migrate");
    let db_path = dir.path().join("nested").join("glassdesk.db");

    {
        let db = Database::open(&db_path).expect("open file-backed db");
        assert_eq!(db.journal_mode().unwrap().to_lowercase(), "wal");
        assert_eq!(db.schema_version().unwrap(), CURRENT_SCHEMA_VERSION);

        let seeded = db.seed_default_if_empty().expect("seed default");
        assert!(seeded.is_active);
        assert_eq!(seeded.name, "Default");

        // Second seed call must be a no-op returning the same active profile.
        let seeded_again = db.seed_default_if_empty().expect("idempotent seed");
        assert_eq!(seeded.profile_id, seeded_again.profile_id);
        assert_eq!(db.list_profiles().unwrap().len(), 1);
    }

    // Re-open existing DB to verify idempotent migrations and durability.
    {
        let db = Database::open(&db_path).expect("reopen file-backed db");
        assert_eq!(db.journal_mode().unwrap().to_lowercase(), "wal");
        assert_eq!(db.schema_version().unwrap(), CURRENT_SCHEMA_VERSION);
        let active = db
            .get_active_profile()
            .unwrap()
            .expect("active profile persisted");
        assert_eq!(active.name, "Default");
    }

    // Verify WIDGET_INSTANCE has ZERO v1.1 Smart Stack columns.
    let raw = Connection::open(&db_path).expect("open raw sqlite connection");
    let mut stmt = raw.prepare("PRAGMA table_info(WIDGET_INSTANCE)").unwrap();
    let cols: Vec<String> = stmt
        .query_map([], |row| row.get(1))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert!(!cols.contains(&"stack_group_id".to_string()));
    assert!(!cols.contains(&"stack_order".to_string()));
}

#[test]
fn sqlite_check_constraints_reject_invalid_rows_at_database_layer() {
    let dir = TempDirGuard::new("sqlite_checks");
    let db_path = dir.path().join("checks.db");

    let db = Database::open(&db_path).unwrap();
    let profile = db.seed_default_if_empty().unwrap();
    let layout = MonitorLayout {
        layout_id: Uuid::new_v4(),
        profile_id: profile.profile_id,
        monitor_device_id: r"\\.\DISPLAY1".into(),
        grid_cols: 12,
        grid_rows: 8,
        cell_size_px: 96,
        hide_native_desktop_icons: false,
    };
    db.upsert_monitor_layout(&layout).unwrap();
    drop(db);

    let raw = Connection::open(&db_path).unwrap();
    raw.execute_batch("PRAGMA foreign_keys = ON;").unwrap();

    // Standalone APP_ITEM missing grid_col/grid_row MUST be rejected by SQLite CHECK constraint.
    let bad_standalone = raw.execute(
        "INSERT INTO APP_ITEM (
            item_id, layout_id, group_id, label, target_type, target_path_or_aumid,
            grid_col, grid_row, sort_order, launch_count
         ) VALUES (?1, ?2, NULL, 'Broken', 'Exe', 'C:\\app.exe', NULL, NULL, 0, 0)",
        rusqlite::params![Uuid::new_v4().to_string(), layout.layout_id.to_string()],
    );
    assert!(bad_standalone.is_err());

    // Invalid widget_type MUST be rejected by SQLite CHECK constraint.
    let bad_widget = raw.execute(
        "INSERT INTO WIDGET_INSTANCE (
            widget_id, layout_id, widget_type, size_preset, grid_col, grid_row,
            col_span, row_span, settings_json
         ) VALUES (?1, ?2, 'SmartStack', 'Small_2x2', 0, 0, 2, 2, '{}')",
        rusqlite::params![Uuid::new_v4().to_string(), layout.layout_id.to_string()],
    );
    assert!(bad_widget.is_err());

    // Invalid items_per_page (12 instead of 9 or 16) MUST be rejected by SQLite CHECK constraint.
    let bad_group = raw.execute(
        "INSERT INTO APP_GROUP (
            group_id, layout_id, title, display_style, grid_col, grid_row,
            col_span, row_span, items_per_page, show_label, auto_collapse_on_launch, auto_sort_by_usage
         ) VALUES (?1, ?2, 'Bad', 'ClassicFolder', 0, 0, 2, 2, 12, 1, 1, 0)",
        rusqlite::params![Uuid::new_v4().to_string(), layout.layout_id.to_string()],
    );
    assert!(bad_group.is_err());
}

#[test]
fn full_crud_lifecycle_and_cascade_deletes() {
    let db = Database::open_in_memory().unwrap();

    // 1. Themes & Profiles
    let theme1 = GlassThemeConfig::default_liquid_glass();
    let mut theme2 = GlassThemeConfig::default_liquid_glass();
    theme2.theme_name = "Frosted Dark".into();
    theme2.tint_rgba = "#101820AA".into();
    db.upsert_theme(&theme1).unwrap();
    db.upsert_theme(&theme2).unwrap();
    assert_eq!(db.list_themes().unwrap().len(), 2);

    let now = Utc::now();
    let profile1 = WorkspaceProfile {
        profile_id: Uuid::new_v4(),
        name: "Daily".into(),
        is_active: true,
        is_layout_locked: false,
        default_theme_id: theme1.theme_id,
        created_at: now,
        updated_at: now,
    };
    let profile2 = WorkspaceProfile {
        profile_id: Uuid::new_v4(),
        name: "Gaming".into(),
        is_active: false,
        is_layout_locked: true,
        default_theme_id: theme1.theme_id,
        created_at: now,
        updated_at: now,
    };
    db.upsert_profile(&profile1).unwrap();
    db.upsert_profile(&profile2).unwrap();

    // Theme referenced by default_theme_id cannot be deleted (ON DELETE RESTRICT).
    assert!(matches!(
        db.delete_theme(theme1.theme_id),
        Err(DomainError::ConstraintViolation(_))
    ));

    // Switch active profile transactionally.
    db.set_active_profile(profile2.profile_id).unwrap();
    assert_eq!(
        db.get_active_profile().unwrap().unwrap().profile_id,
        profile2.profile_id
    );
    assert!(
        !db.get_profile(profile1.profile_id)
            .unwrap()
            .unwrap()
            .is_active
    );

    // 2. Monitor Layouts & UNIQUE(profile_id, monitor_device_id)
    let layout = MonitorLayout {
        layout_id: Uuid::new_v4(),
        profile_id: profile1.profile_id,
        monitor_device_id: r"\\.\DISPLAY1".into(),
        grid_cols: 16,
        grid_rows: 9,
        cell_size_px: 88,
        hide_native_desktop_icons: true,
    };
    db.upsert_monitor_layout(&layout).unwrap();

    let duplicate_monitor = MonitorLayout {
        layout_id: Uuid::new_v4(),
        ..layout.clone()
    };
    assert!(matches!(
        db.upsert_monitor_layout(&duplicate_monitor),
        Err(DomainError::ConstraintViolation(_))
    ));

    // 3. App Group + Grouped & Standalone App Items
    let group = AppGroup {
        group_id: Uuid::new_v4(),
        layout_id: layout.layout_id,
        theme_override_id: Some(theme2.theme_id),
        title: "Editors".into(),
        display_style: GroupDisplayStyle::ClassicFolder,
        grid_col: 0,
        grid_row: 0,
        col_span: 2,
        row_span: 2,
        items_per_page: ItemsPerPage::Sixteen,
        show_label: true,
        auto_collapse_on_launch: true,
        auto_sort_by_usage: false,
    };
    db.upsert_app_group(&group).unwrap();

    let grouped_item = AppItem {
        item_id: Uuid::new_v4(),
        layout_id: layout.layout_id,
        group_id: Some(group.group_id),
        label: "VS Code".into(),
        target_type: AppTargetType::Lnk,
        target_path_or_aumid: r"C:\Users\Dev\VSCode.lnk".into(),
        launch_arguments: Some("--reuse-window".into()),
        icon_cache_path: Some(r"C:\cache\vscode.png".into()),
        custom_icon_path: Some(r"C:\icons\vscode_custom.png".into()),
        grid_col: None,
        grid_row: None,
        sort_order: 0,
        launch_count: 2,
        last_launched_at: None,
    };
    let standalone_item = AppItem {
        item_id: Uuid::new_v4(),
        layout_id: layout.layout_id,
        group_id: None,
        label: "Docs".into(),
        target_type: AppTargetType::Url,
        target_path_or_aumid: "https://doc.rust-lang.org".into(),
        launch_arguments: None,
        icon_cache_path: None,
        custom_icon_path: None,
        grid_col: Some(4),
        grid_row: Some(1),
        sort_order: 0,
        launch_count: 0,
        last_launched_at: None,
    };
    db.upsert_app_item(&grouped_item).unwrap();
    db.upsert_app_item(&standalone_item).unwrap();

    db.increment_item_launch_count(standalone_item.item_id, Utc::now())
        .unwrap();
    let updated_item = db.get_app_item(standalone_item.item_id).unwrap().unwrap();
    assert_eq!(updated_item.launch_count, 1);
    assert!(updated_item.last_launched_at.is_some());

    // Deleting theme2 sets group.theme_override_id = NULL (ON DELETE SET NULL).
    assert!(db.delete_theme(theme2.theme_id).unwrap());
    assert_eq!(
        db.get_app_group(group.group_id)
            .unwrap()
            .unwrap()
            .theme_override_id,
        None
    );

    // Deleting the group cascades to grouped_item without affecting standalone_item.
    assert!(db.delete_app_group(group.group_id).unwrap());
    assert!(db.get_app_item(grouped_item.item_id).unwrap().is_none());
    assert!(db.get_app_item(standalone_item.item_id).unwrap().is_some());

    // 4. Widgets, Notes, Calendar Events, Weather Cache
    let notes_widget = WidgetInstance {
        widget_id: Uuid::new_v4(),
        layout_id: layout.layout_id,
        theme_override_id: None,
        widget_type: WidgetType::Notes,
        size_preset: WidgetSizePreset::Large4x4,
        grid_col: 6,
        grid_row: 0,
        col_span: 4,
        row_span: 4,
        settings: WidgetSettings::Notes(NotesSettings::default()),
    };
    db.upsert_widget(&notes_widget).unwrap();

    let note1 = NoteEntry {
        note_id: Uuid::new_v4(),
        widget_id: notes_widget.widget_id,
        title: "Ghi chú tiếng Việt 🚀".into(),
        markdown_body: "- [x] Thiết kế ERD v2.1\n- [ ] Triển khai WP-0.3".into(),
        accent_tint_rgba: Some("#FFD16640".into()),
        is_pinned: true,
        updated_at: Utc::now(),
    };
    db.upsert_note(&note1).unwrap();
    let notes = db.list_notes_for_widget(notes_widget.widget_id).unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].title, note1.title);

    let cal_widget = WidgetInstance {
        widget_id: Uuid::new_v4(),
        layout_id: layout.layout_id,
        theme_override_id: None,
        widget_type: WidgetType::Calendar,
        size_preset: WidgetSizePreset::Medium4x2,
        grid_col: 6,
        grid_row: 4,
        col_span: 4,
        row_span: 2,
        settings: WidgetSettings::Calendar(CalendarSettings::default()),
    };
    db.upsert_widget(&cal_widget).unwrap();

    let ev = CalendarEvent {
        event_id: Uuid::new_v4(),
        widget_id: cal_widget.widget_id,
        title: "Release Review".into(),
        event_date: NaiveDate::from_ymd_opt(2026, 12, 15).unwrap(),
        start_time: NaiveTime::from_hms_opt(14, 0, 0),
        color_hex: Some("#00B4D8".into()),
        source_type: CalendarEventSource::Local,
    };
    db.upsert_calendar_event(&ev).unwrap();
    let range_events = db
        .list_events_for_widget_range(
            cal_widget.widget_id,
            NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
            NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
        )
        .unwrap();
    assert_eq!(range_events.len(), 1);
    assert_eq!(range_events[0].event_id, ev.event_id);

    let weather_widget = WidgetInstance {
        widget_id: Uuid::new_v4(),
        layout_id: layout.layout_id,
        theme_override_id: None,
        widget_type: WidgetType::Weather,
        size_preset: WidgetSizePreset::Small2x2,
        grid_col: 10,
        grid_row: 0,
        col_span: 2,
        row_span: 2,
        settings: WidgetSettings::Weather(WeatherSettings::default()),
    };
    db.upsert_widget(&weather_widget).unwrap();

    let cache = WeatherCache {
        cache_id: Uuid::new_v4(),
        widget_id: weather_widget.widget_id,
        location_name: "Ho Chi Minh City".into(),
        latitude: 10.8231,
        longitude: 106.6297,
        unit_system: TemperatureUnit::Celsius,
        current_temp: 30.2,
        humidity_pct: 72,
        condition_code: "partly_cloudy".into(),
        forecast_json: r#"{"daily":[31,32,30]}"#.into(),
        fetched_at: Utc::now(),
    };
    db.upsert_weather_cache(&cache).unwrap();
    let loaded_cache = db
        .get_weather_cache_for_widget(weather_widget.widget_id)
        .unwrap()
        .unwrap();
    assert_eq!(loaded_cache.location_name, "Ho Chi Minh City");
    assert!(db.delete_weather_cache(weather_widget.widget_id).unwrap());
    assert!(
        db.get_weather_cache_for_widget(weather_widget.widget_id)
            .unwrap()
            .is_none()
    );
}

#[test]
fn atomic_toml_export_and_import_round_trip_and_corruption_rejection() {
    let dir = TempDirGuard::new("toml_roundtrip");
    let export_path = dir.path().join("work_profile.toml");

    let src_db = Database::open_in_memory().unwrap();

    let base_theme = GlassThemeConfig::default_liquid_glass();
    let mut accent_theme = GlassThemeConfig::default_liquid_glass();
    accent_theme.theme_name = "Ocean Glass".into();
    accent_theme.tint_rgba = "#2266AA44".into();
    src_db.upsert_theme(&base_theme).unwrap();
    src_db.upsert_theme(&accent_theme).unwrap();

    let now = Utc::now();
    let profile = WorkspaceProfile {
        profile_id: Uuid::new_v4(),
        name: "Multi-Monitor Work".into(),
        is_active: true,
        is_layout_locked: false,
        default_theme_id: base_theme.theme_id,
        created_at: now,
        updated_at: now,
    };
    src_db.upsert_profile(&profile).unwrap();

    let layout1 = MonitorLayout {
        layout_id: Uuid::new_v4(),
        profile_id: profile.profile_id,
        monitor_device_id: r"\\.\DISPLAY1".into(),
        grid_cols: 16,
        grid_rows: 9,
        cell_size_px: 96,
        hide_native_desktop_icons: true,
    };
    let layout2 = MonitorLayout {
        layout_id: Uuid::new_v4(),
        profile_id: profile.profile_id,
        monitor_device_id: r"\\.\DISPLAY2".into(),
        grid_cols: 12,
        grid_rows: 8,
        cell_size_px: 84,
        hide_native_desktop_icons: false,
    };
    src_db.upsert_monitor_layout(&layout1).unwrap();
    src_db.upsert_monitor_layout(&layout2).unwrap();

    let group = AppGroup {
        group_id: Uuid::new_v4(),
        layout_id: layout1.layout_id,
        theme_override_id: Some(accent_theme.theme_id),
        title: "Browsers".into(),
        display_style: GroupDisplayStyle::AppLibraryTile,
        grid_col: 0,
        grid_row: 0,
        col_span: 2,
        row_span: 2,
        items_per_page: ItemsPerPage::Nine,
        show_label: true,
        auto_collapse_on_launch: true,
        auto_sort_by_usage: true,
    };
    src_db.upsert_app_group(&group).unwrap();

    let grouped_item = AppItem {
        item_id: Uuid::new_v4(),
        layout_id: layout1.layout_id,
        group_id: Some(group.group_id),
        label: "Firefox".into(),
        target_type: AppTargetType::Exe,
        target_path_or_aumid: r"C:\Program Files\Mozilla Firefox\firefox.exe".into(),
        launch_arguments: None,
        icon_cache_path: Some(r"C:\cache\ff.png".into()),
        custom_icon_path: Some(r"C:\custom\ff.ico".into()),
        grid_col: None,
        grid_row: None,
        sort_order: 0,
        launch_count: 10,
        last_launched_at: Some(now),
    };
    let standalone_item = AppItem {
        item_id: Uuid::new_v4(),
        layout_id: layout2.layout_id,
        group_id: None,
        label: "Projects".into(),
        target_type: AppTargetType::Folder,
        target_path_or_aumid: r"D:\MyProject".into(),
        launch_arguments: None,
        icon_cache_path: None,
        custom_icon_path: None,
        grid_col: Some(1),
        grid_row: Some(1),
        sort_order: 0,
        launch_count: 3,
        last_launched_at: None,
    };
    src_db.upsert_app_item(&grouped_item).unwrap();
    src_db.upsert_app_item(&standalone_item).unwrap();

    let note_id = Uuid::new_v4();
    let clock_widget = WidgetInstance {
        widget_id: Uuid::new_v4(),
        layout_id: layout1.layout_id,
        theme_override_id: None,
        widget_type: WidgetType::Clock,
        size_preset: WidgetSizePreset::Small2x2,
        grid_col: 4,
        grid_row: 0,
        col_span: 2,
        row_span: 2,
        settings: WidgetSettings::Clock(ClockSettings {
            style: ClockStyle::Digital,
            use_24h: true,
            show_seconds: false,
            show_date: true,
            timezones: vec![TimezoneEntry {
                label: "UTC".into(),
                iana_tz: "Etc/UTC".into(),
            }],
        }),
    };
    let notes_widget = WidgetInstance {
        widget_id: Uuid::new_v4(),
        layout_id: layout1.layout_id,
        theme_override_id: Some(accent_theme.theme_id),
        widget_type: WidgetType::Notes,
        size_preset: WidgetSizePreset::Large4x4,
        grid_col: 6,
        grid_row: 0,
        col_span: 4,
        row_span: 4,
        settings: WidgetSettings::Notes(NotesSettings {
            active_note_id: Some(note_id),
            font_size_pt: 15,
            show_checkbox_progress: true,
        }),
    };
    let cal_widget = WidgetInstance {
        widget_id: Uuid::new_v4(),
        layout_id: layout2.layout_id,
        theme_override_id: None,
        widget_type: WidgetType::Calendar,
        size_preset: WidgetSizePreset::Medium4x2,
        grid_col: 0,
        grid_row: 0,
        col_span: 4,
        row_span: 2,
        settings: WidgetSettings::Calendar(CalendarSettings {
            view_mode: CalendarViewMode::Month,
            week_starts_on: WeekStartDay::Monday,
            ics_sources: vec![IcsSource {
                label: "Holidays".into(),
                path: r"C:\cal\holidays.ics".into(),
            }],
        }),
    };
    let weather_widget = WidgetInstance {
        widget_id: Uuid::new_v4(),
        layout_id: layout2.layout_id,
        theme_override_id: None,
        widget_type: WidgetType::Weather,
        size_preset: WidgetSizePreset::Small2x2,
        grid_col: 4,
        grid_row: 0,
        col_span: 2,
        row_span: 2,
        settings: WidgetSettings::Weather(WeatherSettings {
            location_mode: WeatherLocationMode::Manual,
            city_name: "Da Nang".into(),
            latitude: 16.0544,
            longitude: 108.2022,
            unit: TemperatureUnit::Celsius,
            refresh_interval_min: 30,
        }),
    };
    src_db.upsert_widget(&clock_widget).unwrap();
    src_db.upsert_widget(&notes_widget).unwrap();
    src_db.upsert_widget(&cal_widget).unwrap();
    src_db.upsert_widget(&weather_widget).unwrap();

    let note = NoteEntry {
        note_id,
        widget_id: notes_widget.widget_id,
        title: "Sprint Goals".into(),
        markdown_body: "- [x] WP-0.2".into(),
        accent_tint_rgba: None,
        is_pinned: true,
        updated_at: now,
    };
    src_db.upsert_note(&note).unwrap();

    let local_event = CalendarEvent {
        event_id: Uuid::new_v4(),
        widget_id: cal_widget.widget_id,
        title: "Local Milestone".into(),
        event_date: NaiveDate::from_ymd_opt(2026, 12, 20).unwrap(),
        start_time: NaiveTime::from_hms_opt(10, 0, 0),
        color_hex: Some("#22CC88".into()),
        source_type: CalendarEventSource::Local,
    };
    let ics_event = CalendarEvent {
        event_id: Uuid::new_v4(),
        widget_id: cal_widget.widget_id,
        title: "Imported Holiday (Must Exclude)".into(),
        event_date: NaiveDate::from_ymd_opt(2026, 12, 25).unwrap(),
        start_time: None,
        color_hex: None,
        source_type: CalendarEventSource::IcsImport,
    };
    src_db.upsert_calendar_event(&local_event).unwrap();
    src_db.upsert_calendar_event(&ics_event).unwrap();

    let weather_cache = WeatherCache {
        cache_id: Uuid::new_v4(),
        widget_id: weather_widget.widget_id,
        location_name: "Da Nang".into(),
        latitude: 16.0544,
        longitude: 108.2022,
        unit_system: TemperatureUnit::Celsius,
        current_temp: 27.0,
        humidity_pct: 68,
        condition_code: "sunny".into(),
        forecast_json: r#"{"hourly":[27,28]}"#.into(),
        fetched_at: now,
    };
    src_db.upsert_weather_cache(&weather_cache).unwrap();

    // Export twice to verify atomic overwrite leaves no stray .tmp files.
    export_profile_to_toml(&src_db, profile.profile_id, &export_path).unwrap();
    export_profile_to_toml(&src_db, profile.profile_id, &export_path).unwrap();

    let entries: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries, vec!["work_profile.toml"]);

    let raw_toml = fs::read_to_string(&export_path).unwrap();
    assert!(!raw_toml.contains("Imported Holiday (Must Exclude)"));
    assert!(!raw_toml.contains("partly_cloudy"));
    assert!(!raw_toml.contains("forecast_json"));

    // Import into a brand-new database.
    let dst_db = Database::open_in_memory().unwrap();
    let imported_id = import_profile_from_toml(&dst_db, &export_path).unwrap();
    assert_eq!(imported_id, profile.profile_id);

    let imported_layouts = dst_db
        .list_monitor_layouts_for_profile(imported_id)
        .unwrap();
    assert_eq!(imported_layouts.len(), 2);

    let imported_cal_events = dst_db
        .list_events_for_widget_range(
            cal_widget.widget_id,
            NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
            NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
        )
        .unwrap();
    assert_eq!(imported_cal_events.len(), 1);
    assert_eq!(imported_cal_events[0].title, "Local Milestone");
    assert!(
        dst_db
            .get_weather_cache_for_widget(weather_widget.widget_id)
            .unwrap()
            .is_none()
    );

    // Importing again into the SAME database remaps UUIDs cleanly without corrupting existing profile.
    let cloned_id = import_profile_from_toml(&dst_db, &export_path).unwrap();
    assert_ne!(cloned_id, imported_id);
    assert_eq!(dst_db.list_profiles().unwrap().len(), 2);
    assert!(!dst_db.get_profile(cloned_id).unwrap().unwrap().is_active);

    // Verify remapped NotesSettings.active_note_id points to the newly remapped note.
    let cloned_layouts = dst_db.list_monitor_layouts_for_profile(cloned_id).unwrap();
    let mut found_remapped_note = false;
    for l in cloned_layouts {
        for w in dst_db.list_widgets_for_layout(l.layout_id).unwrap() {
            if let WidgetSettings::Notes(ns) = w.settings {
                let notes = dst_db.list_notes_for_widget(w.widget_id).unwrap();
                assert_eq!(notes.len(), 1);
                assert_eq!(ns.active_note_id, Some(notes[0].note_id));
                assert_ne!(notes[0].note_id, note_id);
                found_remapped_note = true;
            }
        }
    }
    assert!(found_remapped_note);

    // Corrupted TOML must fail cleanly without altering DB state.
    let bad_toml_path = dir.path().join("corrupted.toml");
    fs::write(&bad_toml_path, "schema_version = [broken toml").unwrap();
    assert!(matches!(
        import_profile_from_toml(&dst_db, &bad_toml_path),
        Err(DomainError::Config(_))
    ));
    assert_eq!(dst_db.list_profiles().unwrap().len(), 2);

    // Unsupported schema_version must fail with Validation without altering DB state.
    let future_toml = raw_toml.replacen("schema_version = 1", "schema_version = 99", 1);
    let future_path = dir.path().join("future.toml");
    fs::write(&future_path, future_toml).unwrap();
    assert!(matches!(
        import_profile_from_toml(&dst_db, &future_path),
        Err(DomainError::Validation(_))
    ));
    assert_eq!(dst_db.list_profiles().unwrap().len(), 2);
}

#[test]
fn atomic_json_backup_export_import_roundtrip_and_invalid_backup_rejection() {
    use glassdesk_core::{
        BACKUP_SCHEMA_VERSION, WorkspaceStateStore, export_workspace_backup_to_file,
        import_workspace_backup_from_file, parse_and_validate_backup_file,
    };

    let dir = std::env::temp_dir().join(format!("glassdesk_json_backup_{}", Uuid::new_v4()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let db_path = dir.join("workspace.sqlite");
    let db = Database::open(&db_path).unwrap();
    let mut store = WorkspaceStateStore::load_active_from_db(&db).unwrap();

    let layout = MonitorLayout {
        layout_id: Uuid::new_v4(),
        profile_id: store.profile.profile_id,
        monitor_device_id: r"\\.\DISPLAY1".into(),
        grid_cols: 12,
        grid_rows: 8,
        cell_size_px: 96,
        hide_native_desktop_icons: false,
    };
    store.layouts.insert(layout.layout_id, layout.clone());

    let group_id = Uuid::new_v4();
    store.groups.insert(
        group_id,
        AppGroup {
            group_id,
            layout_id: layout.layout_id,
            theme_override_id: None,
            title: "Sao lưu".into(),
            display_style: GroupDisplayStyle::ClassicFolder,
            grid_col: 0,
            grid_row: 0,
            col_span: 2,
            row_span: 2,
            items_per_page: ItemsPerPage::Nine,
            show_label: true,
            auto_collapse_on_launch: true,
            auto_sort_by_usage: false,
        },
    );

    let item_id = Uuid::new_v4();
    store.items.insert(
        item_id,
        AppItem {
            item_id,
            layout_id: layout.layout_id,
            group_id: Some(group_id),
            label: "Notepad".into(),
            target_type: AppTargetType::Exe,
            target_path_or_aumid: r"C:\Windows\notepad.exe".into(),
            launch_arguments: None,
            icon_cache_path: None,
            custom_icon_path: None,
            grid_col: None,
            grid_row: None,
            sort_order: 0,
            launch_count: 2,
            last_launched_at: None,
        },
    );

    let widget_id = Uuid::new_v4();
    let note_id = Uuid::new_v4();
    store.widgets.insert(
        widget_id,
        WidgetInstance {
            widget_id,
            layout_id: layout.layout_id,
            theme_override_id: None,
            widget_type: WidgetType::Notes,
            size_preset: WidgetSizePreset::Small2x2,
            grid_col: 2,
            grid_row: 0,
            col_span: 2,
            row_span: 2,
            settings: WidgetSettings::Notes(NotesSettings {
                active_note_id: Some(note_id),
                font_size_pt: 13,
                show_checkbox_progress: true,
            }),
        },
    );
    store.notes.insert(
        note_id,
        NoteEntry {
            note_id,
            widget_id,
            title: "Ghi chú sao lưu".into(),
            markdown_body: "- [x] Bảo toàn dữ liệu".into(),
            accent_tint_rgba: None,
            is_pinned: true,
            updated_at: Utc::now(),
        },
    );
    store.persist_to_db(&db).unwrap();

    let backup_path = dir.join("glassdesk_backup.json");
    let now = Utc::now();
    // Write twice to verify atomic overwrite on Windows.
    let _ = export_workspace_backup_to_file(&store, &backup_path, now).unwrap();
    let summary = export_workspace_backup_to_file(&store, &backup_path, now).unwrap();
    assert_eq!(summary.groups_count, 1);
    assert_eq!(summary.items_count, 1);
    assert_eq!(summary.widgets_count, 1);
    assert_eq!(summary.notes_count, 1);

    let parsed = parse_and_validate_backup_file(&backup_path).unwrap();
    assert_eq!(parsed.schema_version, BACKUP_SCHEMA_VERSION);

    // Mutate live store and DB, then reject corrupt/invalid backups without touching DB.
    store.groups.clear();
    store.items.clear();
    store.persist_to_db(&db).unwrap();

    let corrupt_path = dir.join("corrupt.json");
    fs::write(&corrupt_path, "{ not valid json").unwrap();
    assert!(import_workspace_backup_from_file(&mut store, &db, &corrupt_path, None, now).is_err());
    assert!(store.groups.is_empty());

    let bad_ver_json = fs::read_to_string(&backup_path).unwrap().replacen(
        "\"schema_version\": 1",
        "\"schema_version\": 42",
        1,
    );
    let bad_ver_path = dir.join("bad_ver.json");
    fs::write(&bad_ver_path, bad_ver_json).unwrap();
    assert!(matches!(
        import_workspace_backup_from_file(&mut store, &db, &bad_ver_path, None, now),
        Err(DomainError::Validation(_))
    ));
    assert!(store.groups.is_empty());

    // Valid restore creates pre-restore safety snapshot and restores all entities.
    let pre_dir = dir.join("pre_restore");
    let report =
        import_workspace_backup_from_file(&mut store, &db, &backup_path, Some(&pre_dir), now)
            .unwrap();
    assert!(report.pre_restore_backup_path.as_ref().unwrap().is_file());
    assert_eq!(report.groups_restored, 1);
    assert_eq!(report.items_restored, 1);
    assert_eq!(report.notes_restored, 1);
    assert_eq!(store.groups.len(), 1);
    assert_eq!(store.items.len(), 1);
    assert_eq!(store.notes.len(), 1);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn multi_cycle_wal_persist_delete_reopen_prevents_orphan_rows() {
    use glassdesk_core::{AppCommand, DroppedAppDescriptor, GridPos, WorkspaceStateStore};

    let dir = TempDirGuard::new("wal_orphan_cycles");
    let db_path = dir.path().join("orphan_test.db");

    let (layout_id, deleted_group_id, deleted_widget_id, deleted_note_id, deleted_event_id);
    {
        let db = Database::open(&db_path).unwrap();
        let mut store = WorkspaceStateStore::load_active_from_db(&db).unwrap();
        layout_id = Uuid::new_v4();
        store.layouts.insert(
            layout_id,
            MonitorLayout {
                layout_id,
                profile_id: store.profile.profile_id,
                monitor_device_id: r"\\.\DISPLAY1".into(),
                grid_cols: 12,
                grid_rows: 8,
                cell_size_px: 96,
                hide_native_desktop_icons: false,
            },
        );
        // Add 2 items -> merge to group -> keep 1 standalone item.
        store
            .dispatch(AppCommand::DropExternalItems {
                layout_id,
                preferred_pos: GridPos { col: 0, row: 0 },
                target_group_id: None,
                items: vec![
                    DroppedAppDescriptor {
                        label: "App1".into(),
                        target_type: AppTargetType::Exe,
                        target_path_or_aumid: r"C:\a1.exe".into(),
                        launch_arguments: None,
                    },
                    DroppedAppDescriptor {
                        label: "App2".into(),
                        target_type: AppTargetType::Exe,
                        target_path_or_aumid: r"C:\a2.exe".into(),
                        launch_arguments: None,
                    },
                ],
            })
            .unwrap();
        let item_ids: Vec<Uuid> = store.items.keys().copied().collect();
        store
            .dispatch(AppCommand::MergeItemsToGroup {
                source_item_id: item_ids[1],
                target_item_id: item_ids[0],
                default_title: "TempGroup".into(),
                display_style: GroupDisplayStyle::ClassicFolder,
            })
            .unwrap();
        deleted_group_id = *store.groups.keys().next().unwrap();

        // Add Notes, Calendar, and Weather widgets + child rows.
        store
            .dispatch(AppCommand::AddWidget {
                layout_id,
                widget_type: WidgetType::Notes,
                size_preset: WidgetSizePreset::Small2x2,
                preferred_pos: GridPos { col: 4, row: 0 },
            })
            .unwrap();
        store
            .dispatch(AppCommand::AddWidget {
                layout_id,
                widget_type: WidgetType::Calendar,
                size_preset: WidgetSizePreset::Small2x2,
                preferred_pos: GridPos { col: 6, row: 0 },
            })
            .unwrap();
        store
            .dispatch(AppCommand::AddWidget {
                layout_id,
                widget_type: WidgetType::Weather,
                size_preset: WidgetSizePreset::Small2x2,
                preferred_pos: GridPos { col: 8, row: 0 },
            })
            .unwrap();

        let notes_wid = store
            .widgets
            .values()
            .find(|w| w.widget_type == WidgetType::Notes)
            .unwrap()
            .widget_id;
        let cal_wid = store
            .widgets
            .values()
            .find(|w| w.widget_type == WidgetType::Calendar)
            .unwrap()
            .widget_id;
        deleted_widget_id = store
            .widgets
            .values()
            .find(|w| w.widget_type == WidgetType::Weather)
            .unwrap()
            .widget_id;

        deleted_note_id = Uuid::new_v4();
        store
            .dispatch(AppCommand::UpsertNote {
                note: NoteEntry {
                    note_id: deleted_note_id,
                    widget_id: notes_wid,
                    title: "ToDelete".into(),
                    markdown_body: "- [ ] x".into(),
                    accent_tint_rgba: None,
                    is_pinned: false,
                    updated_at: Utc::now(),
                },
            })
            .unwrap();
        deleted_event_id = Uuid::new_v4();
        store
            .dispatch(AppCommand::UpsertCalendarEvent {
                event: CalendarEvent {
                    event_id: deleted_event_id,
                    widget_id: cal_wid,
                    title: "EventToDelete".into(),
                    event_date: NaiveDate::from_ymd_opt(2026, 12, 13).unwrap(),
                    start_time: None,
                    color_hex: Some("#FF0000".into()),
                    source_type: CalendarEventSource::Local,
                },
            })
            .unwrap();
        store
            .dispatch(AppCommand::UpdateWeatherCache {
                cache: WeatherCache {
                    cache_id: Uuid::new_v4(),
                    widget_id: deleted_widget_id,
                    location_name: "Hanoi".into(),
                    latitude: 21.0285,
                    longitude: 105.8542,
                    unit_system: TemperatureUnit::Celsius,
                    current_temp: 22.0,
                    humidity_pct: 65,
                    condition_code: "0".into(),
                    forecast_json: "{}".into(),
                    fetched_at: Utc::now(),
                },
            })
            .unwrap();
        store.persist_to_db(&db).unwrap();
    }

    // Reopen fresh DB, delete group, note, calendar event, and weather widget, then persist.
    {
        let db = Database::open(&db_path).unwrap();
        let mut store = WorkspaceStateStore::load_active_from_db(&db).unwrap();
        assert_eq!(store.groups.len(), 1);
        assert_eq!(store.items.len(), 2);
        assert_eq!(store.widgets.len(), 3);
        assert_eq!(store.notes.len(), 1);
        assert_eq!(store.calendar_events.len(), 1);
        assert_eq!(store.weather_caches.len(), 1);

        store
            .dispatch(AppCommand::DeleteAppGroup {
                group_id: deleted_group_id,
            })
            .unwrap();
        store
            .dispatch(AppCommand::DeleteNote {
                note_id: deleted_note_id,
            })
            .unwrap();
        store
            .dispatch(AppCommand::DeleteCalendarEvent {
                event_id: deleted_event_id,
            })
            .unwrap();
        store
            .dispatch(AppCommand::RemoveWidget {
                widget_id: deleted_widget_id,
            })
            .unwrap();
        store.persist_to_db(&db).unwrap();
    }

    // Reopen again and verify zero resurrected or orphaned rows.
    let db = Database::open(&db_path).unwrap();
    let final_store = WorkspaceStateStore::load_active_from_db(&db).unwrap();
    assert!(final_store.groups.is_empty());
    assert!(final_store.items.is_empty());
    assert_eq!(final_store.widgets.len(), 2);
    assert!(final_store.notes.is_empty());
    assert!(final_store.calendar_events.is_empty());
    assert!(final_store.weather_caches.is_empty());
    assert!(final_store.layouts.contains_key(&layout_id));
}

#[test]
fn backup_rollback_from_pre_restore_and_rejects_corrupt_schema_fk_invalid_theme() {
    use glassdesk_core::storage::backup::{
        export_workspace_backup_to_file, import_workspace_backup_from_file,
    };
    use glassdesk_core::{AppCommand, GridPos, WorkspaceStateStore};

    let dir = TempDirGuard::new("backup_rollback");
    let db = Database::open_in_memory().unwrap();
    let mut store = WorkspaceStateStore::load_active_from_db(&db).unwrap();
    let layout_id = Uuid::new_v4();
    store.layouts.insert(
        layout_id,
        MonitorLayout {
            layout_id,
            profile_id: store.profile.profile_id,
            monitor_device_id: r"\\.\DISPLAY1".into(),
            grid_cols: 12,
            grid_rows: 8,
            cell_size_px: 96,
            hide_native_desktop_icons: false,
        },
    );
    store
        .dispatch(AppCommand::AddWidget {
            layout_id,
            widget_type: WidgetType::Clock,
            size_preset: WidgetSizePreset::Small2x2,
            preferred_pos: GridPos { col: 0, row: 0 },
        })
        .unwrap();
    store.persist_to_db(&db).unwrap();

    // State A exported.
    let backup_a_path = dir.path().join("state_a.json");
    let now = Utc::now();
    export_workspace_backup_to_file(&store, &backup_a_path, now).unwrap();

    // Mutate to State B (add a second widget).
    store
        .dispatch(AppCommand::AddWidget {
            layout_id,
            widget_type: WidgetType::Weather,
            size_preset: WidgetSizePreset::Small2x2,
            preferred_pos: GridPos { col: 2, row: 0 },
        })
        .unwrap();
    store.persist_to_db(&db).unwrap();
    assert_eq!(store.widgets.len(), 2);

    // Reject missing file, schema_version=0, empty profiles, dangling active_profile_id, and invalid theme.
    assert!(
        import_workspace_backup_from_file(
            &mut store,
            &db,
            &dir.path().join("does_not_exist.json"),
            None,
            now
        )
        .is_err()
    );
    let raw_a = fs::read_to_string(&backup_a_path).unwrap();

    let schema_zero_path = dir.path().join("schema0.json");
    fs::write(
        &schema_zero_path,
        raw_a.replacen("\"schema_version\": 1", "\"schema_version\": 0", 1),
    )
    .unwrap();
    assert!(matches!(
        import_workspace_backup_from_file(&mut store, &db, &schema_zero_path, None, now),
        Err(DomainError::Validation(_))
    ));

    let bad_opacity_path = dir.path().join("bad_opacity.json");
    let mut bad_theme_val: serde_json::Value = serde_json::from_str(&raw_a).unwrap();
    bad_theme_val["themes"][0]["opacity"] = serde_json::json!(5.0);
    fs::write(
        &bad_opacity_path,
        serde_json::to_string(&bad_theme_val).unwrap(),
    )
    .unwrap();
    assert!(matches!(
        import_workspace_backup_from_file(&mut store, &db, &bad_opacity_path, None, now),
        Err(DomainError::Validation(_))
    ));

    let dangling_active_path = dir.path().join("dangling_active.json");
    let mut dangling_val: serde_json::Value = serde_json::from_str(&raw_a).unwrap();
    dangling_val["active_profile_id"] = serde_json::json!(Uuid::new_v4().to_string());
    fs::write(
        &dangling_active_path,
        serde_json::to_string(&dangling_val).unwrap(),
    )
    .unwrap();
    assert!(matches!(
        import_workspace_backup_from_file(&mut store, &db, &dangling_active_path, None, now),
        Err(DomainError::Validation(_))
    ));

    let empty_profiles_path = dir.path().join("empty_profiles.json");
    let mut empty_prof_val: serde_json::Value = serde_json::from_str(&raw_a).unwrap();
    empty_prof_val["profiles"] = serde_json::json!([]);
    fs::write(
        &empty_profiles_path,
        serde_json::to_string(&empty_prof_val).unwrap(),
    )
    .unwrap();
    assert!(matches!(
        import_workspace_backup_from_file(&mut store, &db, &empty_profiles_path, None, now),
        Err(DomainError::Validation(_))
    ));

    // Live DB must still be in State B (2 widgets) after all rejected imports!
    assert_eq!(store.widgets.len(), 2);

    // Import State A with pre_restore_backup_dir -> restores State A (1 widget) and writes pre-restore-*.json.
    let pre_dir = dir.path().join("pre_restore");
    let report =
        import_workspace_backup_from_file(&mut store, &db, &backup_a_path, Some(&pre_dir), now)
            .unwrap();
    assert_eq!(store.widgets.len(), 1);
    let pre_restore_path = report.pre_restore_backup_path.unwrap();
    assert!(pre_restore_path.is_file());

    // Roll back to State B by importing the generated pre-restore-*.json snapshot!
    let _rollback =
        import_workspace_backup_from_file(&mut store, &db, &pre_restore_path, None, now).unwrap();
    assert_eq!(store.widgets.len(), 2);
}
