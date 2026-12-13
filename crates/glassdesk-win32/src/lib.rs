//! Windows Desktop Shell, COM, DirectComposition, and OS integration boundary for GlassDesk.
//!
//! All `unsafe` Win32/COM calls live exclusively inside this crate and must carry
//! `// SAFETY:` documentation explaining invariants. Per `ADR-002`, no concrete
//! `windows::Win32::*` or `windows_core::*` types are exposed in this crate's public API.

pub mod autostart;
mod com;
pub mod console;
pub mod context_menu;
pub mod dcomp_host;
pub mod desktop_icons;
pub mod desktop_pin;
mod drop_target;
pub mod event_wait;
pub mod events;
pub mod file_picker;
pub mod focus_overlay;
pub mod handle;
pub mod hit_test;
pub mod http_client;
pub mod icon_extract;
pub mod monitor;
pub mod shell;
pub mod single_instance;
pub mod system_tray;
pub mod wallpaper;

use glassdesk_core::DomainError;

pub use autostart::{
    AUTOSTART_REGISTRY_SUBKEY, DEFAULT_AUTOSTART_VALUE_NAME, format_autostart_command,
    is_autostart_enabled, query_autostart_command, set_autostart_enabled,
};
pub use console::attach_parent_console_if_needed;
pub use context_menu::{ContextMenuEntry, ContextMenuItem, show_context_menu};
pub use dcomp_host::{
    DCompSmokeReport, DEFAULT_HIT_REGION_PADDING_PX, DesktopCursorStyle, DesktopSurfaceEvent,
    DesktopSurfaceWindow, MouseButtonKind, SurfaceConfig, run_dcomp_surface_smoke_test,
};
pub use desktop_icons::{
    DesktopIconsRestoreReport, DesktopIconsTopology, NativeDesktopIconsGuard,
    NativeDesktopIconsInfo, inspect_native_desktop_icons, restore_native_desktop_icons,
    set_native_desktop_icons_visible,
};
pub use desktop_pin::{
    DesktopHierarchySnapshot, DesktopPinReport, DesktopPinner, DesktopTopology, classify_topology,
    inspect_desktop_hierarchy, pin_window_above_desktop_shell, run_pinning_smoke_test,
};
pub use event_wait::{WaitWakeReason, clamp_wait_timeout_ms, wait_for_messages_or_timeout};
pub use events::{
    SystemMessageRegistry, Win32SystemEvent, translate_dpi_changed_rect,
    translate_non_pointer_message,
};
pub use file_picker::pick_desktop_shortcuts_dialog;
pub use focus_overlay::{
    FocusOverlayConfig, FocusOverlayEvent, FocusOverlayKey, FocusOverlaySmokeReport,
    FocusOverlayWindow, decode_ime_utf16_bytes, decode_utf16_char_unit,
    run_focus_overlay_smoke_test, translate_overlay_message, translate_virtual_key,
};
pub use handle::{DCompVisualPtr, NativeHwnd};
pub use hit_test::{HitTestDecision, HitTestRegionMap};
pub use http_client::{
    DEFAULT_HTTP_TIMEOUT_MS, HttpsResponse, MAX_HTTP_RESPONSE_BYTES, ParsedHttpsUrl,
    http_get_https, http_get_https_utf8, parse_https_url,
};
pub use icon_extract::{
    IconExtractResult, bgra_to_rgba_in_place, extract_and_cache_icon, icon_cache_filename,
};
pub use monitor::{
    BASELINE_DPI, MonitorDescriptor, decode_utf16_z, enable_per_monitor_v2_dpi_awareness,
    enumerate_monitors, normalize_dpi, query_monitor_for_window, rect_from_raw,
    validate_monitor_bounds,
};
pub use shell::{
    descriptor_for_store_aumid, launch_app_target, open_target_location,
    parse_url_shortcut_content, resolve_dropped_path, validate_launch_target, validate_store_aumid,
    validate_web_url,
};
pub use single_instance::{
    DEFAULT_INSTANCE_MUTEX_NAME, MAX_MUTEX_NAME_LEN, SingleInstanceAcquireResult,
    SingleInstanceGuard, acquire_default_single_instance, acquire_single_instance,
    validate_mutex_name,
};
pub use system_tray::{
    HotkeyModifiers, HotkeyRegistrationStatus, HotkeySpec, SystemTrayConfig, SystemTrayHost,
    SystemTraySmokeReport, TrayEvent, encode_tray_tooltip_utf16, modifiers_to_win32_mask,
    run_system_tray_smoke_test,
};
pub use wallpaper::{
    DesktopWallpaperSnapshot, MonitorWallpaperInfo, RgbaColor, WallpaperPosition,
    match_wallpaper_for_monitor, query_desktop_wallpaper, rgba_from_colorref,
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
