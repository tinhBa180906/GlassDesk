---
name: win32-desktop-shell
description: >-
  Enforces Win32/COM safety invariants, Progman/WorkerW desktop pinning across Win10/11 23H2
  and Win11 24H2+, Dual-Surface windowing with Vietnamese IME, OLE Drag-and-Drop, Shell
  launching, DPAPI/Credential Manager, and SysListView32 crash recovery. Load whenever
  writing or reviewing code in glassdesk-win32 or any Windows OS integration.
---

# Win32 Desktop Shell & COM Standards

All Win32, Shell, and COM interop MUST live exclusively inside `crates/glassdesk-win32`.

---

## 1. Mandatory `unsafe` Hygiene

Every `unsafe` block or `unsafe fn` in `glassdesk-win32` MUST be immediately preceded by a `// SAFETY:` comment documenting:
1. Valid handle/pointer preconditions and non-null guarantees.
2. Thread affinity (UI STA thread vs background worker).
3. Lifetime and ownership (RAII wrapper or explicit release on drop).
4. Win32 `GetLastError()` / `HRESULT` error handling.

Wrap raw handles (`HWND`, `HICON`, `HDC`, `HANDLE`) in RAII newtypes that release resources in `Drop`. Never expose raw Win32 handles across the `glassdesk-core` boundary.

---

## 2. Desktop Pinning (`Progman` / `WorkerW`) & Explorer Recovery

### Dual-Topology Support (Win10/11 23H2 vs Win11 24H2+)
Windows 11 24H2 changed the desktop window hierarchy (raised desktop / child `WorkerW` under `Progman`). Pinning logic MUST support both topologies:
1. Locate `Progman` via `FindWindowW(w!("Progman"), None)`.
2. Send undocumented spawn message `0x052C` via `SendMessageTimeoutW` (`SMTO_NORMAL`, timeout `1000` ms) to ensure the desktop `WorkerW` exists.
3. **Topology A (Win10 / Win11 <= 23H2):** Enumerate top-level windows to find the `WorkerW` hosting `SHELLDLL_DefView`, then locate the adjacent sibling `WorkerW` behind desktop icons.
4. **Topology B (Win11 24H2+):** If `SHELLDLL_DefView` is a child of `Progman`, enumerate `Progman` child windows (`EnumChildWindows`) to locate the `WorkerW` child layer and attach/z-order `DesktopSurface` cleanly without breaking wallpaper or icon rendering.
5. Verify the resolved parent/z-order handle is valid before calling `SetParent` / `SetWindowPos`; never panic if Explorer is mid-restart.

### Explorer Restart Recovery (`TaskbarCreated`)
- Register `let msg_taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));`.
- When received in `WndProc`, re-run `Progman`/`WorkerW` discovery, re-pin `DesktopSurface`, re-enumerate monitor work areas, and trigger a wallpaper reload.

---

## 3. DPI Awareness & Monitor Work Area

- Declare `PerMonitorV2` DPI awareness in the application manifest (`dpiAwareness = PerMonitorV2`) and handle `WM_DPICHANGED` by resizing surfaces to the suggested `RECT` and updating scale factors.
- Enumerate monitors via `EnumDisplayMonitors` + `GetMonitorInfoW`.
- **Zero Taskbar Interference:** All grid bounds and widget placement MUST stay strictly inside `MONITORINFO.rcWork`. Never query, measure, hook, or manipulate `Shell_TrayWnd`.

---

## 4. Dual-Surface Windowing & Vietnamese IME

GlassDesk uses two distinct Win32 window surfaces:

