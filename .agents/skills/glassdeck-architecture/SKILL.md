---
name: glassdeck-architecture
description: >-
  Enforces GlassDeck's 5-crate strict DAG workspace architecture, ERD v2.1 SQLite schema,
  canonical WidgetSettings JSON schemas, AppCommand/AppEffect unidirectional boundary,
  atomic persistence rules, and v1.0 scope lock. Load whenever designing, creating, or
  modifying workspace crates, domain models, database migrations, widget configs, or
  cross-crate interfaces.
---

# GlassDeck Architecture & Domain Standards

This skill enforces the locked architectural invariants from **GlassDeck SRS v2.0**, **SADD v1.0**, and **ERD v2.1**.

---

## 1. Five-Crate Strict DAG Workspace

All Rust code MUST live inside the 5-crate Cargo workspace with a strictly acyclic dependency graph:

```text
glassdeck-app (binary orchestrator)
 ├── glassdeck-render  (wgpu DX12 + DirectComposition + glyphon + WGSL)
 ├── glassdeck-win32   (sole unsafe Win32/COM boundary)
 ├── glassdeck-widgets (Clock, Calendar, Notes, Weather — #![forbid(unsafe_code)])
 └── glassdeck-core    (domain model, layout math, SQLite WAL, TOML — #![forbid(unsafe_code)])
```

### Crate Rules & Dependency Boundaries

| Crate | `unsafe` Policy | Allowed Internal Dependencies | Responsibilities |
| :--- | :--- | :--- | :--- |
| `glassdeck-core` | `#![forbid(unsafe_code)]` | None | Domain entities, grid layout engine, `AppCommand`/`AppEffect` reducer, SQLite WAL repository, TOML profile serialization. |
| `glassdeck-widgets` | `#![forbid(unsafe_code)]` | `glassdeck-core` | 4 v1.0 widgets (`Clock`, `Calendar`, `Notes`, `Weather`), `WidgetSettings` validation, Open-Meteo adapter. |
| `glassdeck-win32` | Allowed (every block requires `// SAFETY:`) | `glassdeck-core` | `Progman`/`WorkerW` pinning, Dual-Surface windowing, OLE Drag & Drop, `.lnk`/AUMID launch, icons, DPI, DPAPI/CredMan, `SysListView32` recovery. |
| `glassdeck-render` | Forbidden except documented DirectComposition/wgpu surface bridge | `glassdeck-core`, `glassdeck-widgets` (view-models only) | `wgpu` DX12 pipeline, Dual-Kawase blur, SDF squircle shaders, `luminance_sample.wgsl`, `glyphon`/`cosmic-text`. |
| `glassdeck-app` | Forbidden | `glassdeck-core`, `glassdeck-widgets`, `glassdeck-win32`, `glassdeck-render` | Entry point, single-instance lock, `GetMessageW` event loop, effect runner, panic hook, `--restore-desktop-icons`. |

**Forbidden dependencies:**
- `glassdeck-core` and `glassdeck-widgets` MUST NEVER depend on `windows`, `wgpu`, `glassdeck-win32`, or `glassdeck-render`.
- `glassdeck-win32` and `glassdeck-render` MUST NEVER depend on each other (coordinated only by `glassdeck-app`).

---

## 2. Internal Boundary: `AppCommand` / `AppEffect`

Follow a strict unidirectional state-transition boundary:
1. OS, UI, and timer events are translated into strongly typed `AppCommand` values.
2. Pure domain handlers in `glassdeck-core` process `(State, AppCommand) -> Result<Vec<AppEffect>, DomainError>`.
3. `glassdeck-app` executes returned `AppEffect` items (SQLite writes, Win32 launches, `FocusOverlay` open/close, GPU frame invalidation, Open-Meteo HTTP refresh).
4. Domain logic MUST remain deterministic and 100% unit-testable without Win32 handles or GPU adapters.

---

## 3. Data Persistence (ERD v2.1)

### 3.1 Nine Canonical SQLite Tables
Store the database at `%APPDATA%\GlassDeck\glassdeck.db`. Every connection MUST execute:
```sql
PRAGMA journal_mode = WAL;
PRAGMA synchronous = FULL;
PRAGMA foreign_keys = ON;
```

