//! Repository CRUD operations across all 9 ERD v2.1 SQLite tables.

use chrono::{DateTime, NaiveDate, NaiveTime, Utc};
use rusqlite::{Connection, OptionalExtension, Row, params};
use uuid::Uuid;

use crate::DomainError;
use crate::models::{
    AppGroup, AppItem, AppTargetType, CalendarEvent, CalendarEventSource, GlassThemeConfig,
    GroupDisplayStyle, ItemsPerPage, MonitorLayout, NoteEntry, TemperatureUnit, WeatherCache,
    WidgetInstance, WidgetSettings, WidgetSizePreset, WidgetType, WorkspaceProfile,
};
use crate::storage::db::Database;

// ---------------------------------------------------------------------------
// Parsing & conversion helpers
// ---------------------------------------------------------------------------

fn parse_uuid(raw: &str, field: &str) -> Result<Uuid, DomainError> {
    Uuid::parse_str(raw)
        .map_err(|err| DomainError::Storage(format!("invalid UUID in column '{field}': {err}")))
}

fn parse_opt_uuid(raw: Option<String>, field: &str) -> Result<Option<Uuid>, DomainError> {
    raw.map(|s| parse_uuid(&s, field)).transpose()
}

fn parse_datetime(raw: &str, field: &str) -> Result<DateTime<Utc>, DomainError> {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|err| {
            DomainError::Storage(format!("invalid RFC3339 timestamp in '{field}': {err}"))
        })
}

fn parse_opt_datetime(
    raw: Option<String>,
    field: &str,
) -> Result<Option<DateTime<Utc>>, DomainError> {
    raw.map(|s| parse_datetime(&s, field)).transpose()
}

fn parse_date(raw: &str, field: &str) -> Result<NaiveDate, DomainError> {
    NaiveDate::parse_from_str(raw, "%Y-%m-%d")
        .map_err(|err| DomainError::Storage(format!("invalid YYYY-MM-DD date in '{field}': {err}")))
}

fn parse_opt_time(raw: Option<String>, field: &str) -> Result<Option<NaiveTime>, DomainError> {
    raw.map(|s| {
        NaiveTime::parse_from_str(&s, "%H:%M")
            .map_err(|err| DomainError::Storage(format!("invalid HH:MM time in '{field}': {err}")))
    })
    .transpose()
}

fn to_u16(val: i64, field: &str) -> Result<u16, DomainError> {
    u16::try_from(val)
        .map_err(|_| DomainError::Storage(format!("out-of-range u16 value in '{field}': {val}")))
}

fn to_opt_u16(val: Option<i64>, field: &str) -> Result<Option<u16>, DomainError> {
    val.map(|v| to_u16(v, field)).transpose()
}

fn to_u32(val: i64, field: &str) -> Result<u32, DomainError> {
    u32::try_from(val)
        .map_err(|_| DomainError::Storage(format!("out-of-range u32 value in '{field}': {val}")))
}

fn to_u64(val: i64, field: &str) -> Result<u64, DomainError> {
    u64::try_from(val)
        .map_err(|_| DomainError::Storage(format!("out-of-range u64 value in '{field}': {val}")))
}

fn to_u8(val: i64, field: &str) -> Result<u8, DomainError> {
    u8::try_from(val)
        .map_err(|_| DomainError::Storage(format!("out-of-range u8 value in '{field}': {val}")))
}

fn to_f32(val: f64, field: &str) -> Result<f32, DomainError> {
    let f = val as f32;
    if !f.is_finite() {
        return Err(DomainError::Storage(format!(
            "non-finite f32 value in '{field}'"
        )));
    }
    Ok(f)
}

const fn bool_to_int(value: bool) -> i64 {
    if value { 1 } else { 0 }
}

const fn int_to_bool(value: i64) -> bool {
    value != 0
}

// ---------------------------------------------------------------------------
// Row mappers
// ---------------------------------------------------------------------------

fn row_to_theme(row: &Row<'_>) -> Result<GlassThemeConfig, DomainError> {
    let theme_id_s: String = row.get(0)?;
    let theme_name: String = row.get(1)?;
    let blur_radius: f64 = row.get(2)?;
    let opacity: f64 = row.get(3)?;
    let refraction_strength: f64 = row.get(4)?;
    let specular_intensity: f64 = row.get(5)?;
    let corner_radius_px: i64 = row.get(6)?;
    let tint_rgba: String = row.get(7)?;
    let adaptive_contrast: i64 = row.get(8)?;

    Ok(GlassThemeConfig {
        theme_id: parse_uuid(&theme_id_s, "theme_id")?,
        theme_name,
        blur_radius: to_f32(blur_radius, "blur_radius")?,
        opacity: to_f32(opacity, "opacity")?,
        refraction_strength: to_f32(refraction_strength, "refraction_strength")?,
        specular_intensity: to_f32(specular_intensity, "specular_intensity")?,
        corner_radius_px: to_u16(corner_radius_px, "corner_radius_px")?,
        tint_rgba,
        adaptive_contrast: int_to_bool(adaptive_contrast),
    })
}

fn row_to_profile(row: &Row<'_>) -> Result<WorkspaceProfile, DomainError> {
    let profile_id_s: String = row.get(0)?;
    let name: String = row.get(1)?;
    let is_active: i64 = row.get(2)?;
    let is_layout_locked: i64 = row.get(3)?;
    let default_theme_id_s: String = row.get(4)?;
    let created_at_s: String = row.get(5)?;
    let updated_at_s: String = row.get(6)?;

    Ok(WorkspaceProfile {
        profile_id: parse_uuid(&profile_id_s, "profile_id")?,
        name,
        is_active: int_to_bool(is_active),
        is_layout_locked: int_to_bool(is_layout_locked),
        default_theme_id: parse_uuid(&default_theme_id_s, "default_theme_id")?,
        created_at: parse_datetime(&created_at_s, "created_at")?,
        updated_at: parse_datetime(&updated_at_s, "updated_at")?,
    })
}

