//! Live Clock & World Clocks widget evaluator (`WP-3.1`).
//!
//! 100% Safe Rust (`#![forbid(unsafe_code)]`). Supports `Digital` and `Analog` faces,
//! 24h/12h formatting, optional seconds, Vietnamese date labels, DST-accurate IANA world
//! timezones via `chrono-tz`, adaptive size caps, and exact boundary-aligned [`NextWakeHint`].

use std::str::FromStr;

use chrono::{DateTime, Datelike, NaiveDate, Offset, Timelike, Utc, Weekday};
use chrono_tz::Tz;
use glassdesk_core::DomainError;
use glassdesk_core::models::{
    ClockStyle, TimezoneEntry, WidgetInstance, WidgetSettings, WidgetSizePreset, WidgetType,
};
use serde::{Deserialize, Serialize};

use crate::contract::{
    NextWakeHint, WidgetContext, WidgetEvaluation, WidgetEvaluator, WidgetViewModel,
};

/// Continuous clockwise angles (`0.0..360.0`, where `0°` = 12 o'clock) for an analog clock dial.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AnalogClockHands {
    /// Hour hand angle in degrees (includes fractional minutes and seconds).
    pub hour_angle_deg: f32,
    /// Minute hand angle in degrees (includes fractional seconds).
    pub minute_angle_deg: f32,
    /// Second hand angle in degrees (`Some` when `show_seconds` is enabled, `None` otherwise).
    pub second_angle_deg: Option<f32>,
}

/// Evaluated world-clock row for a configured IANA timezone entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorldClockItem {
    /// User-facing city or zone label (e.g., `"Tokyo"`).
    pub label: String,
    /// Configured IANA timezone identifier (e.g., `"Asia/Tokyo"`).
    pub iana_tz: String,
    /// Formatted local time in this timezone (or `"--:--"` when `is_valid_tz == false`).
    pub formatted_time: String,
    /// Vietnamese offset delta relative to local time (e.g., `"+2g"`, `"-7g"`, `"+5g30"`).
    pub offset_label: String,
    /// Vietnamese relative day label (`"Hôm nay"`, `"Hôm qua"`, or `"Ngày mai"`).
    pub relative_day_label: String,
    /// `true` if `iana_tz` parsed as a valid IANA timezone; `false` on graceful fallback.
    pub is_valid_tz: bool,
}

/// OS-neutral, render-ready view model for the Clock & World Clocks widget.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClockWidgetView {
    /// Active presentation style (`Digital` or `Analog`).
    pub style: ClockStyle,
    /// Formatted primary local time string (`"19:32"`, `"19:32:08"`, `"7:32"`, `"7:32:08"`).
    pub primary_time: String,
    /// Meridiem suffix (`Some("AM")` / `Some("PM")`) in 12-hour mode, `None` in 24-hour mode.
    pub meridiem: Option<String>,
    /// Full Vietnamese date label when `show_date == true` (e.g., `"Thứ Bảy, 12 Thg 12, 2026"`).
    pub date_label: Option<String>,
    /// Compact Vietnamese date label when `show_date == true` (e.g., `"T7, 12/12"`).
    pub compact_date_label: Option<String>,
    /// Continuous hand angles when `style == ClockStyle::Analog`, `None` for `Digital`.
    pub analog_hands: Option<AnalogClockHands>,
    /// Visible world-clock items capped by `WidgetSizePreset` (`0` / `2` / `4`).
    pub world_clocks: Vec<WorldClockItem>,
    /// Total number of world-clock entries configured in `ClockSettings::timezones`.
    pub total_configured_world_clocks: usize,
}

/// Pure evaluator for [`WidgetType::Clock`].
#[derive(Debug, Clone, Copy, Default)]
pub struct ClockWidgetEvaluator;

impl WidgetEvaluator for ClockWidgetEvaluator {
    fn widget_type(&self) -> WidgetType {
        WidgetType::Clock
    }

