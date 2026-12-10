//! Native Win32 right-click popup context menu wrapper (`ADR-002`).

use glassdesk_core::DomainError;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, HMENU, MF_CHECKED, MF_GRAYED, MF_SEPARATOR,
    MF_STRING, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenuEx,
};
use windows::core::PCWSTR;

use crate::handle::NativeHwnd;
use crate::shell::to_wide_z;

/// Individual selectable item inside a native Win32 popup context menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextMenuItem {
    /// Non-zero application command identifier returned when this item is selected.
    pub id: u32,
    /// Display label rendered in the popup menu.
    pub label: String,
    /// Whether this item can be clicked (`false` renders grayed out).
    pub enabled: bool,
    /// Whether a checkmark is shown beside this item.
    pub checked: bool,
}

/// Entry inside a native Win32 popup context menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextMenuEntry {
    /// Clickable menu item.
    Item(ContextMenuItem),
    /// Horizontal visual separator bar.
    Separator,
}

/// RAII guard guaranteeing `DestroyMenu` is called on a created `HMENU`.
struct OwnedHmenu(HMENU);

impl Drop for OwnedHmenu {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` was created by `CreatePopupMenu` on this thread and is destroyed once.
            let _ = unsafe { DestroyMenu(self.0) };
        }
    }
}

/// Displays a native Win32 popup context menu at screen coordinates `(screen_x, screen_y)`
/// anchored to `owner_hwnd` and returns the selected command `id` (or `None` if dismissed).
///
/// # Errors
/// Returns [`DomainError::Platform`] if `CreatePopupMenu` or `AppendMenuW` fails.
pub fn show_context_menu(
    owner_hwnd: NativeHwnd,
    screen_x: i32,
    screen_y: i32,
    entries: &[ContextMenuEntry],
) -> Result<Option<u32>, DomainError> {
    if entries.is_empty() {
        return Ok(None);
    }

    // SAFETY: `CreatePopupMenu` allocates a new empty Win32 menu handle; wrapped immediately in RAII.
    let raw_menu = unsafe { CreatePopupMenu() }
        .map_err(|err| DomainError::Platform(format!("CreatePopupMenu failed: {err}")))?;
    let menu = OwnedHmenu(raw_menu);

    for entry in entries {
        match entry {
            ContextMenuEntry::Separator => {
                // SAFETY: `menu.0` is a valid `HMENU`; appending a separator takes no string pointer.
                unsafe { AppendMenuW(menu.0, MF_SEPARATOR, 0, PCWSTR::null()) }.map_err(|err| {
                    DomainError::Platform(format!("AppendMenuW(MF_SEPARATOR) failed: {err}"))
                })?;
            }
            ContextMenuEntry::Item(item) => {
                let mut flags = MF_STRING;
                if !item.enabled {
                    flags |= MF_GRAYED;
                }
                if item.checked {
                    flags |= MF_CHECKED;
                }
                let label_w = to_wide_z(&item.label);
                // SAFETY: `menu.0` is valid and `label_w` is NUL-terminated UTF-16 for this call.
                unsafe { AppendMenuW(menu.0, flags, item.id as usize, PCWSTR(label_w.as_ptr())) }
                    .map_err(|err| {
                    DomainError::Platform(format!("AppendMenuW('{}') failed: {err}", item.label))
                })?;
            }
        }
    }

    let flags = (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY).0;
    // SAFETY: `menu.0` and `owner_hwnd.to_win32()` are valid handles on the current UI thread;
    // `TPM_RETURNCMD` returns the chosen command ID (or `0` if cancelled) synchronously.
    let chosen = unsafe {
        TrackPopupMenuEx(
            menu.0,
            flags,
            screen_x,
            screen_y,
            owner_hwnd.to_win32(),
            None,
        )
    };

    if chosen.0 > 0 {
        Ok(Some(chosen.0 as u32))
    } else {
        Ok(None)
    }
}