fn row_to_monitor_layout(row: &Row<'_>) -> Result<MonitorLayout, DomainError> {
    let layout_id_s: String = row.get(0)?;
    let profile_id_s: String = row.get(1)?;
    let monitor_device_id: String = row.get(2)?;
    let grid_cols: i64 = row.get(3)?;
    let grid_rows: i64 = row.get(4)?;
    let cell_size_px: i64 = row.get(5)?;
    let hide_native: i64 = row.get(6)?;

    Ok(MonitorLayout {
        layout_id: parse_uuid(&layout_id_s, "layout_id")?,
        profile_id: parse_uuid(&profile_id_s, "profile_id")?,
        monitor_device_id,
        grid_cols: to_u16(grid_cols, "grid_cols")?,
        grid_rows: to_u16(grid_rows, "grid_rows")?,
        cell_size_px: to_u16(cell_size_px, "cell_size_px")?,
        hide_native_desktop_icons: int_to_bool(hide_native),
    })
}

fn row_to_app_group(row: &Row<'_>) -> Result<AppGroup, DomainError> {
    let group_id_s: String = row.get(0)?;
    let layout_id_s: String = row.get(1)?;
    let theme_override_id_s: Option<String> = row.get(2)?;
    let title: String = row.get(3)?;
    let display_style_s: String = row.get(4)?;
    let grid_col: i64 = row.get(5)?;
    let grid_row: i64 = row.get(6)?;
    let col_span: i64 = row.get(7)?;
    let row_span: i64 = row.get(8)?;
    let items_per_page: i64 = row.get(9)?;
    let show_label: i64 = row.get(10)?;
    let auto_collapse: i64 = row.get(11)?;
    let auto_sort: i64 = row.get(12)?;

    Ok(AppGroup {
        group_id: parse_uuid(&group_id_s, "group_id")?,
        layout_id: parse_uuid(&layout_id_s, "layout_id")?,
        theme_override_id: parse_opt_uuid(theme_override_id_s, "theme_override_id")?,
        title,
        display_style: GroupDisplayStyle::from_db_str(&display_style_s)?,
        grid_col: to_u16(grid_col, "grid_col")?,
        grid_row: to_u16(grid_row, "grid_row")?,
        col_span: to_u16(col_span, "col_span")?,
        row_span: to_u16(row_span, "row_span")?,
        items_per_page: ItemsPerPage::try_from(items_per_page)?,
        show_label: int_to_bool(show_label),
        auto_collapse_on_launch: int_to_bool(auto_collapse),
        auto_sort_by_usage: int_to_bool(auto_sort),
    })
}

fn row_to_app_item(row: &Row<'_>) -> Result<AppItem, DomainError> {
    let item_id_s: String = row.get(0)?;
    let layout_id_s: String = row.get(1)?;
    let group_id_s: Option<String> = row.get(2)?;
    let label: String = row.get(3)?;
    let target_type_s: String = row.get(4)?;
    let target_path_or_aumid: String = row.get(5)?;
    let launch_arguments: Option<String> = row.get(6)?;
    let icon_cache_path: Option<String> = row.get(7)?;
    let custom_icon_path: Option<String> = row.get(8)?;
    let grid_col: Option<i64> = row.get(9)?;
    let grid_row: Option<i64> = row.get(10)?;
    let sort_order: i64 = row.get(11)?;
    let launch_count: i64 = row.get(12)?;
    let last_launched_at_s: Option<String> = row.get(13)?;

    Ok(AppItem {
        item_id: parse_uuid(&item_id_s, "item_id")?,
        layout_id: parse_uuid(&layout_id_s, "layout_id")?,
        group_id: parse_opt_uuid(group_id_s, "group_id")?,
        label,
        target_type: AppTargetType::from_db_str(&target_type_s)?,
        target_path_or_aumid,
        launch_arguments,
        icon_cache_path,
        custom_icon_path,
        grid_col: to_opt_u16(grid_col, "grid_col")?,
        grid_row: to_opt_u16(grid_row, "grid_row")?,
        sort_order: to_u32(sort_order, "sort_order")?,
        launch_count: to_u64(launch_count, "launch_count")?,
        last_launched_at: parse_opt_datetime(last_launched_at_s, "last_launched_at")?,
    })
}

fn row_to_widget(row: &Row<'_>) -> Result<WidgetInstance, DomainError> {
    let widget_id_s: String = row.get(0)?;
    let layout_id_s: String = row.get(1)?;
    let theme_override_id_s: Option<String> = row.get(2)?;
    let widget_type_s: String = row.get(3)?;
    let size_preset_s: String = row.get(4)?;
    let grid_col: i64 = row.get(5)?;
    let grid_row: i64 = row.get(6)?;
    let col_span: i64 = row.get(7)?;
    let row_span: i64 = row.get(8)?;
    let settings_json: String = row.get(9)?;

    let widget_type = WidgetType::from_db_str(&widget_type_s)?;
    let settings = WidgetSettings::from_json_str(widget_type, &settings_json)?;

    Ok(WidgetInstance {
        widget_id: parse_uuid(&widget_id_s, "widget_id")?,
        layout_id: parse_uuid(&layout_id_s, "layout_id")?,
        theme_override_id: parse_opt_uuid(theme_override_id_s, "theme_override_id")?,
        widget_type,
        size_preset: WidgetSizePreset::from_db_str(&size_preset_s)?,
        grid_col: to_u16(grid_col, "grid_col")?,
        grid_row: to_u16(grid_row, "grid_row")?,
        col_span: to_u16(col_span, "col_span")?,
        row_span: to_u16(row_span, "row_span")?,
        settings,
    })
}

fn row_to_note(row: &Row<'_>) -> Result<NoteEntry, DomainError> {
    let note_id_s: String = row.get(0)?;
    let widget_id_s: String = row.get(1)?;
    let title: String = row.get(2)?;
    let markdown_body: String = row.get(3)?;
    let accent_tint_rgba: Option<String> = row.get(4)?;
    let is_pinned: i64 = row.get(5)?;
    let updated_at_s: String = row.get(6)?;

    Ok(NoteEntry {
        note_id: parse_uuid(&note_id_s, "note_id")?,
        widget_id: parse_uuid(&widget_id_s, "widget_id")?,
        title,
        markdown_body,
        accent_tint_rgba,
        is_pinned: int_to_bool(is_pinned),
        updated_at: parse_datetime(&updated_at_s, "updated_at")?,
    })
}