    fn evaluate(
        &self,
        instance: &WidgetInstance,
        ctx: &WidgetContext<'_>,
    ) -> Result<WidgetEvaluation, DomainError> {
        let WidgetSettings::Clock(ref cfg) = instance.settings else {
            return Err(DomainError::Validation(format!(
                "ClockWidgetEvaluator expected WidgetSettings::Clock, got {:?}",
                instance.settings.widget_type()
            )));
        };
        if instance.widget_type != WidgetType::Clock {
            return Err(DomainError::Validation(format!(
                "ClockWidgetEvaluator expected WidgetType::Clock, got {:?}",
                instance.widget_type
            )));
        }
        cfg.validate()?;

        let local_dt = ctx.now_utc.with_timezone(&ctx.local_offset);
        let hour = local_dt.hour();
        let minute = local_dt.minute();
        let second = local_dt.second();

        let (primary_time, meridiem) =
            format_time_parts(hour, minute, second, cfg.use_24h, cfg.show_seconds);

        let local_date = local_dt.date_naive();
        let (date_label, compact_date_label) = if cfg.show_date {
            (
                Some(format_vietnamese_date(local_date, false)),
                Some(format_vietnamese_date(local_date, true)),
            )
        } else {
            (None, None)
        };

        let analog_hands = match cfg.style {
            ClockStyle::Analog => {
                Some(compute_analog_hands(hour, minute, second, cfg.show_seconds))
            }
            ClockStyle::Digital => None,
        };

        let max_world_clocks = max_world_clocks_for_size(instance.size_preset);
        let local_offset_secs = ctx.local_offset.local_minus_utc();
        let world_clocks = cfg
            .timezones
            .iter()
            .take(max_world_clocks)
            .map(|entry| {
                evaluate_world_clock(
                    entry,
                    ctx.now_utc,
                    local_date,
                    local_offset_secs,
                    cfg.use_24h,
                )
            })
            .collect();

        let view = ClockWidgetView {
            style: cfg.style,
            primary_time,
            meridiem,
            date_label,
            compact_date_label,
            analog_hands,
            world_clocks,
            total_configured_world_clocks: cfg.timezones.len(),
        };

        Ok(WidgetEvaluation {
            widget_id: instance.widget_id,
            size_preset: instance.size_preset,
            view: WidgetViewModel::Clock(view),
            next_wake: compute_clock_next_wake(ctx.now_utc, cfg.show_seconds),
        })
    }
}

/// Returns the maximum number of world-clock rows displayed for `size_preset`.
#[must_use]
pub const fn max_world_clocks_for_size(size_preset: WidgetSizePreset) -> usize {
    match size_preset {
        WidgetSizePreset::Small2x2 => 0,
        WidgetSizePreset::Medium4x2 => 2,
        WidgetSizePreset::Large4x4 => 4,
    }
}

/// Formats `date` in Vietnamese (`"Thứ Bảy, 12 Thg 12, 2026"` or compact `"T7, 12/12"`).
#[must_use]
pub fn format_vietnamese_date(date: NaiveDate, compact: bool) -> String {
    if compact {
        let day_short = match date.weekday() {
            Weekday::Mon => "T2",
            Weekday::Tue => "T3",
            Weekday::Wed => "T4",
            Weekday::Thu => "T5",
            Weekday::Fri => "T6",
            Weekday::Sat => "T7",
            Weekday::Sun => "CN",
        };
        format!("{day_short}, {:02}/{:02}", date.day(), date.month())
    } else {
        let day_full = match date.weekday() {
            Weekday::Mon => "Thứ Hai",
            Weekday::Tue => "Thứ Ba",
            Weekday::Wed => "Thứ Tư",
            Weekday::Thu => "Thứ Năm",
            Weekday::Fri => "Thứ Sáu",
            Weekday::Sat => "Thứ Bảy",
            Weekday::Sun => "Chủ Nhật",
        };
        format!(
            "{day_full}, {} Thg {}, {}",
            date.day(),
            date.month(),
            date.year()
        )
    }
}

/// Computes continuous clockwise analog clock hand angles (`0.0..360.0`, `0°` = 12 o'clock).
#[must_use]
pub fn compute_analog_hands(
    hour: u32,
    minute: u32,
    second: u32,
    show_seconds: bool,
) -> AnalogClockHands {
    let sec = (second % 60) as f32;
    let min = (minute % 60) as f32;
    let hr = (hour % 12) as f32;

    let second_angle_deg = if show_seconds { Some(sec * 6.0) } else { None };
    let minute_angle_deg = (min + sec / 60.0) * 6.0;
    let hour_angle_deg = (hr + min / 60.0 + sec / 3600.0) * 30.0;

    AnalogClockHands {
        hour_angle_deg,
        minute_angle_deg,
        second_angle_deg,
    }
}

