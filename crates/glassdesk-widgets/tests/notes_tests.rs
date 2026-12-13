//! Deterministic unit & integration tests for `WP-3.3`:
//! UTF-8 Markdown & Checklist parser, `NotesWidgetEvaluator`, pinned multi-note switching,
//! adaptive size caps, and round-trip `AppCommand::ToggleChecklistLine` alignment.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use chrono::{Duration, FixedOffset, TimeZone, Utc};
use glassdesk_core::models::{
    ClockSettings, NoteEntry, NotesSettings, WidgetInstance, WidgetSettings, WidgetSizePreset,
    WidgetType,
};
use glassdesk_core::{AppCommand, Database, DomainError, WorkspaceStateStore};
use glassdesk_widgets::{
    MarkdownBlock, MarkdownInlineStyle, MarkdownSpan, NextWakeHint, NotesWidgetEvaluator,
    WidgetContext, WidgetEvaluator, WidgetViewModel, evaluate_widget, max_note_tabs_for_size,
    max_visible_blocks_for_size, parse_inline_spans, parse_markdown_document,
};
use uuid::Uuid;

fn test_store() -> WorkspaceStateStore {
    let db = Database::open_in_memory().expect("in-memory db");
    WorkspaceStateStore::load_active_from_db(&db).expect("load store")
}

fn hanoi_offset() -> FixedOffset {
    FixedOffset::east_opt(7 * 3600).expect("+07:00")
}

fn make_notes_instance(size_preset: WidgetSizePreset, cfg: NotesSettings) -> WidgetInstance {
    let (col_span, row_span) = size_preset.span();
    WidgetInstance {
        widget_id: Uuid::new_v4(),
        layout_id: Uuid::new_v4(),
        theme_override_id: None,
        widget_type: WidgetType::Notes,
        size_preset,
        grid_col: 0,
        grid_row: 0,
        col_span,
        row_span,
        settings: WidgetSettings::Notes(cfg),
    }
}

#[test]
fn inline_markdown_spans_handle_vietnamese_styles_and_unclosed_delimiters() {
    let spans = parse_inline_spans("**Công việc** *ưu tiên* `WP-3.3` ~~cũ~~ bình thường");
    assert_eq!(
        spans,
        vec![
            MarkdownSpan {
                text: "Công việc".into(),
                style: MarkdownInlineStyle::Bold
            },
            MarkdownSpan {
                text: " ".into(),
                style: MarkdownInlineStyle::Plain
            },
            MarkdownSpan {
                text: "ưu tiên".into(),
                style: MarkdownInlineStyle::Italic
            },
            MarkdownSpan {
                text: " ".into(),
                style: MarkdownInlineStyle::Plain
            },
            MarkdownSpan {
                text: "WP-3.3".into(),
                style: MarkdownInlineStyle::Code
            },
            MarkdownSpan {
                text: " ".into(),
                style: MarkdownInlineStyle::Plain
            },
            MarkdownSpan {
                text: "cũ".into(),
                style: MarkdownInlineStyle::Strikethrough
            },
            MarkdownSpan {
                text: " bình thường".into(),
                style: MarkdownInlineStyle::Plain
            },
        ]
    );

    // Unclosed delimiters must fall back cleanly to Plain without panic or character loss.
    let unclosed = parse_inline_spans("**chưa đóng và *nghiêng `mã");
    assert_eq!(
        unclosed,
        vec![MarkdownSpan {
            text: "**chưa đóng và *nghiêng `mã".into(),
            style: MarkdownInlineStyle::Plain,
        }]
    );
}

