//! Versioned, validated, atomic JSON workspace backup export & transactional restore (`WP-4.3`).
//!
//! 100% Safe Rust. Exports all persistent workspace state via sibling temp-file write +
//! `File::sync_all()` + atomic replace, and validates size (`<= 16 MB`), `schema_version`,
//! entity invariants, and foreign-key integrity BEFORE touching SQLite WAL.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::DomainError;
use crate::models::{
    AppGroup, AppItem, CalendarEvent, GlassThemeConfig, MonitorLayout, NoteEntry, WidgetInstance,
    WorkspaceProfile,
};
use crate::state::WorkspaceStateStore;
use crate::storage::db::Database;
use crate::storage::repo;

/// Supported schema version for GlassDesk JSON workspace backups.
pub const BACKUP_SCHEMA_VERSION: u32 = 1;

/// Maximum permitted JSON backup file size (`16 MB`).
pub const MAX_BACKUP_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// Versioned JSON backup snapshot of all persistent GlassDesk workspace state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceBackupFile {
    /// Backup format version (must equal [`BACKUP_SCHEMA_VERSION`]).
    pub schema_version: u32,
    /// GlassDesk package version that produced this backup.
    pub app_version: String,
    /// UTC timestamp when the backup was exported.
    pub exported_at_utc: DateTime<Utc>,
    /// Active profile identifier at export time.
    pub active_profile_id: Option<Uuid>,
    /// Exported workspace profiles.
    #[serde(default)]
    pub profiles: Vec<WorkspaceProfile>,
    /// Exported Liquid Glass theme presets.
    #[serde(default)]
    pub themes: Vec<GlassThemeConfig>,
    /// Exported per-monitor grid layouts.
    #[serde(default)]
    pub layouts: Vec<MonitorLayout>,
    /// Exported application groups (`ClassicFolder` / `AppLibraryTile`).
    #[serde(default)]
    pub groups: Vec<AppGroup>,
    /// Exported standalone and grouped application shortcuts.
    #[serde(default)]
    pub items: Vec<AppItem>,
    /// Exported widget instances (`Clock`, `Calendar`, `Notes`, `Weather`).
    #[serde(default)]
    pub widgets: Vec<WidgetInstance>,
    /// Exported Notes widget markdown entries.
    #[serde(default)]
    pub notes: Vec<NoteEntry>,
    /// Exported Calendar widget events.
    #[serde(default)]
    pub calendar_events: Vec<CalendarEvent>,
}

/// Summary returned by [`export_workspace_backup_to_file`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceBackupSummary {
    /// Destination backup file path.
    pub path: PathBuf,
    /// Total JSON bytes written atomically.
    pub bytes_written: usize,
    /// Number of profiles exported.
    pub profiles_count: usize,
    /// Number of themes exported.
    pub themes_count: usize,
    /// Number of monitor layouts exported.
    pub layouts_count: usize,
    /// Number of app groups exported.
    pub groups_count: usize,
    /// Number of app items exported.
    pub items_count: usize,
    /// Number of widgets exported.
    pub widgets_count: usize,
    /// Number of notes exported.
    pub notes_count: usize,
    /// Number of calendar events exported.
    pub calendar_events_count: usize,
}

/// Report returned by [`import_workspace_backup_from_file`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceBackupRestoreReport {
    /// Source backup file imported.
    pub source_path: PathBuf,
    /// Path of the automatic pre-restore safety snapshot, if `pre_restore_backup_dir` was supplied.
    pub pre_restore_backup_path: Option<PathBuf>,
    /// Active profile identifier restored into `WorkspaceStateStore` and SQLite WAL.
    pub active_profile_id: Uuid,
    /// Number of profiles restored.
    pub profiles_restored: usize,
    /// Number of themes restored.
    pub themes_restored: usize,
    /// Number of monitor layouts restored.
    pub layouts_restored: usize,
    /// Number of app groups restored.
    pub groups_restored: usize,
    /// Number of app items restored.
    pub items_restored: usize,
    /// Number of widgets restored.
    pub widgets_restored: usize,
    /// Number of notes restored.
    pub notes_restored: usize,
    /// Number of calendar events restored.
    pub calendar_events_restored: usize,
}

