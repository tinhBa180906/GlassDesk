//! Pure unidirectional domain state machine (`WorkspaceStateStore`) and SQLite WAL sync.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

use chrono::Utc;
use rusqlite::params;
use uuid::Uuid;

use crate::DomainError;
use crate::grid::{
    GridEntityId, GridMetrics, GridPlacement, GridPos, GridRect, GridSolver, GridSpan,
};
use crate::models::{
    AppGroup, AppItem, CalendarEvent, CalendarSettings, ClockSettings, GlassThemeConfig,
    GroupDisplayStyle, ItemsPerPage, MonitorLayout, NoteEntry, NotesSettings, WeatherCache,
    WeatherSettings, WidgetInstance, WidgetSettings, WidgetSizePreset, WidgetType,
    WorkspaceProfile,
};
use crate::state::events::{
    AppCommand, AppEffect, AppLibraryTilePreview, AppTarget, DroppedAppDescriptor, FocusMode,
    GroupModalView, SuspendReason, ThemeTarget,
};
use crate::storage::{Database, repo};

/// Default unscaled outer margin in pixels applied when computing [`GridMetrics`] on work-area resize.
const DEFAULT_OUTER_MARGIN_PX: u16 = 16;

/// Default unscaled inter-cell gap in pixels applied when computing [`GridMetrics`] on work-area resize.
const DEFAULT_CELL_GAP_PX: u16 = 12;

/// In-memory domain state store for the active GlassDesk workspace profile.
///
/// Processes [`AppCommand`] inputs deterministically and returns [`AppEffect`] instructions
/// without performing any direct Win32, GPU, or network I/O.
#[derive(Debug, Clone)]
pub struct WorkspaceStateStore {
    /// Currently loaded workspace profile.
    pub profile: WorkspaceProfile,
    /// Available Liquid Glass theme presets keyed by `theme_id`.
    pub themes: BTreeMap<Uuid, GlassThemeConfig>,
    /// Per-monitor layouts belonging to `profile`, keyed by `layout_id`.
    pub layouts: BTreeMap<Uuid, MonitorLayout>,
    /// Application group containers across all layouts, keyed by `group_id`.
    pub groups: BTreeMap<Uuid, AppGroup>,
    /// Standalone and grouped application shortcuts across all layouts, keyed by `item_id`.
    pub items: BTreeMap<Uuid, AppItem>,
    /// Placed desktop widgets across all layouts, keyed by `widget_id`.
    pub widgets: BTreeMap<Uuid, WidgetInstance>,
    /// Markdown note entries owned by Notes widgets, keyed by `note_id`.
    pub notes: BTreeMap<Uuid, NoteEntry>,
    /// Calendar events owned by Calendar widgets, keyed by `event_id`.
    pub calendar_events: BTreeMap<Uuid, CalendarEvent>,
    /// Cached weather forecasts keyed 1-to-1 by owning `widget_id`.
    pub weather_caches: BTreeMap<Uuid, WeatherCache>,
    /// Runtime DPI-scaled `rcWork` grid metrics keyed by `layout_id`.
    pub grid_metrics: BTreeMap<Uuid, GridMetrics>,
    /// Currently open expanded group modal view, if any.
    pub active_modal: Option<GroupModalView>,
    /// Active system/user reasons currently suspending GPU rendering.
    pub suspend_reasons: BTreeSet<SuspendReason>,
}

impl WorkspaceStateStore {
    /// Loads the active [`WorkspaceProfile`] from `db`, seeding defaults if the database is empty.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] or [`DomainError::Validation`] if seeding or loading fails.
    pub fn load_active_from_db(db: &Database) -> Result<Self, DomainError> {
        let profile = db.seed_default_if_empty()?;
        Self::load_profile_from_db(db, profile.profile_id)
    }

    /// Loads a specific [`WorkspaceProfile`] and all of its owned entities from `db`.
    ///
    /// # Errors
    /// Returns [`DomainError::NotFound`] if `profile_id` does not exist, or [`DomainError::Storage`] on DB failure.
    pub fn load_profile_from_db(db: &Database, profile_id: Uuid) -> Result<Self, DomainError> {
        let profile = db.get_profile(profile_id)?.ok_or_else(|| {
            DomainError::NotFound(format!("workspace profile {profile_id} not found"))
        })?;

        let mut themes = BTreeMap::new();
        for theme in db.list_themes()? {
            themes.insert(theme.theme_id, theme);
        }

        let mut layouts = BTreeMap::new();
        let mut groups = BTreeMap::new();
        let mut items = BTreeMap::new();
        let mut widgets = BTreeMap::new();
        let mut notes = BTreeMap::new();
        let mut calendar_events = BTreeMap::new();
        let mut weather_caches = BTreeMap::new();

        for layout in db.list_monitor_layouts_for_profile(profile_id)? {
            let layout_id = layout.layout_id;
            layouts.insert(layout_id, layout);

            for group in db.list_app_groups_for_layout(layout_id)? {
                let group_id = group.group_id;
                for item in db.list_items_for_group(group_id)? {
                    items.insert(item.item_id, item);
                }
                groups.insert(group_id, group);
            }

            for item in db.list_standalone_items_for_layout(layout_id)? {
                items.insert(item.item_id, item);
            }

            for widget in db.list_widgets_for_layout(layout_id)? {
                let widget_id = widget.widget_id;
                for note in db.list_notes_for_widget(widget_id)? {
                    notes.insert(note.note_id, note);
                }
                for event in db.list_all_events_for_widget(widget_id)? {
                    calendar_events.insert(event.event_id, event);
                }
                if let Some(cache) = db.get_weather_cache_for_widget(widget_id)? {
                    weather_caches.insert(widget_id, cache);
                }
                widgets.insert(widget_id, widget);
            }
        }

        Ok(Self {
            profile,
            themes,
            layouts,
            groups,
            items,
            widgets,
            notes,
            calendar_events,
            weather_caches,
            grid_metrics: BTreeMap::new(),
            active_modal: None,
            suspend_reasons: BTreeSet::new(),
        })
    }

