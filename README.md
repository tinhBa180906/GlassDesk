# GlassDesk v1.0.0

**Native Liquid Glass Desktop Environment for Windows 11 24H2+** — written in **Rust 2024** with **wgpu (DirectX 12)** and **DirectComposition** (zero Electron, zero WebView2).

GlassDesk pins a hardware-accelerated, click-through Liquid Glass interactive surface onto the Windows desktop layer (`Progman` / `WorkerW`) with iOS-style app grouping, four native desktop widgets, adaptive WCAG AA contrast, and an on-demand `MsgWaitForMultipleObjectsEx` event loop that renders `0` frames at idle.

---

## Key Features

- **Liquid Glass Rendering Pipeline (`wgpu v26` DX12 + DirectComposition)**
  - `0.5x`-resolution cached **Dual-Kawase** backdrop blur (`kawase_downsample.wgsl` / `kawase_upsample.wgsl`), rebuilt only on wallpaper, monitor work-area, or `>= 0.5px` blur-radius changes.
  - Pre-multiplied alpha SDF squircle refraction, noise grain, and pointer-reactive specular rim (`liquid_glass.wgsl`).
  - **GPU Adaptive Contrast Engine (`luminance_sample.wgsl`)**: samples a `64x32` perceptual luminance grid on backdrop load and guarantees **WCAG 2.1 AA `>= 4.5:1`** text contrast per card with hysteresis.
  - Cross-process `SetWindowRgn` click-through so empty desktop space passes clicks natively to Windows Explorer.
- **iOS-Style App Grouping & Vietnamese Input**
  - `ClassicFolder` (`3x3` mini preview) and `AppLibraryTile` (`3` quick-launch icons + `2x2` overflow quadrant) with deterministic `SpringRect` animations.
  - OLE `IDropTarget` (`CF_HDROP`) drag-and-drop for `.exe`, `.lnk`, `.url`, folders, and Store/MSIX AUMIDs, plus 256px Shell icon extraction (`IShellItemImageFactory`) packed into a `512x512` (`1 MB` VRAM) GPU atlas.
  - **300ms Drag-to-Merge** dwell controller and transient `FocusOverlay` modal with `3x3`/`4x4` pagination, Quick Filter, and dual-path Vietnamese input (`WM_IME_COMPOSITION` Telex/VNI + `WM_CHAR` UniKey/EVKey).
- **4 Native Liquid Glass Widgets (`Small2x2`, `Medium4x2`, `Large4x4`)**
  - **Clock & World Clocks:** Digital (`24h`/`12h`), continuous Analog hands, Vietnamese date formatting, and DST-accurate IANA timezones (`chrono-tz`).
  - **Calendar:** Month (`5x7`/`6x7`) & Week (`7`-day) grids, local events, and read-only RFC 5545 `.ics` import.
  - **Notes:** UTF-8-safe Markdown & inline styling, pinned multi-note tabs, and clickable checklist toggling persisted atomically to SQLite WAL.
  - **Weather:** Open-Meteo HTTPS forecast/geocoding via native WinHTTP (`ADR-006`, zero `tokio`/`reqwest`), full Vietnamese WMO `0..=99` mapping, and offline cache fallback.
- **Windows Integration, Persistence & Safety**
  - Single-Instance Named Mutex, System Tray (`Shell_NotifyIconW`) with `TaskbarCreated` recovery, `Ctrl+Alt+G` global hotkey, and zero-UAC per-user `HKCU` Autostart.
  - 3-tab Liquid Glass Settings Panel (`Giao diện & Kính`, `Hồ sơ & Bố cục`, `Sao lưu & Hệ thống`).
  - SQLite WAL repository with atomic JSON backup export/import (`pre-restore-*.json` safety snapshot).
  - Opt-in native desktop icons (`SysListView32`) hiding with **3-Layer Crash-Safe Recovery** (RAII `Drop`, panic hook, and persistent marker + `--restore-desktop-icons`).

---

## Architecture (Strict 5-Crate DAG)

```text
                glassdesk-core  (#![forbid(unsafe_code)])
               /       |        \
  glassdesk-win32  glassdesk-render  glassdesk-widgets (#![forbid(unsafe_code)])
               \       |        /
                 glassdesk-app  (zero unsafe)
```

