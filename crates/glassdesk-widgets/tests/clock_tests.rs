//! Deterministic unit & integration tests for `glassdesk-widgets` (`WP-3.1`):
//! `NextWakeHint` scheduling, `WidgetEvaluator` dispatch, and live Clock / World Clocks.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use chrono::{DateTime, FixedOffset, NaiveDate, TimeZone, Utc};
use glassdesk_core::models::{
    CalendarSettings, ClockSettings, ClockStyle, NotesSettings, TimezoneEntry, WeatherSettings,
    WidgetInstance, WidgetSettings, WidgetSizePreset, WidgetType,
};
use glassdesk_core::{Database, DomainError, WorkspaceStateStore};
use glassdesk_widgets::{
    ClockWidgetEvaluator, NextWakeHint, WidgetContext, WidgetEvaluator, WidgetViewModel,
    compute_analog_hands, compute_clock_next_wake, compute_next_desktop_wake, evaluate_widget,
    format_offset_delta_vi, format_vietnamese_date, max_world_clocks_for_size,
};
use uuid::Uuid;

fn test_store() -> WorkspaceStateStore {
    let db = Database::open_in_memory().expect("in-memory db");
    WorkspaceStateStore::load_active_from_db(&db).expect("load store")
}

fn utc(year: i32, month: u32, day: u32, hour: u32, min: u32, sec: u32, ms: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(year, month, day, hour, min, sec)
        .single()
        .expect("valid utc")
        + chrono::Duration::milliseconds(i64::from(ms))
}

fn hanoi_offset() -> FixedOffset {
    FixedOffset::east_opt(7 * 3600).expect("+07:00")
}

fn make_clock_instance(size_preset: WidgetSizePreset, cfg: ClockSettings) -> WidgetInstance {
    let (col_span, row_span) = size_preset.span();
    WidgetInstance {
        widget_id: Uuid::new_v4(),
        layout_id: Uuid::new_v4(),
        theme_override_id: None,
        widget_type: WidgetType::Clock,
        size_preset,
        grid_col: 0,
        grid_row: 0,
        col_span,
        row_span,
        settings: WidgetSettings::Clock(cfg),
    }
}