fn row_to_calendar_event(row: &Row<'_>) -> Result<CalendarEvent, DomainError> {
    let event_id_s: String = row.get(0)?;
    let widget_id_s: String = row.get(1)?;
    let title: String = row.get(2)?;
    let event_date_s: String = row.get(3)?;
    let start_time_s: Option<String> = row.get(4)?;
    let color_hex: Option<String> = row.get(5)?;
    let source_type_s: String = row.get(6)?;

    Ok(CalendarEvent {
        event_id: parse_uuid(&event_id_s, "event_id")?,
        widget_id: parse_uuid(&widget_id_s, "widget_id")?,
        title,
        event_date: parse_date(&event_date_s, "event_date")?,
        start_time: parse_opt_time(start_time_s, "start_time")?,
        color_hex,
        source_type: CalendarEventSource::from_db_str(&source_type_s)?,
    })
}

fn row_to_weather_cache(row: &Row<'_>) -> Result<WeatherCache, DomainError> {
    let cache_id_s: String = row.get(0)?;
    let widget_id_s: String = row.get(1)?;
    let location_name: String = row.get(2)?;
    let latitude: f64 = row.get(3)?;
    let longitude: f64 = row.get(4)?;
    let unit_system_s: String = row.get(5)?;
    let current_temp: f64 = row.get(6)?;
    let humidity_pct: i64 = row.get(7)?;
    let condition_code: String = row.get(8)?;
    let forecast_json: String = row.get(9)?;
    let fetched_at_s: String = row.get(10)?;

    Ok(WeatherCache {
        cache_id: parse_uuid(&cache_id_s, "cache_id")?,
        widget_id: parse_uuid(&widget_id_s, "widget_id")?,
        location_name,
        latitude,
        longitude,
        unit_system: TemperatureUnit::from_db_str(&unit_system_s)?,
        current_temp,
        humidity_pct: to_u8(humidity_pct, "humidity_pct")?,
        condition_code,
        forecast_json,
        fetched_at: parse_datetime(&fetched_at_s, "fetched_at")?,
    })
}

