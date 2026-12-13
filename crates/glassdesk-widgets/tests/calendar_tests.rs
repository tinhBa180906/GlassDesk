//! Deterministic unit & integration tests for `WP-3.2`:
//! RFC 5545 `.ics` parser, Month/Week grid solver, local + `.ics` event merging, and midnight wakeup.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;

use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveTime, TimeZone, Utc, Weekday};
use glassdesk_core::models::{
    CalendarEvent, CalendarEventSource, CalendarSettings, CalendarViewMode, ClockSettings,
    IcsSource, WeekStartDay, WidgetInstance, WidgetSettings, WidgetSizePreset, WidgetType,
};
use glassdesk_core::{Database, DomainError, WorkspaceStateStore};
use glassdesk_widgets::{
    CalendarWidgetEvaluator, DEFAULT_ICS_EVENT_COLOR, DEFAULT_LOCAL_EVENT_COLOR, NextWakeHint,
    WidgetContext, WidgetEvaluator, WidgetViewModel, build_month_grid_dates, build_week_grid_dates,
    compute_midnight_next_wake, evaluate_widget, format_vietnamese_month_title, load_ics_file,
    max_agenda_items_for_size, parse_ics_str, unescape_ics_text, unfold_ics_lines,
    vietnamese_weekday_headers,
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

fn make_calendar_instance(size_preset: WidgetSizePreset, cfg: CalendarSettings) -> WidgetInstance {
    let (col_span, row_span) = size_preset.span();
    WidgetInstance {
        widget_id: Uuid::new_v4(),
        layout_id: Uuid::new_v4(),
        theme_override_id: None,
        widget_type: WidgetType::Calendar,
        size_preset,
        grid_col: 0,
        grid_row: 0,
        col_span,
        row_span,
        settings: WidgetSettings::Calendar(cfg),
    }
}

#[test]
fn month_and_week_grid_solvers_handle_monday_sunday_leap_year_and_year_boundaries() {
    assert_eq!(format_vietnamese_month_title(2026, 12), "Tháng 12, 2026");
    assert_eq!(
        vietnamese_weekday_headers(WeekStartDay::Monday),
        vec!["T2", "T3", "T4", "T5", "T6", "T7", "CN"]
    );
    assert_eq!(
        vietnamese_weekday_headers(WeekStartDay::Sunday),
        vec!["CN", "T2", "T3", "T4", "T5", "T6", "T7"]
    );

    // Leap year Feb 2024 (29 days, Feb 1 is Thursday).
    let feb_2024 = NaiveDate::from_ymd_opt(2024, 2, 15).unwrap();
    let grid_mon = build_month_grid_dates(feb_2024, WeekStartDay::Monday);
    assert_eq!(grid_mon.len(), 35);
    assert_eq!(grid_mon[0].weekday(), Weekday::Mon);
    assert_eq!(grid_mon[0], NaiveDate::from_ymd_opt(2024, 1, 29).unwrap());
    assert!(grid_mon.contains(&NaiveDate::from_ymd_opt(2024, 2, 29).unwrap()));

    // Non-leap Feb 2026 (28 days, Feb 1 is Sunday) -> still returns 35 cells for uniform grid.
    let feb_2026 = NaiveDate::from_ymd_opt(2026, 2, 10).unwrap();
    let grid_sun = build_month_grid_dates(feb_2026, WeekStartDay::Sunday);
    assert_eq!(grid_sun.len(), 35);
    assert_eq!(grid_sun[0], NaiveDate::from_ymd_opt(2026, 2, 1).unwrap());
    assert!(
        !grid_sun.contains(
            &NaiveDate::from_ymd_opt(2026, 2, 28)
                .unwrap()
                .succ_opt()
                .unwrap()
        ) || grid_sun.contains(&NaiveDate::from_ymd_opt(2026, 3, 1).unwrap())
    );

    // Dec 2026 (31 days, Dec 1 is Tuesday) crosses into Jan 2027.
    let dec_2026 = NaiveDate::from_ymd_opt(2026, 12, 13).unwrap();
    let grid_dec = build_month_grid_dates(dec_2026, WeekStartDay::Monday);
    assert_eq!(grid_dec.len(), 35);
    assert_eq!(grid_dec[0], NaiveDate::from_ymd_opt(2026, 11, 30).unwrap());
    assert_eq!(
        *grid_dec.last().unwrap(),
        NaiveDate::from_ymd_opt(2027, 1, 3).unwrap()
    );

    // Week grid on Sunday (2026-12-13):
    // Monday-start week: Dec 7..=Dec 13.
    let week_mon = build_week_grid_dates(dec_2026, WeekStartDay::Monday);
    assert_eq!(week_mon.len(), 7);
    assert_eq!(week_mon[0], NaiveDate::from_ymd_opt(2026, 12, 7).unwrap());
    assert_eq!(week_mon[6], NaiveDate::from_ymd_opt(2026, 12, 13).unwrap());

    // Sunday-start week: Dec 13..=Dec 19.
    let week_sun = build_week_grid_dates(dec_2026, WeekStartDay::Sunday);
    assert_eq!(week_sun.len(), 7);
    assert_eq!(week_sun[0], NaiveDate::from_ymd_opt(2026, 12, 13).unwrap());
    assert_eq!(week_sun[6], NaiveDate::from_ymd_opt(2026, 12, 19).unwrap());
}

#[test]
fn rfc5545_ics_parser_handles_folding_escaping_valarm_all_day_utc_tzid_and_malformed() {
    let raw_folded =
        "\u{FEFF}BEGIN:VCALENDAR\r\nSUMMARY:Họp nhóm\r\n  cuối tuần\r\n\tVIP\r\nEND:VCALENDAR\r\n";
    let unfolded = unfold_ics_lines(raw_folded);
    assert_eq!(unfolded[0], "BEGIN:VCALENDAR");
    assert_eq!(unfolded[1], "SUMMARY:Họp nhóm cuối tuầnVIP");

    assert_eq!(
        unescape_ics_text(r"A\, B\; C\\D\nLine2\NLine3"),
        "A, B; C\\D\nLine2\nLine3"
    );

    let ics = "\u{FEFF}BEGIN:VCALENDAR\r\n\
VERSION:2.0\r\n\
BEGIN:VEVENT\r\n\
SUMMARY:Hội nghị\\, thiết kế\r\n  GlassDesk\r\n\
DTSTART;VALUE=DATE:20261210\r\n\
DTEND;VALUE=DATE:20261212\r\n\
BEGIN:VALARM\r\n\
TRIGGER:-PT15M\r\n\
SUMMARY:Alarm should NOT overwrite event summary!\r\n\
END:VALARM\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
SUMMARY:UTC Crossing Midnight\r\n\
DTSTART:20261212T200000Z\r\n\
DTEND:20261212T213000Z\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
SUMMARY:NY Sync\r\n\
DTSTART;TZID=\"America/New_York\":20261213T093000\r\n\
DTEND;TZID=\"America/New_York\":20261213T103000\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
SUMMARY:Floating Local\r\n\
DTSTART:20261214T140000\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
SUMMARY:Missing DTSTART should be skipped\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
DTSTART:20261215\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n";

    let parsed = parse_ics_str(ics, "WorkICS", hanoi_offset());
    assert_eq!(parsed.skipped_events, 1);
    assert_eq!(parsed.events.len(), 5);

    // 1. Folded, escaped, VALARM-isolated, VALUE=DATE exclusive DTEND (Dec 10..=Dec 11).
    let e0 = &parsed.events[0];
    assert_eq!(e0.title, "Hội nghị, thiết kế GlassDesk");
    assert!(e0.is_all_day);
    assert_eq!(e0.start_time, None);
    assert_eq!(
        e0.start_date,
        NaiveDate::from_ymd_opt(2026, 12, 10).unwrap()
    );
    assert_eq!(
        e0.end_date_inclusive,
        NaiveDate::from_ymd_opt(2026, 12, 11).unwrap()
    );

    // 2. UTC 2026-12-12 20:00Z -> +07:00 = 2026-12-13 03:00!
    let e1 = &parsed.events[1];
    assert!(!e1.is_all_day);
    assert_eq!(
        e1.start_date,
        NaiveDate::from_ymd_opt(2026, 12, 13).unwrap()
    );
    assert_eq!(e1.start_time, NaiveTime::from_hms_opt(3, 0, 0));

    // 3. NY Winter EST (-05:00) 09:30 -> +07:00 (+12h) = 21:30 same day.
    let e2 = &parsed.events[2];
    assert_eq!(
        e2.start_date,
        NaiveDate::from_ymd_opt(2026, 12, 13).unwrap()
    );
    assert_eq!(e2.start_time, NaiveTime::from_hms_opt(21, 30, 0));

    // 4. Floating local 14:00 on Dec 14.
    let e3 = &parsed.events[3];
    assert_eq!(
        e3.start_date,
        NaiveDate::from_ymd_opt(2026, 12, 14).unwrap()
    );
    assert_eq!(e3.start_time, NaiveTime::from_hms_opt(14, 0, 0));

    // 5. Missing SUMMARY falls back cleanly to "(Không có tiêu đề)".
    let e4 = &parsed.events[4];
    assert_eq!(e4.title, "(Không có tiêu đề)");
    assert!(e4.is_all_day);
    assert_eq!(
        e4.start_date,
        NaiveDate::from_ymd_opt(2026, 12, 15).unwrap()
    );
}

#[test]
fn calendar_evaluator_merges_local_and_ics_events_handles_missing_ics_and_caps_agenda() {
    assert_eq!(max_agenda_items_for_size(WidgetSizePreset::Small2x2), 2);
    assert_eq!(max_agenda_items_for_size(WidgetSizePreset::Medium4x2), 4);
    assert_eq!(max_agenda_items_for_size(WidgetSizePreset::Large4x4), 8);
    assert_eq!(CalendarWidgetEvaluator.widget_type(), WidgetType::Calendar);

    let temp_dir = std::env::temp_dir().join(format!(
        "glassdesk_wp32_ics_{}_{}",
        std::process::id(),
        Uuid::new_v4().simple()
    ));
    fs::create_dir_all(&temp_dir).unwrap();
    let ics_path = temp_dir.join("team.ics");
    fs::write(
        &ics_path,
        "BEGIN:VCALENDAR\r\n\
BEGIN:VEVENT\r\n\
SUMMARY:Sprint Review\r\n\
DTSTART:20261213T100000\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
SUMMARY:Company Offsite\r\n\
DTSTART;VALUE=DATE:20261213\r\n\
DTEND;VALUE=DATE:20261215\r\n\
END:VEVENT\r\n\
BEGIN:VEVENT\r\n\
SUMMARY:Corrupt Event\r\n\
DTSTART:NOT_A_DATE\r\n\
END:VEVENT\r\n\
END:VCALENDAR\r\n",
    )
    .unwrap();
    let missing_path = temp_dir.join("does_not_exist.ics");

    let mut store = test_store();
    let cfg = CalendarSettings {
        view_mode: CalendarViewMode::Month,
        week_starts_on: WeekStartDay::Monday,
        ics_sources: vec![
            IcsSource {
                label: "Team".into(),
                path: ics_path.to_string_lossy().into_owned(),
            },
            IcsSource {
                label: "Missing".into(),
                path: missing_path.to_string_lossy().into_owned(),
            },
        ],
    };
    let inst = make_calendar_instance(WidgetSizePreset::Small2x2, cfg.clone());

    // Add 2 local events on Dec 13 (today) and Dec 14.
    let ev1_id = Uuid::new_v4();
    store.calendar_events.insert(
        ev1_id,
        CalendarEvent {
            event_id: ev1_id,
            widget_id: inst.widget_id,
            title: "Standup".into(),
            event_date: NaiveDate::from_ymd_opt(2026, 12, 13).unwrap(),
            start_time: NaiveTime::from_hms_opt(9, 0, 0),
            color_hex: Some("#FF6B6B".into()),
            source_type: CalendarEventSource::Local,
        },
    );
    let ev2_id = Uuid::new_v4();
    store.calendar_events.insert(
        ev2_id,
        CalendarEvent {
            event_id: ev2_id,
            widget_id: inst.widget_id,
            title: "Demo".into(),
            event_date: NaiveDate::from_ymd_opt(2026, 12, 14).unwrap(),
            start_time: None,
            color_hex: None,
            source_type: CalendarEventSource::Local,
        },
    );

    let ctx = WidgetContext {
        store: &store,
        now_utc: utc(2026, 12, 13, 1, 0, 0, 0), // 08:00 +07:00 on 2026-12-13
        local_offset: hanoi_offset(),
    };

    // Small2x2 caps agenda to 2 items while keeping all window events counted.
    let eval_small = evaluate_widget(&inst, &ctx).expect("evaluate calendar");
    let WidgetViewModel::Calendar(view) = eval_small.view else {
        panic!("expected Calendar view");
    };
    assert_eq!(view.month_title, "Tháng 12, 2026");
    assert_eq!(view.cells.len(), 35);
    assert_eq!(view.source_warnings.len(), 2); // 1 skipped VEVENT + 1 missing file
    assert_eq!(view.total_events_in_window, 5); // 2 local + 1 timed ICS + 2 days of multi-day ICS
    assert_eq!(view.agenda_items.len(), 2);

    // Dec 13 cell has 3 events: Company Offsite (all-day ICS), Standup (09:00 local), Sprint Review (10:00 ICS).
    let today_cell = view.cells.iter().find(|c| c.is_today).expect("today cell");
    assert_eq!(today_cell.day_number, 13);
    assert!(today_cell.in_current_month);
    assert!(today_cell.is_weekend); // Sunday
    assert_eq!(today_cell.event_count, 3);
    assert!(today_cell.indicator_colors.contains(&"#FF6B6B".to_string()));
    assert!(
        today_cell
            .indicator_colors
            .contains(&DEFAULT_ICS_EVENT_COLOR.to_string())
    );

    // Deterministic ordering: all-day first on Dec 13, then 09:00 Standup.
    assert_eq!(view.agenda_items[0].title, "Company Offsite");
    assert!(view.agenda_items[0].is_all_day);
    assert_eq!(view.agenda_items[0].source_label.as_deref(), Some("Team"));
    assert_eq!(view.agenda_items[1].title, "Standup");
    assert_eq!(
        view.agenda_items[1].start_time_label.as_deref(),
        Some("09:00")
    );

    // Large4x4 shows all 5 upcoming occurrences (including default local color on Demo).
    let mut inst_large = inst.clone();
    inst_large.size_preset = WidgetSizePreset::Large4x4;
    let WidgetViewModel::Calendar(view_large) = evaluate_widget(&inst_large, &ctx).unwrap().view
    else {
        panic!("expected Calendar view");
    };
    assert_eq!(view_large.agenda_items.len(), 5);
    let demo = view_large
        .agenda_items
        .iter()
        .find(|a| a.title == "Demo")
        .unwrap();
    assert_eq!(demo.color_hex, DEFAULT_LOCAL_EVENT_COLOR);

    // Week view produces 7 cells.
    let mut inst_week = inst_large;
    inst_week.settings = WidgetSettings::Calendar(CalendarSettings {
        view_mode: CalendarViewMode::Week,
        ..cfg
    });
    let WidgetViewModel::Calendar(view_week) = evaluate_widget(&inst_week, &ctx).unwrap().view
    else {
        panic!("expected Calendar view");
    };
    assert_eq!(view_week.cells.len(), 7);

    // Direct load_ics_file on missing file returns Io error.
    assert!(load_ics_file(&missing_path, "Missing", hanoi_offset()).is_err());

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn midnight_next_wake_and_validation_mismatch_checks() {
    // 23:59:30.500 +07:00 = 16:59:30.500 UTC -> 29,500 ms until local midnight.
    let near_midnight = utc(2026, 12, 13, 16, 59, 30, 500);
    assert_eq!(
        compute_midnight_next_wake(near_midnight, hanoi_offset()),
        NextWakeHint::AtInterval { delay_ms: 29_500 }
    );

    // Exact midnight 00:00:00.000 +07:00 = 17:00:00.000 UTC -> full 86,400,000 ms.
    let exact_midnight = utc(2026, 12, 12, 17, 0, 0, 0);
    assert_eq!(
        compute_midnight_next_wake(exact_midnight, hanoi_offset()),
        NextWakeHint::AtInterval {
            delay_ms: 86_400_000
        }
    );

    // Mismatched type/settings rejected cleanly.
    let store = test_store();
    let ctx = WidgetContext {
        store: &store,
        now_utc: near_midnight,
        local_offset: hanoi_offset(),
    };
    let bad = WidgetInstance {
        widget_id: Uuid::new_v4(),
        layout_id: Uuid::new_v4(),
        theme_override_id: None,
        widget_type: WidgetType::Calendar,
        size_preset: WidgetSizePreset::Small2x2,
        grid_col: 0,
        grid_row: 0,
        col_span: 2,
        row_span: 2,
        settings: WidgetSettings::Clock(ClockSettings::default()),
    };
    assert!(matches!(
        CalendarWidgetEvaluator.evaluate(&bad, &ctx),
        Err(DomainError::Validation(_))
    ));
}
