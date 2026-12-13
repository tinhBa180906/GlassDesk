//! OS-neutral widget evaluation contracts, `NextWakeHint` scheduling, and view-model types.
//!
//! 100% Safe Rust (`#![forbid(unsafe_code)]`). Widgets never perform direct Win32, GPU, or
//! synchronous network I/O; they evaluate deterministic [`WidgetEvaluation`] view models from
//! an injected [`WidgetContext`].

use chrono::{DateTime, FixedOffset, Local, Offset, Utc};
use glassdesk_core::models::{WidgetInstance, WidgetSizePreset, WidgetType};
use glassdesk_core::{DomainError, WorkspaceStateStore};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::calendar::{CalendarWidgetEvaluator, CalendarWidgetView};
use crate::clock::{ClockWidgetEvaluator, ClockWidgetView};
use crate::notes::{NotesWidgetEvaluator, NotesWidgetView};

/// On-Demand Rendering wakeup hint emitted by widget evaluation (`WP-3.5` scheduler contract).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NextWakeHint {
    /// No periodic wakeup needed (e.g., static Notes widget).
    Idle,
    /// Wake aligned to the next whole-second boundary (`1..=1000 ms`).
    AtSecondBoundary {
        /// Milliseconds until the next whole second.
        delay_ms: u64,
    },
    /// Wake aligned to the next whole-minute boundary (`1..=60_000 ms`).
    AtMinuteBoundary {
        /// Milliseconds until the next whole minute.
        delay_ms: u64,
    },
    /// Wake after a general periodic interval (e.g., Weather cache refresh).
    AtInterval {
        /// Milliseconds until the next refresh.
        delay_ms: u64,
    },
}

impl NextWakeHint {
    /// Returns the wakeup delay in milliseconds, or `None` when [`NextWakeHint::Idle`].
    #[must_use]
    pub const fn delay_ms(&self) -> Option<u64> {
        match *self {
            Self::Idle => None,
            Self::AtSecondBoundary { delay_ms }
            | Self::AtMinuteBoundary { delay_ms }
            | Self::AtInterval { delay_ms } => Some(delay_ms),
        }
    }

    /// Aggregates multiple wakeup hints, returning the one with the smallest delay.
    ///
    /// If all hints are [`NextWakeHint::Idle`], returns [`NextWakeHint::Idle`].
    #[must_use]
    pub fn earliest(hints: impl IntoIterator<Item = NextWakeHint>) -> NextWakeHint {
        let mut best: Option<(u64, NextWakeHint)> = None;
        for hint in hints {
            if let Some(ms) = hint.delay_ms() {
                match best {
                    None => best = Some((ms, hint)),
                    Some((best_ms, _)) if ms < best_ms => best = Some((ms, hint)),
                    Some(_) => {}
                }
            }
        }
        best.map_or(Self::Idle, |(_, hint)| hint)
    }
}

/// Deterministic evaluation context passed to [`WidgetEvaluator::evaluate`].
#[derive(Debug, Clone, Copy)]
pub struct WidgetContext<'a> {
    /// Active workspace domain state store (notes, calendar events, weather cache, themes).
    pub store: &'a WorkspaceStateStore,
    /// Current UTC timestamp (explicitly injected for deterministic testing).
    pub now_utc: DateTime<Utc>,
    /// Local timezone fixed offset at `now_utc`.
    pub local_offset: FixedOffset,
}

impl<'a> WidgetContext<'a> {
    /// Returns the host OS local fixed offset at the current instant for runtime callers.
    #[must_use]
    pub fn local_offset_now() -> FixedOffset {
        Local::now().offset().fix()
    }
}

/// OS-neutral, render-ready view model produced by evaluating a [`WidgetInstance`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum WidgetViewModel {
    /// Evaluated Clock & World Clocks view model (`WP-3.1`).
    Clock(ClockWidgetView),
    /// Evaluated Month/Week Calendar & Agenda view model (`WP-3.2`).
    Calendar(CalendarWidgetView),
    /// Evaluated Markdown & Checklist Notes view model (`WP-3.3`).
    Notes(NotesWidgetView),
    /// Placeholder view model for widget types implemented in later `M3` Work Packages.
    UnsupportedPlaceholder {
        /// Widget type identifier.
        widget_type: WidgetType,
        /// Human-readable placeholder title.
        title: String,
    },
}

/// Complete result of evaluating a single desktop [`WidgetInstance`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WidgetEvaluation {
    /// Identifier of the evaluated widget instance.
    pub widget_id: Uuid,
    /// Grid size preset (`Small2x2`, `Medium4x2`, or `Large4x4`).
    pub size_preset: WidgetSizePreset,
    /// Evaluated OS-neutral view model.
    pub view: WidgetViewModel,
    /// Earliest wakeup hint required for this widget to stay accurate.
    pub next_wake: NextWakeHint,
}

/// Pure, 100% safe Rust evaluator contract for a v1.0 built-in widget type.
pub trait WidgetEvaluator {
    /// Returns the [`WidgetType`] handled by this evaluator.
    fn widget_type(&self) -> WidgetType;

    /// Evaluates `instance` against `ctx` into a render-ready [`WidgetEvaluation`].
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if `instance` has mismatched type/settings or invalid state.
    fn evaluate(
        &self,
        instance: &WidgetInstance,
        ctx: &WidgetContext<'_>,
    ) -> Result<WidgetEvaluation, DomainError>;
}

/// Evaluates any [`WidgetInstance`] using the appropriate [`WidgetEvaluator`] for its `widget_type`.
///
/// # Errors
/// Returns [`DomainError::Validation`] if `instance.widget_type` does not match `instance.settings`
/// or if widget-specific validation fails.
pub fn evaluate_widget(
    instance: &WidgetInstance,
    ctx: &WidgetContext<'_>,
) -> Result<WidgetEvaluation, DomainError> {
    if instance.widget_type != instance.settings.widget_type() {
        return Err(DomainError::Validation(format!(
            "widget {} type {:?} does not match settings {:?}",
            instance.widget_id,
            instance.widget_type,
            instance.settings.widget_type()
        )));
    }

    match instance.widget_type {
        WidgetType::Clock => ClockWidgetEvaluator.evaluate(instance, ctx),
        WidgetType::Calendar => CalendarWidgetEvaluator.evaluate(instance, ctx),
        WidgetType::Notes => NotesWidgetEvaluator.evaluate(instance, ctx),
        WidgetType::Weather => Ok(placeholder_evaluation(instance, "Weather (WP-3.4)")),
    }
}

fn placeholder_evaluation(instance: &WidgetInstance, title: &str) -> WidgetEvaluation {
    WidgetEvaluation {
        widget_id: instance.widget_id,
        size_preset: instance.size_preset,
        view: WidgetViewModel::UnsupportedPlaceholder {
            widget_type: instance.widget_type,
            title: title.to_string(),
        },
        next_wake: NextWakeHint::Idle,
    }
}

/// Computes the earliest wakeup hint across a slice of desktop [`WidgetEvaluation`]s.
#[must_use]
pub fn compute_next_desktop_wake(evaluations: &[WidgetEvaluation]) -> NextWakeHint {
    NextWakeHint::earliest(evaluations.iter().map(|e| e.next_wake))
}
