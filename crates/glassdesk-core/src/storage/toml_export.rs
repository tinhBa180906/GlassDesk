//! Versioned atomic TOML profile export and transactional import.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::DomainError;
use crate::models::{
    AppGroup, AppItem, CalendarEvent, CalendarEventSource, GlassThemeConfig, MonitorLayout,
    NoteEntry, WidgetInstance, WidgetSettings, WorkspaceProfile,
};
use crate::storage::db::Database;
use crate::storage::repo;

/// Supported schema version for exported `.toml` profile snapshots.
pub const PROFILE_EXPORT_SCHEMA_VERSION: u32 = 1;

/// Portable, human-readable TOML snapshot of a complete GlassDesk [`WorkspaceProfile`].
///
/// Transient [`crate::models::WeatherCache`] rows and read-only [`CalendarEventSource::IcsImport`]
/// events are intentionally excluded for privacy and reproducibility.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileExportSnapshot {
    /// Snapshot format version (must equal [`PROFILE_EXPORT_SCHEMA_VERSION`]).
    pub schema_version: u32,
    /// UTC timestamp when this snapshot was generated.
    pub exported_at: DateTime<Utc>,
    /// Root workspace profile metadata.
    pub profile: WorkspaceProfile,
    /// All Liquid Glass theme presets referenced by this profile, its groups, or its widgets.
    #[serde(default)]
    pub themes: Vec<GlassThemeConfig>,
    /// Per-monitor grid layouts belonging to this profile.
    #[serde(default)]
    pub layouts: Vec<MonitorLayout>,
    /// Application group containers across all layouts in this profile.
    #[serde(default)]
    pub groups: Vec<AppGroup>,
    /// Standalone and grouped application shortcuts across all layouts in this profile.
    #[serde(default)]
    pub items: Vec<AppItem>,
    /// Placed desktop widgets across all layouts in this profile.
    #[serde(default)]
    pub widgets: Vec<WidgetInstance>,
    /// Markdown note entries owned by Notes widgets in this profile.
    #[serde(default)]
    pub notes: Vec<NoteEntry>,
    /// Locally created calendar events owned by Calendar widgets (excludes `IcsImport`).
    #[serde(default)]
    pub local_calendar_events: Vec<CalendarEvent>,
}

impl ProfileExportSnapshot {
    /// Validates the snapshot schema version, every contained entity, and internal foreign-key consistency.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if the schema version is unsupported, any entity fails
    /// validation, or internal references are dangling.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.schema_version != PROFILE_EXPORT_SCHEMA_VERSION {
            return Err(DomainError::Validation(format!(
                "unsupported profile snapshot schema_version: {} (expected {PROFILE_EXPORT_SCHEMA_VERSION})",
                self.schema_version
            )));
        }

        self.profile.validate()?;

        let mut theme_ids = HashSet::with_capacity(self.themes.len());
        for theme in &self.themes {
            theme.validate()?;
            theme_ids.insert(theme.theme_id);
        }

        if !theme_ids.contains(&self.profile.default_theme_id) {
            return Err(DomainError::Validation(
                "snapshot is missing the profile's default_theme_id in themes".into(),
            ));
        }

        let mut layout_ids = HashSet::with_capacity(self.layouts.len());
        for layout in &self.layouts {
            layout.validate()?;
            if layout.profile_id != self.profile.profile_id {
                return Err(DomainError::Validation(
                    "snapshot monitor layout references a different profile_id".into(),
                ));
            }
            layout_ids.insert(layout.layout_id);
        }

        let mut group_ids = HashSet::with_capacity(self.groups.len());
        for group in &self.groups {
            group.validate()?;
            if !layout_ids.contains(&group.layout_id) {
                return Err(DomainError::Validation(
                    "snapshot app group references an unknown layout_id".into(),
                ));
            }
            if let Some(tid) = group.theme_override_id
                && !theme_ids.contains(&tid)
            {
                return Err(DomainError::Validation(
                    "snapshot app group references an unknown theme_override_id".into(),
                ));
            }
            group_ids.insert(group.group_id);
        }

        for item in &self.items {
            item.validate()?;
            if !layout_ids.contains(&item.layout_id) {
                return Err(DomainError::Validation(
                    "snapshot app item references an unknown layout_id".into(),
                ));
            }
            if let Some(gid) = item.group_id
                && !group_ids.contains(&gid)
            {
                return Err(DomainError::Validation(
                    "snapshot app item references an unknown group_id".into(),
                ));
            }
        }

        let mut widget_ids = HashSet::with_capacity(self.widgets.len());
        for widget in &self.widgets {
            widget.validate()?;
            if !layout_ids.contains(&widget.layout_id) {
                return Err(DomainError::Validation(
                    "snapshot widget references an unknown layout_id".into(),
                ));
            }
            if let Some(tid) = widget.theme_override_id
                && !theme_ids.contains(&tid)
            {
                return Err(DomainError::Validation(
                    "snapshot widget references an unknown theme_override_id".into(),
                ));
            }
            widget_ids.insert(widget.widget_id);
        }

        for note in &self.notes {
            note.validate()?;
            if !widget_ids.contains(&note.widget_id) {
                return Err(DomainError::Validation(
                    "snapshot note references an unknown widget_id".into(),
                ));
            }
        }

        for event in &self.local_calendar_events {
            event.validate()?;
            if event.source_type != CalendarEventSource::Local {
                return Err(DomainError::Validation(
                    "snapshot local_calendar_events must only contain Local events".into(),
                ));
            }
            if !widget_ids.contains(&event.widget_id) {
                return Err(DomainError::Validation(
                    "snapshot calendar event references an unknown widget_id".into(),
                ));
            }
        }

        Ok(())
    }
}

