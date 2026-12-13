//! Calendar Widget Evaluator & Month/Week Grid Solver (`WP-3.2`).
//!
//! 100% Safe Rust (`#![forbid(unsafe_code)]`). Builds `Month` (`35`/`42` cells) and `Week`
//! (`7` cells) grids respecting `WeekStartDay`, formats Vietnamese headers, merges local
//! [`CalendarEvent`]s with read-only `.ics` sources, caps upcoming agenda items by widget
//! size preset, and schedules exact local-midnight wakeup via [`NextWakeHint`].

use std::collections::BTreeMap;
use std::path::Path;

use chrono::{
    DateTime, Datelike, Duration, FixedOffset, NaiveDate, NaiveTime, Timelike, Utc, Weekday,
};
use glassdesk_core::DomainError;
use glassdesk_core::models::{
    CalendarEventSource, CalendarViewMode, WeekStartDay, WidgetInstance, WidgetSettings,
    WidgetSizePreset, WidgetType,
};
use serde::{Deserialize, Serialize};

use crate::contract::{
    NextWakeHint, WidgetContext, WidgetEvaluation, WidgetEvaluator, WidgetViewModel,
};
use crate::ics::load_ics_file;

/// Default badge color for local GlassDesk calendar events.
pub const DEFAULT_LOCAL_EVENT_COLOR: &str = "#4DA3FF";

/// Default badge color for read-only `.ics` imported calendar events.
pub const DEFAULT_ICS_EVENT_COLOR: &str = "#34D399";

/// Maximum distinct event indicator dot colors displayed on a single day cell.
const MAX_INDICATOR_DOTS: usize = 3;

/// A single day cell in a `Month` (`35`/`42` cells) or `Week` (`7` cells) calendar grid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarDayCell {
    /// Exact calendar date for this cell.
    pub date: NaiveDate,
    /// Day of month (`1..=31`).
    pub day_number: u32,
    /// `true` if `date` belongs to the displayed month (`today.month()`).
    pub in_current_month: bool,
    /// `true` if `date == today`.
    pub is_today: bool,
    /// `true` if `date` falls on Saturday or Sunday.
    pub is_weekend: bool,
    /// Total number of merged events occurring on `date`.
    pub event_count: usize,
    /// Up to 3 distinct hex badge colors representing events on `date`.
    pub indicator_colors: Vec<String>,
}

/// An upcoming event row in the Calendar widget agenda list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarAgendaItem {
    /// Event display title.
    pub title: String,
    /// Local calendar date of this occurrence.
    pub event_date: NaiveDate,
    /// Formatted `HH:MM` start time, or `None` for all-day events.
    pub start_time_label: Option<String>,
    /// `true` when the event spans the whole day.
    pub is_all_day: bool,
    /// Badge color in `#RRGGBB` / `#RRGGBBAA` hex format.
    pub color_hex: String,
    /// Origin source (`Local` or `IcsImport`).
    pub source_type: CalendarEventSource,
    /// Optional label of the originating `.ics` source (`None` for local events).
    pub source_label: Option<String>,
}

/// OS-neutral, render-ready view model for the Calendar widget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CalendarWidgetView {
    /// Vietnamese month header (e.g., `"Tháng 12, 2026"`).
    pub month_title: String,
    /// 7 Vietnamese weekday column headers aligned to `week_starts_on`.
    pub weekday_headers: Vec<String>,
    /// Active layout mode (`Month` or `Week`).
    pub view_mode: CalendarViewMode,
    /// Configured first day of week (`Monday` or `Sunday`).
    pub week_starts_on: WeekStartDay,
    /// Local current date (`today`).
    pub today: NaiveDate,
    /// Grid day cells (`7` for `Week`, `35` or `42` for `Month`).
    pub cells: Vec<CalendarDayCell>,
    /// Upcoming events from `today` through window end, capped by `WidgetSizePreset`.
    pub agenda_items: Vec<CalendarAgendaItem>,
    /// Non-fatal warnings (e.g., unreadable `.ics` paths or skipped malformed `VEVENT`s).
    pub source_warnings: Vec<String>,
    /// Total merged event occurrences inside the visible grid window.
    pub total_events_in_window: usize,
}

#[derive(Debug, Clone)]
struct MergedOccurrence {
    title: String,
    event_date: NaiveDate,
    start_time: Option<NaiveTime>,
    is_all_day: bool,
    color_hex: String,
    source_type: CalendarEventSource,
    source_label: Option<String>,
}

/// Pure evaluator for [`WidgetType::Calendar`].
#[derive(Debug, Clone, Copy, Default)]
pub struct CalendarWidgetEvaluator;

impl WidgetEvaluator for CalendarWidgetEvaluator {
    fn widget_type(&self) -> WidgetType {
        WidgetType::Calendar
    }