    /// Atomically persists the entire in-memory state of the active profile to SQLite WAL,
    /// reconciling deleted layouts, groups, items, widgets, notes, events, and weather caches.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] or [`DomainError::Storage`] if persistence fails.
    pub fn persist_to_db(&self, db: &Database) -> Result<(), DomainError> {
        let tx = db.conn().unchecked_transaction()?;

        for theme in self.themes.values() {
            repo::upsert_theme_conn(&tx, theme)?;
        }
        repo::upsert_profile_conn(&tx, &self.profile)?;

        // Reconcile removed layouts belonging to this profile.
        let existing_layout_ids = query_uuids(
            &tx,
            "SELECT layout_id FROM MONITOR_LAYOUT WHERE profile_id = ?1",
            self.profile.profile_id,
        )?;
        for db_layout_id in existing_layout_ids {
            if !self.layouts.contains_key(&db_layout_id) {
                tx.execute(
                    "DELETE FROM MONITOR_LAYOUT WHERE layout_id = ?1",
                    params![db_layout_id.to_string()],
                )?;
            }
        }

        for layout in self.layouts.values() {
            repo::upsert_monitor_layout_conn(&tx, layout)?;

            let db_group_ids = query_uuids(
                &tx,
                "SELECT group_id FROM APP_GROUP WHERE layout_id = ?1",
                layout.layout_id,
            )?;
            for gid in db_group_ids {
                if !self.groups.contains_key(&gid) {
                    tx.execute(
                        "DELETE FROM APP_GROUP WHERE group_id = ?1",
                        params![gid.to_string()],
                    )?;
                }
            }

            let db_item_ids = query_uuids(
                &tx,
                "SELECT item_id FROM APP_ITEM WHERE layout_id = ?1",
                layout.layout_id,
            )?;
            for iid in db_item_ids {
                if !self.items.contains_key(&iid) {
                    tx.execute(
                        "DELETE FROM APP_ITEM WHERE item_id = ?1",
                        params![iid.to_string()],
                    )?;
                }
            }

            let db_widget_ids = query_uuids(
                &tx,
                "SELECT widget_id FROM WIDGET_INSTANCE WHERE layout_id = ?1",
                layout.layout_id,
            )?;
            for wid in db_widget_ids {
                if !self.widgets.contains_key(&wid) {
                    tx.execute(
                        "DELETE FROM WIDGET_INSTANCE WHERE widget_id = ?1",
                        params![wid.to_string()],
                    )?;
                }
            }
        }

        for group in self.groups.values() {
            repo::upsert_app_group_conn(&tx, group)?;
        }
        for item in self.items.values() {
            repo::upsert_app_item_conn(&tx, item)?;
        }
        for widget in self.widgets.values() {
            repo::upsert_widget_conn(&tx, widget)?;

            let db_note_ids = query_uuids(
                &tx,
                "SELECT note_id FROM NOTE_ENTRY WHERE widget_id = ?1",
                widget.widget_id,
            )?;
            for nid in db_note_ids {
                if !self.notes.contains_key(&nid) {
                    tx.execute(
                        "DELETE FROM NOTE_ENTRY WHERE note_id = ?1",
                        params![nid.to_string()],
                    )?;
                }
            }

            let db_event_ids = query_uuids(
                &tx,
                "SELECT event_id FROM CALENDAR_EVENT WHERE widget_id = ?1",
                widget.widget_id,
            )?;
            for eid in db_event_ids {
                if !self.calendar_events.contains_key(&eid) {
                    tx.execute(
                        "DELETE FROM CALENDAR_EVENT WHERE event_id = ?1",
                        params![eid.to_string()],
                    )?;
                }
            }

            if !self.weather_caches.contains_key(&widget.widget_id) {
                tx.execute(
                    "DELETE FROM WEATHER_CACHE WHERE widget_id = ?1",
                    params![widget.widget_id.to_string()],
                )?;
            }
        }

        for note in self.notes.values() {
            repo::upsert_note_conn(&tx, note)?;
        }
        for event in self.calendar_events.values() {
            repo::upsert_calendar_event_conn(&tx, event)?;
        }
        for cache in self.weather_caches.values() {
            repo::upsert_weather_cache_conn(&tx, cache)?;
        }

        tx.commit()?;
        Ok(())
    }

    /// Returns `true` if GPU rendering is currently suspended by at least one [`SuspendReason`].
    #[must_use]
    pub fn is_render_suspended(&self) -> bool {
        !self.suspend_reasons.is_empty()
    }

    /// Returns all items belonging to `group_id` ordered according to `DEC-03`:
    /// - When `group.auto_sort_by_usage == true`: `launch_count` descending, tie-breaking by `sort_order` ascending.
    /// - Otherwise: manual `sort_order` ascending (tie-breaking by `label` ascending).
    ///
    /// If `filter` is `Some` and non-empty, applies case-insensitive substring matching on `label`.
    #[must_use]
    pub fn ordered_items_for_group(&self, group_id: Uuid, filter: Option<&str>) -> Vec<&AppItem> {
        let Some(group) = self.groups.get(&group_id) else {
            return Vec::new();
        };

        let query = filter
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(str::to_lowercase);

        let mut items: Vec<&AppItem> = self
            .items
            .values()
            .filter(|item| item.group_id == Some(group_id))
            .filter(|item| match &query {
                Some(q) => item.label.to_lowercase().contains(q),
                None => true,
            })
            .collect();

        if group.auto_sort_by_usage {
            items.sort_by(|a, b| {
                b.launch_count
                    .cmp(&a.launch_count)
                    .then_with(|| a.sort_order.cmp(&b.sort_order))
                    .then_with(|| a.label.cmp(&b.label))
            });
        } else {
            items.sort_by(|a, b| {
                a.sort_order
                    .cmp(&b.sort_order)
                    .then_with(|| a.label.cmp(&b.label))
            });
        }

        items
    }

    /// Returns `(page_items, total_pages)` for `group_id` at zero-based `page_index`,
    /// respecting the group's `items_per_page` (`9` or `16`) and optional quick-filter query.
    #[must_use]
    pub fn page_items_for_group(
        &self,
        group_id: Uuid,
        page_index: usize,
        filter: Option<&str>,
    ) -> (Vec<&AppItem>, usize) {
        let Some(group) = self.groups.get(&group_id) else {
            return (Vec::new(), 1);
        };

        let per_page = usize::from(group.items_per_page.count());
        let ordered = self.ordered_items_for_group(group_id, filter);
        let total_pages = ordered.len().div_ceil(per_page).max(1);
        let clamped_page = page_index.min(total_pages - 1);
        let start = clamped_page * per_page;
        let end = (start + per_page).min(ordered.len());

        let page_items = if start < ordered.len() {
            ordered[start..end].to_vec()
        } else {
            Vec::new()
        };

        (page_items, total_pages)
    }

    /// Computes the `AppLibraryTile` preview layout for `group_id` per `DEC-03`:
    /// up to 3 quick-launch items plus up to 4 overflow preview items (indices `3..7`).
    #[must_use]
    pub fn app_library_tile_preview(&self, group_id: Uuid) -> Option<AppLibraryTilePreview> {
        if !self.groups.contains_key(&group_id) {
            return None;
        }

        let ordered = self.ordered_items_for_group(group_id, None);
        let total_count = ordered.len();
        let quick_launch_items = ordered.iter().take(3).map(|i| i.item_id).collect();
        let overflow_preview_items = ordered.iter().skip(3).take(4).map(|i| i.item_id).collect();

        Some(AppLibraryTilePreview {
            quick_launch_items,
            overflow_preview_items,
            total_count,
        })
    }

