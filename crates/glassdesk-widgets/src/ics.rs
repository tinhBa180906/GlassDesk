//! Fault-tolerant, read-only RFC 5545 `.ics` (`iCalendar`) parser (`WP-3.2`).
//!
//! 100% Safe Rust (`#![forbid(unsafe_code)]`) with zero additional external crates.
//! Handles line unfolding, text unescaping, nested `VALARM` isolation, `VALUE=DATE`
//! exclusive `DTEND` multi-day spanning, UTC `Z`, `TZID=` conversion via `chrono-tz`,
//! and floating local times while gracefully skipping malformed `VEVENT` blocks.

use std::fs;
use std::path::Path;
use std::str::FromStr;

use chrono::{FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use glassdesk_core::DomainError;
use serde::{Deserialize, Serialize};

/// Maximum permitted `.ics` file size (`4 MB`) to guard against malformed or oversized inputs.
pub const MAX_ICS_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// Default Vietnamese fallback title when a `VEVENT` has a valid `DTSTART` but missing/empty `SUMMARY`.
const FALLBACK_EVENT_TITLE: &str = "(Không có tiêu đề)";

/// A single parsed read-only `.ics` calendar event mapped into the user's local offset.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedIcsEvent {
    /// Unescaped event summary title.
    pub title: String,
    /// Inclusive first local date of the event.
    pub start_date: NaiveDate,
    /// Inclusive last local date of the event (always `>= start_date`).
    pub end_date_inclusive: NaiveDate,
    /// Local start time (`None` for all-day `VALUE=DATE` events).
    pub start_time: Option<NaiveTime>,
    /// `true` for all-day `VALUE=DATE` events.
    pub is_all_day: bool,
    /// Display label of the originating `IcsSource`.
    pub source_label: String,
}

/// Output of parsing an `.ics` payload, including a count of gracefully skipped malformed `VEVENT`s.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IcsParseOutput {
    /// Successfully parsed events in document order.
    pub events: Vec<ParsedIcsEvent>,
    /// Number of malformed or incomplete `VEVENT` blocks skipped without failing the file.
    pub skipped_events: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParsedDt {
    AllDay(NaiveDate),
    DateTime(NaiveDate, NaiveTime),
}

#[derive(Debug, Default)]
struct VEventDraft {
    summary: Option<String>,
    dtstart: Option<ParsedDt>,
    dtend: Option<ParsedDt>,
}

/// Unfolds RFC 5545 continuation lines starting with `' '` or `'\t'` after `\r\n` or `\n`,
/// stripping a leading UTF-8 BOM if present.
#[must_use]
pub fn unfold_ics_lines(raw: &str) -> Vec<String> {
    let stripped = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);
    let mut unfolded: Vec<String> = Vec::new();

    for raw_line in stripped.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if let Some(rest) = line.strip_prefix(' ').or_else(|| line.strip_prefix('\t'))
            && let Some(prev) = unfolded.last_mut()
        {
            prev.push_str(rest);
            continue;
        }
        unfolded.push(line.to_string());
    }

    unfolded
}

/// Unescapes RFC 5545 `TEXT` escape sequences (`\,`, `\;`, `\\`, `\n`, `\N`).
#[must_use]
pub fn unescape_ics_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(',') => out.push(','),
                Some(';') => out.push(';'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Parses an RFC 5545 `.ics` string into [`IcsParseOutput`], converting UTC and `TZID=`
/// timestamps into `local_offset`.
#[must_use]
pub fn parse_ics_str(
    content: &str,
    source_label: &str,
    local_offset: FixedOffset,
) -> IcsParseOutput {
    let lines = unfold_ics_lines(content);
    let mut output = IcsParseOutput::default();
    let mut active_event: Option<VEventDraft> = None;
    let mut nested_depth: usize = 0;

    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        if let Some(comp) = strip_prefix_ignore_ascii_case(trimmed, "BEGIN:") {
            let comp_upper = comp.trim().to_ascii_uppercase();
            if comp_upper == "VEVENT" && active_event.is_none() {
                active_event = Some(VEventDraft::default());
                nested_depth = 0;
            } else if active_event.is_some() {
                // Isolate nested components (e.g., VALARM) so their SUMMARY never clobbers VEVENT.
                nested_depth = nested_depth.saturating_add(1);
            }
            continue;
        }

        if let Some(comp) = strip_prefix_ignore_ascii_case(trimmed, "END:") {
            let comp_upper = comp.trim().to_ascii_uppercase();
            if comp_upper == "VEVENT" && nested_depth == 0 {
                if let Some(draft) = active_event.take() {
                    if let Some(parsed) = finalize_vevent(draft, source_label) {
                        output.events.push(parsed);
                    } else {
                        output.skipped_events += 1;
                    }
                }
            } else if active_event.is_some() {
                nested_depth = nested_depth.saturating_sub(1);
            }
            continue;
        }

        if nested_depth > 0 {
            continue;
        }

        let Some(draft) = active_event.as_mut() else {
            continue;
        };

        let Some((lhs, raw_val)) = line.split_once(':') else {
            continue;
        };
        let mut parts = lhs.split(';');
        let Some(prop_name) = parts.next() else {
            continue;
        };
        let prop_upper = prop_name.trim().to_ascii_uppercase();

        match prop_upper.as_str() {
            "SUMMARY" => {
                let text = unescape_ics_text(raw_val).trim().to_string();
                if !text.is_empty() {
                    draft.summary = Some(text);
                }
            }
            "DTSTART" => {
                let params: Vec<&str> = parts.collect();
                draft.dtstart = parse_ics_datetime(&params, raw_val.trim(), local_offset);
            }
            "DTEND" => {
                let params: Vec<&str> = parts.collect();
                draft.dtend = parse_ics_datetime(&params, raw_val.trim(), local_offset);
            }
            _ => {}
        }
    }

    // Account for an unclosed VEVENT at EOF as skipped.
    if active_event.is_some() {
        output.skipped_events += 1;
    }

    output
}

