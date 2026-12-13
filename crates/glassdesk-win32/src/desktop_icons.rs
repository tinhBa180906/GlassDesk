//! Native Windows desktop icons (`SysListView32`) discovery, visibility control,
//! and RAII restoration (`WP-5.2`, `ADR-002`).
//!
//! Supports both Windows 11 24H2 (`Progman -> SHELLDLL_DefView -> SysListView32`) and
//! legacy `WorkerW -> SHELLDLL_DefView -> SysListView32` hierarchies without ever
//! touching or querying the Windows Taskbar window.

use std::panic::{AssertUnwindSafe, catch_unwind};

use glassdesk_core::DomainError;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, FindWindowW, GetClassNameW, IsWindowVisible, SW_HIDE, SW_SHOW,
    ShowWindow,
};
use windows::core::{BOOL, PCWSTR, w};

use crate::handle::NativeHwnd;
use crate::monitor::decode_utf16_z;

/// Desktop shell topology hosting the native `SysListView32` icon list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopIconsTopology {
    /// Windows 11 24H2+ raised desktop (`Progman -> SHELLDLL_DefView -> SysListView32`).
    ProgmanDirect,
    /// Legacy Win10 / Win11 23H2 (`WorkerW -> SHELLDLL_DefView -> SysListView32`).
    WorkerW,
}

/// Live snapshot of the native Windows desktop icon list (`SysListView32`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeDesktopIconsInfo {
    /// Detected shell topology.
    pub topology: DesktopIconsTopology,
    /// Handle to the hosting `SHELLDLL_DefView` window.
    pub def_view_hwnd: NativeHwnd,
    /// Handle to the `SysListView32` desktop icon list control.
    pub list_view_hwnd: NativeHwnd,
    /// Current Win32 `IsWindowVisible(list_view_hwnd)` state.
    pub currently_visible: bool,
}

/// Result report returned by [`restore_native_desktop_icons`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesktopIconsRestoreReport {
    /// `true` when `SysListView32` was found in the live Explorer desktop hierarchy.
    pub list_view_found: bool,
    /// Detected shell topology, if found.
    pub topology: Option<DesktopIconsTopology>,
    /// Whether `SysListView32` was already visible before `ShowWindow(SW_SHOW)`.
    pub was_visible_before: bool,
    /// Whether `SysListView32` is visible after `ShowWindow(SW_SHOW)`.
    pub visible_after: bool,
}

/// Discovers the live native Windows desktop `SysListView32` icon list across both
/// `ProgmanDirect` and `WorkerW` topologies without modifying visibility.
///
/// Returns `Ok(None)` cleanly if Explorer is temporarily restarting or absent.
///
/// # Errors
/// Returns [`DomainError::Platform`] only on unexpected Win32 enumeration failures.
pub fn inspect_native_desktop_icons() -> Result<Option<NativeDesktopIconsInfo>, DomainError> {
    // 1. Windows 11 24H2+ topology: Progman -> SHELLDLL_DefView -> SysListView32.
    // SAFETY: `FindWindowW` takes a static NUL-terminated class literal.
    if let Ok(progman) = unsafe { FindWindowW(w!("Progman"), PCWSTR::null()) }
        && !progman.0.is_null()
        && let Some(info) = inspect_child_defview(progman, DesktopIconsTopology::ProgmanDirect)
    {
        return Ok(Some(info));
    }

    // 2. Legacy / WorkerW topology: enumerate top-level `WorkerW` windows hosting `SHELLDLL_DefView`.
    let mut found: Option<NativeDesktopIconsInfo> = None;
    let found_ptr: *mut Option<NativeDesktopIconsInfo> = &mut found;
    // SAFETY: `enum_workerw_defview_proc` is panic-guarded and `found_ptr` outlives `EnumWindows`.
    let _ = unsafe { EnumWindows(Some(enum_workerw_defview_proc), LPARAM(found_ptr as isize)) };

    Ok(found)
}

/// Sets native desktop icon (`SysListView32`) visibility (`SW_SHOW` / `SW_HIDE`).
///
/// Returns `Ok(true)` if `SysListView32` was found and updated, or `Ok(false)` if absent.
///
/// # Errors
/// Returns [`DomainError`] if inspection fails.
pub fn set_native_desktop_icons_visible(visible: bool) -> Result<bool, DomainError> {
    let Some(info) = inspect_native_desktop_icons()? else {
        return Ok(false);
    };
    let cmd = if visible { SW_SHOW } else { SW_HIDE };
    // SAFETY: `info.list_view_hwnd` was freshly resolved from the live Explorer hierarchy.
    let _ = unsafe { ShowWindow(info.list_view_hwnd.to_win32(), cmd) };
    Ok(true)
}

