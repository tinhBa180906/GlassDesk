//! Win32 system event message registration and OS-neutral translation.

use glassdesk_core::{DomainError, RectI32};
use windows::Win32::Foundation::RECT;
use windows::Win32::UI::WindowsAndMessaging::{
    RegisterWindowMessageW, SPI_SETDESKWALLPAPER, SPI_SETWORKAREA, WM_DISPLAYCHANGE, WM_DPICHANGED,
    WM_SETTINGCHANGE,
};
use windows::core::w;

use crate::monitor::{normalize_dpi, rect_from_raw};

/// OS-neutral system event translated from Win32 window messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Win32SystemEvent {
    /// Monitor work area changed (e.g., taskbar auto-hide toggled or moved: `SPI_SETWORKAREA`).
    WorkAreaChanged,
    /// Desktop wallpaper image or background color changed (`SPI_SETDESKWALLPAPER`).
    WallpaperChanged,
    /// Display resolution, bit depth, or monitor arrangement changed (`WM_DISPLAYCHANGE`).
    DisplayTopologyChanged,
    /// Effective DPI changed for the surface (`WM_DPICHANGED`).
    DpiChanged {
        /// New horizontal effective DPI (`>= 96`).
        dpi_x: u32,
        /// New vertical effective DPI (`>= 96`).
        dpi_y: u32,
        /// Suggested new window bounding rectangle provided by Windows.
        suggested_rect: RectI32,
    },
    /// Windows Explorer restarted and recreated the desktop shell (`TaskbarCreated`).
    ExplorerRestarted,
}

/// Holds registered dynamic Win32 window message identifiers (such as `TaskbarCreated`)
/// and translates raw `WndProc` messages into [`Win32SystemEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemMessageRegistry {
    taskbar_created_msg: u32,
}

impl SystemMessageRegistry {
    /// Registers dynamic Windows shell notification messages required by GlassDesk.
    ///
    /// # Errors
    /// Returns [`DomainError::Platform`] if `RegisterWindowMessageW("TaskbarCreated")` returns `0`.
    pub fn register() -> Result<Self, DomainError> {
        // SAFETY: `RegisterWindowMessageW` takes a static NUL-terminated UTF-16 literal and
        // returns a unique message ID in `0xC000..=0xFFFF` (or 0 on failure).
        let msg = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        if msg == 0 {
            return Err(DomainError::Platform(
                "RegisterWindowMessageW(\"TaskbarCreated\") returned 0".into(),
            ));
        }
        Ok(Self {
            taskbar_created_msg: msg,
        })
    }

    /// Creates a registry instance with an explicit `taskbar_created_msg` ID (useful for deterministic tests).
    #[must_use]
    pub const fn from_registered_id(taskbar_created_msg: u32) -> Self {
        Self {
            taskbar_created_msg,
        }
    }

    /// Returns the registered Win32 message identifier for `TaskbarCreated`.
    #[must_use]
    pub const fn taskbar_created_msg(&self) -> u32 {
        self.taskbar_created_msg
    }

    /// Translates a raw Win32 window message into an optional [`Win32SystemEvent`].
    ///
    /// For `WM_DPICHANGED`, reads the OS-provided `*const RECT` from `lparam` when non-null.
    #[must_use]
    pub fn translate_message(
        &self,
        msg: u32,
        wparam: usize,
        lparam: isize,
    ) -> Option<Win32SystemEvent> {
        if let Some(ev) = translate_non_pointer_message(self.taskbar_created_msg, msg, wparam) {
            return Some(ev);
        }

        if msg == WM_DPICHANGED && lparam != 0 {
            // SAFETY: For `WM_DPICHANGED`, Windows passes a valid `*const RECT` pointer in `lparam`
            // for the synchronous lifetime of the `WndProc` invocation.
            let raw_rect = unsafe { *(lparam as *const RECT) };
            let suggested_rect =
                rect_from_raw(raw_rect.left, raw_rect.top, raw_rect.right, raw_rect.bottom);
            return Some(translate_dpi_changed_rect(wparam, suggested_rect));
        }

        None
    }
}

/// Pure, pointer-free translator for `WM_SETTINGCHANGE`, `WM_DISPLAYCHANGE`, and `TaskbarCreated`.
#[must_use]
pub const fn translate_non_pointer_message(
    taskbar_created_msg: u32,
    msg: u32,
    wparam: usize,
) -> Option<Win32SystemEvent> {
    if taskbar_created_msg != 0 && msg == taskbar_created_msg {
        return Some(Win32SystemEvent::ExplorerRestarted);
    }

    if msg == WM_SETTINGCHANGE {
        if wparam == SPI_SETWORKAREA.0 as usize {
            return Some(Win32SystemEvent::WorkAreaChanged);
        }
        if wparam == SPI_SETDESKWALLPAPER.0 as usize {
            return Some(Win32SystemEvent::WallpaperChanged);
        }
    }

    if msg == WM_DISPLAYCHANGE {
        return Some(Win32SystemEvent::DisplayTopologyChanged);
    }

    None
}

/// Pure helper extracting `dpi_x` (low word) and `dpi_y` (high word) from a `WM_DPICHANGED` `wparam`.
#[must_use]
pub const fn translate_dpi_changed_rect(
    wparam: usize,
    suggested_rect: RectI32,
) -> Win32SystemEvent {
    let raw_x = (wparam & 0xFFFF) as u32;
    let raw_y = ((wparam >> 16) & 0xFFFF) as u32;
    Win32SystemEvent::DpiChanged {
        dpi_x: normalize_dpi(raw_x),
        dpi_y: normalize_dpi(raw_y),
        suggested_rect,
    }
}
