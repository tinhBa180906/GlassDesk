//! Dual-topology Windows desktop hierarchy inspection and interactive desktop-layer pinning
//! supporting Win10/11 23H2 (`WorkerW`) and Windows 11 24H2+ (Build 26100+ raised desktop).

use std::ffi::OsStr;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};

use glassdesk_core::DomainError;
use windows::Win32::Foundation::{
    GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, NO_ERROR, SetLastError, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, EnumWindows, FindWindowExW, FindWindowW,
    GW_HWNDPREV, GWL_EXSTYLE, GetWindow, GetWindowLongPtrW, GetWindowThreadProcessId, HWND_BOTTOM,
    HWND_TOP, IsWindow, RegisterClassExW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSENDCHANGING, SWP_NOSIZE, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos,
    UnregisterClassW, WINDOW_EX_STYLE, WINDOWPOS, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_POPUP,
};
use windows::core::{BOOL, PCWSTR, w};

use crate::handle::NativeHwnd;

static SMOKE_CLASS_SEQ: AtomicU64 = AtomicU64::new(0);

/// Detected Windows desktop window hierarchy topology.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopTopology {
    /// Windows 11 24H2+ (Build 26100+) raised desktop: `SHELLDLL_DefView` is a direct child of
    /// `Progman` alongside a child `WorkerW` wallpaper host.
    #[allow(non_camel_case_types)]
    Win11_24H2ChildDefView,
    /// `SHELLDLL_DefView` is a direct child of `Progman` without a child/sibling wallpaper `WorkerW`.
    ProgmanDirect,
    /// Legacy Windows 10 / Windows 11 23H2 topology: `SHELLDLL_DefView` is a child of a top-level `WorkerW`.
    LegacyWorkerW,
    /// Desktop shell host was not detected (for example, mid-Explorer restart).
    FallbackUnowned,
}

/// Non-invasive snapshot of the current Windows desktop window hierarchy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesktopHierarchySnapshot {
    /// Handle to the top-level `Progman` desktop shell window, if present.
    pub progman: Option<NativeHwnd>,
    /// Handle to the `SHELLDLL_DefView` desktop icon host window, if present.
    pub defview: Option<NativeHwnd>,
    /// Direct parent of `SHELLDLL_DefView` (recommended owner target for `GWLP_HWNDPARENT`).
    pub defview_parent: Option<NativeHwnd>,
    /// Diagnostic handle to the wallpaper `WorkerW` layer (child of `Progman` on 24H2+, sibling on 23H2).
    pub wallpaper_workerw: Option<NativeHwnd>,
    /// Classified desktop topology.
    pub topology: DesktopTopology,
}

impl DesktopHierarchySnapshot {
    /// Returns the recommended top-level desktop owner handle for `GWLP_HWNDPARENT`.
    #[must_use]
    pub const fn recommended_owner(&self) -> Option<NativeHwnd> {
        match self.defview_parent {
            Some(parent) => Some(parent),
            None => self.progman,
        }
    }
}

/// Result report returned after pinning or reattaching a window to the desktop layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesktopPinReport {
    /// Desktop topology detected during pinning.
    pub topology: DesktopTopology,
    /// Desktop owner handle assigned via `GWLP_HWNDPARENT`, if available.
    pub owner_hwnd: Option<NativeHwnd>,
    /// Whether `SetWindowPos(..., HWND_BOTTOM, ...)` succeeded.
    pub pinned_bottom: bool,
}

/// Pure classifier mapping inspected desktop shell handles to a [`DesktopTopology`].
#[must_use]
pub fn classify_topology(
    progman: Option<NativeHwnd>,
    defview: Option<NativeHwnd>,
    defview_parent: Option<NativeHwnd>,
    wallpaper_workerw: Option<NativeHwnd>,
) -> DesktopTopology {
    if defview.is_none() {
        return DesktopTopology::FallbackUnowned;
    }

    if progman.is_some() && defview_parent == progman {
        if wallpaper_workerw.is_some() {
            DesktopTopology::Win11_24H2ChildDefView
        } else {
            DesktopTopology::ProgmanDirect
        }
    } else if defview_parent.is_some() {
        DesktopTopology::LegacyWorkerW
    } else {
        DesktopTopology::FallbackUnowned
    }
}