/// Freshly resolves `SysListView32` and idempotently restores it via `ShowWindow(SW_SHOW)`.
///
/// Immune to stale `HWND`s if `explorer.exe` restarted mid-session.
///
/// # Errors
/// Returns [`DomainError`] if live inspection fails.
pub fn restore_native_desktop_icons() -> Result<DesktopIconsRestoreReport, DomainError> {
    let Some(info) = inspect_native_desktop_icons()? else {
        return Ok(DesktopIconsRestoreReport {
            list_view_found: false,
            topology: None,
            was_visible_before: false,
            visible_after: false,
        });
    };

    let list_view = info.list_view_hwnd.to_win32();
    // SAFETY: `list_view` is a freshly resolved `SysListView32` handle.
    let _ = unsafe { ShowWindow(list_view, SW_SHOW) };
    // SAFETY: Query post-restore visibility on the freshly resolved `list_view`.
    let visible_after = unsafe { IsWindowVisible(list_view) }.as_bool();

    Ok(DesktopIconsRestoreReport {
        list_view_found: true,
        topology: Some(info.topology),
        was_visible_before: info.currently_visible,
        visible_after,
    })
}

/// RAII guard that tracks whether *GlassDesk itself* hid native desktop icons so user-hidden
/// icons are never forced visible on exit.
#[derive(Debug, Default)]
pub struct NativeDesktopIconsGuard {
    hid_by_glassdesk: bool,
}

impl NativeDesktopIconsGuard {
    /// Creates an inactive guard (`hid_by_glassdesk = false`).
    #[must_use]
    pub const fn new_inactive() -> Self {
        Self {
            hid_by_glassdesk: false,
        }
    }

    /// Returns `true` if this guard currently owns a GlassDesk-initiated hide of `SysListView32`.
    #[must_use]
    pub const fn is_hidden_by_guard(&self) -> bool {
        self.hid_by_glassdesk
    }

    /// Hides native desktop icons ONLY if they are currently visible.
    ///
    /// Returns `Ok(true)` if hidden by this guard, or `Ok(false)` if icons were already hidden
    /// by the user (or Explorer was absent).
    ///
    /// # Errors
    /// Returns [`DomainError`] if live Win32 inspection fails.
    pub fn hide_if_currently_visible(&mut self) -> Result<bool, DomainError> {
        if self.hid_by_glassdesk {
            return Ok(true);
        }
        let Some(info) = inspect_native_desktop_icons()? else {
            return Ok(false);
        };
        if !info.currently_visible {
            return Ok(false);
        }
        // SAFETY: `info.list_view_hwnd` is freshly resolved and currently visible.
        let _ = unsafe { ShowWindow(info.list_view_hwnd.to_win32(), SW_HIDE) };
        self.hid_by_glassdesk = true;
        Ok(true)
    }

    /// Restores native desktop icons ONLY if this guard hid them.
    ///
    /// # Errors
    /// Returns [`DomainError`] if restoration fails.
    pub fn restore_if_hidden_by_guard(&mut self) -> Result<bool, DomainError> {
        if !self.hid_by_glassdesk {
            return Ok(false);
        }
        let _ = restore_native_desktop_icons()?;
        self.hid_by_glassdesk = false;
        Ok(true)
    }
}

impl Drop for NativeDesktopIconsGuard {
    fn drop(&mut self) {
        if self.hid_by_glassdesk {
            let _ = restore_native_desktop_icons();
            self.hid_by_glassdesk = false;
        }
    }
}

fn inspect_child_defview(
    parent: HWND,
    topology: DesktopIconsTopology,
) -> Option<NativeDesktopIconsInfo> {
    // SAFETY: `parent` is a live top-level desktop host (`Progman` or `WorkerW`).
    let def_view =
        unsafe { FindWindowExW(Some(parent), None, w!("SHELLDLL_DefView"), PCWSTR::null()) }
            .ok()?;
    if def_view.0.is_null() {
        return None;
    }
    // SAFETY: `def_view` is a live `SHELLDLL_DefView` window; find its `SysListView32` child.
    let list_view =
        unsafe { FindWindowExW(Some(def_view), None, w!("SysListView32"), PCWSTR::null()) }.ok()?;
    if list_view.0.is_null() {
        return None;
    }
    let def_view_hwnd = NativeHwnd::from_win32(def_view)?;
    let list_view_hwnd = NativeHwnd::from_win32(list_view)?;
    // SAFETY: `list_view` is a valid `SysListView32` window handle.
    let currently_visible = unsafe { IsWindowVisible(list_view) }.as_bool();

    Some(NativeDesktopIconsInfo {
        topology,
        def_view_hwnd,
        list_view_hwnd,
        currently_visible,
    })
}

unsafe extern "system" fn enum_workerw_defview_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let keep_going = catch_unwind(AssertUnwindSafe(|| -> bool {
        let mut class_buf = [0u16; 64];
        // SAFETY: `hwnd` is enumerated by `EnumWindows` and `class_buf` is stack-allocated.
        let len = unsafe { GetClassNameW(hwnd, &mut class_buf) };
        if len <= 0 {
            return true;
        }
        let class_name = decode_utf16_z(&class_buf[..len as usize]);
        if class_name != "WorkerW" {
            return true;
        }
        if let Some(info) = inspect_child_defview(hwnd, DesktopIconsTopology::WorkerW) {
            let out_ptr = lparam.0 as *mut Option<NativeDesktopIconsInfo>;
            if !out_ptr.is_null() {
                // SAFETY: `out_ptr` points to `found` on the `EnumWindows` caller's stack.
                unsafe { *out_ptr = Some(info) };
            }
            return false;
        }
        true
    }));

    match keep_going {
        Ok(true) => BOOL(1),
        Ok(false) | Err(_) => BOOL(0),
    }
}
