//! Notes Widget Evaluator (`WP-3.3`).
//!
//! 100% Safe Rust (`#![forbid(unsafe_code)]`). Supports pinned-first multi-note tabs,
//! safe `active_note_id` resolution, UTF-8 Markdown & interactive checklist parsing,
//! full-document completion progress, adaptive size caps, and `NextWakeHint::Idle`.

use glassdesk_core::DomainError;
use glassdesk_core::models::{
    NoteEntry, WidgetInstance, WidgetSettings, WidgetSizePreset, WidgetType,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::contract::{
    NextWakeHint, WidgetContext, WidgetEvaluation, WidgetEvaluator, WidgetViewModel,
};
use crate::markdown::{ChecklistProgress, MarkdownBlock, parse_markdown_document};

/// Fallback Vietnamese title when a note has an empty or whitespace-only title.
const UNTITLED_NOTE_LABEL: &str = "Ghi chú không tên";

/// Fallback Vietnamese header when a Notes widget contains zero notes.
const EMPTY_NOTES_LABEL: &str = "Chưa có ghi chú";

/// Summary metadata for a single tab in the Notes widget switcher.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NoteTabSummary {
    /// Note identifier.
    pub note_id: Uuid,
    /// Display title (falls back to `"Ghi chú không tên"` if blank).
    pub title: String,
    /// Whether this note is pinned to the top.
    pub is_pinned: bool,
    /// Whether this tab is currently selected.
    pub is_active: bool,
    /// Full-document checklist progress for this note.
    pub checklist_progress: ChecklistProgress,
}

/// OS-neutral, render-ready view model for the Notes widget.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NotesWidgetView {
    /// Identifier of the currently displayed note (`None` if widget has 0 notes).
    pub active_note_id: Option<Uuid>,
    /// Title of the active note (or `"Chưa có ghi chú"` when empty).
    pub active_title: String,
    /// Whether the active note is pinned.
    pub active_is_pinned: bool,
    /// `true` when the widget has no notes attached.
    pub is_empty: bool,
    /// Visible parsed Markdown blocks capped by `WidgetSizePreset`.
    pub visible_blocks: Vec<MarkdownBlock>,
    /// Number of additional blocks truncated below the fold.
    pub truncated_block_count: usize,
    /// Full-document checklist progress when `show_checkbox_progress == true` and `total > 0`.
    pub checklist_progress: Option<ChecklistProgress>,
    /// Pinned-first note switcher tabs capped by `WidgetSizePreset`.
    pub note_tabs: Vec<NoteTabSummary>,
    /// Total number of notes owned by this widget.
    pub total_notes: usize,
    /// Body font size in pixels (converted from `NotesSettings::font_size_pt` at 96 DPI).
    pub font_size_px: f32,
}

/// Pure evaluator for [`WidgetType::Notes`].
#[derive(Debug, Clone, Copy, Default)]
pub struct NotesWidgetEvaluator;

impl WidgetEvaluator for NotesWidgetEvaluator {
    fn widget_type(&self) -> WidgetType {
        WidgetType::Notes
    }

    fn evaluate(
        &self,
        instance: &WidgetInstance,
        ctx: &WidgetContext<'_>,
    ) -> Result<WidgetEvaluation, DomainError> {
        let WidgetSettings::Notes(ref cfg) = instance.settings else {
            return Err(DomainError::Validation(format!(
                "NotesWidgetEvaluator expected WidgetSettings::Notes, got {:?}",
                instance.settings.widget_type()
            )));
        };
        if instance.widget_type != WidgetType::Notes {
            return Err(DomainError::Validation(format!(
                "NotesWidgetEvaluator expected WidgetType::Notes, got {:?}",
                instance.widget_type
            )));
        }
        cfg.validate()?;

        let font_size_px = f32::from(cfg.font_size_pt.clamp(8, 36)) * (96.0 / 72.0);

        let mut notes: Vec<&NoteEntry> = ctx
            .store
            .notes
            .values()
            .filter(|n| n.widget_id == instance.widget_id)
            .collect();

        // Deterministic pinned-first ordering: is_pinned desc, updated_at desc, title asc, note_id asc.
        notes.sort_by(|a, b| {
            b.is_pinned
                .cmp(&a.is_pinned)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.title.cmp(&b.title))
                .then_with(|| a.note_id.cmp(&b.note_id))
        });

