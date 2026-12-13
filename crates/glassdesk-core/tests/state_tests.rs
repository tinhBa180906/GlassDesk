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

#[test]
fn group_item_lifecycle_validation_and_error_paths() {
    let (_db, mut store, layout_id) = setup_store_with_layout();
    let other_layout_id = Uuid::new_v4();
    store.layouts.insert(
        other_layout_id,
        MonitorLayout {
            layout_id: other_layout_id,
            profile_id: store.profile.profile_id,
            monitor_device_id: r"\\.\DISPLAY2".into(),
            grid_cols: 8,
            grid_rows: 6,
            cell_size_px: 96,
            hide_native_desktop_icons: false,
        },
    );

    // DropExternalItems edge cases: empty list, missing layout, missing group, cross-layout group.
    assert!(
        store
            .dispatch(AppCommand::DropExternalItems {
                layout_id,
                preferred_pos: GridPos { col: 0, row: 0 },
                target_group_id: None,
                items: Vec::new(),
            })
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        store.dispatch(AppCommand::DropExternalItems {
            layout_id: Uuid::new_v4(),
            preferred_pos: GridPos { col: 0, row: 0 },
            target_group_id: None,
            items: Vec::new(),
        }),
        Err(DomainError::NotFound(_))
    ));
    assert!(matches!(
        store.dispatch(AppCommand::DropExternalItems {
            layout_id,
            preferred_pos: GridPos { col: 0, row: 0 },
            target_group_id: Some(Uuid::new_v4()),
            items: Vec::new(),
        }),
        Err(DomainError::NotFound(_))
    ));

    // Seed 3 standalone items on layout_id and 1 standalone item on other_layout_id.
    let desc = |name: &str| DroppedAppDescriptor {
        label: name.into(),
        target_type: AppTargetType::Exe,
        target_path_or_aumid: format!(r"C:\Apps\{name}.exe"),
        launch_arguments: None,
    };
    store
        .dispatch(AppCommand::DropExternalItems {
            layout_id,
            preferred_pos: GridPos { col: 0, row: 0 },
            target_group_id: None,
            items: vec![desc("Alpha"), desc("Beta"), desc("Gamma")],
        })
        .unwrap();
    store
        .dispatch(AppCommand::DropExternalItems {
            layout_id: other_layout_id,
            preferred_pos: GridPos { col: 0, row: 0 },
            target_group_id: None,
            items: vec![desc("Remote")],
        })
        .unwrap();

    let alpha_id = store
        .items
        .values()
        .find(|i| i.label == "Alpha")
        .unwrap()
        .item_id;
    let beta_id = store
        .items
        .values()
        .find(|i| i.label == "Beta")
        .unwrap()
        .item_id;
    let gamma_id = store
        .items
        .values()
        .find(|i| i.label == "Gamma")
        .unwrap()
        .item_id;
    let remote_id = store
        .items
        .values()
        .find(|i| i.label == "Remote")
        .unwrap()
        .item_id;

    // MergeItemsToGroup error paths: self-merge, missing, cross-layout.
    assert!(matches!(
        store.dispatch(AppCommand::MergeItemsToGroup {
            source_item_id: alpha_id,
            target_item_id: alpha_id,
            default_title: "Self".into(),
            display_style: GroupDisplayStyle::ClassicFolder,
        }),
        Err(DomainError::Validation(_))
    ));
    assert!(matches!(
        store.dispatch(AppCommand::MergeItemsToGroup {
            source_item_id: Uuid::new_v4(),
            target_item_id: alpha_id,
            default_title: "Missing".into(),
            display_style: GroupDisplayStyle::ClassicFolder,
        }),
        Err(DomainError::NotFound(_))
    ));
    assert!(matches!(
        store.dispatch(AppCommand::MergeItemsToGroup {
            source_item_id: alpha_id,
            target_item_id: remote_id,
            default_title: "Cross".into(),
            display_style: GroupDisplayStyle::ClassicFolder,
        }),
        Err(DomainError::Validation(_))
    ));

    // Create Group A (Alpha + Beta) and Group B (Gamma + another dropped item).
    store
        .dispatch(AppCommand::MergeItemsToGroup {
            source_item_id: beta_id,
            target_item_id: alpha_id,
            default_title: "Group A".into(),
            display_style: GroupDisplayStyle::ClassicFolder,
        })
        .unwrap();
    let group_a_id = *store.groups.keys().next().unwrap();

    // Cross-layout DropExternalItems into group_a_id from other_layout_id must fail.
    assert!(matches!(
        store.dispatch(AppCommand::DropExternalItems {
            layout_id: other_layout_id,
            preferred_pos: GridPos { col: 0, row: 0 },
            target_group_id: Some(group_a_id),
            items: vec![desc("WrongLayout")],
        }),
        Err(DomainError::Validation(_))
    ));

    // Merging an already-grouped item must fail.
    assert!(matches!(
        store.dispatch(AppCommand::MergeItemsToGroup {
            source_item_id: alpha_id,
            target_item_id: gamma_id,
            default_title: "AlreadyGrouped".into(),
            display_style: GroupDisplayStyle::ClassicFolder,
        }),
        Err(DomainError::Validation(_))
    ));

    // AddItemToGroup: same-group no-op, missing item/group, and moving across groups.
    assert!(
        store
            .dispatch(AppCommand::AddItemToGroup {
                item_id: alpha_id,
                group_id: group_a_id,
            })
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        store.dispatch(AppCommand::AddItemToGroup {
            item_id: alpha_id,
            group_id: Uuid::new_v4(),
        }),
        Err(DomainError::NotFound(_))
    ));
    assert!(matches!(
        store.dispatch(AppCommand::AddItemToGroup {
            item_id: Uuid::new_v4(),
            group_id: group_a_id,
        }),
        Err(DomainError::NotFound(_))
    ));

    // Add Gamma to Group A, reorder Gamma to index 0, and clamp reorder past end.
    store
        .dispatch(AppCommand::AddItemToGroup {
            item_id: gamma_id,
            group_id: group_a_id,
        })
        .unwrap();
    store
        .dispatch(AppCommand::ReorderGroupItem {
            group_id: group_a_id,
            item_id: gamma_id,
            new_index: 0,
        })
        .unwrap();
    let ordered = store.ordered_items_for_group(group_a_id, None);
    assert_eq!(ordered[0].item_id, gamma_id);

    store
        .dispatch(AppCommand::ReorderGroupItem {
            group_id: group_a_id,
            item_id: gamma_id,
            new_index: 99,
        })
        .unwrap();
    let ordered_after = store.ordered_items_for_group(group_a_id, None);
    assert_eq!(ordered_after[2].item_id, gamma_id);

    assert!(matches!(
        store.dispatch(AppCommand::ReorderGroupItem {
            group_id: Uuid::new_v4(),
            item_id: gamma_id,
            new_index: 0,
        }),
        Err(DomainError::NotFound(_))
    ));
    assert!(matches!(
        store.dispatch(AppCommand::ReorderGroupItem {
            group_id: group_a_id,
            item_id: remote_id,
            new_index: 0,
        }),
        Err(DomainError::NotFound(_))
    ));

    // RenameGroup validation & Unicode support.
    assert!(matches!(
        store.dispatch(AppCommand::RenameGroup {
            group_id: Uuid::new_v4(),
            new_title: "Valid".into(),
        }),
        Err(DomainError::NotFound(_))
    ));
    assert!(matches!(
        store.dispatch(AppCommand::RenameGroup {
            group_id: group_a_id,
            new_title: "   ".into(),
        }),
        Err(DomainError::Validation(_))
    ));
    store
        .dispatch(AppCommand::RenameGroup {
            group_id: group_a_id,
            new_title: "Công việc • Thiết kế".into(),
        })
        .unwrap();
    assert_eq!(store.groups[&group_a_id].title, "Công việc • Thiết kế");

    // DetachItemFromGroup on already-standalone item fails.
    assert!(matches!(
        store.dispatch(AppCommand::DetachItemFromGroup {
            item_id: remote_id,
            preferred_pos: GridPos { col: 0, row: 0 },
        }),
        Err(DomainError::Validation(_))
    ));

    // DeleteAppGroup with open modal emits HideFocusOverlay and cleans up its items.
    store
        .dispatch(AppCommand::OpenGroupModal {
            group_id: group_a_id,
        })
        .unwrap();
    let del_effects = store
        .dispatch(AppCommand::DeleteAppGroup {
            group_id: group_a_id,
        })
        .unwrap();
    assert!(del_effects.contains(&AppEffect::HideFocusOverlay));
    assert!(store.active_modal.is_none());
    assert!(!store.items.contains_key(&alpha_id));
    assert!(!store.items.contains_key(&beta_id));
    assert!(!store.items.contains_key(&gamma_id));
    assert!(matches!(
        store.dispatch(AppCommand::DeleteAppGroup {
            group_id: group_a_id,
        }),
        Err(DomainError::NotFound(_))
    ));
    assert!(matches!(
        store.dispatch(AppCommand::DeleteAppItem {
            item_id: Uuid::new_v4(),
        }),
        Err(DomainError::NotFound(_))
    ));
}