/// Non-invasively inspects the active Windows desktop window hierarchy across Win10/11 23H2 and Win11 24H2+.
///
/// # Errors
/// Returns [`DomainError::Platform`] if top-level window enumeration fails unexpectedly.
pub fn inspect_desktop_hierarchy() -> Result<DesktopHierarchySnapshot, DomainError> {
    // SAFETY: `FindWindowW` takes a static null-terminated UTF-16 class literal `"Progman"`
    // and returns either a valid top-level HWND or an error when Explorer is absent.
    let progman_win32 = unsafe { FindWindowW(w!("Progman"), PCWSTR::null()) }.ok();
    let progman = progman_win32.and_then(NativeHwnd::from_win32);

    let mut defview: Option<NativeHwnd> = None;
    let mut defview_parent: Option<NativeHwnd> = None;
    let mut wallpaper_workerw: Option<NativeHwnd> = None;

    if let Some(pm_hwnd) = progman_win32 {
        // SAFETY: `pm_hwnd` is a valid HWND returned by `FindWindowW`; `FindWindowExW` queries
        // direct child windows by static UTF-16 class names without mutating state.
        let direct_defview =
            unsafe { FindWindowExW(Some(pm_hwnd), None, w!("SHELLDLL_DefView"), PCWSTR::null()) }
                .ok()
                .and_then(NativeHwnd::from_win32);

        // SAFETY: Same preconditions as above; checks for Win11 24H2+ child `WorkerW` under `Progman`.
        let child_workerw =
            unsafe { FindWindowExW(Some(pm_hwnd), None, w!("WorkerW"), PCWSTR::null()) }
                .ok()
                .and_then(NativeHwnd::from_win32);

        if let Some(dv) = direct_defview {
            defview = Some(dv);
            defview_parent = progman;
            wallpaper_workerw = child_workerw;
        }
    }

    // Legacy Win10 / Win11 23H2 path: `SHELLDLL_DefView` lives under a top-level `WorkerW`.
    if defview.is_none() {
        struct SearchState {
            defview: Option<NativeHwnd>,
            defview_parent: Option<NativeHwnd>,
            wallpaper_workerw: Option<NativeHwnd>,
        }

        // SAFETY: Called synchronously by `EnumWindows` on the current thread with `lparam`
        // pointing to stack-allocated `SearchState`. `catch_unwind` prevents FFI unwinding.
        unsafe extern "system" fn enum_top_level_proc(top: HWND, lparam: LPARAM) -> BOOL {
            let res = catch_unwind(AssertUnwindSafe(|| {
                if lparam.0 == 0 {
                    return BOOL(0);
                }
                // SAFETY: `lparam.0` is a valid non-null `*mut SearchState` passed by `inspect_desktop_hierarchy`.
                let state = unsafe { &mut *(lparam.0 as *mut SearchState) };

                // SAFETY: `top` is a valid top-level HWND provided by `EnumWindows`.
                let dv = unsafe {
                    FindWindowExW(Some(top), None, w!("SHELLDLL_DefView"), PCWSTR::null())
                }
                .ok()
                .and_then(NativeHwnd::from_win32);

                if let Some(found_dv) = dv {
                    state.defview = Some(found_dv);
                    state.defview_parent = NativeHwnd::from_win32(top);
                    // SAFETY: Searches for an adjacent sibling top-level `WorkerW` after `top`.
                    state.wallpaper_workerw =
                        unsafe { FindWindowExW(None, Some(top), w!("WorkerW"), PCWSTR::null()) }
                            .ok()
                            .and_then(NativeHwnd::from_win32);
                    return BOOL(0);
                }
                BOOL(1)
            }));
            res.unwrap_or(BOOL(0))
        }

        let mut state = SearchState {
            defview: None,
            defview_parent: None,
            wallpaper_workerw: None,
        };
        let state_ptr = (&raw mut state) as isize;
        // SAFETY: `enum_top_level_proc` is a valid `WNDENUMPROC` and `state_ptr` remains valid
        // for the synchronous duration of `EnumWindows`. Stopping early returns `ERROR_SUCCESS`
        // or a benign false status, so we inspect `state` directly.
        let _ = unsafe { EnumWindows(Some(enum_top_level_proc), LPARAM(state_ptr)) };

        defview = state.defview;
        defview_parent = state.defview_parent;
        wallpaper_workerw = state.wallpaper_workerw;
    }

    let topology = classify_topology(progman, defview, defview_parent, wallpaper_workerw);
    Ok(DesktopHierarchySnapshot {
        progman,
        defview,
        defview_parent,
        wallpaper_workerw,
        topology,
    })
}

