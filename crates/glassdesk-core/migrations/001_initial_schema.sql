-- GlassDesk ERD v2.1 Initial Schema (v1.0 Scope Lock — no v1.1 Smart Stack columns)

CREATE TABLE IF NOT EXISTS GLASS_THEME_CONFIG (
    theme_id            TEXT PRIMARY KEY NOT NULL,
    theme_name          TEXT NOT NULL CHECK (length(trim(theme_name)) > 0 AND length(theme_name) <= 64),
    blur_radius         REAL NOT NULL CHECK (blur_radius >= 0.0 AND blur_radius <= 40.0),
    opacity             REAL NOT NULL CHECK (opacity >= 0.05 AND opacity <= 0.95),
    refraction_strength REAL NOT NULL CHECK (refraction_strength >= 0.0 AND refraction_strength <= 1.0),
    specular_intensity  REAL NOT NULL CHECK (specular_intensity >= 0.0 AND specular_intensity <= 1.0),
    corner_radius_px    INTEGER NOT NULL CHECK (corner_radius_px >= 0 AND corner_radius_px <= 64),
    tint_rgba           TEXT NOT NULL CHECK (length(tint_rgba) = 9 AND substr(tint_rgba, 1, 1) = '#'),
    adaptive_contrast   INTEGER NOT NULL CHECK (adaptive_contrast IN (0, 1))
);

