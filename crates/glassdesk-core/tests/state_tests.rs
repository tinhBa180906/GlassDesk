//! Integration tests for GlassDesk's pure `AppCommand`/`AppEffect` state machine
//! (`WorkspaceStateStore`) and SQLite WAL persistence synchronization.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use chrono::Utc;
use uuid::Uuid;

use glassdesk_core::models::{
    AppTargetType, GroupDisplayStyle, ItemsPerPage, MonitorLayout, NoteEntry, WidgetSizePreset,
    WidgetType,
};
use glassdesk_core::{
    AppCommand, AppEffect, Database, DomainError, DroppedAppDescriptor, FocusMode, GridEntityId,
    GridPos, RectI32, SuspendReason, WorkspaceStateStore,
};

fn setup_store_with_layout() -> (Database, WorkspaceStateStore, Uuid) {
    let db = Database::open_in_memory().unwrap();
    let mut store = WorkspaceStateStore::load_active_from_db(&db).unwrap();
    let layout_id = Uuid::new_v4();
    let layout = MonitorLayout {
        layout_id,
        profile_id: store.profile.profile_id,
        monitor_device_id: r"\\.\DISPLAY1".into(),
        grid_cols: 12,
        grid_rows: 8,
        cell_size_px: 96,
        hide_native_desktop_icons: false,
    };
    store.layouts.insert(layout_id, layout);
    store.persist_to_db(&db).unwrap();
    (db, store, layout_id)
}

#[test]
fn drag_to_merge_detach_and_auto_dissolve_empty_group() {
    let (db, mut store, layout_id) = setup_store_with_layout();

    // Drop 2 external standalone items.
    let drop_effects = store
        .dispatch(AppCommand::DropExternalItems {
            layout_id,
            preferred_pos: GridPos { col: 0, row: 0 },
            target_group_id: None,
            items: vec![
                DroppedAppDescriptor {
                    label: "VS Code".into(),
                    target_type: AppTargetType::Exe,
                    target_path_or_aumid: r"C:\Code.exe".into(),
                    launch_arguments: None,
                },
                DroppedAppDescriptor {
                    label: "Terminal".into(),
                    target_type: AppTargetType::StoreAppAumid,
                    target_path_or_aumid: "Microsoft.WindowsTerminal!App".into(),
                    launch_arguments: None,
                },
            ],
        })
        .unwrap();
    assert!(
        drop_effects
            .iter()
            .any(|e| matches!(e, AppEffect::ExtractIconsAsync { items } if items.len() == 2))
    );
    assert!(drop_effects.contains(&AppEffect::PersistStateAsync));

    let ids: Vec<Uuid> = store.items.keys().copied().collect();
    assert_eq!(ids.len(), 2);

    // Drag-to-Merge creates a 2x2 group containing both items.
    let merge_effects = store
        .dispatch(AppCommand::MergeItemsToGroup {
            source_item_id: ids[1],
            target_item_id: ids[0],
            default_title: "Dev".into(),
            display_style: GroupDisplayStyle::ClassicFolder,
        })
        .unwrap();
    assert!(merge_effects.contains(&AppEffect::RequestRedraw {
        continuous_animation: true
    }));
    assert_eq!(store.groups.len(), 1);

    let group_id = *store.groups.keys().next().unwrap();
    let group = &store.groups[&group_id];
    assert_eq!((group.col_span, group.row_span), (2, 2));
    assert_eq!(store.items[&ids[0]].group_id, Some(group_id));
    assert_eq!(store.items[&ids[1]].group_id, Some(group_id));
    assert_eq!(store.items[&ids[0]].grid_col, None);

    // Open group modal.
    let open_effects = store
        .dispatch(AppCommand::OpenGroupModal { group_id })
        .unwrap();
    assert!(open_effects.contains(&AppEffect::ShowFocusOverlay {
        mode: FocusMode::ExpandedGroupModal { group_id }
    }));
    assert!(store.active_modal.is_some());

    // Detach first item: group still has 1 item, stays open.
    store
        .dispatch(AppCommand::DetachItemFromGroup {
            item_id: ids[0],
            preferred_pos: GridPos { col: 4, row: 0 },
        })
        .unwrap();
    assert_eq!(store.groups.len(), 1);
    assert_eq!(store.items[&ids[0]].group_id, None);
    assert!(store.items[&ids[0]].grid_col.is_some());

    // Delete last remaining item in group: group MUST auto-dissolve and close active modal.
    let dissolve_effects = store
        .dispatch(AppCommand::DeleteAppItem { item_id: ids[1] })
        .unwrap();
    assert!(store.groups.is_empty());
    assert!(store.active_modal.is_none());
    assert!(dissolve_effects.contains(&AppEffect::HideFocusOverlay));

    // Persist and reload from DB: deleted group & item must remain gone.
    store.persist_to_db(&db).unwrap();
    let reloaded = WorkspaceStateStore::load_active_from_db(&db).unwrap();
    assert!(reloaded.groups.is_empty());
    assert_eq!(reloaded.items.len(), 1);
    assert!(reloaded.items.contains_key(&ids[0]));
}

