//! Multi-monitor `rcWork` and Per-Monitor DPI (`PerMonitorV2`) enumeration.

use std::cmp::Ordering;
use std::mem::size_of;
use std::panic::{AssertUnwindSafe, catch_unwind};

use glassdesk_core::{DomainError, RectI32};
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MONITORINFOEXW, MonitorFromWindow,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
    SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;
use windows::core::BOOL;

use crate::handle::NativeHwnd;

/// Standard Windows 100% baseline DPI.
pub const BASELINE_DPI: u32 = 96;

/// OS-neutral description of an active Windows display monitor, its work area, and effective DPI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorDescriptor {
    /// Stable Windows display device name (e.g., `\\.\DISPLAY1`).
    pub device_id: String,
    /// Full display monitor bounding rectangle in virtual desktop coordinates.
    pub rc_monitor: RectI32,
    /// Available work area strictly excluding the Windows taskbar and docked appbars.
    pub rc_work: RectI32,
    /// Horizontal effective DPI (`>= 96`).
    pub dpi_x: u32,
    /// Vertical effective DPI (`>= 96`).
    pub dpi_y: u32,
    /// Whether this monitor is the primary Windows display.
    pub is_primary: bool,
}

impl MonitorDescriptor {
    /// Returns the horizontal DPI scale factor relative to 96 DPI (e.g., `1.0`, `1.25`, `1.5`, `2.0`).
    #[must_use]
    pub fn scale_factor(&self) -> f32 {
        self.dpi_x as f32 / BASELINE_DPI as f32
    }

    /// Returns `true` if `rc_work` is valid and lies entirely within `rc_monitor`.
    #[must_use]
    pub const fn work_area_is_subset_of_monitor(&self) -> bool {
        validate_monitor_bounds(self.rc_monitor, self.rc_work)
    }
}