    /// Collects all current grid placements (standalone items, groups, widgets) on `layout_id`.
    #[must_use]
    pub fn placements_for_layout(&self, layout_id: Uuid) -> Vec<GridPlacement> {
        let mut placements = Vec::new();

        for group in self.groups.values().filter(|g| g.layout_id == layout_id) {
            placements.push(GridPlacement {
                entity: GridEntityId::AppGroup(group.group_id),
                rect: GridRect {
                    pos: GridPos {
                        col: group.grid_col,
                        row: group.grid_row,
                    },
                    span: GridSpan {
                        cols: group.col_span,
                        rows: group.row_span,
                    },
                },
            });
        }

        for widget in self.widgets.values().filter(|w| w.layout_id == layout_id) {
            placements.push(GridPlacement {
                entity: GridEntityId::Widget(widget.widget_id),
                rect: GridRect {
                    pos: GridPos {
                        col: widget.grid_col,
                        row: widget.grid_row,
                    },
                    span: GridSpan {
                        cols: widget.col_span,
                        rows: widget.row_span,
                    },
                },
            });
        }

        for item in self
            .items
            .values()
            .filter(|i| i.layout_id == layout_id && i.group_id.is_none())
        {
            if let (Some(col), Some(row)) = (item.grid_col, item.grid_row) {
                placements.push(GridPlacement {
                    entity: GridEntityId::StandaloneItem(item.item_id),
                    rect: GridRect {
                        pos: GridPos { col, row },
                        span: GridSpan { cols: 1, rows: 1 },
                    },
                });
            }
        }

        placements
    }

    /// Purely processes a single [`AppCommand`] and returns the resulting [`AppEffect`] list.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if an invariant or layout lock is violated,
    /// or [`DomainError::NotFound`] if a referenced entity does not exist.
    pub fn dispatch(&mut self, cmd: AppCommand) -> Result<Vec<AppEffect>, DomainError> {
        match cmd {
            AppCommand::DropExternalItems {
                layout_id,
                preferred_pos,
                target_group_id,
                items,
            } => self.handle_drop_external_items(layout_id, preferred_pos, target_group_id, items),

            AppCommand::MergeItemsToGroup {
                source_item_id,
                target_item_id,
                default_title,
                display_style,
            } => self.handle_merge_items_to_group(
                source_item_id,
                target_item_id,
                default_title,
                display_style,
            ),

            AppCommand::AddItemToGroup { item_id, group_id } => {
                self.handle_add_item_to_group(item_id, group_id)
            }

            AppCommand::DetachItemFromGroup {
                item_id,
                preferred_pos,
            } => self.handle_detach_item_from_group(item_id, preferred_pos),

            AppCommand::ReorderGroupItem {
                group_id,
                item_id,
                new_index,
            } => self.handle_reorder_group_item(group_id, item_id, new_index),

            AppCommand::UpdateGroupOptions {
                group_id,
                display_style,
                items_per_page,
                show_label,
                auto_collapse_on_launch,
                auto_sort_by_usage,
            } => self.handle_update_group_options(
                group_id,
                display_style,
                items_per_page,
                show_label,
                auto_collapse_on_launch,
                auto_sort_by_usage,
            ),

            AppCommand::OpenGroupModal { group_id } => self.handle_open_group_modal(group_id),
            AppCommand::SetModalPage { page_index } => self.handle_set_modal_page(page_index),
            AppCommand::SetModalFilter { query } => self.handle_set_modal_filter(query),
            AppCommand::CloseActiveModal => Ok(self.handle_close_active_modal()),

            AppCommand::LaunchAppItem {
                item_id,
                run_as_admin,
            } => self.handle_launch_app_item(item_id, run_as_admin),

            AppCommand::RenameGroup {
                group_id,
                new_title,
            } => self.handle_rename_group(group_id, new_title),

            AppCommand::DeleteAppGroup { group_id } => self.handle_delete_app_group(group_id),
            AppCommand::DeleteAppItem { item_id } => self.handle_delete_app_item(item_id),

            AppCommand::AddWidget {
                layout_id,
                widget_type,
                size_preset,
                preferred_pos,
            } => self.handle_add_widget(layout_id, widget_type, size_preset, preferred_pos),

            AppCommand::RemoveWidget { widget_id } => self.handle_remove_widget(widget_id),
            AppCommand::UpdateWidgetSettings {
                widget_id,
                settings,
            } => self.handle_update_widget_settings(widget_id, settings),

            AppCommand::MoveGridEntity { entity, new_pos } => {
                self.handle_move_grid_entity(entity, new_pos)
            }

            AppCommand::UpsertNote { note } => self.handle_upsert_note(note),
            AppCommand::UpdateNoteBody {
                note_id,
                markdown_body,
            } => self.handle_update_note_body(note_id, markdown_body),

            AppCommand::ToggleChecklistLine {
                note_id,
                line_index,
            } => self.handle_toggle_checklist_line(note_id, line_index),

            AppCommand::DeleteNote { note_id } => self.handle_delete_note(note_id),
            AppCommand::UpsertCalendarEvent { event } => self.handle_upsert_calendar_event(event),
            AppCommand::DeleteCalendarEvent { event_id } => {
                self.handle_delete_calendar_event(event_id)
            }
            AppCommand::UpdateWeatherCache { cache } => self.handle_update_weather_cache(cache),
            AppCommand::UpdateGlassTheme { target, config } => {
                self.handle_update_glass_theme(target, config)
            }

            AppCommand::SetLayoutLocked { locked } => {
                self.profile.is_layout_locked = locked;
                self.profile.updated_at = Utc::now();
                Ok(vec![
                    AppEffect::RequestRedraw {
                        continuous_animation: false,
                    },
                    AppEffect::PersistStateAsync,
                ])
            }

            AppCommand::ToggleNativeDesktopIcons { layout_id, hide } => {
                let layout = self.layouts.get_mut(&layout_id).ok_or_else(|| {
                    DomainError::NotFound(format!("monitor layout {layout_id} not found"))
                })?;
                layout.hide_native_desktop_icons = hide;
                Ok(vec![
                    AppEffect::ToggleNativeDesktopIcons { layout_id, hide },
                    AppEffect::PersistStateAsync,
                ])
            }

            AppCommand::SwitchProfile { profile_id: _ } => {
                let mut effects = self.handle_close_active_modal();
                effects.push(AppEffect::RequestRedraw {
                    continuous_animation: true,
                });
                effects.push(AppEffect::PersistStateAsync);
                Ok(effects)
            }

            AppCommand::SystemWorkAreaChanged {
                monitor_device_id,
                rc_work,
                dpi,
            } => self.handle_work_area_changed(&monitor_device_id, rc_work, dpi),

            AppCommand::SystemWallpaperChanged {
                monitor_device_id,
                wallpaper_path,
            } => Ok(vec![
                AppEffect::ReloadWallpaperTexture {
                    monitor_device_id,
                    wallpaper_path,
                },
                AppEffect::RequestRedraw {
                    continuous_animation: false,
                },
            ]),

            AppCommand::SystemRenderSuspendChanged { reason, active } => {
                Ok(self.handle_render_suspend_changed(reason, active))
            }
        }
    }

    // -----------------------------------------------------------------------
    // Command handlers
    // -----------------------------------------------------------------------

    fn ensure_layout_unlocked(&self) -> Result<(), DomainError> {
        if self.profile.is_layout_locked {
            return Err(DomainError::Validation(
                "layout is locked; unlock layout before modifying desktop positions or structure"
                    .into(),
            ));
        }
        Ok(())
    }