/// Builds a [`WorkspaceBackupFile`] snapshot from `store` at `exported_at_utc`.
#[must_use]
pub fn build_workspace_backup(
    store: &WorkspaceStateStore,
    exported_at_utc: DateTime<Utc>,
) -> WorkspaceBackupFile {
    WorkspaceBackupFile {
        schema_version: BACKUP_SCHEMA_VERSION,
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        exported_at_utc,
        active_profile_id: Some(store.profile.profile_id),
        profiles: vec![store.profile.clone()],
        themes: store.themes.values().cloned().collect(),
        layouts: store.layouts.values().cloned().collect(),
        groups: store.groups.values().cloned().collect(),
        items: store.items.values().cloned().collect(),
        widgets: store.widgets.values().cloned().collect(),
        notes: store.notes.values().cloned().collect(),
        calendar_events: store.calendar_events.values().cloned().collect(),
    }
}

/// Validates `backup` schema version, all domain models, and foreign-key integrity.
///
/// # Errors
/// Returns [`DomainError::Validation`] if `schema_version` is unsupported, `profiles` is empty,
/// any model fails `.validate()`, or any foreign reference is dangling.
pub fn validate_workspace_backup(backup: &WorkspaceBackupFile) -> Result<(), DomainError> {
    if backup.schema_version != BACKUP_SCHEMA_VERSION {
        return Err(DomainError::Validation(format!(
            "unsupported backup schema_version: {} (expected {BACKUP_SCHEMA_VERSION})",
            backup.schema_version
        )));
    }
    if backup.profiles.is_empty() {
        return Err(DomainError::Validation(
            "backup file must contain at least one workspace profile".into(),
        ));
    }

    let mut theme_ids = HashSet::with_capacity(backup.themes.len());
    for theme in &backup.themes {
        theme.validate()?;
        theme_ids.insert(theme.theme_id);
    }

    let mut profile_ids = HashSet::with_capacity(backup.profiles.len());
    for profile in &backup.profiles {
        profile.validate()?;
        if !theme_ids.contains(&profile.default_theme_id) {
            return Err(DomainError::Validation(format!(
                "profile '{}' references missing default_theme_id {}",
                profile.name, profile.default_theme_id
            )));
        }
        profile_ids.insert(profile.profile_id);
    }

    if let Some(active_id) = backup.active_profile_id
        && !profile_ids.contains(&active_id)
    {
        return Err(DomainError::Validation(format!(
            "active_profile_id {active_id} is missing from backup profiles"
        )));
    }

    let mut layout_ids = HashSet::with_capacity(backup.layouts.len());
    for layout in &backup.layouts {
        layout.validate()?;
        if !profile_ids.contains(&layout.profile_id) {
            return Err(DomainError::Validation(format!(
                "layout {} references missing profile_id {}",
                layout.layout_id, layout.profile_id
            )));
        }
        layout_ids.insert(layout.layout_id);
    }

    let mut group_ids = HashSet::with_capacity(backup.groups.len());
    for group in &backup.groups {
        group.validate()?;
        if !layout_ids.contains(&group.layout_id) {
            return Err(DomainError::Validation(format!(
                "group '{}' references missing layout_id {}",
                group.title, group.layout_id
            )));
        }
        if let Some(tid) = group.theme_override_id
            && !theme_ids.contains(&tid)
        {
            return Err(DomainError::Validation(format!(
                "group '{}' references missing theme_override_id {tid}",
                group.title
            )));
        }
        group_ids.insert(group.group_id);
    }

    for item in &backup.items {
        item.validate()?;
        if !layout_ids.contains(&item.layout_id) {
            return Err(DomainError::Validation(format!(
                "item '{}' references missing layout_id {}",
                item.label, item.layout_id
            )));
        }
        if let Some(gid) = item.group_id
            && !group_ids.contains(&gid)
        {
            return Err(DomainError::Validation(format!(
                "item '{}' references missing group_id {gid}",
                item.label
            )));
        }
    }

    let mut widget_ids = HashSet::with_capacity(backup.widgets.len());
    for widget in &backup.widgets {
        widget.validate()?;
        if !layout_ids.contains(&widget.layout_id) {
            return Err(DomainError::Validation(format!(
                "widget {} references missing layout_id {}",
                widget.widget_id, widget.layout_id
            )));
        }
        if let Some(tid) = widget.theme_override_id
            && !theme_ids.contains(&tid)
        {
            return Err(DomainError::Validation(format!(
                "widget {} references missing theme_override_id {tid}",
                widget.widget_id
            )));
        }
        widget_ids.insert(widget.widget_id);
    }

    for note in &backup.notes {
        note.validate()?;
        if !widget_ids.contains(&note.widget_id) {
            return Err(DomainError::Validation(format!(
                "note '{}' references missing widget_id {}",
                note.title, note.widget_id
            )));
        }
    }

    for ev in &backup.calendar_events {
        ev.validate()?;
        if !widget_ids.contains(&ev.widget_id) {
            return Err(DomainError::Validation(format!(
                "calendar event '{}' references missing widget_id {}",
                ev.title, ev.widget_id
            )));
        }
    }

    Ok(())
}