#[test]
fn digital_clock_24h_and_12h_midnight_noon_afternoon_with_and_without_seconds() {
    let store = test_store();

    // 1. 24h without seconds: 19:32:08 local (+07:00) = 12:32:08 UTC.
    let ctx_pm = WidgetContext {
        store: &store,
        now_utc: utc(2026, 12, 12, 12, 32, 8, 250),
        local_offset: hanoi_offset(),
    };
    let inst_24 = make_clock_instance(
        WidgetSizePreset::Small2x2,
        ClockSettings {
            style: ClockStyle::Digital,
            use_24h: true,
            show_seconds: false,
            show_date: true,
            timezones: Vec::new(),
        },
    );
    let eval_24 = evaluate_widget(&inst_24, &ctx_pm).expect("evaluate 24h");
    assert_eq!(
        eval_24.next_wake,
        NextWakeHint::AtMinuteBoundary { delay_ms: 51_750 }
    );
    let WidgetViewModel::Clock(view) = eval_24.view else {
        panic!("expected Clock view");
    };
    assert_eq!(view.primary_time, "19:32");
    assert_eq!(view.meridiem, None);
    assert_eq!(view.analog_hands, None);
    assert_eq!(view.date_label.as_deref(), Some("Thứ Bảy, 12 Thg 12, 2026"));
    assert_eq!(view.compact_date_label.as_deref(), Some("T7, 12/12"));

    // 2. 12h with seconds: 7:32:08 PM, show_date = false.
    let inst_12_sec = make_clock_instance(
        WidgetSizePreset::Small2x2,
        ClockSettings {
            style: ClockStyle::Digital,
            use_24h: false,
            show_seconds: true,
            show_date: false,
            timezones: Vec::new(),
        },
    );
    let eval_12 = evaluate_widget(&inst_12_sec, &ctx_pm).expect("evaluate 12h");
    assert_eq!(
        eval_12.next_wake,
        NextWakeHint::AtSecondBoundary { delay_ms: 750 }
    );
    let WidgetViewModel::Clock(view_12) = eval_12.view else {
        panic!("expected Clock view");
    };
    assert_eq!(view_12.primary_time, "7:32:08");
    assert_eq!(view_12.meridiem.as_deref(), Some("PM"));
    assert_eq!(view_12.date_label, None);
    assert_eq!(view_12.compact_date_label, None);

    // 3. Midnight (00:05 local = 17:05 UTC prev day) -> 12:05 AM.
    let ctx_midnight = WidgetContext {
        store: &store,
        now_utc: utc(2026, 12, 11, 17, 5, 0, 0),
        local_offset: hanoi_offset(),
    };
    let inst_12 = make_clock_instance(
        WidgetSizePreset::Small2x2,
        ClockSettings {
            style: ClockStyle::Digital,
            use_24h: false,
            show_seconds: false,
            show_date: false,
            timezones: Vec::new(),
        },
    );
    let WidgetViewModel::Clock(midnight) = evaluate_widget(&inst_12, &ctx_midnight).unwrap().view
    else {
        panic!("expected Clock");
    };
    assert_eq!(midnight.primary_time, "12:05");
    assert_eq!(midnight.meridiem.as_deref(), Some("AM"));

    // 4. Noon (12:00 local = 05:00 UTC) -> 12:00 PM.
    let ctx_noon = WidgetContext {
        store: &store,
        now_utc: utc(2026, 12, 12, 5, 0, 0, 0),
        local_offset: hanoi_offset(),
    };
    let WidgetViewModel::Clock(noon) = evaluate_widget(&inst_12, &ctx_noon).unwrap().view else {
        panic!("expected Clock");
    };
    assert_eq!(noon.primary_time, "12:00");
    assert_eq!(noon.meridiem.as_deref(), Some("PM"));

    // 5. Morning 09:05:10 local in 24h with seconds.
    let ctx_morning = WidgetContext {
        store: &store,
        now_utc: utc(2026, 12, 12, 2, 5, 10, 0),
        local_offset: hanoi_offset(),
    };
    let inst_24_sec = make_clock_instance(
        WidgetSizePreset::Small2x2,
        ClockSettings {
            style: ClockStyle::Digital,
            use_24h: true,
            show_seconds: true,
            show_date: false,
            timezones: Vec::new(),
        },
    );
    let WidgetViewModel::Clock(morning) = evaluate_widget(&inst_24_sec, &ctx_morning).unwrap().view
    else {
        panic!("expected Clock");
    };
    assert_eq!(morning.primary_time, "09:05:10");
}

#[test]
fn analog_hand_angles_compute_exact_continuous_degrees() {
    let midnight = compute_analog_hands(0, 0, 0, true);
    assert!((midnight.hour_angle_deg - 0.0).abs() < 1e-4);
    assert!((midnight.minute_angle_deg - 0.0).abs() < 1e-4);
    assert_eq!(midnight.second_angle_deg, Some(0.0));

    let three_thirty = compute_analog_hands(3, 30, 0, false);
    assert!((three_thirty.hour_angle_deg - 105.0).abs() < 1e-4);
    assert!((three_thirty.minute_angle_deg - 180.0).abs() < 1e-4);
    assert_eq!(three_thirty.second_angle_deg, None);

    let nine_forty_five_thirty = compute_analog_hands(9, 45, 30, true);
    assert!((nine_forty_five_thirty.hour_angle_deg - 292.75).abs() < 1e-4);
    assert!((nine_forty_five_thirty.minute_angle_deg - 273.0).abs() < 1e-4);
    assert_eq!(nine_forty_five_thirty.second_angle_deg, Some(180.0));

    // Verify Analog style populates analog_hands via ClockWidgetEvaluator.
    let store = test_store();
    let ctx = WidgetContext {
        store: &store,
        now_utc: utc(2026, 12, 12, 2, 45, 30, 0), // 09:45:30 +07:00
        local_offset: hanoi_offset(),
    };
    let inst = make_clock_instance(
        WidgetSizePreset::Small2x2,
        ClockSettings {
            style: ClockStyle::Analog,
            use_24h: true,
            show_seconds: true,
            show_date: true,
            timezones: Vec::new(),
        },
    );
    let WidgetViewModel::Clock(view) = evaluate_widget(&inst, &ctx).unwrap().view else {
        panic!("expected Clock");
    };
    let hands = view.analog_hands.expect("analog hands populated");
    assert!((hands.hour_angle_deg - 292.75).abs() < 1e-4);
    assert!((hands.minute_angle_deg - 273.0).abs() < 1e-4);
    assert_eq!(hands.second_angle_deg, Some(180.0));
}