    fn next_sort_order_for_group(&self, group_id: Uuid) -> u32 {
        self.items
            .values()
            .filter(|i| i.group_id == Some(group_id))
            .map(|i| i.sort_order.saturating_add(1))
            .max()
            .unwrap_or(0)
    }

    fn refresh_active_modal_pagination(&mut self) {
        if let Some(modal) = &self.active_modal {
            let group_id = modal.group_id;
            let filter = modal.filter_query.clone();
            let current_page = modal.current_page;
            let (_, total_pages) = self.page_items_for_group(group_id, current_page, Some(&filter));
            if let Some(modal_mut) = &mut self.active_modal {
                modal_mut.total_pages = total_pages;
                modal_mut.current_page = current_page.min(total_pages - 1);
            }
        }
    }

    fn maybe_dissolve_empty_group(&mut self, group_id: Uuid) -> Vec<AppEffect> {
        let remaining = self
            .items
            .values()
            .any(|item| item.group_id == Some(group_id));
        if remaining {
            self.refresh_active_modal_pagination();
            return Vec::new();
        }

        self.groups.remove(&group_id);
        if self
            .active_modal
            .as_ref()
            .is_some_and(|modal| modal.group_id == group_id)
        {
            self.active_modal = None;
            return vec![AppEffect::HideFocusOverlay];
        }
        Vec::new()
    }

    fn handle_drop_external_items(
        &mut self,
        layout_id: Uuid,
        preferred_pos: GridPos,
        target_group_id: Option<Uuid>,
        descriptors: Vec<DroppedAppDescriptor>,
    ) -> Result<Vec<AppEffect>, DomainError> {
        let layout = self
            .layouts
            .get(&layout_id)
            .ok_or_else(|| DomainError::NotFound(format!("monitor layout {layout_id} not found")))?
            .clone();

        if let Some(gid) = target_group_id {
            let group = self
                .groups
                .get(&gid)
                .ok_or_else(|| DomainError::NotFound(format!("app group {gid} not found")))?;
            if group.layout_id != layout_id {
                return Err(DomainError::Validation(
                    "target_group_id does not belong to layout_id".into(),
                ));
            }
        }

        if descriptors.is_empty() {
            return Ok(Vec::new());
        }

        let mut placements = self.placements_for_layout(layout_id);
        let mut next_sort = target_group_id
            .map(|gid| self.next_sort_order_for_group(gid))
            .unwrap_or(0);
        let mut new_items = Vec::with_capacity(descriptors.len());
        let mut extract_reqs = Vec::with_capacity(descriptors.len());

        for desc in descriptors {
            let item_id = Uuid::new_v4();
            let (grid_col, grid_row, sort_order) = if target_group_id.is_some() {
                let s = next_sort;
                next_sort = next_sort.saturating_add(1);
                (None, None, s)
            } else {
                let pos = GridSolver::find_nearest_free_slot(
                    layout.grid_cols,
                    layout.grid_rows,
                    &placements,
                    preferred_pos,
                    GridSpan { cols: 1, rows: 1 },
                    None,
                )
                .ok_or_else(|| {
                    DomainError::Validation("no free grid slot available for dropped item".into())
                })?;
                placements.push(GridPlacement {
                    entity: GridEntityId::StandaloneItem(item_id),
                    rect: GridRect {
                        pos,
                        span: GridSpan { cols: 1, rows: 1 },
                    },
                });
                (Some(pos.col), Some(pos.row), 0)
            };

            let item = AppItem {
                item_id,
                layout_id,
                group_id: target_group_id,
                label: desc.label,
                target_type: desc.target_type,
                target_path_or_aumid: desc.target_path_or_aumid.clone(),
                launch_arguments: desc.launch_arguments.clone(),
                icon_cache_path: None,
                custom_icon_path: None,
                grid_col,
                grid_row,
                sort_order,
                launch_count: 0,
                last_launched_at: None,
            };
            item.validate()?;

            extract_reqs.push((
                item_id,
                AppTarget {
                    target_type: desc.target_type,
                    path_or_aumid: desc.target_path_or_aumid,
                    arguments: desc.launch_arguments,
                },
            ));
            new_items.push(item);
        }

        for item in new_items {
            self.items.insert(item.item_id, item);
        }
        self.refresh_active_modal_pagination();

        Ok(vec![
            AppEffect::ExtractIconsAsync {
                items: extract_reqs,
            },
            AppEffect::RequestRedraw {
                continuous_animation: false,
            },
            AppEffect::PersistStateAsync,
        ])
    }

    fn handle_merge_items_to_group(
        &mut self,
        source_item_id: Uuid,
        target_item_id: Uuid,
        default_title: String,
        display_style: GroupDisplayStyle,
    ) -> Result<Vec<AppEffect>, DomainError> {
        self.ensure_layout_unlocked()?;

        if source_item_id == target_item_id {
            return Err(DomainError::Validation(
                "cannot merge an item with itself".into(),
            ));
        }

        let source = self
            .items
            .get(&source_item_id)
            .ok_or_else(|| {
                DomainError::NotFound(format!("source item {source_item_id} not found"))
            })?
            .clone();
        let target = self
            .items
            .get(&target_item_id)
            .ok_or_else(|| {
                DomainError::NotFound(format!("target item {target_item_id} not found"))
            })?
            .clone();

        if source.group_id.is_some() || target.group_id.is_some() {
            return Err(DomainError::Validation(
                "both source and target items must be standalone to merge into a new group".into(),
            ));
        }

        if source.layout_id != target.layout_id {
            return Err(DomainError::Validation(
                "source and target items must belong to the same monitor layout".into(),
            ));
        }

        let layout = self
            .layouts
            .get(&target.layout_id)
            .ok_or_else(|| {
                DomainError::NotFound(format!("monitor layout {} not found", target.layout_id))
            })?
            .clone();

        let target_pos = match (target.grid_col, target.grid_row) {
            (Some(col), Some(row)) => GridPos { col, row },
            _ => {
                return Err(DomainError::Validation(
                    "target standalone item is missing grid coordinates".into(),
                ));
            }
        };

        let placements: Vec<GridPlacement> = self
            .placements_for_layout(layout.layout_id)
            .into_iter()
            .filter(|p| {
                p.entity != GridEntityId::StandaloneItem(source_item_id)
                    && p.entity != GridEntityId::StandaloneItem(target_item_id)
            })
            .collect();

        let group_pos = GridSolver::find_nearest_free_slot(
            layout.grid_cols,
            layout.grid_rows,
            &placements,
            target_pos,
            GridSpan { cols: 2, rows: 2 },
            None,
        )
        .ok_or_else(|| {
            DomainError::Validation("no free 2x2 grid slot available for new app group".into())
        })?;

        let new_group_id = Uuid::new_v4();
        let group = AppGroup {
            group_id: new_group_id,
            layout_id: layout.layout_id,
            theme_override_id: None,
            title: default_title,
            display_style,
            grid_col: group_pos.col,
            grid_row: group_pos.row,
            col_span: 2,
            row_span: 2,
            items_per_page: ItemsPerPage::Nine,
            show_label: true,
            auto_collapse_on_launch: true,
            auto_sort_by_usage: false,
        };
        group.validate()?;

        self.groups.insert(new_group_id, group);

        if let Some(target_mut) = self.items.get_mut(&target_item_id) {
            target_mut.group_id = Some(new_group_id);
            target_mut.grid_col = None;
            target_mut.grid_row = None;
            target_mut.sort_order = 0;
        }
        if let Some(source_mut) = self.items.get_mut(&source_item_id) {
            source_mut.group_id = Some(new_group_id);
            source_mut.grid_col = None;
            source_mut.grid_row = None;
            source_mut.sort_order = 1;
        }

        Ok(vec![
            AppEffect::RequestRedraw {
                continuous_animation: true,
            },
            AppEffect::PersistStateAsync,
        ])
    }