/// Reads a local `.ics` file (enforcing [`MAX_ICS_FILE_BYTES`]) and parses its events.
///
/// # Errors
/// Returns [`DomainError::Io`] if the file cannot be read, or [`DomainError::Validation`] if the
/// file exceeds [`MAX_ICS_FILE_BYTES`].
pub fn load_ics_file(
    path: &Path,
    source_label: &str,
    local_offset: FixedOffset,
) -> Result<IcsParseOutput, DomainError> {
    let meta = fs::metadata(path)?;
    if meta.len() > MAX_ICS_FILE_BYTES {
        return Err(DomainError::Validation(format!(
            "ICS file '{}' ({} bytes) exceeds {} byte safety cap",
            path.display(),
            meta.len(),
            MAX_ICS_FILE_BYTES
        )));
    }

    let content = fs::read_to_string(path)?;
    Ok(parse_ics_str(&content, source_label, local_offset))
}

fn strip_prefix_ignore_ascii_case<'a>(input: &'a str, prefix: &str) -> Option<&'a str> {
    let head = input.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        input.get(prefix.len()..)
    } else {
        None
    }
}

fn parse_ics_datetime(params: &[&str], value: &str, local_offset: FixedOffset) -> Option<ParsedDt> {
    if value.is_empty() {
        return None;
    }

    let mut value_is_date = false;
    let mut tzid: Option<&str> = None;

    for param in params {
        if let Some((k, v)) = param.split_once('=') {
            let key = k.trim().to_ascii_uppercase();
            let val = v.trim().trim_matches('"');
            if key == "VALUE" && val.eq_ignore_ascii_case("DATE") {
                value_is_date = true;
            } else if key == "TZID" && !val.is_empty() {
                tzid = Some(val);
            }
        }
    }

    // 1. All-day DATE (YYYYMMDD).
    if value_is_date || (value.len() == 8 && value.bytes().all(|b| b.is_ascii_digit())) {
        let date = NaiveDate::parse_from_str(value, "%Y%m%d").ok()?;
        return Some(ParsedDt::AllDay(date));
    }

    // 2. UTC timestamp (YYYYMMDDTHHMMSSZ).
    if let Some(stem) = value.strip_suffix('Z').or_else(|| value.strip_suffix('z')) {
        let ndt = NaiveDateTime::parse_from_str(stem, "%Y%m%dT%H%M%S").ok()?;
        let local_dt = Utc.from_utc_datetime(&ndt).with_timezone(&local_offset);
        return Some(ParsedDt::DateTime(local_dt.date_naive(), local_dt.time()));
    }

    // 3. Zoned timestamp (TZID=IANA:YYYYMMDDTHHMMSS) or 4. Floating local timestamp.
    let ndt = NaiveDateTime::parse_from_str(value, "%Y%m%dT%H%M%S").ok()?;
    if let Some(tz_name) = tzid
        && let Ok(tz) = Tz::from_str(tz_name)
    {
        let resolved = tz
            .from_local_datetime(&ndt)
            .earliest()
            .or_else(|| tz.from_local_datetime(&ndt).latest());
        if let Some(zoned_dt) = resolved {
            let local_dt = zoned_dt.with_timezone(&local_offset);
            return Some(ParsedDt::DateTime(local_dt.date_naive(), local_dt.time()));
        }
    }

    Some(ParsedDt::DateTime(ndt.date(), ndt.time()))
}

fn finalize_vevent(draft: VEventDraft, source_label: &str) -> Option<ParsedIcsEvent> {
    let dtstart = draft.dtstart?;
    let title = draft
        .summary
        .unwrap_or_else(|| FALLBACK_EVENT_TITLE.to_string());

    match dtstart {
        ParsedDt::AllDay(start_date) => {
            let end_date_inclusive = match draft.dtend {
                Some(ParsedDt::AllDay(end_exclusive)) if end_exclusive > start_date => {
                    end_exclusive.pred_opt().unwrap_or(start_date)
                }
                Some(ParsedDt::DateTime(end_d, _)) if end_d > start_date => {
                    end_d.pred_opt().unwrap_or(start_date)
                }
                _ => start_date,
            };
            Some(ParsedIcsEvent {
                title,
                start_date,
                end_date_inclusive,
                start_time: None,
                is_all_day: true,
                source_label: source_label.to_string(),
            })
        }
        ParsedDt::DateTime(start_date, start_time) => {
            let end_date_inclusive = match draft.dtend {
                Some(ParsedDt::DateTime(end_d, end_t)) if end_d > start_date => {
                    if end_t == NaiveTime::MIN {
                        end_d.pred_opt().unwrap_or(start_date)
                    } else {
                        end_d
                    }
                }
                Some(ParsedDt::AllDay(end_d)) if end_d > start_date => {
                    end_d.pred_opt().unwrap_or(start_date)
                }
                _ => start_date,
            };
            Some(ParsedIcsEvent {
                title,
                start_date,
                end_date_inclusive,
                start_time: Some(start_time),
                is_all_day: false,
                source_label: source_label.to_string(),
            })
        }
    }
}