#[test]
fn markdown_document_parses_all_block_types_and_preserves_crlf_line_indices() {
    let doc = concat!(
        "# Tiêu đề 1\r\n",
        "\r\n",
        "## Tiêu đề 2\r\n",
        "### Tiêu đề 3\r\n",
        "- [ ] Việc 1\r\n",
        "  - [x] Việc con 2\r\n",
        "* [X] Việc 3\r\n",
        "- Gạch đầu dòng\r\n",
        "1. Bước một\r\n",
        "> Ghi chú trích dẫn\r\n",
        "---\r\n",
        "Đoạn văn tiếng Việt"
    );

    let parsed = parse_markdown_document(doc);
    assert_eq!(parsed.checklist_progress.completed, 2);
    assert_eq!(parsed.checklist_progress.total, 3);
    assert!((parsed.checklist_progress.ratio - (2.0 / 3.0)).abs() < 1e-4);

    assert_eq!(parsed.blocks.len(), 11);
    assert!(matches!(
        &parsed.blocks[0],
        MarkdownBlock::Heading {
            level: 1,
            source_line_index: 0,
            ..
        }
    ));
    assert!(matches!(
        &parsed.blocks[1],
        MarkdownBlock::Heading {
            level: 2,
            source_line_index: 2,
            ..
        }
    ));
    assert!(matches!(
        &parsed.blocks[2],
        MarkdownBlock::Heading {
            level: 3,
            source_line_index: 3,
            ..
        }
    ));
    assert!(matches!(
        &parsed.blocks[3],
        MarkdownBlock::ChecklistItem {
            checked: false,
            indent_level: 0,
            source_line_index: 4,
            ..
        }
    ));
    assert!(matches!(
        &parsed.blocks[4],
        MarkdownBlock::ChecklistItem {
            checked: true,
            indent_level: 1,
            source_line_index: 5,
            ..
        }
    ));
    assert!(matches!(
        &parsed.blocks[5],
        MarkdownBlock::ChecklistItem {
            checked: true,
            indent_level: 0,
            source_line_index: 6,
            ..
        }
    ));
    assert!(matches!(
        &parsed.blocks[6],
        MarkdownBlock::BulletItem {
            source_line_index: 7,
            ..
        }
    ));
    assert!(matches!(
        &parsed.blocks[7],
        MarkdownBlock::OrderedItem {
            number: 1,
            source_line_index: 8,
            ..
        }
    ));
    assert!(matches!(
        &parsed.blocks[8],
        MarkdownBlock::Blockquote {
            source_line_index: 9,
            ..
        }
    ));
    assert!(matches!(
        &parsed.blocks[9],
        MarkdownBlock::Divider {
            source_line_index: 10
        }
    ));
    assert!(matches!(
        &parsed.blocks[10],
        MarkdownBlock::Paragraph {
            source_line_index: 11,
            ..
        }
    ));
}