#[test]
fn pagination_quick_filter_app_library_tile_and_auto_collapse() {
    let (_db, mut store, layout_id) = setup_store_with_layout();

    // Seed 2 items and merge to create a group, then drop 10 more items into it (12 total).
    store
        .dispatch(AppCommand::DropExternalItems {
            layout_id,
            preferred_pos: GridPos { col: 0, row: 0 },
            target_group_id: None,
            items: vec![
                DroppedAppDescriptor {
                    label: "App 01".into(),
                    target_type: AppTargetType::Exe,
                    target_path_or_aumid: r"C:\app01.exe".into(),
                    launch_arguments: None,
                },
                DroppedAppDescriptor {
                    label: "App 02".into(),
                    target_type: AppTargetType::Exe,
                    target_path_or_aumid: r"C:\app02.exe".into(),
                    launch_arguments: None,
                },
            ],
        })
        .unwrap();

    let initial_ids: Vec<Uuid> = store.items.keys().copied().collect();
    store
        .dispatch(AppCommand::MergeItemsToGroup {
            source_item_id: initial_ids[1],
            target_item_id: initial_ids[0],
            default_title: "Utilities".into(),
            display_style: GroupDisplayStyle::AppLibraryTile,
        })
        .unwrap();
    let group_id = *store.groups.keys().next().unwrap();

    let more_items: Vec<DroppedAppDescriptor> = (3..=12)
        .map(|n| DroppedAppDescriptor {
            label: format!("App {n:02}"),
            target_type: AppTargetType::Exe,
            target_path_or_aumid: format!(r"C:\app{n:02}.exe"),
            launch_arguments: None,
        })
        .collect();
    store
        .dispatch(AppCommand::DropExternalItems {
            layout_id,
            preferred_pos: GridPos { col: 0, row: 0 },
            target_group_id: Some(group_id),
            items: more_items,
        })
        .unwrap();

    // 12 items with ItemsPerPage::Nine -> 2 pages (9 on page 0, 3 on page 1).
    let (page0, total_pages) = store.page_items_for_group(group_id, 0, None);
    assert_eq!(total_pages, 2);
    assert_eq!(page0.len(), 9);
    let (page1, _) = store.page_items_for_group(group_id, 1, None);
    assert_eq!(page1.len(), 3);

    // Switch to ItemsPerPage::Sixteen -> 1 page (12 items).
    store
        .dispatch(AppCommand::UpdateGroupOptions {
            group_id,
            display_style: None,
            items_per_page: Some(ItemsPerPage::Sixteen),
            show_label: None,
            auto_collapse_on_launch: Some(true),
            auto_sort_by_usage: None,
        })
        .unwrap();
    let (page_all, total_16) = store.page_items_for_group(group_id, 0, None);
    assert_eq!(total_16, 1);
    assert_eq!(page_all.len(), 12);

    // AppLibraryTile preview: default manual sort_order ascending (3 quick launch + 4 overflow).
    let preview_manual = store.app_library_tile_preview(group_id).unwrap();
    assert_eq!(preview_manual.total_count, 12);
    assert_eq!(preview_manual.quick_launch_items.len(), 3);
    assert_eq!(preview_manual.overflow_preview_items.len(), 4);

    // Launch "App 12" twice, enable auto_sort_by_usage -> "App 12" jumps to index 0 (DEC-03).
    let app12_id = store
        .items
        .values()
        .find(|i| i.label == "App 12")
        .unwrap()
        .item_id;
    store
        .dispatch(AppCommand::OpenGroupModal { group_id })
        .unwrap();
    let launch_effects = store
        .dispatch(AppCommand::LaunchAppItem {
            item_id: app12_id,
            run_as_admin: false,
        })
        .unwrap();
    // Auto-collapse must close the active modal.
    assert!(store.active_modal.is_none());
    assert!(launch_effects.contains(&AppEffect::HideFocusOverlay));
    assert!(launch_effects.iter().any(
        |e| matches!(e, AppEffect::ExecuteShellTarget { item_id, .. } if *item_id == app12_id)
    ));

    store
        .dispatch(AppCommand::LaunchAppItem {
            item_id: app12_id,
            run_as_admin: false,
        })
        .unwrap();
    assert_eq!(store.items[&app12_id].launch_count, 2);

    store
        .dispatch(AppCommand::UpdateGroupOptions {
            group_id,
            display_style: None,
            items_per_page: None,
            show_label: None,
            auto_collapse_on_launch: None,
            auto_sort_by_usage: Some(true),
        })
        .unwrap();
    let preview_usage = store.app_library_tile_preview(group_id).unwrap();
    assert_eq!(preview_usage.quick_launch_items[0], app12_id);

    // Quick Filter narrows results case-insensitively and resets modal page to 0.
    store
        .dispatch(AppCommand::OpenGroupModal { group_id })
        .unwrap();
    store
        .dispatch(AppCommand::SetModalFilter {
            query: "app 1".into(),
        })
        .unwrap();
    let filtered = store.ordered_items_for_group(group_id, Some("app 1"));
    assert_eq!(filtered.len(), 3); // App 10, App 11, App 12
}