/// Exports a complete [`WorkspaceProfile`] and its owned multi-monitor entities to a TOML file
/// using an atomic sibling-temp-file + `sync_all` + `rename` write sequence.
///
/// Transient `WEATHER_CACHE` rows and `IcsImport` calendar events are excluded.
///
/// # Errors
/// Returns [`DomainError::NotFound`] if `profile_id` does not exist, [`DomainError::Config`]
/// if TOML serialization fails, or [`DomainError::Io`] / [`DomainError::Storage`] on I/O or DB errors.
pub fn export_profile_to_toml(
    db: &Database,
    profile_id: Uuid,
    dest_path: &Path,
) -> Result<(), DomainError> {
    let profile = db.get_profile(profile_id)?.ok_or_else(|| {
        DomainError::NotFound(format!("workspace profile {profile_id} not found"))
    })?;

    let layouts = db.list_monitor_layouts_for_profile(profile_id)?;
    let mut theme_id_set = BTreeSet::new();
    theme_id_set.insert(profile.default_theme_id);

    let mut groups = Vec::new();
    let mut items = Vec::new();
    let mut widgets = Vec::new();
    let mut notes = Vec::new();
    let mut local_calendar_events = Vec::new();

    for layout in &layouts {
        let layout_groups = db.list_app_groups_for_layout(layout.layout_id)?;
        for group in &layout_groups {
            if let Some(tid) = group.theme_override_id {
                theme_id_set.insert(tid);
            }
            let group_items = db.list_items_for_group(group.group_id)?;
            items.extend(group_items);
        }
        groups.extend(layout_groups);

        let standalone_items = db.list_standalone_items_for_layout(layout.layout_id)?;
        items.extend(standalone_items);

        let layout_widgets = db.list_widgets_for_layout(layout.layout_id)?;
        for widget in &layout_widgets {
            if let Some(tid) = widget.theme_override_id {
                theme_id_set.insert(tid);
            }
            notes.extend(db.list_notes_for_widget(widget.widget_id)?);
            local_calendar_events.extend(db.list_local_events_for_widget(widget.widget_id)?);
        }
        widgets.extend(layout_widgets);
    }

    let mut themes = Vec::with_capacity(theme_id_set.len());
    for tid in theme_id_set {
        let theme = db
            .get_theme(tid)?
            .ok_or_else(|| DomainError::NotFound(format!("referenced theme {tid} not found")))?;
        themes.push(theme);
    }

    let snapshot = ProfileExportSnapshot {
        schema_version: PROFILE_EXPORT_SCHEMA_VERSION,
        exported_at: Utc::now(),
        profile,
        themes,
        layouts,
        groups,
        items,
        widgets,
        notes,
        local_calendar_events,
    };

    let serialized = toml::to_string_pretty(&snapshot)?;
    write_file_atomically(dest_path, serialized.as_bytes())
}