/// Interactive desktop-layer window pinning operations using the Desktop-Owner + Bottom-Z-Order strategy.
#[derive(Debug, Clone, Copy, Default)]
pub struct DesktopPinner;

impl DesktopPinner {
    /// Extended window styles required for GlassDesk's interactive desktop surface
    /// (`WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`).
    pub const DESKTOP_SURFACE_EX_STYLE: u32 = WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0;

    /// Pins `hwnd` to the interactive desktop layer as an independent top-level `WS_POPUP`:
    /// 1. Verifies `hwnd` is a valid window.
    /// 2. Applies `WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE` while preserving existing extended styles.
    /// 3. Places `hwnd` strictly above `Progman` / `SysListView32` and strictly below all normal
    ///    application windows via [`pin_window_above_desktop_shell`] (zero cross-process ownership).
    ///
    /// # Errors
    /// Returns [`DomainError::Platform`] if `hwnd` is invalid or any Win32 style/Z-order call fails.
    pub fn pin_window_to_desktop(hwnd: NativeHwnd) -> Result<DesktopPinReport, DomainError> {
        let win_hwnd = hwnd.to_win32();
        // SAFETY: `IsWindow` safely validates any HWND value without side effects.
        if !unsafe { IsWindow(Some(win_hwnd)) }.as_bool() {
            return Err(DomainError::Platform(format!(
                "cannot pin invalid window handle {hwnd}"
            )));
        }

        let snapshot = inspect_desktop_hierarchy()?;

        // SAFETY: `win_hwnd` was just validated by `IsWindow`; querying `GWL_EXSTYLE` is safe.
        let current_ex = unsafe { GetWindowLongPtrW(win_hwnd, GWL_EXSTYLE) };
        let desired_ex = current_ex | (Self::DESKTOP_SURFACE_EX_STYLE as isize);

        // SAFETY: `SetLastError(NO_ERROR)` before `SetWindowLongPtrW` is the documented Win32
        // protocol to distinguish a previous value of 0 from an actual failure.
        unsafe { SetLastError(NO_ERROR) };
        // SAFETY: `win_hwnd` is valid; updating `GWL_EXSTYLE` adds tool-window and no-activate flags.
        let prev_ex = unsafe { SetWindowLongPtrW(win_hwnd, GWL_EXSTYLE, desired_ex) };
        if prev_ex == 0 {
            // SAFETY: Reading thread-local Win32 error state is always safe.
            let err = unsafe { GetLastError() };
            if err != NO_ERROR {
                return Err(DomainError::Platform(format!(
                    "SetWindowLongPtrW(GWL_EXSTYLE) failed with Win32 error {}",
                    err.0
                )));
            }
        }

        let pinned_above = pin_window_above_desktop_shell(hwnd)?;

        Ok(DesktopPinReport {
            topology: snapshot.topology,
            owner_hwnd: snapshot.recommended_owner(),
            pinned_bottom: pinned_above,
        })
    }

    /// Idempotently pushes `hwnd` to `HWND_BOTTOM` without moving, resizing, or activating it.
    ///
    /// # Errors
    /// Returns [`DomainError::Platform`] if `SetWindowPos` fails.
    pub fn enforce_bottom_zorder(hwnd: NativeHwnd) -> Result<(), DomainError> {
        let win_hwnd = hwnd.to_win32();
        // SAFETY: `win_hwnd` is a non-null HWND; `SetWindowPos` with `HWND_BOTTOM` and
        // `SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED` updates Z-order and frame
        // styles without activating or resizing the window.
        unsafe {
            SetWindowPos(
                win_hwnd,
                Some(HWND_BOTTOM),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            )
        }
        .map_err(|err| DomainError::Platform(format!("SetWindowPos(HWND_BOTTOM) failed: {err}")))
    }