| Surface | Style / Behavior | Purpose |
| :--- | :--- | :--- |
| `DesktopSurface` | Passive, borderless, `WS_EX_TOOLWINDOW \| WS_EX_NOACTIVATE \| WS_EX_NOREDIRECTIONBITMAP`, pinned to desktop layer. Geometric `WM_NCHITTEST` returns `HTTRANSPARENT` on empty regions. | Hosts desktop app groups and passive widgets without stealing focus from foreground apps. |
| `FocusOverlay` | Transient, focusable top-level window (`WS_POPUP \| WS_EX_NOREDIRECTIONBITMAP`). Spawned on demand; dismissed on `Esc` or click-away (`WM_ACTIVATE` with `WA_INACTIVE`). | Hosts Expanded Folder Modal, Notes text editing, and inline group/item renaming. |

### Vietnamese IME Input (Required on `FocusOverlay`)
- Handle `WM_IME_STARTCOMPOSITION`, `WM_IME_COMPOSITION`, `WM_IME_ENDCOMPOSITION`, and `WM_CHAR`.
- On `WM_IME_COMPOSITION`, query `ImmGetContext` / `ImmGetCompositionStringW`:
  - `GCS_COMPSTR` -> render live preedit/composition underline (supports UniKey, EVKey, Windows Telex/VNI).
  - `GCS_RESULTSTR` -> commit composed UTF-16 text (converted cleanly to UTF-8) into the active Notes/rename buffer.
- Always release the IMC with `ImmReleaseContext`.

---

## 5. Shell Integrations, Launching & Secrets

- **OLE Drag-and-Drop:** Call `OleInitialize(None)` on the UI STA thread. Register `IDropTarget` via `RegisterDragDrop` to accept `CF_HDROP` payloads (`.lnk`, `.exe`, folders) for adding items to the grid or folders.
- **Shortcut Resolution (`IShellLinkW`):** Resolve target path, arguments, working directory, icon location, and `PKEY_AppUserModel_ID` (via `IPropertyStore`) for Store/UWP/MSIX shortcuts.
- **High-DPI Icon Extraction (`IShellItemImageFactory`):** Extract 256×256px icons (`SIZE { cx: 256, cy: 256 }`, `SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK`) and save PNGs to `%LOCALAPPDATA%\GlassDesk\cache\icons\`. Never overwrite a user's `custom_icon_path`.
- **Safe App Launching (`ShellExecuteExW`):**
  - Classic apps / `.lnk`: launch via `ShellExecuteExW` (`SEE_MASK_INVOKEIDLIST` or direct verb `"open"`).
  - Store/UWP/MSIX apps: launch via `ShellExecuteExW` targeting `shell:AppsFolder\<AUMID>`.
  - **NEVER** invoke `cmd.exe /C` or concatenate shell command strings.
- **Credentials & Secrets:** Store any sensitive tokens/keys using Windows Credential Manager (`CredWriteW` / `CredReadW`) or DPAPI (`CryptProtectData` / `CryptUnprotectData`), never plaintext files.

---

## 6. `SysListView32` Safety & Crash Recovery

If the user opts in to hiding native Windows desktop icons (`SysListView32` under `SHELLDLL_DefView`):
1. Restore `ShowWindow(listview_hwnd, SW_SHOW)` on graceful shutdown.
2. Install a `std::panic::set_hook` in `glassdesk-app` that unconditionally calls the restore routine before process termination.
3. Implement the `--restore-desktop-icons` CLI flag so users can immediately restore native desktop icons after a power loss or hard kill.

---

## 7. Hard Prohibitions (Audit-Enforced)

- **NO `Shell_TrayWnd`** — never find, query, resize, hide, or subclass the Windows Taskbar.
- **NO `SetWindowsHookEx`** — never install global keyboard, mouse, or shell hooks.
- **NO DLL injection** — never use `CreateRemoteThread`, `WriteProcessMemory`, or inject into `explorer.exe`.
- **NO `cmd.exe /C`** — use `ShellExecuteExW` or direct Win32 APIs.
- **NO filesystem writes/deletes/moves outside `%APPDATA%\GlassDesk` and `%LOCALAPPDATA%\GlassDesk`** (except explicit user-chosen `.toml` export targets via Save File dialog).