    fn handle_add_item_to_group(
        &mut self,
        item_id: Uuid,
        group_id: Uuid,
    ) -> Result<Vec<AppEffect>, DomainError> {
        let group_layout_id = self
            .groups
            .get(&group_id)
            .ok_or_else(|| DomainError::NotFound(format!("app group {group_id} not found")))?
            .layout_id;

        let old_group_id = self
            .items
            .get(&item_id)
            .ok_or_else(|| DomainError::NotFound(format!("app item {item_id} not found")))?
            .group_id;

        if old_group_id == Some(group_id) {
            return Ok(Vec::new());
        }

        let next_sort = self.next_sort_order_for_group(group_id);
        if let Some(item) = self.items.get_mut(&item_id) {
            item.layout_id = group_layout_id;
            item.group_id = Some(group_id);
            item.grid_col = None;
            item.grid_row = None;
            item.sort_order = next_sort;
        }

        let mut effects = Vec::new();
        if let Some(prev_gid) = old_group_id {
            effects.extend(self.maybe_dissolve_empty_group(prev_gid));
        }
        self.refresh_active_modal_pagination();

        effects.push(AppEffect::RequestRedraw {
            continuous_animation: true,
        });
        effects.push(AppEffect::PersistStateAsync);
        Ok(effects)
    }

    fn handle_detach_item_from_group(
        &mut self,
        item_id: Uuid,
        preferred_pos: GridPos,
    ) -> Result<Vec<AppEffect>, DomainError> {
        self.ensure_layout_unlocked()?;

        let (layout_id, old_group_id) = {
            let item = self
                .items
                .get(&item_id)
                .ok_or_else(|| DomainError::NotFound(format!("app item {item_id} not found")))?;
            let gid = item.group_id.ok_or_else(|| {
                DomainError::Validation("cannot detach an item that is already standalone".into())
            })?;
            (item.layout_id, gid)
        };

        let layout = self
            .layouts
            .get(&layout_id)
            .ok_or_else(|| DomainError::NotFound(format!("monitor layout {layout_id} not found")))?
            .clone();

        let placements = self.placements_for_layout(layout_id);
        let pos = GridSolver::find_nearest_free_slot(
            layout.grid_cols,
            layout.grid_rows,
            &placements,
            preferred_pos,
            GridSpan { cols: 1, rows: 1 },
            None,
        )
        .ok_or_else(|| {
            DomainError::Validation("no free grid slot available for detached item".into())
        })?;

        if let Some(item) = self.items.get_mut(&item_id) {
            item.group_id = None;
            item.grid_col = Some(pos.col);
            item.grid_row = Some(pos.row);
            item.sort_order = 0;
        }

        let mut effects = self.maybe_dissolve_empty_group(old_group_id);
        effects.push(AppEffect::RequestRedraw {
            continuous_animation: true,
        });
        effects.push(AppEffect::PersistStateAsync);
        Ok(effects)
    }