fn collect_rows<T, F>(
    stmt: &mut rusqlite::Statement<'_>,
    params: impl rusqlite::Params,
    mapper: F,
) -> Result<Vec<T>, DomainError>
where
    F: Fn(&Row<'_>) -> Result<T, DomainError>,
{
    let mut rows = stmt.query(params)?;
    let mut items = Vec::new();
    while let Some(row) = rows.next()? {
        items.push(mapper(row)?);
    }
    Ok(items)
}

// ---------------------------------------------------------------------------
// Connection-level upsert helpers (shared by Database methods & TOML import)
// ---------------------------------------------------------------------------

pub(crate) fn upsert_theme_conn(
    conn: &Connection,
    theme: &GlassThemeConfig,
) -> Result<(), DomainError> {
    theme.validate()?;
    conn.execute(
        "INSERT INTO GLASS_THEME_CONFIG (
            theme_id, theme_name, blur_radius, opacity, refraction_strength,
            specular_intensity, corner_radius_px, tint_rgba, adaptive_contrast
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(theme_id) DO UPDATE SET
            theme_name = excluded.theme_name,
            blur_radius = excluded.blur_radius,
            opacity = excluded.opacity,
            refraction_strength = excluded.refraction_strength,
            specular_intensity = excluded.specular_intensity,
            corner_radius_px = excluded.corner_radius_px,
            tint_rgba = excluded.tint_rgba,
            adaptive_contrast = excluded.adaptive_contrast",
        params![
            theme.theme_id.to_string(),
            theme.theme_name,
            f64::from(theme.blur_radius),
            f64::from(theme.opacity),
            f64::from(theme.refraction_strength),
            f64::from(theme.specular_intensity),
            i64::from(theme.corner_radius_px),
            theme.tint_rgba,
            bool_to_int(theme.adaptive_contrast),
        ],
    )?;
    Ok(())
}

pub(crate) fn upsert_profile_conn(
    conn: &Connection,
    profile: &WorkspaceProfile,
) -> Result<(), DomainError> {
    profile.validate()?;
    conn.execute(
        "INSERT INTO WORKSPACE_PROFILE (
            profile_id, name, is_active, is_layout_locked, default_theme_id, created_at, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(profile_id) DO UPDATE SET
            name = excluded.name,
            is_active = excluded.is_active,
            is_layout_locked = excluded.is_layout_locked,
            default_theme_id = excluded.default_theme_id,
            created_at = excluded.created_at,
            updated_at = excluded.updated_at",
        params![
            profile.profile_id.to_string(),
            profile.name,
            bool_to_int(profile.is_active),
            bool_to_int(profile.is_layout_locked),
            profile.default_theme_id.to_string(),
            profile.created_at.to_rfc3339(),
            profile.updated_at.to_rfc3339(),
        ],
    )?;
    Ok(())
}

pub(crate) fn upsert_monitor_layout_conn(
    conn: &Connection,
    layout: &MonitorLayout,
) -> Result<(), DomainError> {
    layout.validate()?;
    conn.execute(
        "INSERT INTO MONITOR_LAYOUT (
            layout_id, profile_id, monitor_device_id, grid_cols, grid_rows,
            cell_size_px, hide_native_desktop_icons
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(layout_id) DO UPDATE SET
            profile_id = excluded.profile_id,
            monitor_device_id = excluded.monitor_device_id,
            grid_cols = excluded.grid_cols,
            grid_rows = excluded.grid_rows,
            cell_size_px = excluded.cell_size_px,
            hide_native_desktop_icons = excluded.hide_native_desktop_icons",
        params![
            layout.layout_id.to_string(),
            layout.profile_id.to_string(),
            layout.monitor_device_id,
            i64::from(layout.grid_cols),
            i64::from(layout.grid_rows),
            i64::from(layout.cell_size_px),
            bool_to_int(layout.hide_native_desktop_icons),
        ],
    )?;
    Ok(())
}

pub(crate) fn upsert_app_group_conn(
    conn: &Connection,
    group: &AppGroup,
) -> Result<(), DomainError> {
    group.validate()?;
    conn.execute(
        "INSERT INTO APP_GROUP (
            group_id, layout_id, theme_override_id, title, display_style,
            grid_col, grid_row, col_span, row_span, items_per_page,
            show_label, auto_collapse_on_launch, auto_sort_by_usage
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
         ON CONFLICT(group_id) DO UPDATE SET
            layout_id = excluded.layout_id,
            theme_override_id = excluded.theme_override_id,
            title = excluded.title,
            display_style = excluded.display_style,
            grid_col = excluded.grid_col,
            grid_row = excluded.grid_row,
            col_span = excluded.col_span,
            row_span = excluded.row_span,
            items_per_page = excluded.items_per_page,
            show_label = excluded.show_label,
            auto_collapse_on_launch = excluded.auto_collapse_on_launch,
            auto_sort_by_usage = excluded.auto_sort_by_usage",
        params![
            group.group_id.to_string(),
            group.layout_id.to_string(),
            group.theme_override_id.map(|id| id.to_string()),
            group.title,
            group.display_style.as_db_str(),
            i64::from(group.grid_col),
            i64::from(group.grid_row),
            i64::from(group.col_span),
            i64::from(group.row_span),
            i64::from(group.items_per_page.count()),
            bool_to_int(group.show_label),
            bool_to_int(group.auto_collapse_on_launch),
            bool_to_int(group.auto_sort_by_usage),
        ],
    )?;
    Ok(())
}

pub(crate) fn upsert_app_item_conn(conn: &Connection, item: &AppItem) -> Result<(), DomainError> {
    item.validate()?;
    let launch_count = i64::try_from(item.launch_count)
        .map_err(|_| DomainError::Validation("launch_count exceeds SQLite integer range".into()))?;
    conn.execute(
        "INSERT INTO APP_ITEM (
            item_id, layout_id, group_id, label, target_type, target_path_or_aumid,
            launch_arguments, icon_cache_path, custom_icon_path, grid_col, grid_row,
            sort_order, launch_count, last_launched_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
         ON CONFLICT(item_id) DO UPDATE SET
            layout_id = excluded.layout_id,
            group_id = excluded.group_id,
            label = excluded.label,
            target_type = excluded.target_type,
            target_path_or_aumid = excluded.target_path_or_aumid,
            launch_arguments = excluded.launch_arguments,
            icon_cache_path = excluded.icon_cache_path,
            custom_icon_path = excluded.custom_icon_path,
            grid_col = excluded.grid_col,
            grid_row = excluded.grid_row,
            sort_order = excluded.sort_order,
            launch_count = excluded.launch_count,
            last_launched_at = excluded.last_launched_at",
        params![
            item.item_id.to_string(),
            item.layout_id.to_string(),
            item.group_id.map(|id| id.to_string()),
            item.label,
            item.target_type.as_db_str(),
            item.target_path_or_aumid,
            item.launch_arguments,
            item.icon_cache_path,
            item.custom_icon_path,
            item.grid_col.map(i64::from),
            item.grid_row.map(i64::from),
            i64::from(item.sort_order),
            launch_count,
            item.last_launched_at.map(|dt| dt.to_rfc3339()),
        ],
    )?;
    Ok(())
}

pub(crate) fn upsert_widget_conn(
    conn: &Connection,
    widget: &WidgetInstance,
) -> Result<(), DomainError> {
    widget.validate()?;
    let settings_json = widget.settings.to_json_string()?;
    conn.execute(
        "INSERT INTO WIDGET_INSTANCE (
            widget_id, layout_id, theme_override_id, widget_type, size_preset,
            grid_col, grid_row, col_span, row_span, settings_json
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(widget_id) DO UPDATE SET
            layout_id = excluded.layout_id,
            theme_override_id = excluded.theme_override_id,
            widget_type = excluded.widget_type,
            size_preset = excluded.size_preset,
            grid_col = excluded.grid_col,
            grid_row = excluded.grid_row,
            col_span = excluded.col_span,
            row_span = excluded.row_span,
            settings_json = excluded.settings_json",
        params![
            widget.widget_id.to_string(),
            widget.layout_id.to_string(),
            widget.theme_override_id.map(|id| id.to_string()),
            widget.widget_type.as_db_str(),
            widget.size_preset.as_db_str(),
            i64::from(widget.grid_col),
            i64::from(widget.grid_row),
            i64::from(widget.col_span),
            i64::from(widget.row_span),
            settings_json,
        ],
    )?;
    Ok(())
}

pub(crate) fn upsert_note_conn(conn: &Connection, note: &NoteEntry) -> Result<(), DomainError> {
    note.validate()?;
    conn.execute(
        "INSERT INTO NOTE_ENTRY (
            note_id, widget_id, title, markdown_body, accent_tint_rgba, is_pinned, updated_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(note_id) DO UPDATE SET
            widget_id = excluded.widget_id,
            title = excluded.title,
            markdown_body = excluded.markdown_body,
            accent_tint_rgba = excluded.accent_tint_rgba,
            is_pinned = excluded.is_pinned,
            updated_at = excluded.updated_at",
        params![
            note.note_id.to_string(),
            note.widget_id.to_string(),
            note.title,
            note.markdown_body,
            note.accent_tint_rgba,
            bool_to_int(note.is_pinned),
            note.updated_at.to_rfc3339(),
        ],
    )?;
    Ok(())
}

pub(crate) fn upsert_calendar_event_conn(
    conn: &Connection,
    event: &CalendarEvent,
) -> Result<(), DomainError> {
    event.validate()?;
    conn.execute(
        "INSERT INTO CALENDAR_EVENT (
            event_id, widget_id, title, event_date, start_time, color_hex, source_type
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(event_id) DO UPDATE SET
            widget_id = excluded.widget_id,
            title = excluded.title,
            event_date = excluded.event_date,
            start_time = excluded.start_time,
            color_hex = excluded.color_hex,
            source_type = excluded.source_type",
        params![
            event.event_id.to_string(),
            event.widget_id.to_string(),
            event.title,
            event.event_date.format("%Y-%m-%d").to_string(),
            event.start_time.map(|t| t.format("%H:%M").to_string()),
            event.color_hex,
            event.source_type.as_db_str(),
        ],
    )?;
    Ok(())
}

pub(crate) fn upsert_weather_cache_conn(
    conn: &Connection,
    cache: &WeatherCache,
) -> Result<(), DomainError> {
    cache.validate()?;
    conn.execute(
        "INSERT INTO WEATHER_CACHE (
            cache_id, widget_id, location_name, latitude, longitude, unit_system,
            current_temp, humidity_pct, condition_code, forecast_json, fetched_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
         ON CONFLICT(widget_id) DO UPDATE SET
            cache_id = excluded.cache_id,
            location_name = excluded.location_name,
            latitude = excluded.latitude,
            longitude = excluded.longitude,
            unit_system = excluded.unit_system,
            current_temp = excluded.current_temp,
            humidity_pct = excluded.humidity_pct,
            condition_code = excluded.condition_code,
            forecast_json = excluded.forecast_json,
            fetched_at = excluded.fetched_at",
        params![
            cache.cache_id.to_string(),
            cache.widget_id.to_string(),
            cache.location_name,
            cache.latitude,
            cache.longitude,
            cache.unit_system.as_db_str(),
            cache.current_temp,
            i64::from(cache.humidity_pct),
            cache.condition_code,
            cache.forecast_json,
            cache.fetched_at.to_rfc3339(),
        ],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Public Database Repository CRUD methods
// ---------------------------------------------------------------------------

impl Database {
    // --- GLASS_THEME_CONFIG ---

    /// Inserts or updates a [`GlassThemeConfig`] after validating all domain invariants.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if the theme is invalid, or [`DomainError::Storage`] on DB failure.
    pub fn upsert_theme(&self, theme: &GlassThemeConfig) -> Result<(), DomainError> {
        upsert_theme_conn(self.conn(), theme)
    }

    /// Fetches a [`GlassThemeConfig`] by `theme_id`.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] on DB failure.
    pub fn get_theme(&self, theme_id: Uuid) -> Result<Option<GlassThemeConfig>, DomainError> {
        let mut stmt = self.conn().prepare(
            "SELECT theme_id, theme_name, blur_radius, opacity, refraction_strength,
                    specular_intensity, corner_radius_px, tint_rgba, adaptive_contrast
             FROM GLASS_THEME_CONFIG
             WHERE theme_id = ?1",
        )?;
        let mut rows = stmt.query(params![theme_id.to_string()])?;
        rows.next()?.map(row_to_theme).transpose()
    }

    /// Lists all [`GlassThemeConfig`] records ordered by name.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] on DB failure.
    pub fn list_themes(&self) -> Result<Vec<GlassThemeConfig>, DomainError> {
        let mut stmt = self.conn().prepare(
            "SELECT theme_id, theme_name, blur_radius, opacity, refraction_strength,
                    specular_intensity, corner_radius_px, tint_rgba, adaptive_contrast
             FROM GLASS_THEME_CONFIG
             ORDER BY theme_name ASC",
        )?;
        collect_rows(&mut stmt, [], row_to_theme)
    }

    /// Deletes a [`GlassThemeConfig`] by `theme_id`.
    ///
    /// Returns `true` if a row was deleted. Fails with [`DomainError::ConstraintViolation`]
    /// if a [`WorkspaceProfile`] still references it via `default_theme_id`.
    ///
    /// # Errors
    /// Returns [`DomainError::ConstraintViolation`] or [`DomainError::Storage`] on DB failure.
    pub fn delete_theme(&self, theme_id: Uuid) -> Result<bool, DomainError> {
        let affected = self.conn().execute(
            "DELETE FROM GLASS_THEME_CONFIG WHERE theme_id = ?1",
            params![theme_id.to_string()],
        )?;
        Ok(affected > 0)
    }

    // --- WORKSPACE_PROFILE ---

    /// Inserts or updates a [`WorkspaceProfile`] after validation.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`], [`DomainError::ConstraintViolation`], or [`DomainError::Storage`].
    pub fn upsert_profile(&self, profile: &WorkspaceProfile) -> Result<(), DomainError> {
        upsert_profile_conn(self.conn(), profile)
    }

    /// Fetches a [`WorkspaceProfile`] by `profile_id`.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] on DB failure.
    pub fn get_profile(&self, profile_id: Uuid) -> Result<Option<WorkspaceProfile>, DomainError> {
        let mut stmt = self.conn().prepare(
            "SELECT profile_id, name, is_active, is_layout_locked, default_theme_id, created_at, updated_at
             FROM WORKSPACE_PROFILE
             WHERE profile_id = ?1",
        )?;
        let mut rows = stmt.query(params![profile_id.to_string()])?;
        rows.next()?.map(row_to_profile).transpose()
    }

    /// Fetches the currently active [`WorkspaceProfile`], if any.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] on DB failure.
    pub fn get_active_profile(&self) -> Result<Option<WorkspaceProfile>, DomainError> {
        let mut stmt = self.conn().prepare(
            "SELECT profile_id, name, is_active, is_layout_locked, default_theme_id, created_at, updated_at
             FROM WORKSPACE_PROFILE
             WHERE is_active = 1
             LIMIT 1",
        )?;
        let mut rows = stmt.query([])?;
        rows.next()?.map(row_to_profile).transpose()
    }

    /// Lists all [`WorkspaceProfile`] records ordered by creation timestamp.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] on DB failure.
    pub fn list_profiles(&self) -> Result<Vec<WorkspaceProfile>, DomainError> {
        let mut stmt = self.conn().prepare(
            "SELECT profile_id, name, is_active, is_layout_locked, default_theme_id, created_at, updated_at
             FROM WORKSPACE_PROFILE
             ORDER BY created_at ASC",
        )?;
        collect_rows(&mut stmt, [], row_to_profile)
    }

    /// Transactionally marks `profile_id` as the sole active [`WorkspaceProfile`].
    ///
    /// # Errors
    /// Returns [`DomainError::NotFound`] if `profile_id` does not exist, or [`DomainError::Storage`] on DB failure.
    pub fn set_active_profile(&self, profile_id: Uuid) -> Result<(), DomainError> {
        let tx = self.conn().unchecked_transaction()?;
        let exists: Option<String> = tx
            .query_row(
                "SELECT profile_id FROM WORKSPACE_PROFILE WHERE profile_id = ?1",
                params![profile_id.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        if exists.is_none() {
            return Err(DomainError::NotFound(format!(
                "workspace profile {profile_id} not found"
            )));
        }

        tx.execute("UPDATE WORKSPACE_PROFILE SET is_active = 0", [])?;
        tx.execute(
            "UPDATE WORKSPACE_PROFILE SET is_active = 1, updated_at = ?2 WHERE profile_id = ?1",
            params![profile_id.to_string(), Utc::now().to_rfc3339()],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Deletes a [`WorkspaceProfile`] and cascades to all owned monitor layouts and children.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] on DB failure.
    pub fn delete_profile(&self, profile_id: Uuid) -> Result<bool, DomainError> {
        let affected = self.conn().execute(
            "DELETE FROM WORKSPACE_PROFILE WHERE profile_id = ?1",
            params![profile_id.to_string()],
        )?;
        Ok(affected > 0)
    }

    // --- MONITOR_LAYOUT ---

    /// Inserts or updates a [`MonitorLayout`] after validation.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`], [`DomainError::ConstraintViolation`], or [`DomainError::Storage`].
    pub fn upsert_monitor_layout(&self, layout: &MonitorLayout) -> Result<(), DomainError> {
        upsert_monitor_layout_conn(self.conn(), layout)
    }

    /// Fetches a [`MonitorLayout`] by `layout_id`.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] on DB failure.
    pub fn get_monitor_layout(
        &self,
        layout_id: Uuid,
    ) -> Result<Option<MonitorLayout>, DomainError> {
        let mut stmt = self.conn().prepare(
            "SELECT layout_id, profile_id, monitor_device_id, grid_cols, grid_rows,
                    cell_size_px, hide_native_desktop_icons
             FROM MONITOR_LAYOUT
             WHERE layout_id = ?1",
        )?;
        let mut rows = stmt.query(params![layout_id.to_string()])?;
        rows.next()?.map(row_to_monitor_layout).transpose()
    }

    /// Lists all [`MonitorLayout`] records belonging to `profile_id`.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] on DB failure.
    pub fn list_monitor_layouts_for_profile(
        &self,
        profile_id: Uuid,
    ) -> Result<Vec<MonitorLayout>, DomainError> {
        let mut stmt = self.conn().prepare(
            "SELECT layout_id, profile_id, monitor_device_id, grid_cols, grid_rows,
                    cell_size_px, hide_native_desktop_icons
             FROM MONITOR_LAYOUT
             WHERE profile_id = ?1
             ORDER BY monitor_device_id ASC",
        )?;
        collect_rows(
            &mut stmt,
            params![profile_id.to_string()],
            row_to_monitor_layout,
        )
    }

    /// Deletes a [`MonitorLayout`] and cascades to all owned groups, items, and widgets.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] on DB failure.
    pub fn delete_monitor_layout(&self, layout_id: Uuid) -> Result<bool, DomainError> {
        let affected = self.conn().execute(
            "DELETE FROM MONITOR_LAYOUT WHERE layout_id = ?1",
            params![layout_id.to_string()],
        )?;
        Ok(affected > 0)
    }

    // --- APP_GROUP ---

    /// Inserts or updates an [`AppGroup`] after validation.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`], [`DomainError::ConstraintViolation`], or [`DomainError::Storage`].
    pub fn upsert_app_group(&self, group: &AppGroup) -> Result<(), DomainError> {
        upsert_app_group_conn(self.conn(), group)
    }

    /// Fetches an [`AppGroup`] by `group_id`.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] on DB failure.
    pub fn get_app_group(&self, group_id: Uuid) -> Result<Option<AppGroup>, DomainError> {
        let mut stmt = self.conn().prepare(
            "SELECT group_id, layout_id, theme_override_id, title, display_style,
                    grid_col, grid_row, col_span, row_span, items_per_page,
                    show_label, auto_collapse_on_launch, auto_sort_by_usage
             FROM APP_GROUP
             WHERE group_id = ?1",
        )?;
        let mut rows = stmt.query(params![group_id.to_string()])?;
        rows.next()?.map(row_to_app_group).transpose()
    }

    /// Lists all [`AppGroup`] records belonging to `layout_id`.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] on DB failure.
    pub fn list_app_groups_for_layout(
        &self,
        layout_id: Uuid,
    ) -> Result<Vec<AppGroup>, DomainError> {
        let mut stmt = self.conn().prepare(
            "SELECT group_id, layout_id, theme_override_id, title, display_style,
                    grid_col, grid_row, col_span, row_span, items_per_page,
                    show_label, auto_collapse_on_launch, auto_sort_by_usage
             FROM APP_GROUP
             WHERE layout_id = ?1
             ORDER BY grid_row ASC, grid_col ASC",
        )?;
        collect_rows(&mut stmt, params![layout_id.to_string()], row_to_app_group)
    }

    /// Deletes an [`AppGroup`] and cascades to its grouped [`AppItem`] metadata rows
    /// without touching any target files on disk.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] on DB failure.
    pub fn delete_app_group(&self, group_id: Uuid) -> Result<bool, DomainError> {
        let affected = self.conn().execute(
            "DELETE FROM APP_GROUP WHERE group_id = ?1",
            params![group_id.to_string()],
        )?;
        Ok(affected > 0)
    }

    // --- APP_ITEM ---

    /// Inserts or updates an [`AppItem`] after validation.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`], [`DomainError::ConstraintViolation`], or [`DomainError::Storage`].
    pub fn upsert_app_item(&self, item: &AppItem) -> Result<(), DomainError> {
        upsert_app_item_conn(self.conn(), item)
    }

    /// Fetches an [`AppItem`] by `item_id`.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] on DB failure.
    pub fn get_app_item(&self, item_id: Uuid) -> Result<Option<AppItem>, DomainError> {
        let mut stmt = self.conn().prepare(
            "SELECT item_id, layout_id, group_id, label, target_type, target_path_or_aumid,
                    launch_arguments, icon_cache_path, custom_icon_path, grid_col, grid_row,
                    sort_order, launch_count, last_launched_at
             FROM APP_ITEM
             WHERE item_id = ?1",
        )?;
        let mut rows = stmt.query(params![item_id.to_string()])?;
        rows.next()?.map(row_to_app_item).transpose()
    }

    /// Lists all standalone [`AppItem`] records (`group_id IS NULL`) on `layout_id`.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] on DB failure.
    pub fn list_standalone_items_for_layout(
        &self,
        layout_id: Uuid,
    ) -> Result<Vec<AppItem>, DomainError> {
        let mut stmt = self.conn().prepare(
            "SELECT item_id, layout_id, group_id, label, target_type, target_path_or_aumid,
                    launch_arguments, icon_cache_path, custom_icon_path, grid_col, grid_row,
                    sort_order, launch_count, last_launched_at
             FROM APP_ITEM
             WHERE layout_id = ?1 AND group_id IS NULL
             ORDER BY grid_row ASC, grid_col ASC",
        )?;
        collect_rows(&mut stmt, params![layout_id.to_string()], row_to_app_item)
    }

    /// Lists all [`AppItem`] records nested inside `group_id` ordered by `sort_order`.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] on DB failure.
    pub fn list_items_for_group(&self, group_id: Uuid) -> Result<Vec<AppItem>, DomainError> {
        let mut stmt = self.conn().prepare(
            "SELECT item_id, layout_id, group_id, label, target_type, target_path_or_aumid,
                    launch_arguments, icon_cache_path, custom_icon_path, grid_col, grid_row,
                    sort_order, launch_count, last_launched_at
             FROM APP_ITEM
             WHERE group_id = ?1
             ORDER BY sort_order ASC, label ASC",
        )?;
        collect_rows(&mut stmt, params![group_id.to_string()], row_to_app_item)
    }

    /// Increments `launch_count` by 1 and updates `last_launched_at` to `launched_at` for `item_id`.
    ///
    /// # Errors
    /// Returns [`DomainError::NotFound`] if `item_id` does not exist, or [`DomainError::Storage`] on DB failure.
    pub fn increment_item_launch_count(
        &self,
        item_id: Uuid,
        launched_at: DateTime<Utc>,
    ) -> Result<(), DomainError> {
        let affected = self.conn().execute(
            "UPDATE APP_ITEM
             SET launch_count = launch_count + 1,
                 last_launched_at = ?2
             WHERE item_id = ?1",
            params![item_id.to_string(), launched_at.to_rfc3339()],
        )?;
        if affected == 0 {
            return Err(DomainError::NotFound(format!(
                "app item {item_id} not found"
            )));
        }
        Ok(())
    }

    /// Deletes an [`AppItem`] metadata row by `item_id`.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] on DB failure.
    pub fn delete_app_item(&self, item_id: Uuid) -> Result<bool, DomainError> {
        let affected = self.conn().execute(
            "DELETE FROM APP_ITEM WHERE item_id = ?1",
            params![item_id.to_string()],
        )?;
        Ok(affected > 0)
    }

    // --- WIDGET_INSTANCE ---

    /// Inserts or updates a [`WidgetInstance`] after validation.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`], [`DomainError::Config`], [`DomainError::ConstraintViolation`], or [`DomainError::Storage`].
    pub fn upsert_widget(&self, widget: &WidgetInstance) -> Result<(), DomainError> {
        upsert_widget_conn(self.conn(), widget)
    }

    /// Fetches a [`WidgetInstance`] by `widget_id`.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] or [`DomainError::Config`] on DB/JSON failure.
    pub fn get_widget(&self, widget_id: Uuid) -> Result<Option<WidgetInstance>, DomainError> {
        let mut stmt = self.conn().prepare(
            "SELECT widget_id, layout_id, theme_override_id, widget_type, size_preset,
                    grid_col, grid_row, col_span, row_span, settings_json
             FROM WIDGET_INSTANCE
             WHERE widget_id = ?1",
        )?;
        let mut rows = stmt.query(params![widget_id.to_string()])?;
        rows.next()?.map(row_to_widget).transpose()
    }

    /// Lists all [`WidgetInstance`] records belonging to `layout_id`.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] or [`DomainError::Config`] on DB/JSON failure.
    pub fn list_widgets_for_layout(
        &self,
        layout_id: Uuid,
    ) -> Result<Vec<WidgetInstance>, DomainError> {
        let mut stmt = self.conn().prepare(
            "SELECT widget_id, layout_id, theme_override_id, widget_type, size_preset,
                    grid_col, grid_row, col_span, row_span, settings_json
             FROM WIDGET_INSTANCE
             WHERE layout_id = ?1
             ORDER BY grid_row ASC, grid_col ASC",
        )?;
        collect_rows(&mut stmt, params![layout_id.to_string()], row_to_widget)
    }

    /// Deletes a [`WidgetInstance`] and cascades to owned notes, calendar events, and weather cache.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] on DB failure.
    pub fn delete_widget(&self, widget_id: Uuid) -> Result<bool, DomainError> {
        let affected = self.conn().execute(
            "DELETE FROM WIDGET_INSTANCE WHERE widget_id = ?1",
            params![widget_id.to_string()],
        )?;
        Ok(affected > 0)
    }

    // --- NOTE_ENTRY ---

    /// Inserts or updates a [`NoteEntry`] after validation.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`], [`DomainError::ConstraintViolation`], or [`DomainError::Storage`].
    pub fn upsert_note(&self, note: &NoteEntry) -> Result<(), DomainError> {
        upsert_note_conn(self.conn(), note)
    }

    /// Lists all [`NoteEntry`] records for `widget_id`, pinned notes first then most recently updated.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] on DB failure.
    pub fn list_notes_for_widget(&self, widget_id: Uuid) -> Result<Vec<NoteEntry>, DomainError> {
        let mut stmt = self.conn().prepare(
            "SELECT note_id, widget_id, title, markdown_body, accent_tint_rgba, is_pinned, updated_at
             FROM NOTE_ENTRY
             WHERE widget_id = ?1
             ORDER BY is_pinned DESC, updated_at DESC",
        )?;
        collect_rows(&mut stmt, params![widget_id.to_string()], row_to_note)
    }

    /// Deletes a [`NoteEntry`] by `note_id`.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] on DB failure.
    pub fn delete_note(&self, note_id: Uuid) -> Result<bool, DomainError> {
        let affected = self.conn().execute(
            "DELETE FROM NOTE_ENTRY WHERE note_id = ?1",
            params![note_id.to_string()],
        )?;
        Ok(affected > 0)
    }

    // --- CALENDAR_EVENT ---

    /// Inserts or updates a [`CalendarEvent`] after validation.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`], [`DomainError::ConstraintViolation`], or [`DomainError::Storage`].
    pub fn upsert_calendar_event(&self, event: &CalendarEvent) -> Result<(), DomainError> {
        upsert_calendar_event_conn(self.conn(), event)
    }

    /// Lists all [`CalendarEvent`] records for `widget_id` within the inclusive date range
    /// `[start_date, end_date]`.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] on DB failure.
    pub fn list_events_for_widget_range(
        &self,
        widget_id: Uuid,
        start_date: NaiveDate,
        end_date: NaiveDate,
    ) -> Result<Vec<CalendarEvent>, DomainError> {
        let mut stmt = self.conn().prepare(
            "SELECT event_id, widget_id, title, event_date, start_time, color_hex, source_type
             FROM CALENDAR_EVENT
             WHERE widget_id = ?1 AND event_date >= ?2 AND event_date <= ?3
             ORDER BY event_date ASC, start_time ASC",
        )?;
        collect_rows(
            &mut stmt,
            params![
                widget_id.to_string(),
                start_date.format("%Y-%m-%d").to_string(),
                end_date.format("%Y-%m-%d").to_string(),
            ],
            row_to_calendar_event,
        )
    }

    /// Lists all [`CalendarEvent`] records for `widget_id` regardless of source or date.
    pub(crate) fn list_all_events_for_widget(
        &self,
        widget_id: Uuid,
    ) -> Result<Vec<CalendarEvent>, DomainError> {
        let mut stmt = self.conn().prepare(
            "SELECT event_id, widget_id, title, event_date, start_time, color_hex, source_type
             FROM CALENDAR_EVENT
             WHERE widget_id = ?1
             ORDER BY event_date ASC, start_time ASC",
        )?;
        collect_rows(
            &mut stmt,
            params![widget_id.to_string()],
            row_to_calendar_event,
        )
    }

    /// Lists all `Local` [`CalendarEvent`] records for `widget_id` (used by TOML profile export).
    pub(crate) fn list_local_events_for_widget(
        &self,
        widget_id: Uuid,
    ) -> Result<Vec<CalendarEvent>, DomainError> {
        let mut stmt = self.conn().prepare(
            "SELECT event_id, widget_id, title, event_date, start_time, color_hex, source_type
             FROM CALENDAR_EVENT
             WHERE widget_id = ?1 AND source_type = 'Local'
             ORDER BY event_date ASC, start_time ASC",
        )?;
        collect_rows(
            &mut stmt,
            params![widget_id.to_string()],
            row_to_calendar_event,
        )
    }

    /// Deletes a [`CalendarEvent`] by `event_id`.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] on DB failure.
    pub fn delete_calendar_event(&self, event_id: Uuid) -> Result<bool, DomainError> {
        let affected = self.conn().execute(
            "DELETE FROM CALENDAR_EVENT WHERE event_id = ?1",
            params![event_id.to_string()],
        )?;
        Ok(affected > 0)
    }

    // --- WEATHER_CACHE ---

    /// Inserts or updates the 1-to-1 [`WeatherCache`] row for a Weather widget after validation.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`], [`DomainError::ConstraintViolation`], or [`DomainError::Storage`].
    pub fn upsert_weather_cache(&self, cache: &WeatherCache) -> Result<(), DomainError> {
        upsert_weather_cache_conn(self.conn(), cache)
    }

    /// Fetches the cached [`WeatherCache`] entry for `widget_id`, if present.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] on DB failure.
    pub fn get_weather_cache_for_widget(
        &self,
        widget_id: Uuid,
    ) -> Result<Option<WeatherCache>, DomainError> {
        let mut stmt = self.conn().prepare(
            "SELECT cache_id, widget_id, location_name, latitude, longitude, unit_system,
                    current_temp, humidity_pct, condition_code, forecast_json, fetched_at
             FROM WEATHER_CACHE
             WHERE widget_id = ?1",
        )?;
        let mut rows = stmt.query(params![widget_id.to_string()])?;
        rows.next()?.map(row_to_weather_cache).transpose()
    }

    /// Deletes the [`WeatherCache`] entry for `widget_id`.
    ///
    /// # Errors
    /// Returns [`DomainError::Storage`] on DB failure.
    pub fn delete_weather_cache(&self, widget_id: Uuid) -> Result<bool, DomainError> {
        let affected = self.conn().execute(
            "DELETE FROM WEATHER_CACHE WHERE widget_id = ?1",
            params![widget_id.to_string()],
        )?;
        Ok(affected > 0)
    }
}