/// Computes the exact boundary-aligned [`NextWakeHint`] for the Clock widget.
///
/// - When `show_seconds == true`: aligns to the next whole second (`1..=1000 ms`).
/// - When `show_seconds == false`: aligns to the next whole minute (`1..=60_000 ms`).
#[must_use]
pub fn compute_clock_next_wake(now_utc: DateTime<Utc>, show_seconds: bool) -> NextWakeHint {
    let subsec_ms = u64::from(now_utc.timestamp_subsec_millis().min(999));
    if show_seconds {
        NextWakeHint::AtSecondBoundary {
            delay_ms: 1000 - subsec_ms,
        }
    } else {
        let elapsed_in_minute_ms = u64::from(now_utc.second().min(59)) * 1000 + subsec_ms;
        NextWakeHint::AtMinuteBoundary {
            delay_ms: 60_000 - elapsed_in_minute_ms,
        }
    }
}

/// Formats an offset delta in seconds into a concise Vietnamese label (`"+0g"`, `"+2g"`, `"-7g"`, `"+5g30"`).
#[must_use]
pub fn format_offset_delta_vi(delta_secs: i32) -> String {
    let sign = if delta_secs < 0 { '-' } else { '+' };
    let abs_mins = delta_secs.unsigned_abs() / 60;
    let hours = abs_mins / 60;
    let mins = abs_mins % 60;
    if mins == 0 {
        format!("{sign}{hours}g")
    } else {
        format!("{sign}{hours}g{mins:02}")
    }
}

fn format_time_parts(
    hour: u32,
    minute: u32,
    second: u32,
    use_24h: bool,
    show_seconds: bool,
) -> (String, Option<String>) {
    if use_24h {
        let text = if show_seconds {
            format!("{hour:02}:{minute:02}:{second:02}")
        } else {
            format!("{hour:02}:{minute:02}")
        };
        (text, None)
    } else {
        let (is_pm, hour12) = match hour {
            0 => (false, 12),
            1..=11 => (false, hour),
            12 => (true, 12),
            _ => (true, hour - 12),
        };
        let text = if show_seconds {
            format!("{hour12}:{minute:02}:{second:02}")
        } else {
            format!("{hour12}:{minute:02}")
        };
        let meridiem = if is_pm { "PM" } else { "AM" };
        (text, Some(meridiem.to_string()))
    }
}

fn evaluate_world_clock(
    entry: &TimezoneEntry,
    now_utc: DateTime<Utc>,
    local_date: NaiveDate,
    local_offset_secs: i32,
    use_24h: bool,
) -> WorldClockItem {
    let Ok(tz) = Tz::from_str(entry.iana_tz.trim()) else {
        return WorldClockItem {
            label: entry.label.clone(),
            iana_tz: entry.iana_tz.clone(),
            formatted_time: "--:--".to_string(),
            offset_label: "--".to_string(),
            relative_day_label: String::new(),
            is_valid_tz: false,
        };
    };

    let tz_dt = now_utc.with_timezone(&tz);
    let (time_core, meridiem) = format_time_parts(tz_dt.hour(), tz_dt.minute(), 0, use_24h, false);
    let formatted_time = match meridiem {
        Some(m) => format!("{time_core} {m}"),
        None => time_core,
    };

    let tz_offset_secs = tz_dt.offset().fix().local_minus_utc();
    let offset_label = format_offset_delta_vi(tz_offset_secs - local_offset_secs);

    let day_diff = tz_dt
        .date_naive()
        .signed_duration_since(local_date)
        .num_days();
    let relative_day_label = match day_diff {
        ..=-1 => "Hôm qua",
        0 => "Hôm nay",
        1.. => "Ngày mai",
    }
    .to_string();

    WorldClockItem {
        label: entry.label.clone(),
        iana_tz: entry.iana_tz.clone(),
        formatted_time,
        offset_label,
        relative_day_label,
        is_valid_tz: true,
    }
}