Required tables:
1. `WORKSPACE_PROFILE` — Named workspace presets (`id`, `name`, `is_active`, `created_at`, `updated_at`).
2. `MONITOR_LAYOUT` — Per-monitor layout scoped to `WORKSPACE_PROFILE` (`id`, `profile_id`, `monitor_key`, `grid_cols`, `grid_rows`, `cell_size_px`, `work_area_json`). Separates multi-monitor layouts cleanly using work-area (`rcWork`) coordinates only.
3. `GLASS_THEME_CONFIG` — Per-profile Liquid Glass visual parameters (blur radius, tint RGBA, opacity, refraction strength, corner radius, adaptive contrast mode).
4. `APP_GROUP` — iPhone-style containers (`group_type`: `'classic_folder'` | `'app_library_tile'`), positioned on a `MONITOR_LAYOUT`.
5. `APP_ITEM` — Launchable shortcuts (`.lnk`, `.exe`, `AUMID`), either standalone on a `MONITOR_LAYOUT` or nested inside an `APP_GROUP`.
6. `WIDGET_INSTANCE` — Placed widget (`widget_type`: `'clock'` | `'calendar'` | `'notes'` | `'weather'`), grid span, `MONITOR_LAYOUT` FK, and `settings_json`.
7. `NOTE_ENTRY` — Individual notes linked to a Notes `WIDGET_INSTANCE` (`id`, `widget_id`, `title`, `body_markdown`, `is_pinned`, `updated_at`).
8. `CALENDAR_EVENT` — Local calendar entries (`id`, `widget_id`, `title`, `start_utc`, `end_utc`, `all_day`, `color_hex`).
9. `WEATHER_CACHE` — Cached Open-Meteo forecast payload (`location_key`, `payload_json`, `fetched_at_utc`, `expires_at_utc`).

### 3.2 Mandatory Schema Invariants
- **`APP_ITEM` Standalone vs Grouped `CHECK` Constraint:**
  An `APP_ITEM` MUST be either standalone on a monitor grid OR grouped inside an `APP_GROUP`, never both and never neither:
  ```sql
  CHECK (
    (group_id IS NULL AND monitor_layout_id IS NOT NULL AND grid_x IS NOT NULL AND grid_y IS NOT NULL)
    OR
    (group_id IS NOT NULL AND sort_order IS NOT NULL)
  )
  ```
- **Icon Path Separation on `APP_ITEM`:**
  - `custom_icon_path` (`TEXT NULL`): Explicit user-selected icon override. Preserved across shortcut rescans and cache purges.
  - `icon_cache_path` (`TEXT NULL`): Auto-extracted 256px PNG cached under `%LOCALAPPDATA%\GlassDeck\cache\icons\`. Safe to delete and regenerate on cache miss.
- **Atomic `.toml` Profile Export/Import:**
  Write serialized TOML to a sibling temp file, call `File::sync_all()`, and atomically swap into place via Win32 `MoveFileExW` (`MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH`). Validate schema version and entity invariants before committing an import transaction.

---

## 4. Canonical `WidgetSettings` JSON Schemas

All `WIDGET_INSTANCE.settings_json` payloads MUST deserialize into versioned, strongly typed Rust structs in `glassdeck-widgets` with explicit defaults:

### Clock (`widget_type = "clock"`)
```json
{
  "schema_version": 1,
  "style": "digital",
  "format_24h": true,
  "show_seconds": false,
  "show_date": true,
  "timezone": "local"
}
```
- `style`: `"digital"` | `"analog"`
- `timezone`: `"local"` or valid IANA timezone identifier

### Calendar (`widget_type = "calendar"`)
```json
{
  "schema_version": 1,
  "first_day_of_week": "monday",
  "show_week_numbers": false,
  "show_upcoming_events": true,
  "upcoming_days_limit": 7
}
```
- `first_day_of_week`: `"monday"` | `"sunday"`
- `upcoming_days_limit`: integer `1..=30`

### Notes (`widget_type = "notes"`)
```json
{
  "schema_version": 1,
  "active_note_id": null,
  "font_size_px": 14,
  "show_checklist_progress": true,
  "sort_order": "pinned_first"
}
```
- `font_size_px`: integer `12..=24`
- `sort_order`: `"pinned_first"` | `"updated_desc"` | `"manual"`

### Weather (`widget_type = "weather"`)
```json
{
  "schema_version": 1,
  "provider": "open_meteo",
  "location_mode": "manual",
  "city_name": "Ho Chi Minh City",
  "latitude": 10.8231,
  "longitude": 106.6297,
  "temperature_unit": "celsius",
  "refresh_interval_mins": 30
}
```
- `provider`: `"open_meteo"` (default; no API key required)
- `location_mode`: `"manual"` (default) | `"auto_opt_in"` (auto-location MUST be strictly opt-in)
- `temperature_unit`: `"celsius"` | `"fahrenheit"`
- `refresh_interval_mins`: integer `>= 15`

---

## 5. v1.0 Scope Lock & Hard Exclusions

Implement **Must + Should** requirements only. Do **NOT** implement or scaffold:
- **No Taskbar tampering** — never touch, hide, hook, or query `Shell_TrayWnd`.
- **No Smart Stack (`FR-WGT-06`)** — deferred beyond v1.0.
- **No Live Wallpaper capture (`FR-GLS-04`)** — v1.0 uses static `IDesktopWallpaper` textures only.
- **No WebView2 / Electron / CEF** — pure native Rust + `wgpu` DX12.
- **No DLL injection, global hooks (`SetWindowsHookEx`), or `cmd.exe /C`**.

### Performance & Packaging Targets
- Release binary: `<= 15 MB`
- Idle footprint: `< 0.5% CPU`, `< 50 MB RAM`, `~0% GPU`
- Active animations: `60–144 FPS`
- Target triples: `x86_64-pc-windows-msvc` and `aarch64-pc-windows-msvc`