#[test]
fn vietnamese_date_formatting_covers_all_seven_weekdays_full_and_compact() {
    // 2026-12-07 is Monday through 2026-12-13 Sunday.
    let expected = [
        (7, "Thứ Hai, 7 Thg 12, 2026", "T2, 07/12"),
        (8, "Thứ Ba, 8 Thg 12, 2026", "T3, 08/12"),
        (9, "Thứ Tư, 9 Thg 12, 2026", "T4, 09/12"),
        (10, "Thứ Năm, 10 Thg 12, 2026", "T5, 10/12"),
        (11, "Thứ Sáu, 11 Thg 12, 2026", "T6, 11/12"),
        (12, "Thứ Bảy, 12 Thg 12, 2026", "T7, 12/12"),
        (13, "Chủ Nhật, 13 Thg 12, 2026", "CN, 13/12"),
    ];
    for (day, full, compact) in expected {
        let date = NaiveDate::from_ymd_opt(2026, 12, day).unwrap();
        assert_eq!(format_vietnamese_date(date, false), full);
        assert_eq!(format_vietnamese_date(date, true), compact);
    }
}

#[test]
fn world_clocks_handle_dst_half_hour_offsets_day_rollover_invalid_tz_and_size_caps() {
    assert_eq!(format_offset_delta_vi(0), "+0g");
    assert_eq!(format_offset_delta_vi(7200), "+2g");
    assert_eq!(format_offset_delta_vi(-25200), "-7g");
    assert_eq!(format_offset_delta_vi(19800), "+5g30");
    assert_eq!(format_offset_delta_vi(-12600), "-3g30");

    assert_eq!(max_world_clocks_for_size(WidgetSizePreset::Small2x2), 0);
    assert_eq!(max_world_clocks_for_size(WidgetSizePreset::Medium4x2), 2);
    assert_eq!(max_world_clocks_for_size(WidgetSizePreset::Large4x4), 4);

    let store = test_store();
    let zones = vec![
        TimezoneEntry {
            label: "Tokyo".into(),
            iana_tz: "Asia/Tokyo".into(),
        },
        TimezoneEntry {
            label: "New York".into(),
            iana_tz: "America/New_York".into(),
        },
        TimezoneEntry {
            label: "Kolkata".into(),
            iana_tz: "Asia/Kolkata".into(),
        },
        TimezoneEntry {
            label: "Invalid".into(),
            iana_tz: "Mars/Olympus_Mons".into(),
        },
        TimezoneEntry {
            label: "London".into(),
            iana_tz: "Europe/London".into(),
        },
    ];

    // Winter: 2026-12-12 16:30 UTC -> Hanoi 23:30 (+07:00, Dec 12).
    // Tokyo (+09:00): 01:30 Dec 13 ("Ngày mai", "+2g").
    // New York (EST -05:00): 11:30 Dec 12 ("Hôm nay", "-12g").
    // Kolkata (+05:30): 22:00 Dec 12 ("Hôm nay", "-1g30").
    let ctx_winter = WidgetContext {
        store: &store,
        now_utc: utc(2026, 12, 12, 16, 30, 0, 0),
        local_offset: hanoi_offset(),
    };

    let cfg = ClockSettings {
        style: ClockStyle::Digital,
        use_24h: true,
        show_seconds: false,
        show_date: true,
        timezones: zones.clone(),
    };

    // Small2x2 -> 0 world clocks, total_configured_world_clocks == 5.
    let small = make_clock_instance(WidgetSizePreset::Small2x2, cfg.clone());
    let WidgetViewModel::Clock(small_v) = evaluate_widget(&small, &ctx_winter).unwrap().view else {
        panic!("expected Clock");
    };
    assert_eq!(small_v.world_clocks.len(), 0);
    assert_eq!(small_v.total_configured_world_clocks, 5);

    // Medium4x2 -> capped at 2.
    let med = make_clock_instance(WidgetSizePreset::Medium4x2, cfg.clone());
    let WidgetViewModel::Clock(med_v) = evaluate_widget(&med, &ctx_winter).unwrap().view else {
        panic!("expected Clock");
    };
    assert_eq!(med_v.world_clocks.len(), 2);

    // Large4x4 -> capped at 4.
    let large = make_clock_instance(WidgetSizePreset::Large4x4, cfg);
    let WidgetViewModel::Clock(large_v) = evaluate_widget(&large, &ctx_winter).unwrap().view else {
        panic!("expected Clock");
    };
    assert_eq!(large_v.world_clocks.len(), 4);
    assert_eq!(large_v.total_configured_world_clocks, 5);

    let tokyo = &large_v.world_clocks[0];
    assert!(tokyo.is_valid_tz);
    assert_eq!(tokyo.formatted_time, "01:30");
    assert_eq!(tokyo.offset_label, "+2g");
    assert_eq!(tokyo.relative_day_label, "Ngày mai");

    let ny_winter = &large_v.world_clocks[1];
    assert!(ny_winter.is_valid_tz);
    assert_eq!(ny_winter.formatted_time, "11:30");
    assert_eq!(ny_winter.offset_label, "-12g");
    assert_eq!(ny_winter.relative_day_label, "Hôm nay");

    let kolkata = &large_v.world_clocks[2];
    assert!(kolkata.is_valid_tz);
    assert_eq!(kolkata.formatted_time, "22:00");
    assert_eq!(kolkata.offset_label, "-1g30");
    assert_eq!(kolkata.relative_day_label, "Hôm nay");

    let invalid = &large_v.world_clocks[3];
    assert!(!invalid.is_valid_tz);
    assert_eq!(invalid.formatted_time, "--:--");
    assert_eq!(invalid.offset_label, "--");

    // Summer DST: 2026-07-15 02:00 UTC -> Hanoi 09:00 Jul 15 (+07:00).
    // New York (EDT -04:00): 22:00 Jul 14 ("Hôm qua", "-11g").
    let ctx_summer = WidgetContext {
        store: &store,
        now_utc: utc(2026, 7, 15, 2, 0, 0, 0),
        local_offset: hanoi_offset(),
    };
    let large_12h = make_clock_instance(
        WidgetSizePreset::Large4x4,
        ClockSettings {
            style: ClockStyle::Digital,
            use_24h: false,
            show_seconds: false,
            show_date: true,
            timezones: zones,
        },
    );
    let WidgetViewModel::Clock(summer_v) = evaluate_widget(&large_12h, &ctx_summer).unwrap().view
    else {
        panic!("expected Clock");
    };
    let ny_summer = &summer_v.world_clocks[1];
    assert_eq!(ny_summer.formatted_time, "10:00 PM");
    assert_eq!(ny_summer.offset_label, "-11g");
    assert_eq!(ny_summer.relative_day_label, "Hôm qua");
}