/// Atomically writes `json_bytes` to `target_path` via sibling temp file + `sync_all()` + replace.
///
/// # Errors
/// Returns [`DomainError::InvalidPath`] or [`DomainError::Io`] if writing or replacing fails.
pub fn write_atomic_json_file(target_path: &Path, json_bytes: &[u8]) -> Result<(), DomainError> {
    if let Some(parent) = target_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let file_name = target_path
        .file_name()
        .ok_or_else(|| DomainError::InvalidPath("backup destination has no file name".into()))?;
    let tmp_name = format!(
        "{}.tmp.{}.{}",
        file_name.to_string_lossy(),
        std::process::id(),
        Uuid::new_v4()
    );
    let tmp_path = target_path.with_file_name(tmp_name);

    let write_res = (|| -> Result<(), DomainError> {
        let mut file = File::create(&tmp_path)?;
        file.write_all(json_bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, target_path)?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

/// Exports `store` as a validated, pretty-printed atomic JSON backup at `target_path`.
///
/// # Errors
/// Returns [`DomainError`] if validation, JSON serialization, or atomic file write fails.
pub fn export_workspace_backup_to_file(
    store: &WorkspaceStateStore,
    target_path: &Path,
    exported_at_utc: DateTime<Utc>,
) -> Result<WorkspaceBackupSummary, DomainError> {
    let backup = build_workspace_backup(store, exported_at_utc);
    validate_workspace_backup(&backup)?;
    let json_bytes = serde_json::to_vec_pretty(&backup)?;
    write_atomic_json_file(target_path, &json_bytes)?;

    Ok(WorkspaceBackupSummary {
        path: target_path.to_path_buf(),
        bytes_written: json_bytes.len(),
        profiles_count: backup.profiles.len(),
        themes_count: backup.themes.len(),
        layouts_count: backup.layouts.len(),
        groups_count: backup.groups.len(),
        items_count: backup.items.len(),
        widgets_count: backup.widgets.len(),
        notes_count: backup.notes.len(),
        calendar_events_count: backup.calendar_events.len(),
    })
}

/// Reads and strictly validates a JSON backup file (enforcing [`MAX_BACKUP_FILE_BYTES`]).
///
/// # Errors
/// Returns [`DomainError`] if the file exceeds `16 MB`, contains invalid JSON, or fails validation.
pub fn parse_and_validate_backup_file(
    source_path: &Path,
) -> Result<WorkspaceBackupFile, DomainError> {
    let meta = fs::metadata(source_path)?;
    if meta.len() > MAX_BACKUP_FILE_BYTES {
        return Err(DomainError::Validation(format!(
            "backup file exceeds maximum size of {MAX_BACKUP_FILE_BYTES} bytes (got {} bytes)",
            meta.len()
        )));
    }

    let bytes = fs::read(source_path)?;
    let backup: WorkspaceBackupFile = serde_json::from_slice(&bytes)?;
    validate_workspace_backup(&backup)?;
    Ok(backup)
}

/// Imports a validated JSON backup from `source_path` into `db` and reloads `store`.
///
/// Validates the backup BEFORE mutating `store` or `db`, optionally writes an automatic
/// pre-restore safety snapshot inside `pre_restore_backup_dir`, and restores all rows inside a
/// single SQLite WAL transaction.
///
/// # Errors
/// Returns [`DomainError`] if parsing/validation fails, pre-restore snapshot fails, or the
/// SQLite WAL transaction fails.
pub fn import_workspace_backup_from_file(
    store: &mut WorkspaceStateStore,
    db: &Database,
    source_path: &Path,
    pre_restore_backup_dir: Option<&Path>,
    now_utc: DateTime<Utc>,
) -> Result<WorkspaceBackupRestoreReport, DomainError> {
    // 1. Parse and validate BEFORE touching current store or SQLite WAL.
    let backup = parse_and_validate_backup_file(source_path)?;

    let active_profile_id = backup
        .active_profile_id
        .or_else(|| {
            backup
                .profiles
                .iter()
                .find(|p| p.is_active)
                .map(|p| p.profile_id)
        })
        .or_else(|| backup.profiles.first().map(|p| p.profile_id))
        .ok_or_else(|| DomainError::Validation("backup has no active profile".into()))?;

    // 2. Write automatic pre-restore safety snapshot if requested.
    let pre_restore_backup_path = if let Some(dir) = pre_restore_backup_dir {
        let filename = format!("pre-restore-{}.json", now_utc.format("%Y%m%d-%H%M%S"));
        let snapshot_path = dir.join(filename);
        let _ = export_workspace_backup_to_file(store, &snapshot_path, now_utc)?;
        Some(snapshot_path)
    } else {
        None
    };

    // 3. Replace SQLite WAL contents atomically in a single transaction.
    let tx = db.conn().unchecked_transaction()?;
    tx.execute("DELETE FROM CALENDAR_EVENT", [])?;
    tx.execute("DELETE FROM NOTE_ENTRY", [])?;
    tx.execute("DELETE FROM WEATHER_CACHE", [])?;
    tx.execute("DELETE FROM WIDGET_INSTANCE", [])?;
    tx.execute("DELETE FROM APP_ITEM", [])?;
    tx.execute("DELETE FROM APP_GROUP", [])?;
    tx.execute("DELETE FROM MONITOR_LAYOUT", [])?;
    tx.execute("DELETE FROM WORKSPACE_PROFILE", [])?;
    tx.execute("DELETE FROM GLASS_THEME_CONFIG", [])?;

    for theme in &backup.themes {
        repo::upsert_theme_conn(&tx, theme)?;
    }
    for profile in &backup.profiles {
        let mut p = profile.clone();
        p.is_active = p.profile_id == active_profile_id;
        repo::upsert_profile_conn(&tx, &p)?;
    }
    for layout in &backup.layouts {
        repo::upsert_monitor_layout_conn(&tx, layout)?;
    }
    for group in &backup.groups {
        repo::upsert_app_group_conn(&tx, group)?;
    }
    for item in &backup.items {
        repo::upsert_app_item_conn(&tx, item)?;
    }
    for widget in &backup.widgets {
        repo::upsert_widget_conn(&tx, widget)?;
    }
    for note in &backup.notes {
        repo::upsert_note_conn(&tx, note)?;
    }
    for ev in &backup.calendar_events {
        repo::upsert_calendar_event_conn(&tx, ev)?;
    }
    tx.commit()?;

    // 4. Reload WorkspaceStateStore cleanly from the restored WAL database.
    let preserved_metrics = store.grid_metrics.clone();
    let mut restored = WorkspaceStateStore::load_profile_from_db(db, active_profile_id)?;
    for (lid, metrics) in preserved_metrics {
        if restored.layouts.contains_key(&lid) {
            restored.grid_metrics.insert(lid, metrics);
        }
    }
    *store = restored;

    Ok(WorkspaceBackupRestoreReport {
        source_path: source_path.to_path_buf(),
        pre_restore_backup_path,
        active_profile_id,
        profiles_restored: backup.profiles.len(),
        themes_restored: backup.themes.len(),
        layouts_restored: backup.layouts.len(),
        groups_restored: backup.groups.len(),
        items_restored: backup.items.len(),
        widgets_restored: backup.widgets.len(),
        notes_restored: backup.notes.len(),
        calendar_events_restored: backup.calendar_events.len(),
    })
}