/// Attempts to activate `PerMonitorV2` DPI awareness for the current process.
///
/// Safe to call even if the application manifest already declared `PerMonitorV2`
/// (in which case Windows returns `ERROR_ACCESS_DENIED`, which is treated as a benign no-op).
pub fn enable_per_monitor_v2_dpi_awareness() {
    // SAFETY: `SetProcessDpiAwarenessContext` takes a predefined pseudo-handle constant
    // (`DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`) with no pointer or lifetime requirements.
    // Failure (e.g. already set by manifest) is safely ignored.
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

/// Enumerates all active display monitors with `rcMonitor`, `rcWork`, and Per-Monitor effective DPI.
///
/// Results are sorted deterministically: primary monitor first, then ascending `device_id`.
///
/// # Errors
/// Returns [`DomainError::Platform`] if `EnumDisplayMonitors` fails or monitor metadata cannot be queried.
pub fn enumerate_monitors() -> Result<Vec<MonitorDescriptor>, DomainError> {
    struct EnumState {
        monitors: Vec<MonitorDescriptor>,
        error: Option<DomainError>,
    }

    // SAFETY: Invoked synchronously by Win32 `EnumDisplayMonitors` on the calling thread.
    // `lparam` points to the stack-pinned `EnumState` whose lifetime strictly outlives the call.
    // `catch_unwind` ensures no Rust panic ever unwinds across the `extern "system"` FFI boundary.
    unsafe extern "system" fn enum_monitor_proc(
        hmonitor: HMONITOR,
        _hdc: HDC,
        _lprect: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        let result = catch_unwind(AssertUnwindSafe(|| {
            if lparam.0 == 0 {
                return BOOL(0);
            }
            // SAFETY: `lparam.0` is a valid non-null `*mut EnumState` passed by `enumerate_monitors`.
            let state = unsafe { &mut *(lparam.0 as *mut EnumState) };

            match query_hmonitor(hmonitor) {
                Ok(desc) => {
                    state.monitors.push(desc);
                    BOOL(1)
                }
                Err(err) => {
                    state.error = Some(err);
                    BOOL(0)
                }
            }
        }));

        result.unwrap_or(BOOL(0))
    }

    let mut state = EnumState {
        monitors: Vec::new(),
        error: None,
    };

    let state_ptr = (&raw mut state) as isize;
    // SAFETY: `enum_monitor_proc` is a valid `MONITORENUMPROC`, `state_ptr` remains valid for
    // the entire synchronous duration of `EnumDisplayMonitors`, and `None` HDC/clip rect requests
    // all active display monitors.
    let ok = unsafe { EnumDisplayMonitors(None, None, Some(enum_monitor_proc), LPARAM(state_ptr)) };

    if let Some(err) = state.error {
        return Err(err);
    }

    if !ok.as_bool() {
        return Err(DomainError::Platform(
            "EnumDisplayMonitors failed to enumerate display monitors".into(),
        ));
    }

    state.monitors.sort_by(compare_monitors);
    Ok(state.monitors)
}

/// Queries the [`MonitorDescriptor`] for the monitor nearest to `hwnd`.
///
/// # Errors
/// Returns [`DomainError::Platform`] if no monitor handle is returned or monitor metadata query fails.
pub fn query_monitor_for_window(hwnd: NativeHwnd) -> Result<MonitorDescriptor, DomainError> {
    // SAFETY: `hwnd.to_win32()` is a non-null HWND; `MonitorFromWindow` with
    // `MONITOR_DEFAULTTONEAREST` safely handles any HWND and returns a valid HMONITOR or null.
    let hmonitor = unsafe { MonitorFromWindow(hwnd.to_win32(), MONITOR_DEFAULTTONEAREST) };
    if hmonitor.is_invalid() {
        return Err(DomainError::Platform(format!(
            "MonitorFromWindow returned null HMONITOR for {hwnd}"
        )));
    }
    query_hmonitor(hmonitor)
}

fn query_hmonitor(hmonitor: HMONITOR) -> Result<MonitorDescriptor, DomainError> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;

    // SAFETY: `info` is properly initialized with `cbSize = size_of::<MONITORINFOEXW>()` and
    // `MONITORINFOEXW` is `#[repr(C)]` with `monitorInfo: MONITORINFO` as its first field,
    // matching the documented Win32 `GetMonitorInfoW` cast contract.
    let ok = unsafe { GetMonitorInfoW(hmonitor, (&raw mut info).cast::<MONITORINFO>()) };
    if !ok.as_bool() {
        return Err(DomainError::Platform(
            "GetMonitorInfoW failed for enumerated HMONITOR".into(),
        ));
    }

    let device_id = decode_utf16_z(&info.szDevice);
    let rc_monitor = rect_from_raw(
        info.monitorInfo.rcMonitor.left,
        info.monitorInfo.rcMonitor.top,
        info.monitorInfo.rcMonitor.right,
        info.monitorInfo.rcMonitor.bottom,
    );
    let rc_work = rect_from_raw(
        info.monitorInfo.rcWork.left,
        info.monitorInfo.rcWork.top,
        info.monitorInfo.rcWork.right,
        info.monitorInfo.rcWork.bottom,
    );

    if !validate_monitor_bounds(rc_monitor, rc_work) {
        return Err(DomainError::Platform(format!(
            "invalid monitor bounds reported for '{device_id}': monitor={rc_monitor:?}, work={rc_work:?}"
        )));
    }

    let mut raw_dpi_x = 0u32;
    let mut raw_dpi_y = 0u32;
    // SAFETY: `hmonitor` is a valid monitor handle and `raw_dpi_x`/`raw_dpi_y` are valid
    // stack-allocated out-pointers for `GetDpiForMonitor`.
    let dpi_res =
        unsafe { GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut raw_dpi_x, &mut raw_dpi_y) };
    let (dpi_x, dpi_y) = if dpi_res.is_ok() {
        (normalize_dpi(raw_dpi_x), normalize_dpi(raw_dpi_y))
    } else {
        (BASELINE_DPI, BASELINE_DPI)
    };

    let is_primary = (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0;

    Ok(MonitorDescriptor {
        device_id,
        rc_monitor,
        rc_work,
        dpi_x,
        dpi_y,
        is_primary,
    })
}

fn compare_monitors(a: &MonitorDescriptor, b: &MonitorDescriptor) -> Ordering {
    b.is_primary
        .cmp(&a.is_primary)
        .then_with(|| a.device_id.cmp(&b.device_id))
}

/// Converts raw Win32 `RECT` coordinates into an OS-neutral [`RectI32`].
#[must_use]
pub const fn rect_from_raw(left: i32, top: i32, right: i32, bottom: i32) -> RectI32 {
    RectI32 {
        left,
        top,
        right,
        bottom,
    }
}

/// Decodes a NUL-terminated UTF-16 buffer into a Rust `String`.
#[must_use]
pub fn decode_utf16_z(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

/// Normalizes a reported DPI value, clamping invalid values below 96 to [`BASELINE_DPI`].
#[must_use]
pub const fn normalize_dpi(raw_dpi: u32) -> u32 {
    if raw_dpi < BASELINE_DPI {
        BASELINE_DPI
    } else {
        raw_dpi
    }
}

/// Validates that both `rc_monitor` and `rc_work` are non-degenerate and `rc_work` is a subset of `rc_monitor`.
#[must_use]
pub const fn validate_monitor_bounds(rc_monitor: RectI32, rc_work: RectI32) -> bool {
    rc_monitor.is_valid()
        && rc_work.is_valid()
        && rc_work.left >= rc_monitor.left
        && rc_work.top >= rc_monitor.top
        && rc_work.right <= rc_monitor.right
        && rc_work.bottom <= rc_monitor.bottom
}