#[test]
fn layout_lock_checklist_toggle_multi_reason_suspend_and_work_area_reflow() {
    let (db, mut store, layout_id) = setup_store_with_layout();

    // Add a Notes widget at (8, 5) so it will need reflow when work area shrinks.
    store
        .dispatch(AppCommand::AddWidget {
            layout_id,
            widget_type: WidgetType::Notes,
            size_preset: WidgetSizePreset::Large4x4,
            preferred_pos: GridPos { col: 8, row: 4 },
        })
        .unwrap();
    let widget_id = *store.widgets.keys().next().unwrap();

    let note_id = Uuid::new_v4();
    store
        .dispatch(AppCommand::UpsertNote {
            note: NoteEntry {
                note_id,
                widget_id,
                title: "Checklist".into(),
                markdown_body: "# Tasks\n- [ ] Build M0\n  * [X] Ship WP-0.3".into(),
                accent_tint_rgba: None,
                is_pinned: true,
                updated_at: Utc::now(),
            },
        })
        .unwrap();

    // Lock layout: structural mutations rejected, interactive note/checklist mutations allowed.
    store
        .dispatch(AppCommand::SetLayoutLocked { locked: true })
        .unwrap();
    assert!(matches!(
        store.dispatch(AppCommand::MoveGridEntity {
            entity: GridEntityId::Widget(widget_id),
            new_pos: GridPos { col: 0, row: 0 },
        }),
        Err(DomainError::Validation(_))
    ));
    assert!(matches!(
        store.dispatch(AppCommand::RemoveWidget { widget_id }),
        Err(DomainError::Validation(_))
    ));

    // Toggle checklist lines while locked.
    store
        .dispatch(AppCommand::ToggleChecklistLine {
            note_id,
            line_index: 1,
        })
        .unwrap();
    store
        .dispatch(AppCommand::ToggleChecklistLine {
            note_id,
            line_index: 2,
        })
        .unwrap();
    assert_eq!(
        store.notes[&note_id].markdown_body,
        "# Tasks\n- [x] Build M0\n  * [ ] Ship WP-0.3"
    );

    // Non-checklist line returns Validation error.
    assert!(matches!(
        store.dispatch(AppCommand::ToggleChecklistLine {
            note_id,
            line_index: 0,
        }),
        Err(DomainError::Validation(_))
    ));

    // Multi-reason render suspension: emits only on 0->1 and 1->0 transitions.
    assert!(!store.is_render_suspended());
    let e1 = store
        .dispatch(AppCommand::SystemRenderSuspendChanged {
            reason: SuspendReason::FullscreenGame,
            active: true,
        })
        .unwrap();
    assert_eq!(e1, vec![AppEffect::SetRenderSuspended { suspended: true }]);

    let e2 = store
        .dispatch(AppCommand::SystemRenderSuspendChanged {
            reason: SuspendReason::BatterySaver,
            active: true,
        })
        .unwrap();
    assert!(e2.is_empty());

    let e3 = store
        .dispatch(AppCommand::SystemRenderSuspendChanged {
            reason: SuspendReason::FullscreenGame,
            active: false,
        })
        .unwrap();
    assert!(e3.is_empty());
    assert!(store.is_render_suspended());

    let e4 = store
        .dispatch(AppCommand::SystemRenderSuspendChanged {
            reason: SuspendReason::BatterySaver,
            active: false,
        })
        .unwrap();
    assert_eq!(e4, vec![AppEffect::SetRenderSuspended { suspended: false }]);
    assert!(!store.is_render_suspended());

    // Shrink work area so the 4x4 widget at (8,4) falls out of bounds and must reflow.
    let resize_effects = store
        .dispatch(AppCommand::SystemWorkAreaChanged {
            monitor_device_id: r"\\.\DISPLAY1".into(),
            rc_work: RectI32 {
                left: 0,
                top: 0,
                right: 800,
                bottom: 600,
            },
            dpi: 96,
        })
        .unwrap();
    assert!(resize_effects.contains(&AppEffect::PersistStateAsync));

    let layout = &store.layouts[&layout_id];
    let moved_widget = &store.widgets[&widget_id];
    assert!(moved_widget.grid_col + moved_widget.col_span <= layout.grid_cols);
    assert!(moved_widget.grid_row + moved_widget.row_span <= layout.grid_rows);

    // Persist and verify full round-trip reload.
    store.persist_to_db(&db).unwrap();
    let reloaded = WorkspaceStateStore::load_active_from_db(&db).unwrap();
    assert!(reloaded.profile.is_layout_locked);
    assert_eq!(
        reloaded.notes[&note_id].markdown_body,
        "# Tasks\n- [x] Build M0\n  * [ ] Ship WP-0.3"
    );
    assert_eq!(reloaded.widgets[&widget_id].grid_col, moved_widget.grid_col);
}
