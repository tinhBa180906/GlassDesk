# Changelog

All notable changes to **GlassDesk** are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [1.0.0] - 2026-12-13

### Added
- **Core Domain & Persistence (`glassdesk-core`):**
  - Strict `#![forbid(unsafe_code)]` 5-crate DAG architecture with OS-neutral geometry (`RectI32`, `RectF32`, `GridMetrics`, `GridSolver`), `AppCommand`/`AppEffect` `WorkspaceStateStore`, SQLite WAL repository, TOML profile export/import, and versioned atomic JSON backup/restore with `pre-restore-*.json` rollback snapshots.
- **Windows Desktop Shell & System Integration (`glassdesk-win32`):**
  - Dual-topology desktop pinning (`ProgmanDirect` on Windows 11 24H2+ and `WorkerW` on Win10/11 23H2), `PerMonitorV2` DPI enumeration, `IDesktopWallpaper` COM reader, `DesktopSurfaceWindow` (`WS_EX_NOREDIRECTIONBITMAP`), `SetWindowRgn` click-through, and transient `FocusOverlayWindow` with dual-path Vietnamese IME (`WM_IME_COMPOSITION` + `WM_CHAR`).
  - Shell target resolution (`.exe`, `.lnk`, `.url`, Folders, Store AUMIDs), 256px PNG icon extraction, OLE `IDropTarget` (`CF_HDROP`), native right-click context menus, WinHTTP HTTPS-only client (`ADR-006`), `SystemTrayHost` (`TaskbarCreated` recovery), Single-Instance Mutex, `Ctrl+Alt+G` hotkey, `HKCU` Autostart, and `SysListView32` hide/restore.
- **Liquid Glass GPU Renderer (`glassdesk-render`):**
  - DX12-only `wgpu v26` pipeline with cached `0.5x` Dual-Kawase blur, `liquid_glass.wgsl` SDF squircle refraction & specular rim, `luminance_sample.wgsl` `64x32` WCAG 2.1 AA `>= 4.5:1` adaptive contrast, `icon_atlas.wgsl` (`512x512`, `1 MB` VRAM), `vector_shape.wgsl`, `cosmic-text` Vietnamese/Emoji glyph atlas, and `SpringRect` physics.
- **4 Native Desktop Widgets (`glassdesk-widgets`):**
  - Clock & World Clocks (Digital/Analog, `chrono-tz`), Calendar (Month/Week + read-only RFC 5545 `.ics`), Notes (UTF-8 Markdown + clickable checklists), and Weather (Open-Meteo + Vietnamese WMO `0..=99` + offline cache), with `NextWakeHint` scheduling.
- **Production Runtime & Settings (`glassdesk-app`):**
  - On-demand `MsgWaitForMultipleObjectsEx` session loop, 300ms Drag-to-Merge controller, 3-tab Liquid Glass Settings Panel with `>= 0.5px` blur debouncing, and non-blocking background weather worker.

### Performance
- Targeted `FontSystem` loading (`4` Windows UI font faces), immediate release of full-resolution `BackdropTexture` after building cached blur & luminance grids, `512x512` compact GPU icon atlas (`1024 KB` VRAM), and `0` rendered GPU frames during `5.0s` idle steady state (`524.0 ms` cold startup on `Intel(R) UHD Graphics`).

### Security & Reliability
- `#![forbid(unsafe_code)]` on `glassdesk-core` and `glassdesk-widgets`; zero `unsafe` in `glassdesk-app`; `ADR-002` FFI isolation in `glassdesk-win32`; `unwrap_used = "deny"` and `expect_used = "deny"` workspace-wide.
- 3-Layer crash-safe recovery for opt-in native desktop icon hiding (RAII `Drop`, panic hook, and persistent marker reconciled on startup or via `--restore-desktop-icons`).

### Packaging & Verification
- Multi-resolution `glassdesk.ico` (`16/32/48/256` RGBA), `PerMonitorV2` + `asInvoker` + `longPathAware` + `UTF-8` manifest, `VERSIONINFO 1.0.0.0`, GUI subsystem with `attach_parent_console_if_needed`, Inno Setup `GlassDesk.iss`, and `package_release.ps1` producing `GlassDesk-v1.0.0-win64-portable.zip` (`3.49 MB`) + `SHA256SUMS.txt`.
- Verified **126/126** offline tests passing, `glassdesk-core` at **86.03%** line coverage (`state/store.rs` **86.27%**), `glassdesk-widgets` at **93.21%** line coverage, and `0` `audit_rules.ps1` violations across 78 Rust files.