CREATE TABLE IF NOT EXISTS WORKSPACE_PROFILE (
    profile_id       TEXT PRIMARY KEY NOT NULL,
    name             TEXT NOT NULL CHECK (length(trim(name)) > 0 AND length(name) <= 64),
    is_active        INTEGER NOT NULL CHECK (is_active IN (0, 1)),
    is_layout_locked INTEGER NOT NULL CHECK (is_layout_locked IN (0, 1)),
    default_theme_id TEXT NOT NULL REFERENCES GLASS_THEME_CONFIG(theme_id) ON DELETE RESTRICT,
    created_at       TEXT NOT NULL,
    updated_at       TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS MONITOR_LAYOUT (
    layout_id                 TEXT PRIMARY KEY NOT NULL,
    profile_id                TEXT NOT NULL REFERENCES WORKSPACE_PROFILE(profile_id) ON DELETE CASCADE,
    monitor_device_id         TEXT NOT NULL CHECK (length(trim(monitor_device_id)) > 0),
    grid_cols                 INTEGER NOT NULL CHECK (grid_cols >= 4),
    grid_rows                 INTEGER NOT NULL CHECK (grid_rows >= 4),
    cell_size_px              INTEGER NOT NULL CHECK (cell_size_px >= 48 AND cell_size_px <= 256),
    hide_native_desktop_icons INTEGER NOT NULL CHECK (hide_native_desktop_icons IN (0, 1)),
    UNIQUE (profile_id, monitor_device_id)
);

CREATE TABLE IF NOT EXISTS APP_GROUP (
    group_id                TEXT PRIMARY KEY NOT NULL,
    layout_id               TEXT NOT NULL REFERENCES MONITOR_LAYOUT(layout_id) ON DELETE CASCADE,
    theme_override_id       TEXT NULL REFERENCES GLASS_THEME_CONFIG(theme_id) ON DELETE SET NULL,
    title                   TEXT NOT NULL CHECK (length(trim(title)) > 0 AND length(title) <= 64),
    display_style           TEXT NOT NULL CHECK (display_style IN ('ClassicFolder', 'AppLibraryTile')),
    grid_col                INTEGER NOT NULL CHECK (grid_col >= 0),
    grid_row                INTEGER NOT NULL CHECK (grid_row >= 0),
    col_span                INTEGER NOT NULL CHECK (col_span >= 1),
    row_span                INTEGER NOT NULL CHECK (row_span >= 1),
    items_per_page          INTEGER NOT NULL CHECK (items_per_page IN (9, 16)),
    show_label              INTEGER NOT NULL CHECK (show_label IN (0, 1)),
    auto_collapse_on_launch INTEGER NOT NULL CHECK (auto_collapse_on_launch IN (0, 1)),
    auto_sort_by_usage      INTEGER NOT NULL CHECK (auto_sort_by_usage IN (0, 1))
);

CREATE TABLE IF NOT EXISTS APP_ITEM (
    item_id              TEXT PRIMARY KEY NOT NULL,
    layout_id            TEXT NOT NULL REFERENCES MONITOR_LAYOUT(layout_id) ON DELETE CASCADE,
    group_id             TEXT NULL REFERENCES APP_GROUP(group_id) ON DELETE CASCADE,
    label                TEXT NOT NULL CHECK (length(trim(label)) > 0),
    target_type          TEXT NOT NULL CHECK (target_type IN ('Exe', 'Lnk', 'Url', 'Folder', 'StoreAppAumid')),
    target_path_or_aumid TEXT NOT NULL CHECK (length(trim(target_path_or_aumid)) > 0),
    launch_arguments     TEXT NULL,
    icon_cache_path      TEXT NULL,
    custom_icon_path     TEXT NULL,
    grid_col             INTEGER NULL CHECK (grid_col IS NULL OR grid_col >= 0),
    grid_row             INTEGER NULL CHECK (grid_row IS NULL OR grid_row >= 0),
    sort_order           INTEGER NOT NULL CHECK (sort_order >= 0),
    launch_count         INTEGER NOT NULL CHECK (launch_count >= 0),
    last_launched_at     TEXT NULL,
    CHECK (
        (group_id IS NULL AND grid_col IS NOT NULL AND grid_row IS NOT NULL)
        OR
        (group_id IS NOT NULL)
    )
);

CREATE TABLE IF NOT EXISTS WIDGET_INSTANCE (
    widget_id         TEXT PRIMARY KEY NOT NULL,
    layout_id         TEXT NOT NULL REFERENCES MONITOR_LAYOUT(layout_id) ON DELETE CASCADE,
    theme_override_id TEXT NULL REFERENCES GLASS_THEME_CONFIG(theme_id) ON DELETE SET NULL,
    widget_type       TEXT NOT NULL CHECK (widget_type IN ('Clock', 'Calendar', 'Notes', 'Weather')),
    size_preset       TEXT NOT NULL CHECK (size_preset IN ('Small_2x2', 'Medium_4x2', 'Large_4x4')),
    grid_col          INTEGER NOT NULL CHECK (grid_col >= 0),
    grid_row          INTEGER NOT NULL CHECK (grid_row >= 0),
    col_span          INTEGER NOT NULL CHECK (col_span >= 1),
    row_span          INTEGER NOT NULL CHECK (row_span >= 1),
    settings_json     TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS NOTE_ENTRY (
    note_id          TEXT PRIMARY KEY NOT NULL,
    widget_id        TEXT NOT NULL REFERENCES WIDGET_INSTANCE(widget_id) ON DELETE CASCADE,
    title            TEXT NOT NULL CHECK (length(trim(title)) > 0),
    markdown_body    TEXT NOT NULL,
    accent_tint_rgba TEXT NULL,
    is_pinned        INTEGER NOT NULL CHECK (is_pinned IN (0, 1)),
    updated_at       TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS CALENDAR_EVENT (
    event_id    TEXT PRIMARY KEY NOT NULL,
    widget_id   TEXT NOT NULL REFERENCES WIDGET_INSTANCE(widget_id) ON DELETE CASCADE,
    title       TEXT NOT NULL CHECK (length(trim(title)) > 0),
    event_date  TEXT NOT NULL,
    start_time  TEXT NULL,
    color_hex   TEXT NULL,
    source_type TEXT NOT NULL CHECK (source_type IN ('Local', 'IcsImport'))
);

CREATE TABLE IF NOT EXISTS WEATHER_CACHE (
    cache_id       TEXT PRIMARY KEY NOT NULL,
    widget_id      TEXT NOT NULL UNIQUE REFERENCES WIDGET_INSTANCE(widget_id) ON DELETE CASCADE,
    location_name  TEXT NOT NULL CHECK (length(trim(location_name)) > 0),
    latitude       REAL NOT NULL CHECK (latitude >= -90.0 AND latitude <= 90.0),
    longitude      REAL NOT NULL CHECK (longitude >= -180.0 AND longitude <= 180.0),
    unit_system    TEXT NOT NULL CHECK (unit_system IN ('Celsius', 'Fahrenheit')),
    current_temp   REAL NOT NULL,
    humidity_pct   INTEGER NOT NULL CHECK (humidity_pct >= 0 AND humidity_pct <= 100),
    condition_code TEXT NOT NULL CHECK (length(trim(condition_code)) > 0),
    forecast_json  TEXT NOT NULL,
    fetched_at     TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_monitor_layout_profile ON MONITOR_LAYOUT (profile_id);
CREATE INDEX IF NOT EXISTS idx_app_group_layout ON APP_GROUP (layout_id);
CREATE INDEX IF NOT EXISTS idx_app_item_layout ON APP_ITEM (layout_id);
CREATE INDEX IF NOT EXISTS idx_app_item_group ON APP_ITEM (group_id);
CREATE INDEX IF NOT EXISTS idx_widget_instance_layout ON WIDGET_INSTANCE (layout_id);
CREATE INDEX IF NOT EXISTS idx_note_entry_widget ON NOTE_ENTRY (widget_id);
CREATE INDEX IF NOT EXISTS idx_calendar_event_widget_date ON CALENDAR_EVENT (widget_id, event_date);