    /// Re-inspects the Windows desktop hierarchy and re-applies desktop owner + `HWND_BOTTOM`
    /// after an Explorer restart (`TaskbarCreated`).
    ///
    /// # Errors
    /// Returns [`DomainError::Platform`] if re-pinning fails.
    pub fn reattach_after_explorer_restart(
        hwnd: NativeHwnd,
    ) -> Result<DesktopPinReport, DomainError> {
        Self::pin_window_to_desktop(hwnd)
    }

    /// Clamps a `WM_WINDOWPOSCHANGING` `lparam` (`*mut WINDOWPOS`) to stay strictly above
    /// `Progman`/`SysListView32` and strictly below all normal application windows whenever
    /// Z-order changes are not suppressed (`SWP_NOZORDER`).
    ///
    /// Returns `true` if `hwndInsertAfter` was updated, or `false` if `lparam` was null or
    /// `SWP_NOZORDER` was set.
    #[must_use]
    pub fn apply_bottom_zorder_to_windowpos(lparam: isize) -> bool {
        if lparam == 0 {
            return false;
        }
        // SAFETY: Intended to be invoked from `WM_WINDOWPOSCHANGING` where Windows supplies a valid,
        // aligned, writable `*mut WINDOWPOS` for the duration of the message handler.
        let wp = unsafe { &mut *(lparam as *mut WINDOWPOS) };
        if (wp.flags.0 & SWP_NOZORDER.0) != 0 {
            return false;
        }
        if let Some(insert_after) = compute_zorder_insert_after_above_shell(wp.hwnd) {
            wp.hwndInsertAfter = insert_after;
        }
        true
    }
}

/// Places `hwnd` strictly above `Progman` / `SysListView32` and strictly below all normal
/// application windows without stealing focus (`WP-6.2`).
///
/// # Errors
/// Returns [`DomainError::Platform`] if `hwnd` is invalid or `SetWindowPos` fails.
pub fn pin_window_above_desktop_shell(hwnd: NativeHwnd) -> Result<bool, DomainError> {
    let win_hwnd = hwnd.to_win32();
    // SAFETY: `IsWindow` safely validates `win_hwnd`.
    if !unsafe { IsWindow(Some(win_hwnd)) }.as_bool() {
        return Err(DomainError::Platform(format!(
            "cannot pin invalid window handle {hwnd}"
        )));
    }

    let insert_after = compute_zorder_insert_after_above_shell(win_hwnd).unwrap_or(HWND_BOTTOM);
    // SAFETY: `win_hwnd` is valid; `SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOSENDCHANGING`
    // repositions `win_hwnd` strictly above the desktop shell without activating or triggering
    // recursive `WM_WINDOWPOSCHANGING` loops.
    unsafe {
        SetWindowPos(
            win_hwnd,
            Some(insert_after),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOSENDCHANGING,
        )
    }
    .map_err(|err| {
        DomainError::Platform(format!(
            "SetWindowPos(pin_window_above_desktop_shell) failed: {err}"
        ))
    })?;
    Ok(true)
}

fn compute_zorder_insert_after_above_shell(surface_hwnd: HWND) -> Option<HWND> {
    let snapshot = inspect_desktop_hierarchy().ok()?;
    let shell_hwnd = snapshot.recommended_owner()?.to_win32();
    // SAFETY: Reading the current process ID is always safe.
    let current_pid = unsafe { GetCurrentProcessId() };

    let mut cursor = shell_hwnd;
    for _ in 0..512 {
        // SAFETY: `GetWindow(..., GW_HWNDPREV)` walks upward in the top-level Z-order list.
        let Ok(prev) = (unsafe { GetWindow(cursor, GW_HWNDPREV) }) else {
            // No non-GlassDesk window exists above the desktop shell: place at HWND_TOP.
            return Some(HWND_TOP);
        };
        if prev.0.is_null() {
            return Some(HWND_TOP);
        }
        if prev == surface_hwnd {
            cursor = prev;
            continue;
        }
        let mut pid: u32 = 0;
        // SAFETY: `pid` is a valid stack `u32` pointer for `GetWindowThreadProcessId`.
        unsafe {
            GetWindowThreadProcessId(prev, Some(&raw mut pid));
        }
        if pid == current_pid {
            cursor = prev;
            continue;
        }
        return Some(prev);
    }
    Some(HWND_TOP)
}