/// Imports a [`ProfileExportSnapshot`] from `src_path` into `db` inside a single SQLite transaction.
///
/// All entities and schema invariants are validated BEFORE any database write begins.
/// If the snapshot's profile ID (or any referenced theme ID) already exists in `db`,
/// colliding UUIDs are cleanly remapped so importing never overwrites or corrupts existing profiles.
///
/// Returns the imported [`WorkspaceProfile`] `profile_id`.
///
/// # Errors
/// Returns [`DomainError::Io`] if the file cannot be read, [`DomainError::Config`] if TOML
/// parsing fails, [`DomainError::Validation`] if any invariant fails, or [`DomainError::Storage`]
/// on database transaction errors.
pub fn import_profile_from_toml(db: &Database, src_path: &Path) -> Result<Uuid, DomainError> {
    let raw = fs::read_to_string(src_path)?;
    let mut snapshot: ProfileExportSnapshot = toml::from_str(&raw)?;
    snapshot.validate()?;

    let needs_profile_remap = db.get_profile(snapshot.profile.profile_id)?.is_some();
    let has_active_profile = db.get_active_profile()?.is_some();

    // Remap any colliding theme IDs so existing themes are never mutated by an import.
    let mut theme_map: HashMap<Uuid, Uuid> = HashMap::with_capacity(snapshot.themes.len());
    for theme in &mut snapshot.themes {
        let old_id = theme.theme_id;
        let new_id = if db.get_theme(old_id)?.is_some() {
            Uuid::new_v4()
        } else {
            old_id
        };
        theme.theme_id = new_id;
        theme_map.insert(old_id, new_id);
    }

    let remap_theme = |old_id: Uuid| -> Uuid { theme_map.get(&old_id).copied().unwrap_or(old_id) };

    if has_active_profile {
        snapshot.profile.is_active = false;
    }

    if needs_profile_remap {
        remap_owned_ids(&mut snapshot);
    }

    snapshot.profile.default_theme_id = remap_theme(snapshot.profile.default_theme_id);
    for group in &mut snapshot.groups {
        group.theme_override_id = group.theme_override_id.map(remap_theme);
    }
    for widget in &mut snapshot.widgets {
        widget.theme_override_id = widget.theme_override_id.map(remap_theme);
    }

    let imported_profile_id = snapshot.profile.profile_id;

    let tx = db.conn().unchecked_transaction()?;
    for theme in &snapshot.themes {
        repo::upsert_theme_conn(&tx, theme)?;
    }
    repo::upsert_profile_conn(&tx, &snapshot.profile)?;
    for layout in &snapshot.layouts {
        repo::upsert_monitor_layout_conn(&tx, layout)?;
    }
    for group in &snapshot.groups {
        repo::upsert_app_group_conn(&tx, group)?;
    }
    for item in &snapshot.items {
        repo::upsert_app_item_conn(&tx, item)?;
    }
    for widget in &snapshot.widgets {
        repo::upsert_widget_conn(&tx, widget)?;
    }
    for note in &snapshot.notes {
        repo::upsert_note_conn(&tx, note)?;
    }
    for event in &snapshot.local_calendar_events {
        repo::upsert_calendar_event_conn(&tx, event)?;
    }
    tx.commit()?;

    Ok(imported_profile_id)
}

fn remap_owned_ids(snapshot: &mut ProfileExportSnapshot) {
    let new_profile_id = Uuid::new_v4();
    snapshot.profile.profile_id = new_profile_id;

    let mut layout_map = HashMap::with_capacity(snapshot.layouts.len());
    for layout in &mut snapshot.layouts {
        let new_id = Uuid::new_v4();
        layout_map.insert(layout.layout_id, new_id);
        layout.layout_id = new_id;
        layout.profile_id = new_profile_id;
    }

    let mut group_map = HashMap::with_capacity(snapshot.groups.len());
    for group in &mut snapshot.groups {
        let new_id = Uuid::new_v4();
        group_map.insert(group.group_id, new_id);
        group.group_id = new_id;
        if let Some(&mapped_layout) = layout_map.get(&group.layout_id) {
            group.layout_id = mapped_layout;
        }
    }

    for item in &mut snapshot.items {
        item.item_id = Uuid::new_v4();
        if let Some(&mapped_layout) = layout_map.get(&item.layout_id) {
            item.layout_id = mapped_layout;
        }
        if let Some(old_gid) = item.group_id
            && let Some(&mapped_group) = group_map.get(&old_gid)
        {
            item.group_id = Some(mapped_group);
        }
    }

    let mut widget_map = HashMap::with_capacity(snapshot.widgets.len());
    for widget in &mut snapshot.widgets {
        let new_id = Uuid::new_v4();
        widget_map.insert(widget.widget_id, new_id);
        widget.widget_id = new_id;
        if let Some(&mapped_layout) = layout_map.get(&widget.layout_id) {
            widget.layout_id = mapped_layout;
        }
    }

    let mut note_map = HashMap::with_capacity(snapshot.notes.len());
    for note in &mut snapshot.notes {
        let new_id = Uuid::new_v4();
        note_map.insert(note.note_id, new_id);
        note.note_id = new_id;
        if let Some(&mapped_widget) = widget_map.get(&note.widget_id) {
            note.widget_id = mapped_widget;
        }
    }

    for widget in &mut snapshot.widgets {
        if let WidgetSettings::Notes(ref mut notes_settings) = widget.settings
            && let Some(old_active) = notes_settings.active_note_id
            && let Some(&mapped_note) = note_map.get(&old_active)
        {
            notes_settings.active_note_id = Some(mapped_note);
        }
    }

    for event in &mut snapshot.local_calendar_events {
        event.event_id = Uuid::new_v4();
        if let Some(&mapped_widget) = widget_map.get(&event.widget_id) {
            event.widget_id = mapped_widget;
        }
    }
}

fn build_sibling_temp_path(dest_path: &Path) -> Result<PathBuf, DomainError> {
    let file_name = dest_path
        .file_name()
        .ok_or_else(|| DomainError::InvalidPath("destination path has no file name".into()))?;
    let tmp_name = format!("{}.tmp.{}", file_name.to_string_lossy(), Uuid::new_v4());
    Ok(dest_path.with_file_name(tmp_name))
}

fn write_file_atomically(dest_path: &Path, bytes: &[u8]) -> Result<(), DomainError> {
    if let Some(parent) = dest_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let tmp_path = build_sibling_temp_path(dest_path)?;
    let write_result = (|| -> Result<(), DomainError> {
        let mut file = File::create(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, dest_path)?;
        Ok(())
    })();

    if write_result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }

    write_result
}