    fn handle_reorder_group_item(
        &mut self,
        group_id: Uuid,
        item_id: Uuid,
        new_index: usize,
    ) -> Result<Vec<AppEffect>, DomainError> {
        if !self.groups.contains_key(&group_id) {
            return Err(DomainError::NotFound(format!(
                "app group {group_id} not found"
            )));
        }

        let mut group_items: Vec<(Uuid, u32, String)> = self
            .items
            .values()
            .filter(|i| i.group_id == Some(group_id))
            .map(|i| (i.item_id, i.sort_order, i.label.clone()))
            .collect();

        group_items.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.2.cmp(&b.2)));

        let Some(current_pos) = group_items.iter().position(|(id, _, _)| *id == item_id) else {
            return Err(DomainError::NotFound(format!(
                "app item {item_id} not found in group {group_id}"
            )));
        };

        let moved = group_items.remove(current_pos);
        let target_index = new_index.min(group_items.len());
        group_items.insert(target_index, moved);

        for (idx, (id, _, _)) in group_items.into_iter().enumerate() {
            if let Some(item) = self.items.get_mut(&id) {
                item.sort_order = u32::try_from(idx).unwrap_or(u32::MAX);
            }
        }

        Ok(vec![
            AppEffect::RequestRedraw {
                continuous_animation: false,
            },
            AppEffect::PersistStateAsync,
        ])
    }

    fn handle_update_group_options(
        &mut self,
        group_id: Uuid,
        display_style: Option<GroupDisplayStyle>,
        items_per_page: Option<ItemsPerPage>,
        show_label: Option<bool>,
        auto_collapse_on_launch: Option<bool>,
        auto_sort_by_usage: Option<bool>,
    ) -> Result<Vec<AppEffect>, DomainError> {
        let group = self
            .groups
            .get_mut(&group_id)
            .ok_or_else(|| DomainError::NotFound(format!("app group {group_id} not found")))?;

        if let Some(v) = display_style {
            group.display_style = v;
        }
        if let Some(v) = items_per_page {
            group.items_per_page = v;
        }
        if let Some(v) = show_label {
            group.show_label = v;
        }
        if let Some(v) = auto_collapse_on_launch {
            group.auto_collapse_on_launch = v;
        }
        if let Some(v) = auto_sort_by_usage {
            group.auto_sort_by_usage = v;
        }
        group.validate()?;

        self.refresh_active_modal_pagination();

        Ok(vec![
            AppEffect::RequestRedraw {
                continuous_animation: false,
            },
            AppEffect::PersistStateAsync,
        ])
    }

    fn handle_open_group_modal(&mut self, group_id: Uuid) -> Result<Vec<AppEffect>, DomainError> {
        if !self.groups.contains_key(&group_id) {
            return Err(DomainError::NotFound(format!(
                "app group {group_id} not found"
            )));
        }

        let (_, total_pages) = self.page_items_for_group(group_id, 0, None);
        self.active_modal = Some(GroupModalView {
            group_id,
            current_page: 0,
            total_pages,
            filter_query: String::new(),
        });

        Ok(vec![
            AppEffect::ShowFocusOverlay {
                mode: FocusMode::ExpandedGroupModal { group_id },
            },
            AppEffect::RequestRedraw {
                continuous_animation: true,
            },
        ])
    }

    fn handle_set_modal_page(&mut self, page_index: usize) -> Result<Vec<AppEffect>, DomainError> {
        let modal = self
            .active_modal
            .as_mut()
            .ok_or_else(|| DomainError::Validation("no active group modal is open".into()))?;
        let max_page = modal.total_pages.saturating_sub(1);
        modal.current_page = page_index.min(max_page);

        Ok(vec![AppEffect::RequestRedraw {
            continuous_animation: true,
        }])
    }

    fn handle_set_modal_filter(&mut self, query: String) -> Result<Vec<AppEffect>, DomainError> {
        let group_id = self
            .active_modal
            .as_ref()
            .ok_or_else(|| DomainError::Validation("no active group modal is open".into()))?
            .group_id;

        let (_, total_pages) = self.page_items_for_group(group_id, 0, Some(&query));
        if let Some(modal) = &mut self.active_modal {
            modal.filter_query = query;
            modal.current_page = 0;
            modal.total_pages = total_pages;
        }

        Ok(vec![AppEffect::RequestRedraw {
            continuous_animation: false,
        }])
    }

    fn handle_close_active_modal(&mut self) -> Vec<AppEffect> {
        if self.active_modal.take().is_some() {
            vec![
                AppEffect::HideFocusOverlay,
                AppEffect::RequestRedraw {
                    continuous_animation: true,
                },
            ]
        } else {
            Vec::new()
        }
    }

    fn handle_launch_app_item(
        &mut self,
        item_id: Uuid,
        run_as_admin: bool,
    ) -> Result<Vec<AppEffect>, DomainError> {
        let (target, group_id) = {
            let item = self
                .items
                .get_mut(&item_id)
                .ok_or_else(|| DomainError::NotFound(format!("app item {item_id} not found")))?;
            item.launch_count = item.launch_count.saturating_add(1);
            item.last_launched_at = Some(Utc::now());
            (
                AppTarget {
                    target_type: item.target_type,
                    path_or_aumid: item.target_path_or_aumid.clone(),
                    arguments: item.launch_arguments.clone(),
                },
                item.group_id,
            )
        };

        let mut effects = vec![
            AppEffect::ExecuteShellTarget {
                item_id,
                target,
                run_as_admin,
            },
            AppEffect::PersistStateAsync,
        ];

        let should_collapse = group_id.is_some_and(|gid| {
            self.active_modal
                .as_ref()
                .is_some_and(|m| m.group_id == gid)
                && self
                    .groups
                    .get(&gid)
                    .is_some_and(|g| g.auto_collapse_on_launch)
        });

        if should_collapse {
            self.active_modal = None;
            effects.push(AppEffect::HideFocusOverlay);
            effects.push(AppEffect::RequestRedraw {
                continuous_animation: true,
            });
        }

        Ok(effects)
    }

    fn handle_rename_group(
        &mut self,
        group_id: Uuid,
        new_title: String,
    ) -> Result<Vec<AppEffect>, DomainError> {
        let group = self
            .groups
            .get(&group_id)
            .ok_or_else(|| DomainError::NotFound(format!("app group {group_id} not found")))?;
        let mut updated = group.clone();
        updated.title = new_title;
        updated.validate()?;
        self.groups.insert(group_id, updated);

        Ok(vec![
            AppEffect::RequestRedraw {
                continuous_animation: false,
            },
            AppEffect::PersistStateAsync,
        ])
    }

    fn handle_delete_app_group(&mut self, group_id: Uuid) -> Result<Vec<AppEffect>, DomainError> {
        if self.groups.remove(&group_id).is_none() {
            return Err(DomainError::NotFound(format!(
                "app group {group_id} not found"
            )));
        }

        self.items.retain(|_, item| item.group_id != Some(group_id));

        let mut effects = Vec::new();
        if self
            .active_modal
            .as_ref()
            .is_some_and(|m| m.group_id == group_id)
        {
            self.active_modal = None;
            effects.push(AppEffect::HideFocusOverlay);
        }
        effects.push(AppEffect::RequestRedraw {
            continuous_animation: true,
        });
        effects.push(AppEffect::PersistStateAsync);
        Ok(effects)
    }

    fn handle_delete_app_item(&mut self, item_id: Uuid) -> Result<Vec<AppEffect>, DomainError> {
        let removed = self
            .items
            .remove(&item_id)
            .ok_or_else(|| DomainError::NotFound(format!("app item {item_id} not found")))?;

        let mut effects = Vec::new();
        if let Some(gid) = removed.group_id {
            effects.extend(self.maybe_dissolve_empty_group(gid));
        }

        effects.push(AppEffect::RequestRedraw {
            continuous_animation: false,
        });
        effects.push(AppEffect::PersistStateAsync);
        Ok(effects)
    }

    fn handle_add_widget(
        &mut self,
        layout_id: Uuid,
        widget_type: WidgetType,
        size_preset: WidgetSizePreset,
        preferred_pos: GridPos,
    ) -> Result<Vec<AppEffect>, DomainError> {
        self.ensure_layout_unlocked()?;

        let layout = self
            .layouts
            .get(&layout_id)
            .ok_or_else(|| DomainError::NotFound(format!("monitor layout {layout_id} not found")))?
            .clone();

        let (col_span, row_span) = size_preset.span();
        let placements = self.placements_for_layout(layout_id);
        let pos = GridSolver::find_nearest_free_slot(
            layout.grid_cols,
            layout.grid_rows,
            &placements,
            preferred_pos,
            GridSpan {
                cols: col_span,
                rows: row_span,
            },
            None,
        )
        .ok_or_else(|| {
            DomainError::Validation("no free grid slot available for new widget".into())
        })?;

        let settings = match widget_type {
            WidgetType::Clock => WidgetSettings::Clock(ClockSettings::default()),
            WidgetType::Calendar => WidgetSettings::Calendar(CalendarSettings::default()),
            WidgetType::Notes => WidgetSettings::Notes(NotesSettings::default()),
            WidgetType::Weather => WidgetSettings::Weather(WeatherSettings::default()),
        };

        let widget_id = Uuid::new_v4();
        let widget = WidgetInstance {
            widget_id,
            layout_id,
            theme_override_id: None,
            widget_type,
            size_preset,
            grid_col: pos.col,
            grid_row: pos.row,
            col_span,
            row_span,
            settings,
        };
        widget.validate()?;
        self.widgets.insert(widget_id, widget);

        let mut effects = vec![
            AppEffect::RequestRedraw {
                continuous_animation: true,
            },
            AppEffect::PersistStateAsync,
        ];
        if widget_type == WidgetType::Weather {
            effects.push(AppEffect::RefreshWeatherAsync { widget_id });
        }
        Ok(effects)
    }

    fn handle_remove_widget(&mut self, widget_id: Uuid) -> Result<Vec<AppEffect>, DomainError> {
        self.ensure_layout_unlocked()?;

        if self.widgets.remove(&widget_id).is_none() {
            return Err(DomainError::NotFound(format!(
                "widget {widget_id} not found"
            )));
        }

        self.notes.retain(|_, n| n.widget_id != widget_id);
        self.calendar_events.retain(|_, e| e.widget_id != widget_id);
        self.weather_caches.remove(&widget_id);

        Ok(vec![
            AppEffect::RequestRedraw {
                continuous_animation: true,
            },
            AppEffect::PersistStateAsync,
        ])
    }

    fn handle_update_widget_settings(
        &mut self,
        widget_id: Uuid,
        settings: WidgetSettings,
    ) -> Result<Vec<AppEffect>, DomainError> {
        let widget = self
            .widgets
            .get(&widget_id)
            .ok_or_else(|| DomainError::NotFound(format!("widget {widget_id} not found")))?;

        let mut updated = widget.clone();
        updated.settings = settings;
        updated.validate()?;

        let is_weather = updated.widget_type == WidgetType::Weather;
        self.widgets.insert(widget_id, updated);

        let mut effects = vec![
            AppEffect::RequestRedraw {
                continuous_animation: false,
            },
            AppEffect::PersistStateAsync,
        ];
        if is_weather {
            effects.push(AppEffect::RefreshWeatherAsync { widget_id });
        }
        Ok(effects)
    }

    fn handle_move_grid_entity(
        &mut self,
        entity: GridEntityId,
        new_pos: GridPos,
    ) -> Result<Vec<AppEffect>, DomainError> {
        self.ensure_layout_unlocked()?;

        let (layout_id, span) = match entity {
            GridEntityId::StandaloneItem(id) => {
                let item = self
                    .items
                    .get(&id)
                    .ok_or_else(|| DomainError::NotFound(format!("app item {id} not found")))?;
                if item.group_id.is_some() {
                    return Err(DomainError::Validation(
                        "cannot move a grouped item on the desktop grid; detach it first".into(),
                    ));
                }
                (item.layout_id, GridSpan { cols: 1, rows: 1 })
            }
            GridEntityId::AppGroup(id) => {
                let group = self
                    .groups
                    .get(&id)
                    .ok_or_else(|| DomainError::NotFound(format!("app group {id} not found")))?;
                (
                    group.layout_id,
                    GridSpan {
                        cols: group.col_span,
                        rows: group.row_span,
                    },
                )
            }
            GridEntityId::Widget(id) => {
                let widget = self
                    .widgets
                    .get(&id)
                    .ok_or_else(|| DomainError::NotFound(format!("widget {id} not found")))?;
                (
                    widget.layout_id,
                    GridSpan {
                        cols: widget.col_span,
                        rows: widget.row_span,
                    },
                )
            }
        };

        let layout = self
            .layouts
            .get(&layout_id)
            .ok_or_else(|| DomainError::NotFound(format!("monitor layout {layout_id} not found")))?
            .clone();

        let placements = self.placements_for_layout(layout_id);
        let resolved = GridSolver::find_nearest_free_slot(
            layout.grid_cols,
            layout.grid_rows,
            &placements,
            new_pos,
            span,
            Some(entity),
        )
        .ok_or_else(|| {
            DomainError::Validation("no free grid slot available for entity move".into())
        })?;

        self.apply_entity_pos(entity, resolved);

        Ok(vec![
            AppEffect::RequestRedraw {
                continuous_animation: true,
            },
            AppEffect::PersistStateAsync,
        ])
    }

    fn apply_entity_pos(&mut self, entity: GridEntityId, pos: GridPos) -> bool {
        match entity {
            GridEntityId::StandaloneItem(id) => {
                if let Some(item) = self.items.get_mut(&id) {
                    let changed = item.grid_col != Some(pos.col) || item.grid_row != Some(pos.row);
                    item.grid_col = Some(pos.col);
                    item.grid_row = Some(pos.row);
                    return changed;
                }
            }
            GridEntityId::AppGroup(id) => {
                if let Some(group) = self.groups.get_mut(&id) {
                    let changed = group.grid_col != pos.col || group.grid_row != pos.row;
                    group.grid_col = pos.col;
                    group.grid_row = pos.row;
                    return changed;
                }
            }
            GridEntityId::Widget(id) => {
                if let Some(widget) = self.widgets.get_mut(&id) {
                    let changed = widget.grid_col != pos.col || widget.grid_row != pos.row;
                    widget.grid_col = pos.col;
                    widget.grid_row = pos.row;
                    return changed;
                }
            }
        }
        false
    }

    fn handle_upsert_note(&mut self, note: NoteEntry) -> Result<Vec<AppEffect>, DomainError> {
        note.validate()?;
        if !self.widgets.contains_key(&note.widget_id) {
            return Err(DomainError::NotFound(format!(
                "owning widget {} not found",
                note.widget_id
            )));
        }
        self.notes.insert(note.note_id, note);
        Ok(vec![
            AppEffect::RequestRedraw {
                continuous_animation: false,
            },
            AppEffect::PersistStateAsync,
        ])
    }

    fn handle_update_note_body(
        &mut self,
        note_id: Uuid,
        markdown_body: String,
    ) -> Result<Vec<AppEffect>, DomainError> {
        let note = self
            .notes
            .get_mut(&note_id)
            .ok_or_else(|| DomainError::NotFound(format!("note {note_id} not found")))?;
        note.markdown_body = markdown_body;
        note.updated_at = Utc::now();
        Ok(vec![
            AppEffect::RequestRedraw {
                continuous_animation: false,
            },
            AppEffect::PersistStateAsync,
        ])
    }

    fn handle_toggle_checklist_line(
        &mut self,
        note_id: Uuid,
        line_index: usize,
    ) -> Result<Vec<AppEffect>, DomainError> {
        let note = self
            .notes
            .get_mut(&note_id)
            .ok_or_else(|| DomainError::NotFound(format!("note {note_id} not found")))?;

        let mut lines: Vec<String> = note.markdown_body.split('\n').map(str::to_string).collect();
        let target_line = lines.get_mut(line_index).ok_or_else(|| {
            DomainError::Validation(format!("checklist line_index {line_index} out of bounds"))
        })?;

        *target_line = toggle_markdown_checkbox(target_line).ok_or_else(|| {
            DomainError::Validation(format!(
                "line {line_index} is not a markdown checklist item"
            ))
        })?;

        note.markdown_body = lines.join("\n");
        note.updated_at = Utc::now();

        Ok(vec![
            AppEffect::RequestRedraw {
                continuous_animation: false,
            },
            AppEffect::PersistStateAsync,
        ])
    }

    fn handle_delete_note(&mut self, note_id: Uuid) -> Result<Vec<AppEffect>, DomainError> {
        if self.notes.remove(&note_id).is_none() {
            return Err(DomainError::NotFound(format!("note {note_id} not found")));
        }
        Ok(vec![
            AppEffect::RequestRedraw {
                continuous_animation: false,
            },
            AppEffect::PersistStateAsync,
        ])
    }

    fn handle_upsert_calendar_event(
        &mut self,
        event: CalendarEvent,
    ) -> Result<Vec<AppEffect>, DomainError> {
        event.validate()?;
        if !self.widgets.contains_key(&event.widget_id) {
            return Err(DomainError::NotFound(format!(
                "owning widget {} not found",
                event.widget_id
            )));
        }
        self.calendar_events.insert(event.event_id, event);
        Ok(vec![
            AppEffect::RequestRedraw {
                continuous_animation: false,
            },
            AppEffect::PersistStateAsync,
        ])
    }

    fn handle_delete_calendar_event(
        &mut self,
        event_id: Uuid,
    ) -> Result<Vec<AppEffect>, DomainError> {
        if self.calendar_events.remove(&event_id).is_none() {
            return Err(DomainError::NotFound(format!(
                "calendar event {event_id} not found"
            )));
        }
        Ok(vec![
            AppEffect::RequestRedraw {
                continuous_animation: false,
            },
            AppEffect::PersistStateAsync,
        ])
    }

    fn handle_update_weather_cache(
        &mut self,
        cache: WeatherCache,
    ) -> Result<Vec<AppEffect>, DomainError> {
        cache.validate()?;
        if !self.widgets.contains_key(&cache.widget_id) {
            return Err(DomainError::NotFound(format!(
                "owning widget {} not found",
                cache.widget_id
            )));
        }
        self.weather_caches.insert(cache.widget_id, cache);
        Ok(vec![
            AppEffect::RequestRedraw {
                continuous_animation: false,
            },
            AppEffect::PersistStateAsync,
        ])
    }

    fn handle_update_glass_theme(
        &mut self,
        target: ThemeTarget,
        config: GlassThemeConfig,
    ) -> Result<Vec<AppEffect>, DomainError> {
        config.validate()?;
        let theme_id = config.theme_id;

        match target {
            ThemeTarget::ProfileDefault(profile_id) => {
                if self.profile.profile_id != profile_id {
                    return Err(DomainError::NotFound(format!(
                        "workspace profile {profile_id} is not the active profile"
                    )));
                }
                self.themes.insert(theme_id, config);
                self.profile.default_theme_id = theme_id;
                self.profile.updated_at = Utc::now();
            }
            ThemeTarget::AppGroupOverride(group_id) => {
                let group = self.groups.get_mut(&group_id).ok_or_else(|| {
                    DomainError::NotFound(format!("app group {group_id} not found"))
                })?;
                self.themes.insert(theme_id, config);
                group.theme_override_id = Some(theme_id);
            }
            ThemeTarget::WidgetOverride(widget_id) => {
                let widget = self.widgets.get_mut(&widget_id).ok_or_else(|| {
                    DomainError::NotFound(format!("widget {widget_id} not found"))
                })?;
                self.themes.insert(theme_id, config);
                widget.theme_override_id = Some(theme_id);
            }
        }

        Ok(vec![
            AppEffect::RequestRedraw {
                continuous_animation: false,
            },
            AppEffect::PersistStateAsync,
        ])
    }

    fn handle_work_area_changed(
        &mut self,
        monitor_device_id: &str,
        rc_work: crate::grid::RectI32,
        dpi: u32,
    ) -> Result<Vec<AppEffect>, DomainError> {
        let Some((layout_id, cell_size_px, old_cols, old_rows)) = self
            .layouts
            .values()
            .find(|l| l.monitor_device_id == monitor_device_id)
            .map(|l| (l.layout_id, l.cell_size_px, l.grid_cols, l.grid_rows))
        else {
            return Ok(Vec::new());
        };

        let metrics = GridMetrics::from_work_area(
            rc_work,
            dpi,
            cell_size_px,
            DEFAULT_OUTER_MARGIN_PX,
            DEFAULT_CELL_GAP_PX,
        )?;
        self.grid_metrics.insert(layout_id, metrics);

        let mut layout_changed = old_cols != metrics.grid_cols || old_rows != metrics.grid_rows;
        if let Some(layout) = self.layouts.get_mut(&layout_id) {
            layout.grid_cols = metrics.grid_cols;
            layout.grid_rows = metrics.grid_rows;
        }

        let placements = self.placements_for_layout(layout_id);
        let needs_reflow = placements.iter().any(|p| {
            !p.rect.is_within(metrics.grid_cols, metrics.grid_rows)
                || !GridSolver::is_rect_free(
                    metrics.grid_cols,
                    metrics.grid_rows,
                    &placements,
                    p.rect,
                    Some(p.entity),
                )
        });

        if needs_reflow {
            let reflowed =
                GridSolver::reflow_placements(metrics.grid_cols, metrics.grid_rows, &placements);
            for (entity, new_pos) in reflowed {
                if self.apply_entity_pos(entity, new_pos) {
                    layout_changed = true;
                }
            }
        }

        let mut effects = vec![AppEffect::RequestRedraw {
            continuous_animation: false,
        }];
        if layout_changed {
            effects.push(AppEffect::PersistStateAsync);
        }
        Ok(effects)
    }

    fn handle_render_suspend_changed(
        &mut self,
        reason: SuspendReason,
        active: bool,
    ) -> Vec<AppEffect> {
        let was_suspended = !self.suspend_reasons.is_empty();
        if active {
            self.suspend_reasons.insert(reason);
        } else {
            self.suspend_reasons.remove(&reason);
        }
        let is_suspended = !self.suspend_reasons.is_empty();

        match was_suspended.cmp(&is_suspended) {
            Ordering::Equal => Vec::new(),
            Ordering::Less | Ordering::Greater => {
                vec![AppEffect::SetRenderSuspended {
                    suspended: is_suspended,
                }]
            }
        }
    }
}