#[test]
fn checklist_source_line_index_round_trips_with_workspace_state_store_toggle() {
    let mut store = test_store();
    let inst = make_notes_instance(
        WidgetSizePreset::Large4x4,
        NotesSettings {
            active_note_id: None,
            font_size_pt: 15,
            show_checkbox_progress: true,
        },
    );

    let note_id = Uuid::new_v4();
    let now = Utc
        .with_ymd_and_hms(2026, 12, 13, 3, 0, 0)
        .single()
        .unwrap();
    store.notes.insert(
        note_id,
        NoteEntry {
            note_id,
            widget_id: inst.widget_id,
            title: "Việc cần làm hôm nay — Đọc sách".into(),
            markdown_body: "# Danh sách\n\n- [x] Hoàn thành WP-3.2\n- [ ] Triển khai **WP-3.3**\n\n- [ ] Kiểm thử coverage".into(),
            accent_tint_rgba: None,
            is_pinned: true,
            updated_at: now,
        },
    );

    let ctx = WidgetContext {
        store: &store,
        now_utc: now,
        local_offset: hanoi_offset(),
    };
    let eval1 = evaluate_widget(&inst, &ctx).expect("evaluate before toggle");
    assert_eq!(eval1.next_wake, NextWakeHint::Idle);
    let WidgetViewModel::Notes(view1) = eval1.view else {
        panic!("expected Notes view");
    };
    let prog1 = view1.checklist_progress.expect("progress visible");
    assert_eq!((prog1.completed, prog1.total), (1, 3));

    // Extract the exact `source_line_index` of the 2nd checklist item ("Triển khai WP-3.3").
    let checklists1: Vec<(bool, usize)> = view1
        .visible_blocks
        .iter()
        .filter_map(|b| match *b {
            MarkdownBlock::ChecklistItem {
                checked,
                source_line_index,
                ..
            } => Some((checked, source_line_index)),
            _ => None,
        })
        .collect();
    assert_eq!(checklists1, vec![(true, 2), (false, 3), (false, 5)]);

    // Dispatch exact toggle command on WorkspaceStateStore using `source_line_index == 3`.
    let target_line = checklists1[1].1;
    store
        .dispatch(AppCommand::ToggleChecklistLine {
            note_id,
            line_index: target_line,
        })
        .expect("ToggleChecklistLine must succeed with zero off-by-one drift");

    // Re-evaluate NotesWidgetEvaluator and assert ONLY item #2 flipped to checked == true.
    let ctx2 = WidgetContext {
        store: &store,
        now_utc: now,
        local_offset: hanoi_offset(),
    };
    let WidgetViewModel::Notes(view2) = evaluate_widget(&inst, &ctx2).unwrap().view else {
        panic!("expected Notes view");
    };
    let prog2 = view2.checklist_progress.expect("progress visible");
    assert_eq!((prog2.completed, prog2.total), (2, 3));
    let checklists2: Vec<(bool, usize)> = view2
        .visible_blocks
        .iter()
        .filter_map(|b| match *b {
            MarkdownBlock::ChecklistItem {
                checked,
                source_line_index,
                ..
            } => Some((checked, source_line_index)),
            _ => None,
        })
        .collect();
    assert_eq!(checklists2, vec![(true, 2), (true, 3), (false, 5)]);
}

