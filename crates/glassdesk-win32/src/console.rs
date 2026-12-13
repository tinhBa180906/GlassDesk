//! Parent console attachment helper for GUI-subsystem CLI invocation (`ADR-002`).
//!
//! Release builds of `glassdesk.exe` use `#![windows_subsystem = "windows"]` so double-clicking
//! from Windows Explorer never flashes a console window. When invoked with CLI flags from PowerShell
//! or CMD, [`attach_parent_console_if_needed`] attaches to the parent console unless stdout is
//! already redirected/piped.

use windows::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
};

/// Attaches to the parent process console when stdout is not already redirected.
///
/// Returns `true` if stdout is already valid/redirected or if `AttachConsole(ATTACH_PARENT_PROCESS)`
/// succeeded; returns `false` when launched without a parent console (e.g., from Explorer).
#[must_use]
pub fn attach_parent_console_if_needed() -> bool {
    // SAFETY: `GetStdHandle(STD_OUTPUT_HANDLE)` is a read-only query of the current process's
    // standard output handle.
    if let Ok(handle) = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) }
        && !handle.is_invalid()
        && !handle.0.is_null()
    {
        return true;
    }

    // SAFETY: `AttachConsole(ATTACH_PARENT_PROCESS)` attaches to the launching shell's console
    // if one exists, and returns an error cleanly when none is present.
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }.is_ok()
}
