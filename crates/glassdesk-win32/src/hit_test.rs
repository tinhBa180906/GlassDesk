//! Geometric hit-testing and Win32 `HRGN` cross-process click-through region management.

use glassdesk_core::{DomainError, RectI32};
use windows::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, DeleteObject, HRGN, RGN_ERROR, RGN_OR, SetWindowRgn,
};

use crate::handle::NativeHwnd;

/// Geometric hit-test decision for a pointer coordinate on `DesktopSurfaceWindow`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTestDecision {
    /// Coordinate hits an interactive glass card/widget (or full capture is active) -> `HTCLIENT`.
    ClientInteractive,
    /// Coordinate is over empty desktop space -> `HTTRANSPARENT` / pass-through to Explorer.
    PassThrough,
}

/// Pure, OS-neutral map of interactive client-local rectangles on a desktop surface.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HitTestRegionMap {
    regions: Vec<RectI32>,
    full_capture: bool,
}

impl HitTestRegionMap {
    /// Creates an empty hit-test map (100% pass-through until regions or full capture are set).
    #[must_use]
    pub fn new() -> Self {
        Self {
            regions: Vec::new(),
            full_capture: false,
        }
    }

    /// Replaces the interactive client-local rectangles.
    pub fn set_regions(&mut self, rects: Vec<RectI32>) {
        self.regions = rects;
    }

    /// Enables or disables full-surface pointer capture (e.g., during an active desktop drag).
    pub fn set_full_capture(&mut self, enabled: bool) {
        self.full_capture = enabled;
    }

    /// Returns the currently registered interactive client-local rectangles.
    #[must_use]
    pub fn regions(&self) -> &[RectI32] {
        &self.regions
    }

    /// Returns `true` if full-surface pointer capture is currently active.
    #[must_use]
    pub const fn is_full_capture(&self) -> bool {
        self.full_capture
    }

    /// Evaluates whether a client-local point `(client_x, client_y)` should be captured or passed through.
    #[must_use]
    pub fn test_client_point(&self, client_x: i32, client_y: i32) -> HitTestDecision {
        if self.full_capture
            || self
                .regions
                .iter()
                .any(|rect| rect.contains_point(client_x, client_y))
        {
            HitTestDecision::ClientInteractive
        } else {
            HitTestDecision::PassThrough
        }
    }

    /// Evaluates a virtual-desktop screen coordinate `(screen_x, screen_y)` relative to the
    /// window's top-left origin `(window_origin_x, window_origin_y)`.
    #[must_use]
    pub fn test_screen_point(
        &self,
        window_origin_x: i32,
        window_origin_y: i32,
        screen_x: i32,
        screen_y: i32,
    ) -> HitTestDecision {
        let client_x = screen_x.saturating_sub(window_origin_x);
        let client_y = screen_y.saturating_sub(window_origin_y);
        self.test_client_point(client_x, client_y)
    }
}

/// RAII wrapper for a Win32 GDI `HRGN` handle that calls `DeleteObject` unless ownership
/// is explicitly transferred to Windows via `SetWindowRgn`.
struct OwnedHrgn(HRGN);

impl OwnedHrgn {
    fn create_rect(left: i32, top: i32, right: i32, bottom: i32) -> Result<Self, DomainError> {
        // SAFETY: `CreateRectRgn` allocates a new GDI region handle owned by the caller.
        let rgn = unsafe { CreateRectRgn(left, top, right, bottom) };
        if rgn.is_invalid() {
            return Err(DomainError::Platform(
                "CreateRectRgn returned an invalid HRGN".into(),
            ));
        }
        Ok(Self(rgn))
    }

    fn raw(&self) -> HRGN {
        self.0
    }

    /// Transfers ownership of this `HRGN` to Windows (call ONLY after `SetWindowRgn` succeeds).
    fn release_to_os(self) {
        std::mem::forget(self);
    }
}

impl Drop for OwnedHrgn {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is a valid GDI `HRGN` still owned by this wrapper (not transferred to OS).
            let _ = unsafe { DeleteObject(self.0.into()) };
        }
    }
}

/// Applies `map` to `hwnd` via Win32 `SetWindowRgn` so empty regions pass clicks cleanly
/// cross-process to Windows Explorer while interactive regions receive pointer events.
pub(crate) fn apply_window_hit_region(
    hwnd: NativeHwnd,
    map: &HitTestRegionMap,
    padding_px: i32,
) -> Result<(), DomainError> {
    let win_hwnd = hwnd.to_win32();

    if map.is_full_capture() {
        // SAFETY: Passing `None` to `SetWindowRgn` clears any clipping region so the full
        // window bounds accept pointer events.
        let res = unsafe { SetWindowRgn(win_hwnd, None, true) };
        if res == 0 {
            return Err(DomainError::Platform(
                "SetWindowRgn(None) failed while enabling full pointer capture".into(),
            ));
        }
        return Ok(());
    }

    let pad = padding_px.max(0);
    let combined = OwnedHrgn::create_rect(0, 0, 0, 0)?;

    for rect in map.regions() {
        if !rect.is_valid() {
            continue;
        }
        let left = rect.left.saturating_sub(pad).max(0);
        let top = rect.top.saturating_sub(pad).max(0);
        let right = rect.right.saturating_add(pad);
        let bottom = rect.bottom.saturating_add(pad);

        let part = OwnedHrgn::create_rect(left, top, right, bottom)?;
        // SAFETY: Both `combined` and `part` are valid caller-owned GDI `HRGN` handles.
        let combine_res = unsafe {
            CombineRgn(
                Some(combined.raw()),
                Some(combined.raw()),
                Some(part.raw()),
                RGN_OR,
            )
        };
        if combine_res == RGN_ERROR {
            return Err(DomainError::Platform(
                "CombineRgn(RGN_OR) failed while building desktop hit-test region".into(),
            ));
        }
        // `part` is dropped here, invoking `DeleteObject`.
    }

    // SAFETY: `win_hwnd` is a valid HWND and `combined.raw()` is a valid caller-owned `HRGN`.
    // Per Win32 documentation, if `SetWindowRgn` succeeds (non-zero), Windows takes ownership
    // of `HRGN` and we MUST NOT call `DeleteObject`; if it fails (0), `OwnedHrgn::drop` frees it.
    let res = unsafe { SetWindowRgn(win_hwnd, Some(combined.raw()), true) };
    if res == 0 {
        return Err(DomainError::Platform(
            "SetWindowRgn failed while applying desktop hit-test region".into(),
        ));
    }
    combined.release_to_os();
    Ok(())
}