- **`glassdesk-core`:** OS-neutral domain models, `rcWork` `GridSolver`, pure `AppCommand`/`AppEffect` `WorkspaceStateStore`, SQLite WAL repository, and atomic TOML/JSON backup.
- **`glassdesk-win32`:** FFI-isolated Windows integration (`ADR-002`: zero `windows::Win32::*` types leaked in public API) — `DesktopSurfaceWindow`, `FocusOverlayWindow`, `SystemTrayHost`, `IDesktopWallpaper`, Shell launcher/icon extractor, OLE `IDropTarget`, WinHTTP client (`ADR-006`), `SysListView32` recovery, and `attach_parent_console_if_needed`.
- **`glassdesk-render`:** DX12-only `wgpu` pipelines (`DualKawaseBlurPipeline`, `LuminanceSamplerPipeline`, `LiquidGlassPipeline`, `ShapeRenderPipeline`, `IconRenderPipeline`, `TextRenderEngine` via `cosmic-text`, and `SpringRect`).
- **`glassdesk-widgets`:** Pure evaluators and `NextWakeHint` on-demand scheduling for Clock, Calendar, Notes, and Weather.
- **`glassdesk-app`:** Production `MsgWaitForMultipleObjectsEx` event loop, interaction controllers, Settings/Widget/Modal scene builders, and CLI diagnostics.

---

## Requirements

- **OS:** Windows 11 24H2 (Build 26100+) x64 (also compatible with Windows 10/11 23H2 `WorkerW` topology).
- **GPU:** DirectX 12-capable GPU.
- **Build Toolchain (from source):** Rust `1.85+` (Edition 2024), MSVC Build Tools, Windows 10/11 SDK (`rc.exe`).

---

## Build, Test, & Package

```powershell
# Run formatting, Clippy, and architectural audit
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
powershell -ExecutionPolicy Bypass -File .agents\skills\glassdesk-qa-gate\scripts\audit_rules.ps1

# Run full offline workspace test suite
cargo test --workspace

# Build release GUI binary + Portable ZIP + SHA256SUMS.txt
powershell -ExecutionPolicy Bypass -File packaging\scripts\package_release.ps1
```

> **PowerShell CLI Note:** Release `glassdesk.exe` uses `IMAGE_SUBSYSTEM_WINDOWS_GUI` (`Subsystem = 2`) so Explorer launches never flash a console window. When inspecting CLI output from PowerShell, pipe to `Out-String` (e.g., `.\target\release\glassdesk.exe --help | Out-String`).

---

## CLI Reference

| Flag | Description |
| --- | --- |
| *(none)* | Start GlassDesk interactive desktop overlay |
| `--portable` | Store DB, cache, backups, and logs under `<exe_dir>\data` |
| `--minimized` | Start hidden in the System Tray until toggled (`Ctrl+Alt+G`) |
| `--smoke-session-ms <N>` | Run bounded production session smoke check (`100..=15000` ms) and exit |
| `--restore-desktop-icons` | Force-restore native Windows `SysListView32` desktop icons and clear marker |
| `--export-backup <path>` | Export workspace state as an atomic JSON backup |
| `--import-backup <path>` | Validate and restore a JSON backup into SQLite WAL |
| `--diag-desktop` / `--diag-render` / `--diag-shell` / `--diag-weather` / `--diag-system` | Live Win32, DX12, Shell, WinHTTP, and Tray diagnostics |
| `--bench-m4` | Run Milestone M4 steady-state memory & idle benchmark |
| `-h`, `--help`, `-V`, `--version` | Print CLI usage or version information |

---

## Verified `v1.0.0` Telemetry & Quality Gate

| Metric | Verified Result |
| --- | --- |
| Workspace Tests | **126 passed, 0 failed, 0 ignored** |
| `glassdesk-core` Line Coverage | **86.03%** (`state/store.rs`: **86.27%**) |
| `glassdesk-widgets` Line Coverage | **93.21%** |
| Architectural Audit (`audit_rules.ps1`) | **0 violations** across 78 Rust files |
| Release Binary (`glassdesk.exe`) | **9.16 MB** (`9,606,144` bytes), PE `Subsystem = 2` (`WINDOWS_GUI`), `VERSIONINFO 1.0.0.0` |
| Portable Archive | **3.49 MB** (`3,663,097` bytes, `GlassDesk-v1.0.0-win64-portable.zip`) |
| Cold Startup (`Intel(R) UHD Graphics`) | **524.0 ms** (`1920x1200 @ 1.50x DPI`) |
| Idle GPU Frames (`5.0s` steady state) | **0 frames rendered** |
| Idle Working Set / Private Commit | **259.70 MB** / **248.21 MB** (Intel iGPU DX12 UMA baseline) |

See [docs/USER_GUIDE.md](docs/USER_GUIDE.md) for end-user instructions and [CHANGELOG.md](CHANGELOG.md) for release history.
