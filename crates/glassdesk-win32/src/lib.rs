//! Windows Desktop Shell, COM, and OS integration boundary for GlassDesk.
//!
//! All `unsafe` Win32/COM calls live exclusively inside this crate and must carry
//! `// SAFETY:` documentation explaining invariants. Per `ADR-002`, no concrete
//! `windows::Win32::*` types are exposed in this crate's public API.

pub mod desktop_pin;
pub mod events;
pub mod handle;
pub mod monitor;

use glassdesk_core::DomainError;

pub use desktop_pin::{
    DesktopHierarchySnapshot, DesktopPinReport, DesktopPinner, DesktopTopology, classify_topology,
    inspect_desktop_hierarchy, run_pinning_smoke_test,
};
pub use events::{
    SystemMessageRegistry, Win32SystemEvent, translate_dpi_changed_rect,
    translate_non_pointer_message,
};
pub use handle::NativeHwnd;
pub use monitor::{
    BASELINE_DPI, MonitorDescriptor, decode_utf16_z, enable_per_monitor_v2_dpi_awareness,
    enumerate_monitors, normalize_dpi, query_monitor_for_window, rect_from_raw,
    validate_monitor_bounds,
};

/// Placeholder recovery entry point for restoring native desktop icons (`SysListView32`).
///
/// The full Win32 `SysListView32` show/hide recovery implementation will be added in M4 (`WP-4.4`).
///
/// # Errors
/// Returns [`DomainError::Platform`] if Windows shell recovery fails in future milestones.
pub fn restore_native_desktop_icons_stub() -> Result<(), DomainError> {
    let status = windows::Win32::Foundation::S_OK;
    if status.is_ok() {
        tracing::info!("restore_native_desktop_icons_stub invoked (no-op until WP-4.4)");
        Ok(())
    } else {
        Err(DomainError::Platform(
            "unexpected non-OK status in desktop icon restore stub".into(),
        ))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn restore_stub_succeeds() {
        restore_native_desktop_icons_stub().expect("stub should return Ok");
    }
}