        let total_notes = notes.len();
        if notes.is_empty() {
            return Ok(WidgetEvaluation {
                widget_id: instance.widget_id,
                size_preset: instance.size_preset,
                view: WidgetViewModel::Notes(NotesWidgetView {
                    active_note_id: None,
                    active_title: EMPTY_NOTES_LABEL.to_string(),
                    active_is_pinned: false,
                    is_empty: true,
                    visible_blocks: Vec::new(),
                    truncated_block_count: 0,
                    checklist_progress: None,
                    note_tabs: Vec::new(),
                    total_notes: 0,
                    font_size_px,
                }),
                next_wake: NextWakeHint::Idle,
            });
        }

        let active_idx = cfg
            .active_note_id
            .and_then(|target_id| notes.iter().position(|n| n.note_id == target_id))
            .unwrap_or(0);
        let active_note = notes[active_idx];

        let parsed_active = parse_markdown_document(&active_note.markdown_body);
        let block_cap = max_visible_blocks_for_size(instance.size_preset);
        let total_blocks = parsed_active.blocks.len();
        let visible_blocks: Vec<MarkdownBlock> =
            parsed_active.blocks.into_iter().take(block_cap).collect();
        let truncated_block_count = total_blocks.saturating_sub(visible_blocks.len());

        let checklist_progress =
            if cfg.show_checkbox_progress && parsed_active.checklist_progress.total > 0 {
                Some(parsed_active.checklist_progress)
            } else {
                None
            };

        let tab_cap = max_note_tabs_for_size(instance.size_preset);
        let mut selected_tab_indices: Vec<usize> = (0..notes.len().min(tab_cap)).collect();
        if tab_cap > 0 && !selected_tab_indices.contains(&active_idx) {
            if let Some(last) = selected_tab_indices.last_mut() {
                *last = active_idx;
            }
        }

        let note_tabs = selected_tab_indices
            .into_iter()
            .map(|idx| {
                let note = notes[idx];
                let progress = if idx == active_idx {
                    parsed_active.checklist_progress
                } else {
                    parse_markdown_document(&note.markdown_body).checklist_progress
                };
                NoteTabSummary {
                    note_id: note.note_id,
                    title: display_note_title(&note.title),
                    is_pinned: note.is_pinned,
                    is_active: idx == active_idx,
                    checklist_progress: progress,
                }
            })
            .collect();

        let view = NotesWidgetView {
            active_note_id: Some(active_note.note_id),
            active_title: display_note_title(&active_note.title),
            active_is_pinned: active_note.is_pinned,
            is_empty: false,
            visible_blocks,
            truncated_block_count,
            checklist_progress,
            note_tabs,
            total_notes,
            font_size_px,
        };

        Ok(WidgetEvaluation {
            widget_id: instance.widget_id,
            size_preset: instance.size_preset,
            view: WidgetViewModel::Notes(view),
            next_wake: NextWakeHint::Idle,
        })
    }
}

/// Returns the maximum number of visible Markdown blocks displayed for `size`.
#[must_use]
pub const fn max_visible_blocks_for_size(size: WidgetSizePreset) -> usize {
    match size {
        WidgetSizePreset::Small2x2 => 5,
        WidgetSizePreset::Medium4x2 => 6,
        WidgetSizePreset::Large4x4 => 14,
    }
}

/// Returns the maximum number of note switcher tabs displayed for `size`.
#[must_use]
pub const fn max_note_tabs_for_size(size: WidgetSizePreset) -> usize {
    match size {
        WidgetSizePreset::Small2x2 => 2,
        WidgetSizePreset::Medium4x2 => 4,
        WidgetSizePreset::Large4x4 => 6,
    }
}

fn display_note_title(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        UNTITLED_NOTE_LABEL.to_string()
    } else {
        trimmed.to_string()
    }
}