#[test]
fn modal_pagination_filter_and_query_edge_cases() {
    let (_db, mut store, layout_id) = setup_store_with_layout();

    // Missing group queries return safe defaults.
    let missing_id = Uuid::new_v4();
    assert!(store.ordered_items_for_group(missing_id, None).is_empty());
    assert_eq!(store.page_items_for_group(missing_id, 5, None).1, 1);
    assert!(store.app_library_tile_preview(missing_id).is_none());

    // Modal commands fail cleanly when no modal is open.
    assert!(matches!(
        store.dispatch(AppCommand::SetModalPage { page_index: 0 }),
        Err(DomainError::Validation(_))
    ));
    assert!(matches!(
        store.dispatch(AppCommand::SetModalFilter {
            query: "abc".into()
        }),
        Err(DomainError::Validation(_))
    ));
    assert!(
        store
            .dispatch(AppCommand::CloseActiveModal)
            .unwrap()
            .is_empty()
    );
    assert!(matches!(
        store.dispatch(AppCommand::OpenGroupModal {
            group_id: missing_id
        }),
        Err(DomainError::NotFound(_))
    ));

    // Create a group with auto_collapse_on_launch = false and 11 items.
    store
        .dispatch(AppCommand::DropExternalItems {
            layout_id,
            preferred_pos: GridPos { col: 0, row: 0 },
            target_group_id: None,
            items: vec![
                DroppedAppDescriptor {
                    label: "Ghi chú".into(),
                    target_type: AppTargetType::Exe,
                    target_path_or_aumid: r"C:\note.exe".into(),
                    launch_arguments: None,
                },
                DroppedAppDescriptor {
                    label: "Lịch Việt".into(),
                    target_type: AppTargetType::Exe,
                    target_path_or_aumid: r"C:\cal.exe".into(),
                    launch_arguments: None,
                },
            ],
        })
        .unwrap();
    let ids: Vec<Uuid> = store.items.keys().copied().collect();
    store
        .dispatch(AppCommand::MergeItemsToGroup {
            source_item_id: ids[1],
            target_item_id: ids[0],
            default_title: "Việt".into(),
            display_style: GroupDisplayStyle::ClassicFolder,
        })
        .unwrap();
    let group_id = *store.groups.keys().next().unwrap();

    store
        .dispatch(AppCommand::UpdateGroupOptions {
            group_id,
            display_style: Some(GroupDisplayStyle::AppLibraryTile),
            items_per_page: Some(ItemsPerPage::Nine),
            show_label: Some(false),
            auto_collapse_on_launch: Some(false),
            auto_sort_by_usage: Some(false),
        })
        .unwrap();

    let extra: Vec<DroppedAppDescriptor> = (1..=9)
        .map(|n| DroppedAppDescriptor {
            label: format!("Công cụ {n}"),
            target_type: AppTargetType::Exe,
            target_path_or_aumid: format!(r"C:\tool{n}.exe"),
            launch_arguments: None,
        })
        .collect();
    store
        .dispatch(AppCommand::DropExternalItems {
            layout_id,
            preferred_pos: GridPos { col: 0, row: 0 },
            target_group_id: Some(group_id),
            items: extra,
        })
        .unwrap();

    store
        .dispatch(AppCommand::OpenGroupModal { group_id })
        .unwrap();
    // Clamp SetModalPage past max page (total_pages == 2 -> clamps to 1).
    store
        .dispatch(AppCommand::SetModalPage { page_index: 99 })
        .unwrap();
    assert_eq!(store.active_modal.as_ref().unwrap().current_page, 1);

    // Filter with zero matches resets current_page to 0 and keeps total_pages == 1.
    store
        .dispatch(AppCommand::SetModalFilter {
            query: "không tồn tại".into(),
        })
        .unwrap();
    let modal = store.active_modal.as_ref().unwrap();
    assert_eq!(modal.current_page, 0);
    assert_eq!(modal.total_pages, 1);
    let (empty_items, empty_pages) =
        store.page_items_for_group(group_id, 0, Some(&modal.filter_query));
    assert!(empty_items.is_empty());
    assert_eq!(empty_pages, 1);

    // Launching with auto_collapse_on_launch == false keeps active_modal open.
    store
        .dispatch(AppCommand::LaunchAppItem {
            item_id: ids[0],
            run_as_admin: true,
        })
        .unwrap();
    assert!(store.active_modal.is_some());

    // CloseActiveModal clears it cleanly.
    let close_effects = store.dispatch(AppCommand::CloseActiveModal).unwrap();
    assert!(close_effects.contains(&AppEffect::HideFocusOverlay));
    assert!(store.active_modal.is_none());
}