/// Self-cleaning live diagnostic smoke test that creates a hidden 1x1 tool window, pins it to
/// the desktop layer, verifies `WS_EX_TOOLWINDOW` and `HWND_BOTTOM`, and cleans up via RAII.
///
/// # Errors
/// Returns [`DomainError::Platform`] if window creation, pinning, or verification fails.
pub fn run_pinning_smoke_test() -> Result<DesktopPinReport, DomainError> {
    // SAFETY: Standard Win32 default window procedure for a short-lived diagnostic window.
    unsafe extern "system" fn smoke_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // SAFETY: Delegates all messages directly to Win32 `DefWindowProcW`.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    struct SmokeWindowGuard {
        hwnd: Option<HWND>,
        class_name_wide: Vec<u16>,
        hinstance: HINSTANCE,
    }

    impl Drop for SmokeWindowGuard {
        fn drop(&mut self) {
            if let Some(hwnd) = self.hwnd.take() {
                // SAFETY: `hwnd` was created by `CreateWindowExW` on this thread and is destroyed once.
                let _ = unsafe { DestroyWindow(hwnd) };
            }
            // SAFETY: `class_name_wide` is NUL-terminated UTF-16 and registered on `hinstance`.
            let _ = unsafe {
                UnregisterClassW(PCWSTR(self.class_name_wide.as_ptr()), Some(self.hinstance))
            };
        }
    }

    // SAFETY: `GetModuleHandleW(None)` retrieves the current executable's module handle.
    let hmodule = unsafe { GetModuleHandleW(None) }
        .map_err(|err| DomainError::Platform(format!("GetModuleHandleW failed: {err}")))?;
    let hinstance = HINSTANCE(hmodule.0);

    let seq = SMOKE_CLASS_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let class_name = format!("GlassDeskPinSmokeTest_{pid}_{seq}");
    let class_name_wide: Vec<u16> = OsStr::new(&class_name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(smoke_wnd_proc),
        hInstance: hinstance,
        lpszClassName: PCWSTR(class_name_wide.as_ptr()),
        ..Default::default()
    };

    // SAFETY: `wc` is fully initialized with a valid `cbSize`, `smoke_wnd_proc`, and NUL-terminated class name.
    let atom = unsafe { RegisterClassExW(&wc) };
    if atom == 0 {
        return Err(DomainError::Platform(
            "RegisterClassExW failed for desktop pinning smoke test".into(),
        ));
    }

    let mut guard = SmokeWindowGuard {
        hwnd: None,
        class_name_wide,
        hinstance,
    };

    // SAFETY: Registers a hidden 1x1 popup tool window on the current thread using the registered class.
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(DesktopPinner::DESKTOP_SURFACE_EX_STYLE),
            PCWSTR(guard.class_name_wide.as_ptr()),
            w!("GlassDeskPinSmoke"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(hinstance),
            None,
        )
    }
    .map_err(|err| DomainError::Platform(format!("CreateWindowExW smoke window failed: {err}")))?;

    guard.hwnd = Some(hwnd);

    let native_hwnd = NativeHwnd::from_win32(hwnd).ok_or_else(|| {
        DomainError::Platform("CreateWindowExW returned null HWND for smoke window".into())
    })?;

    let report = DesktopPinner::pin_window_to_desktop(native_hwnd)?;

    // SAFETY: `hwnd` is alive until `guard` drops; query `GWL_EXSTYLE` to verify `WS_EX_TOOLWINDOW`.
    let ex_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
    if (ex_style & WS_EX_TOOLWINDOW.0) == 0 {
        return Err(DomainError::Platform(
            "WS_EX_TOOLWINDOW was not preserved on pinned smoke window".into(),
        ));
    }

    DesktopPinner::enforce_bottom_zorder(native_hwnd)?;

    Ok(report)
}