fn toggle_markdown_checkbox(line: &str) -> Option<String> {
    let trimmed_start_len = line.len() - line.trim_start_matches([' ', '\t']).len();
    let indent = &line[..trimmed_start_len];
    let rest = &line[trimmed_start_len..];

    let (marker, after_marker) = if let Some(r) = rest.strip_prefix("- ") {
        ("- ", r)
    } else {
        let r = rest.strip_prefix("* ")?;
        ("* ", r)
    };

    if let Some(tail) = after_marker.strip_prefix("[ ] ") {
        Some(format!("{indent}{marker}[x] {tail}"))
    } else {
        after_marker
            .strip_prefix("[x] ")
            .or_else(|| after_marker.strip_prefix("[X] "))
            .map(|tail| format!("{indent}{marker}[ ] {tail}"))
    }
}

fn query_uuids(
    conn: &rusqlite::Connection,
    sql: &str,
    parent_id: Uuid,
) -> Result<Vec<Uuid>, DomainError> {
    let mut stmt = conn.prepare(sql)?;
    let mut rows = stmt.query(params![parent_id.to_string()])?;
    let mut ids = Vec::new();
    while let Some(row) = rows.next()? {
        let raw: String = row.get(0)?;
        let id = Uuid::parse_str(&raw)
            .map_err(|err| DomainError::Storage(format!("invalid UUID in DB: {err}")))?;
        ids.push(id);
    }
    Ok(ids)
}
