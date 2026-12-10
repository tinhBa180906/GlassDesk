//! Unit and live Windows integration tests for `glassdesk-win32`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use glassdesk_core::RectI32;
use glassdesk_win32::{
    BASELINE_DPI, DesktopTopology, NativeHwnd, SystemMessageRegistry, Win32SystemEvent,
    classify_topology, decode_utf16_z, enable_per_monitor_v2_dpi_awareness, enumerate_monitors,
    inspect_desktop_hierarchy, normalize_dpi, rect_from_raw, run_pinning_smoke_test,
    translate_dpi_changed_rect, translate_non_pointer_message, validate_monitor_bounds,
};

#[test]
fn native_hwnd_rejects_zero_and_preserves_nonzero() {
    assert!(NativeHwnd::from_raw(0).is_none());
    let handle = NativeHwnd::from_raw(0x1234).expect("non-zero handle");
    assert_eq!(handle.as_raw(), 0x1234);
}

#[test]
fn pure_topology_classification_covers_all_desktop_hierarchies() {
    let progman = NativeHwnd::from_raw(0x100);
    let defview = NativeHwnd::from_raw(0x200);
    let workerw_top = NativeHwnd::from_raw(0x300);
    let workerw_wall = NativeHwnd::from_raw(0x400);

    // Win11 24H2+: SHELLDLL_DefView directly under Progman + child WorkerW wallpaper host.
    assert_eq!(
        classify_topology(progman, defview, progman, workerw_wall),
        DesktopTopology::Win11_24H2ChildDefView
    );

    // Progman direct without child WorkerW.
    assert_eq!(
        classify_topology(progman, defview, progman, None),
        DesktopTopology::ProgmanDirect
    );

    // Legacy Win10 / Win11 23H2: SHELLDLL_DefView under top-level WorkerW.
    assert_eq!(
        classify_topology(progman, defview, workerw_top, workerw_wall),
        DesktopTopology::LegacyWorkerW
    );

    // Missing SHELLDLL_DefView -> FallbackUnowned.
    assert_eq!(
        classify_topology(progman, None, None, None),
        DesktopTopology::FallbackUnowned
    );
}

#[test]
fn monitor_parsing_and_bounds_helpers_validate_invariants() {
    let utf16: Vec<u16> = "\\\\.\\DISPLAY1\0extra".encode_utf16().collect();
    assert_eq!(decode_utf16_z(&utf16), r"\\.\DISPLAY1");

    assert_eq!(normalize_dpi(0), BASELINE_DPI);
    assert_eq!(normalize_dpi(72), BASELINE_DPI);
    assert_eq!(normalize_dpi(144), 144);

    let mon = rect_from_raw(0, 0, 1920, 1080);
    let work = rect_from_raw(0, 0, 1920, 1032);
    assert!(validate_monitor_bounds(mon, work));

    let overflowing_work = rect_from_raw(0, 0, 1920, 1100);
    assert!(!validate_monitor_bounds(mon, overflowing_work));
}

#[test]
fn system_message_translation_maps_work_area_display_dpi_and_explorer_restart() {
    const WM_SETTINGCHANGE: u32 = 0x001A;
    const SPI_SETWORKAREA: usize = 0x002F;
    const WM_DISPLAYCHANGE: u32 = 0x007E;
    const FAKE_TASKBAR_CREATED: u32 = 0xC123;

    assert_eq!(
        translate_non_pointer_message(FAKE_TASKBAR_CREATED, WM_SETTINGCHANGE, SPI_SETWORKAREA),
        Some(Win32SystemEvent::WorkAreaChanged)
    );
    assert_eq!(
        translate_non_pointer_message(FAKE_TASKBAR_CREATED, WM_SETTINGCHANGE, 0),
        None
    );
    assert_eq!(
        translate_non_pointer_message(FAKE_TASKBAR_CREATED, WM_DISPLAYCHANGE, 0),
        Some(Win32SystemEvent::DisplayTopologyChanged)
    );
    assert_eq!(
        translate_non_pointer_message(FAKE_TASKBAR_CREATED, FAKE_TASKBAR_CREATED, 0),
        Some(Win32SystemEvent::ExplorerRestarted)
    );

    let suggested = RectI32 {
        left: 0,
        top: 0,
        right: 2560,
        bottom: 1392,
    };
    let wparam = (144usize << 16) | 144usize;
    assert_eq!(
        translate_dpi_changed_rect(wparam, suggested),
        Win32SystemEvent::DpiChanged {
            dpi_x: 144,
            dpi_y: 144,
            suggested_rect: suggested,
        }
    );

    let reg = SystemMessageRegistry::register().expect("TaskbarCreated registration");
    assert!(reg.taskbar_created_msg() >= 0xC000);
    assert_eq!(
        reg.translate_message(reg.taskbar_created_msg(), 0, 0),
        Some(Win32SystemEvent::ExplorerRestarted)
    );
}

#[test]
fn live_win32_monitors_hierarchy_and_pinning_smoke_test() {
    enable_per_monitor_v2_dpi_awareness();

    let monitors = enumerate_monitors().expect("enumerate_monitors should succeed");
    assert!(
        !monitors.is_empty(),
        "at least one display monitor must exist"
    );
    for mon in &monitors {
        assert!(!mon.device_id.is_empty());
        assert!(mon.work_area_is_subset_of_monitor());
        assert!(mon.dpi_x >= BASELINE_DPI);
        assert!(mon.dpi_y >= BASELINE_DPI);
    }

    let snapshot = inspect_desktop_hierarchy().expect("inspect_desktop_hierarchy should succeed");
    assert!(snapshot.progman.is_some() || snapshot.topology == DesktopTopology::FallbackUnowned);

    let report = run_pinning_smoke_test().expect("pinning smoke test should succeed");
    assert!(report.pinned_bottom);
}