    fn evaluate(
        &self,
        instance: &WidgetInstance,
        ctx: &WidgetContext<'_>,
    ) -> Result<WidgetEvaluation, DomainError> {
        let WidgetSettings::Calendar(ref cfg) = instance.settings else {
            return Err(DomainError::Validation(format!(
                "CalendarWidgetEvaluator expected WidgetSettings::Calendar, got {:?}",
                instance.settings.widget_type()
            )));
        };
        if instance.widget_type != WidgetType::Calendar {
            return Err(DomainError::Validation(format!(
                "CalendarWidgetEvaluator expected WidgetType::Calendar, got {:?}",
                instance.widget_type
            )));
        }
        cfg.validate()?;

        let local_today = ctx.now_utc.with_timezone(&ctx.local_offset).date_naive();
        let grid_dates = match cfg.view_mode {
            CalendarViewMode::Month => build_month_grid_dates(local_today, cfg.week_starts_on),
            CalendarViewMode::Week => build_week_grid_dates(local_today, cfg.week_starts_on),
        };

        let window_start = grid_dates.first().copied().unwrap_or(local_today);
        let window_end = grid_dates.last().copied().unwrap_or(local_today);

        let mut occurrences: Vec<MergedOccurrence> = Vec::new();
        let mut source_warnings: Vec<String> = Vec::new();

        // 1. Local CalendarEvents stored in WorkspaceStateStore for this widget.
        for ev in ctx
            .store
            .calendar_events
            .values()
            .filter(|e| e.widget_id == instance.widget_id)
        {
            if ev.event_date >= window_start && ev.event_date <= window_end {
                let default_color = match ev.source_type {
                    CalendarEventSource::Local => DEFAULT_LOCAL_EVENT_COLOR,
                    CalendarEventSource::IcsImport => DEFAULT_ICS_EVENT_COLOR,
                };
                occurrences.push(MergedOccurrence {
                    title: ev.title.clone(),
                    event_date: ev.event_date,
                    start_time: ev.start_time,
                    is_all_day: ev.start_time.is_none(),
                    color_hex: ev
                        .color_hex
                        .clone()
                        .unwrap_or_else(|| default_color.to_string()),
                    source_type: ev.source_type,
                    source_label: None,
                });
            }
        }

        // 2. Read-only local .ics sources configured in CalendarSettings.
        for src in &cfg.ics_sources {
            match load_ics_file(Path::new(&src.path), &src.label, ctx.local_offset) {
                Ok(parsed) => {
                    if parsed.skipped_events > 0 {
                        source_warnings.push(format!(
                            "Nguồn '{}': bỏ qua {} sự kiện lỗi định dạng",
                            src.label, parsed.skipped_events
                        ));
                    }
                    for ics_ev in parsed.events {
                        let span_start = ics_ev.start_date.max(window_start);
                        let span_end = ics_ev.end_date_inclusive.min(window_end);
                        if span_start > span_end {
                            continue;
                        }
                        let mut cur = span_start;
                        while cur <= span_end {
                            let start_time = if cur == ics_ev.start_date {
                                ics_ev.start_time
                            } else {
                                None
                            };
                            occurrences.push(MergedOccurrence {
                                title: ics_ev.title.clone(),
                                event_date: cur,
                                start_time,
                                is_all_day: ics_ev.is_all_day || cur != ics_ev.start_date,
                                color_hex: DEFAULT_ICS_EVENT_COLOR.to_string(),
                                source_type: CalendarEventSource::IcsImport,
                                source_label: Some(ics_ev.source_label.clone()),
                            });
                            match cur.succ_opt() {
                                Some(next) => cur = next,
                                None => break,
                            }
                        }
                    }
                }
                Err(err) => {
                    source_warnings.push(format!(
                        "Không thể đọc tệp .ics '{}' ({}): {err}",
                        src.label, src.path
                    ));
                }
            }
        }

        let total_events_in_window = occurrences.len();

        // 3. Group occurrences by date for grid cell dots & counts.
        let mut by_date: BTreeMap<NaiveDate, (usize, Vec<String>)> = BTreeMap::new();
        for occ in &occurrences {
            let entry = by_date.entry(occ.event_date).or_insert((0, Vec::new()));
            entry.0 += 1;
            if entry.1.len() < MAX_INDICATOR_DOTS && !entry.1.contains(&occ.color_hex) {
                entry.1.push(occ.color_hex.clone());
            }
        }

        let cells = grid_dates
            .into_iter()
            .map(|date| {
                let (event_count, indicator_colors) =
                    by_date.remove(&date).unwrap_or((0, Vec::new()));
                CalendarDayCell {
                    date,
                    day_number: date.day(),
                    in_current_month: date.month() == local_today.month()
                        && date.year() == local_today.year(),
                    is_today: date == local_today,
                    is_weekend: matches!(date.weekday(), Weekday::Sat | Weekday::Sun),
                    event_count,
                    indicator_colors,
                }
            })
            .collect();

        // 4. Deterministically sort upcoming agenda items (today..=window_end).
        let mut upcoming: Vec<MergedOccurrence> = occurrences
            .into_iter()
            .filter(|occ| occ.event_date >= local_today)
            .collect();
        upcoming.sort_by(|a, b| {
            a.event_date
                .cmp(&b.event_date)
                .then_with(|| b.is_all_day.cmp(&a.is_all_day))
                .then_with(|| a.start_time.cmp(&b.start_time))
                .then_with(|| a.title.cmp(&b.title))
        });

        let agenda_cap = max_agenda_items_for_size(instance.size_preset);
        let agenda_items = upcoming
            .into_iter()
            .take(agenda_cap)
            .map(|occ| CalendarAgendaItem {
                title: occ.title,
                event_date: occ.event_date,
                start_time_label: occ
                    .start_time
                    .map(|t| format!("{:02}:{:02}", t.hour(), t.minute())),
                is_all_day: occ.is_all_day,
                color_hex: occ.color_hex,
                source_type: occ.source_type,
                source_label: occ.source_label,
            })
            .collect();

        let view = CalendarWidgetView {
            month_title: format_vietnamese_month_title(local_today.year(), local_today.month()),
            weekday_headers: vietnamese_weekday_headers(cfg.week_starts_on),
            view_mode: cfg.view_mode,
            week_starts_on: cfg.week_starts_on,
            today: local_today,
            cells,
            agenda_items,
            source_warnings,
            total_events_in_window,
        };

        Ok(WidgetEvaluation {
            widget_id: instance.widget_id,
            size_preset: instance.size_preset,
            view: WidgetViewModel::Calendar(view),
            next_wake: compute_midnight_next_wake(ctx.now_utc, ctx.local_offset),
        })
    }
}