#[test]
fn widgets_notes_calendar_weather_theme_and_profile_commands() {
    use chrono::NaiveDate;
    use glassdesk_core::ThemeTarget;
    use glassdesk_core::models::{
        CalendarEvent, CalendarEventSource, ClockSettings, ClockStyle, GlassThemeConfig,
        TemperatureUnit, WeatherCache, WeatherLocationMode, WeatherSettings, WidgetSettings,
    };

    let (_db, mut store, layout_id) = setup_store_with_layout();

    // Add all 4 widget types.
    store
        .dispatch(AppCommand::AddWidget {
            layout_id,
            widget_type: WidgetType::Clock,
            size_preset: WidgetSizePreset::Small2x2,
            preferred_pos: GridPos { col: 0, row: 0 },
        })
        .unwrap();
    store
        .dispatch(AppCommand::AddWidget {
            layout_id,
            widget_type: WidgetType::Calendar,
            size_preset: WidgetSizePreset::Small2x2,
            preferred_pos: GridPos { col: 2, row: 0 },
        })
        .unwrap();
    store
        .dispatch(AppCommand::AddWidget {
            layout_id,
            widget_type: WidgetType::Notes,
            size_preset: WidgetSizePreset::Small2x2,
            preferred_pos: GridPos { col: 4, row: 0 },
        })
        .unwrap();
    let weather_effects = store
        .dispatch(AppCommand::AddWidget {
            layout_id,
            widget_type: WidgetType::Weather,
            size_preset: WidgetSizePreset::Small2x2,
            preferred_pos: GridPos { col: 6, row: 0 },
        })
        .unwrap();
    assert!(
        weather_effects
            .iter()
            .any(|e| matches!(e, AppEffect::RefreshWeatherAsync { .. }))
    );

    let clock_id = store
        .widgets
        .values()
        .find(|w| w.widget_type == WidgetType::Clock)
        .unwrap()
        .widget_id;
    let cal_id = store
        .widgets
        .values()
        .find(|w| w.widget_type == WidgetType::Calendar)
        .unwrap()
        .widget_id;
    let notes_id = store
        .widgets
        .values()
        .find(|w| w.widget_type == WidgetType::Notes)
        .unwrap()
        .widget_id;
    let weather_id = store
        .widgets
        .values()
        .find(|w| w.widget_type == WidgetType::Weather)
        .unwrap()
        .widget_id;

    // UpdateWidgetSettings: valid Clock update, mismatched type -> Validation, Weather triggers refresh.
    store
        .dispatch(AppCommand::UpdateWidgetSettings {
            widget_id: clock_id,
            settings: WidgetSettings::Clock(ClockSettings {
                style: ClockStyle::Analog,
                use_24h: false,
                show_seconds: true,
                show_date: false,
                timezones: Vec::new(),
            }),
        })
        .unwrap();
    assert!(matches!(
        store.dispatch(AppCommand::UpdateWidgetSettings {
            widget_id: clock_id,
            settings: WidgetSettings::Weather(WeatherSettings::default()),
        }),
        Err(DomainError::Validation(_))
    ));
    let w_upd = store
        .dispatch(AppCommand::UpdateWidgetSettings {
            widget_id: weather_id,
            settings: WidgetSettings::Weather(WeatherSettings {
                location_mode: WeatherLocationMode::Manual,
                city_name: "Hà Nội".into(),
                latitude: 21.0285,
                longitude: 105.8542,
                unit: TemperatureUnit::Celsius,
                refresh_interval_min: 30,
            }),
        })
        .unwrap();
    assert!(w_upd.contains(&AppEffect::RefreshWeatherAsync {
        widget_id: weather_id
    }));

    // Notes: UpsertNote, UpdateNoteBody, CRLF ToggleChecklistLine, DeleteNote, error paths.
    let note_id = Uuid::new_v4();
    assert!(matches!(
        store.dispatch(AppCommand::UpsertNote {
            note: NoteEntry {
                note_id,
                widget_id: Uuid::new_v4(),
                title: "Orphan".into(),
                markdown_body: "- [ ] a".into(),
                accent_tint_rgba: None,
                is_pinned: false,
                updated_at: Utc::now(),
            },
        }),
        Err(DomainError::NotFound(_))
    ));
    store
        .dispatch(AppCommand::UpsertNote {
            note: NoteEntry {
                note_id,
                widget_id: notes_id,
                title: "Sổ tay".into(),
                markdown_body: "- [ ] Việc 1\r\n* [x] Việc 2".into(),
                accent_tint_rgba: None,
                is_pinned: true,
                updated_at: Utc::now(),
            },
        })
        .unwrap();
    store
        .dispatch(AppCommand::ToggleChecklistLine {
            note_id,
            line_index: 0,
        })
        .unwrap();
    store
        .dispatch(AppCommand::ToggleChecklistLine {
            note_id,
            line_index: 1,
        })
        .unwrap();
    assert_eq!(
        store.notes[&note_id].markdown_body,
        "- [x] Việc 1\r\n* [ ] Việc 2"
    );
    assert!(matches!(
        store.dispatch(AppCommand::ToggleChecklistLine {
            note_id,
            line_index: 99,
        }),
        Err(DomainError::Validation(_))
    ));
    store
        .dispatch(AppCommand::UpdateNoteBody {
            note_id,
            markdown_body: "Updated".into(),
        })
        .unwrap();
    assert_eq!(store.notes[&note_id].markdown_body, "Updated");
    store.dispatch(AppCommand::DeleteNote { note_id }).unwrap();
    assert!(matches!(
        store.dispatch(AppCommand::DeleteNote { note_id }),
        Err(DomainError::NotFound(_))
    ));

    // Calendar events & Weather cache.
    let event_id = Uuid::new_v4();
    store
        .dispatch(AppCommand::UpsertCalendarEvent {
            event: CalendarEvent {
                event_id,
                widget_id: cal_id,
                title: "Họp nhóm".into(),
                event_date: NaiveDate::from_ymd_opt(2026, 12, 13).unwrap(),
                start_time: None,
                color_hex: Some("#3B82F6".into()),
                source_type: CalendarEventSource::Local,
            },
        })
        .unwrap();
    store
        .dispatch(AppCommand::DeleteCalendarEvent { event_id })
        .unwrap();
    assert!(matches!(
        store.dispatch(AppCommand::DeleteCalendarEvent { event_id }),
        Err(DomainError::NotFound(_))
    ));

    store
        .dispatch(AppCommand::UpdateWeatherCache {
            cache: WeatherCache {
                cache_id: Uuid::new_v4(),
                widget_id: weather_id,
                location_name: "Hà Nội".into(),
                latitude: 21.0285,
                longitude: 105.8542,
                unit_system: TemperatureUnit::Celsius,
                current_temp: 23.5,
                humidity_pct: 72,
                condition_code: "3".into(),
                forecast_json: "{}".into(),
                fetched_at: Utc::now(),
            },
        })
        .unwrap();
    assert_eq!(store.weather_caches[&weather_id].location_name, "Hà Nội");

    // UpdateGlassTheme across ProfileDefault & WidgetOverride + error branches.
    let mut custom_theme = GlassThemeConfig::default_liquid_glass();
    custom_theme.theme_id = Uuid::new_v4();
    custom_theme.theme_name = "Sương sớm".into();
    store
        .dispatch(AppCommand::UpdateGlassTheme {
            target: ThemeTarget::ProfileDefault(store.profile.profile_id),
            config: custom_theme.clone(),
        })
        .unwrap();
    assert_eq!(store.profile.default_theme_id, custom_theme.theme_id);
    store
        .dispatch(AppCommand::UpdateGlassTheme {
            target: ThemeTarget::WidgetOverride(clock_id),
            config: custom_theme.clone(),
        })
        .unwrap();
    assert_eq!(
        store.widgets[&clock_id].theme_override_id,
        Some(custom_theme.theme_id)
    );
    assert!(matches!(
        store.dispatch(AppCommand::UpdateGlassTheme {
            target: ThemeTarget::ProfileDefault(Uuid::new_v4()),
            config: custom_theme,
        }),
        Err(DomainError::NotFound(_))
    ));

    // ToggleNativeDesktopIcons, SwitchProfile, SystemWallpaperChanged, unknown monitor work area.
    let icon_effects = store
        .dispatch(AppCommand::ToggleNativeDesktopIcons {
            layout_id,
            hide: true,
        })
        .unwrap();
    assert!(icon_effects.contains(&AppEffect::ToggleNativeDesktopIcons {
        layout_id,
        hide: true
    }));
    assert!(store.layouts[&layout_id].hide_native_desktop_icons);

    let wp_effects = store
        .dispatch(AppCommand::SystemWallpaperChanged {
            monitor_device_id: r"\\.\DISPLAY1".into(),
            wallpaper_path: r"C:\wp.jpg".into(),
        })
        .unwrap();
    assert!(wp_effects.iter().any(|e| matches!(
        e,
        AppEffect::ReloadWallpaperTexture { monitor_device_id, .. } if monitor_device_id == r"\\.\DISPLAY1"
    )));

    assert!(
        store
            .dispatch(AppCommand::SystemWorkAreaChanged {
                monitor_device_id: r"\\.\DISPLAY99".into(),
                rc_work: RectI32 {
                    left: 0,
                    top: 0,
                    right: 1920,
                    bottom: 1080
                },
                dpi: 96,
            })
            .unwrap()
            .is_empty()
    );

    let switch_effects = store
        .dispatch(AppCommand::SwitchProfile {
            profile_id: store.profile.profile_id,
        })
        .unwrap();
    assert!(switch_effects.contains(&AppEffect::PersistStateAsync));

    // Removing Weather widget cleans up weather_cache.
    store
        .dispatch(AppCommand::RemoveWidget {
            widget_id: weather_id,
        })
        .unwrap();
    assert!(!store.weather_caches.contains_key(&weather_id));
}