#[test]
fn multi_note_pinned_ordering_active_fallback_empty_state_and_adaptive_caps() {
    assert_eq!(max_visible_blocks_for_size(WidgetSizePreset::Small2x2), 5);
    assert_eq!(max_visible_blocks_for_size(WidgetSizePreset::Medium4x2), 6);
    assert_eq!(max_visible_blocks_for_size(WidgetSizePreset::Large4x4), 14);
    assert_eq!(max_note_tabs_for_size(WidgetSizePreset::Small2x2), 2);
    assert_eq!(max_note_tabs_for_size(WidgetSizePreset::Medium4x2), 4);
    assert_eq!(max_note_tabs_for_size(WidgetSizePreset::Large4x4), 6);
    assert_eq!(NotesWidgetEvaluator.widget_type(), WidgetType::Notes);

    let mut store = test_store();
    let now = Utc
        .with_ymd_and_hms(2026, 12, 13, 3, 0, 0)
        .single()
        .unwrap();

    // 1. Empty widget returns clean Vietnamese empty state.
    let empty_inst = make_notes_instance(WidgetSizePreset::Small2x2, NotesSettings::default());
    let ctx_empty = WidgetContext {
        store: &store,
        now_utc: now,
        local_offset: hanoi_offset(),
    };
    let WidgetViewModel::Notes(empty_view) = evaluate_widget(&empty_inst, &ctx_empty).unwrap().view
    else {
        panic!("expected Notes");
    };
    assert!(empty_view.is_empty);
    assert_eq!(empty_view.active_title, "Chưa có ghi chú");
    assert_eq!(empty_view.active_note_id, None);
    assert_eq!(empty_view.checklist_progress, None);

    // 2. Add 3 notes: older pinned note, newer unpinned note, and a long note with 8 checklist lines.
    let pinned_id = Uuid::new_v4();
    let newer_unpinned_id = Uuid::new_v4();
    let long_note_id = Uuid::new_v4();

    store.notes.insert(
        pinned_id,
        NoteEntry {
            note_id: pinned_id,
            widget_id: empty_inst.widget_id,
            title: "Ghi chú ghim".into(),
            markdown_body: "- [x] Đã xong\n- [ ] Chưa xong".into(),
            accent_tint_rgba: None,
            is_pinned: true,
            updated_at: now - Duration::hours(5),
        },
    );
    store.notes.insert(
        newer_unpinned_id,
        NoteEntry {
            note_id: newer_unpinned_id,
            widget_id: empty_inst.widget_id,
            title: "Mới hơn nhưng không ghim".into(),
            markdown_body: "Nội dung thường".into(),
            accent_tint_rgba: None,
            is_pinned: false,
            updated_at: now,
        },
    );
    store.notes.insert(
        long_note_id,
        NoteEntry {
            note_id: long_note_id,
            widget_id: empty_inst.widget_id,
            title: "   ".into(),
            markdown_body: (0..8)
                .map(|i| {
                    if i < 6 {
                        format!("- [x] Mục {i}")
                    } else {
                        format!("- [ ] Mục {i}")
                    }
                })
                .collect::<Vec<_>>()
                .join("\n"),
            accent_tint_rgba: None,
            is_pinned: false,
            updated_at: now - Duration::hours(10),
        },
    );

    // Stale active_note_id falls back to the top pinned note (even though unpinned note is newer).
    let mut inst_stale = empty_inst.clone();
    inst_stale.settings = WidgetSettings::Notes(NotesSettings {
        active_note_id: Some(Uuid::new_v4()),
        font_size_pt: 14,
        show_checkbox_progress: true,
    });
    let ctx = WidgetContext {
        store: &store,
        now_utc: now,
        local_offset: hanoi_offset(),
    };
    let WidgetViewModel::Notes(stale_view) = evaluate_widget(&inst_stale, &ctx).unwrap().view
    else {
        panic!("expected Notes");
    };
    assert_eq!(stale_view.active_note_id, Some(pinned_id));
    assert!(stale_view.active_is_pinned);
    assert_eq!(stale_view.note_tabs.len(), 2); // Small2x2 cap
    assert_eq!(stale_view.total_notes, 3);

    // Explicitly selecting `long_note_id` on Small2x2 truncates to 5 blocks (3 hidden),
    // keeps active tab visible, falls back blank title to "Ghi chú không tên",
    // and computes full-document checklist_progress (6 / 8 = 0.75).
    let mut inst_long = empty_inst;
    inst_long.settings = WidgetSettings::Notes(NotesSettings {
        active_note_id: Some(long_note_id),
        font_size_pt: 12,
        show_checkbox_progress: true,
    });
    let WidgetViewModel::Notes(long_view) = evaluate_widget(&inst_long, &ctx).unwrap().view else {
        panic!("expected Notes");
    };
    assert_eq!(long_view.active_note_id, Some(long_note_id));
    assert_eq!(long_view.active_title, "Ghi chú không tên");
    assert_eq!(long_view.visible_blocks.len(), 5);
    assert_eq!(long_view.truncated_block_count, 3);
    assert!(
        long_view
            .note_tabs
            .iter()
            .any(|t| t.note_id == long_note_id && t.is_active)
    );
    let prog = long_view.checklist_progress.expect("full doc progress");
    assert_eq!((prog.completed, prog.total), (6, 8));
    assert!((prog.ratio - 0.75).abs() < 1e-4);

    // Mismatched type/settings rejected cleanly.
    let bad = WidgetInstance {
        widget_id: Uuid::new_v4(),
        layout_id: Uuid::new_v4(),
        theme_override_id: None,
        widget_type: WidgetType::Notes,
        size_preset: WidgetSizePreset::Small2x2,
        grid_col: 0,
        grid_row: 0,
        col_span: 2,
        row_span: 2,
        settings: WidgetSettings::Clock(ClockSettings::default()),
    };
    assert!(matches!(
        NotesWidgetEvaluator.evaluate(&bad, &ctx),
        Err(DomainError::Validation(_))
    ));
}