#[test]
fn next_wake_boundary_math_and_desktop_aggregation() {
    let t = utc(2026, 12, 12, 12, 34, 15, 250);
    assert_eq!(
        compute_clock_next_wake(t, false),
        NextWakeHint::AtMinuteBoundary { delay_ms: 44_750 }
    );
    assert_eq!(
        compute_clock_next_wake(t, true),
        NextWakeHint::AtSecondBoundary { delay_ms: 750 }
    );

    let exact_min = utc(2026, 12, 12, 12, 34, 0, 0);
    assert_eq!(
        compute_clock_next_wake(exact_min, false),
        NextWakeHint::AtMinuteBoundary { delay_ms: 60_000 }
    );
    assert_eq!(
        compute_clock_next_wake(exact_min, true),
        NextWakeHint::AtSecondBoundary { delay_ms: 1_000 }
    );

    assert_eq!(NextWakeHint::Idle.delay_ms(), None);
    assert_eq!(
        NextWakeHint::earliest([NextWakeHint::Idle]),
        NextWakeHint::Idle
    );
    assert_eq!(
        NextWakeHint::earliest([
            NextWakeHint::Idle,
            NextWakeHint::AtInterval {
                delay_ms: 1_800_000
            },
            NextWakeHint::AtMinuteBoundary { delay_ms: 44_750 },
            NextWakeHint::AtSecondBoundary { delay_ms: 750 },
        ]),
        NextWakeHint::AtSecondBoundary { delay_ms: 750 }
    );

    let store = test_store();
    let ctx = WidgetContext {
        store: &store,
        now_utc: t,
        local_offset: WidgetContext::local_offset_now(),
    };
    let clock_eval = evaluate_widget(
        &make_clock_instance(WidgetSizePreset::Small2x2, ClockSettings::default()),
        &ctx,
    )
    .unwrap();
    let notes_inst = WidgetInstance {
        widget_id: Uuid::new_v4(),
        layout_id: Uuid::new_v4(),
        theme_override_id: None,
        widget_type: WidgetType::Notes,
        size_preset: WidgetSizePreset::Small2x2,
        grid_col: 2,
        grid_row: 0,
        col_span: 2,
        row_span: 2,
        settings: WidgetSettings::Notes(NotesSettings::default()),
    };
    let notes_eval = evaluate_widget(&notes_inst, &ctx).unwrap();
    assert_eq!(notes_eval.next_wake, NextWakeHint::Idle);
    assert_eq!(
        compute_next_desktop_wake(&[notes_eval, clock_eval]),
        NextWakeHint::AtMinuteBoundary { delay_ms: 44_750 }
    );
}