/// Formats a Vietnamese month title (e.g., `"Tháng 12, 2026"`).
#[must_use]
pub fn format_vietnamese_month_title(year: i32, month: u32) -> String {
    format!("Tháng {month}, {year}")
}

/// Returns the 7 Vietnamese weekday headers ordered according to `week_starts_on`.
#[must_use]
pub fn vietnamese_weekday_headers(week_starts_on: WeekStartDay) -> Vec<String> {
    let labels: [&str; 7] = match week_starts_on {
        WeekStartDay::Monday => ["T2", "T3", "T4", "T5", "T6", "T7", "CN"],
        WeekStartDay::Sunday => ["CN", "T2", "T3", "T4", "T5", "T6", "T7"],
    };
    labels.into_iter().map(str::to_string).collect()
}

/// Builds the full-week month grid (`35` or `42` consecutive dates) covering `today`'s month.
#[must_use]
pub fn build_month_grid_dates(today: NaiveDate, week_starts_on: WeekStartDay) -> Vec<NaiveDate> {
    let first_of_month = NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap_or(today);
    let leading_days = match week_starts_on {
        WeekStartDay::Monday => first_of_month.weekday().num_days_from_monday(),
        WeekStartDay::Sunday => first_of_month.weekday().num_days_from_sunday(),
    };

    let (next_year, next_month) = if today.month() == 12 {
        (today.year() + 1, 1)
    } else {
        (today.year(), today.month() + 1)
    };
    let days_in_month = NaiveDate::from_ymd_opt(next_year, next_month, 1)
        .and_then(|d| d.pred_opt())
        .map_or(30, |last| last.day());

    let total_needed = leading_days + days_in_month;
    let total_cells = (total_needed.div_ceil(7).max(5)) * 7;

    let grid_start = first_of_month - Duration::days(i64::from(leading_days));
    (0..total_cells)
        .map(|offset| grid_start + Duration::days(i64::from(offset)))
        .collect()
}

/// Builds the 7 consecutive dates for the week containing `today`, starting on `week_starts_on`.
#[must_use]
pub fn build_week_grid_dates(today: NaiveDate, week_starts_on: WeekStartDay) -> Vec<NaiveDate> {
    let offset = match week_starts_on {
        WeekStartDay::Monday => today.weekday().num_days_from_monday(),
        WeekStartDay::Sunday => today.weekday().num_days_from_sunday(),
    };
    let week_start = today - Duration::days(i64::from(offset));
    (0..7).map(|day| week_start + Duration::days(day)).collect()
}

/// Returns the maximum number of upcoming agenda rows displayed for `size`.
#[must_use]
pub const fn max_agenda_items_for_size(size: WidgetSizePreset) -> usize {
    match size {
        WidgetSizePreset::Small2x2 => 2,
        WidgetSizePreset::Medium4x2 => 4,
        WidgetSizePreset::Large4x4 => 8,
    }
}

/// Computes exact milliseconds until the next local midnight (`00:00:00.000`) in `local_offset`.
#[must_use]
pub fn compute_midnight_next_wake(
    now_utc: DateTime<Utc>,
    local_offset: FixedOffset,
) -> NextWakeHint {
    let local_dt = now_utc.with_timezone(&local_offset);
    let secs = u64::from(local_dt.num_seconds_from_midnight());
    let subsec_ms = u64::from(local_dt.timestamp_subsec_millis().min(999));
    let elapsed_today_ms = secs * 1000 + subsec_ms;
    let delay_ms = 86_400_000u64
        .saturating_sub(elapsed_today_ms)
        .clamp(1, 86_400_000);
    NextWakeHint::AtInterval { delay_ms }
}