#[test]
fn evaluator_rejects_mismatched_type_settings_and_handles_other_v1_placeholders() {
    let store = test_store();
    let ctx = WidgetContext {
        store: &store,
        now_utc: utc(2026, 12, 12, 12, 0, 0, 0),
        local_offset: hanoi_offset(),
    };

    assert_eq!(ClockWidgetEvaluator.widget_type(), WidgetType::Clock);

    // Mismatched type vs settings via top-level dispatcher.
    let bad_dispatch = WidgetInstance {
        widget_id: Uuid::new_v4(),
        layout_id: Uuid::new_v4(),
        theme_override_id: None,
        widget_type: WidgetType::Clock,
        size_preset: WidgetSizePreset::Small2x2,
        grid_col: 0,
        grid_row: 0,
        col_span: 2,
        row_span: 2,
        settings: WidgetSettings::Calendar(CalendarSettings::default()),
    };
    assert!(matches!(
        evaluate_widget(&bad_dispatch, &ctx),
        Err(DomainError::Validation(_))
    ));
    assert!(matches!(
        ClockWidgetEvaluator.evaluate(&bad_dispatch, &ctx),
        Err(DomainError::Validation(_))
    ));

    // ClockSettings with wrong widget_type directly on ClockWidgetEvaluator.
    let bad_type = WidgetInstance {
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
        ClockWidgetEvaluator.evaluate(&bad_type, &ctx),
        Err(DomainError::Validation(_))
    ));

    // Calendar and Weather placeholders evaluate cleanly as Idle.
    for (wt, settings) in [
        (
            WidgetType::Calendar,
            WidgetSettings::Calendar(CalendarSettings::default()),
        ),
        (
            WidgetType::Weather,
            WidgetSettings::Weather(WeatherSettings::default()),
        ),
    ] {
        let inst = WidgetInstance {
            widget_id: Uuid::new_v4(),
            layout_id: Uuid::new_v4(),
            theme_override_id: None,
            widget_type: wt,
            size_preset: WidgetSizePreset::Medium4x2,
            grid_col: 0,
            grid_row: 0,
            col_span: 4,
            row_span: 2,
            settings,
        };
        let eval = evaluate_widget(&inst, &ctx).expect("placeholder evaluates");
        assert_eq!(eval.next_wake, NextWakeHint::Idle);
        assert!(matches!(
            eval.view,
            WidgetViewModel::UnsupportedPlaceholder { widget_type, .. } if widget_type == wt
        ));
    }
}
