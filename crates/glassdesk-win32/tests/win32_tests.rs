//! Unit and live Windows integration tests for `glassdesk-win32`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::{Path, PathBuf};

use glassdesk_core::models::AppTargetType;
use glassdesk_core::{AppTarget, DomainError, RectI32};
use glassdesk_win32::{
    BASELINE_DPI, DesktopTopology, DesktopWallpaperSnapshot, FocusOverlayConfig, FocusOverlayEvent,
    FocusOverlayKey, FocusOverlayWindow, HitTestDecision, HitTestRegionMap, HotkeyModifiers,
    MonitorWallpaperInfo, MouseButtonKind, NativeHwnd, RgbaColor, SingleInstanceAcquireResult,
    SystemMessageRegistry, WaitWakeReason, WallpaperPosition, Win32SystemEvent,
    acquire_single_instance, bgra_to_rgba_in_place, clamp_wait_timeout_ms, classify_topology,
    decode_ime_utf16_bytes, decode_utf16_char_unit, decode_utf16_z, descriptor_for_store_aumid,
    enable_per_monitor_v2_dpi_awareness, encode_tray_tooltip_utf16, enumerate_monitors,
    extract_and_cache_icon, format_autostart_command, http_get_https, icon_cache_filename,
    inspect_desktop_hierarchy, is_autostart_enabled, match_wallpaper_for_monitor,
    modifiers_to_win32_mask, normalize_dpi, parse_https_url, parse_url_shortcut_content,
    query_autostart_command, query_desktop_wallpaper, rect_from_raw, resolve_dropped_path,
    rgba_from_colorref, run_dcomp_surface_smoke_test, run_focus_overlay_smoke_test,
    run_pinning_smoke_test, run_system_tray_smoke_test, set_autostart_enabled,
    translate_dpi_changed_rect, translate_non_pointer_message, translate_overlay_message,
    translate_virtual_key, validate_launch_target, validate_monitor_bounds, validate_mutex_name,
    validate_store_aumid, wait_for_messages_or_timeout,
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
    const SPI_SETDESKWALLPAPER: usize = 0x0014;
    const SPI_SETWORKAREA: usize = 0x002F;
    const WM_DISPLAYCHANGE: u32 = 0x007E;
    const FAKE_TASKBAR_CREATED: u32 = 0xC123;

    assert_eq!(
        translate_non_pointer_message(FAKE_TASKBAR_CREATED, WM_SETTINGCHANGE, SPI_SETWORKAREA),
        Some(Win32SystemEvent::WorkAreaChanged)
    );
    assert_eq!(
        translate_non_pointer_message(FAKE_TASKBAR_CREATED, WM_SETTINGCHANGE, SPI_SETDESKWALLPAPER),
        Some(Win32SystemEvent::WallpaperChanged)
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

    let wp = query_desktop_wallpaper().expect("query_desktop_wallpaper should succeed");
    assert_eq!(wp.background_color.a, 255);

    let dcomp_report =
        run_dcomp_surface_smoke_test(&monitors[0]).expect("dcomp smoke test should succeed");
    assert!(!dcomp_report.visual_ptr.as_raw_ptr().is_null());
    assert!(dcomp_report.pin_report.pinned_bottom);
    assert!(dcomp_report.nchittest_inside_is_client);
    assert!(dcomp_report.nchittest_outside_is_transparent);
    assert!(dcomp_report.commit_succeeded);
    assert!(dcomp_report.ole_drop_registered);
    assert!(dcomp_report.foreground_hook_active);
}

#[test]
fn pure_wallpaper_colorref_position_and_monitor_matching() {
    // COLORREF is 0x00BBGGRR: R=0x12, G=0x34, B=0x56.
    let color = rgba_from_colorref(0x0056_3412);
    assert_eq!(
        color,
        RgbaColor {
            r: 0x12,
            g: 0x34,
            b: 0x56,
            a: 255,
        }
    );
    assert_eq!(color.to_hex_rgba(), "#123456FF");

    assert_eq!(WallpaperPosition::from_raw(0), WallpaperPosition::Center);
    assert_eq!(WallpaperPosition::from_raw(4), WallpaperPosition::Fill);
    assert_eq!(
        WallpaperPosition::from_raw(99),
        WallpaperPosition::Unknown(99)
    );

    let mon_a = RectI32 {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1080,
    };
    let mon_b = RectI32 {
        left: -1920,
        top: 0,
        right: 0,
        bottom: 1080,
    };
    let snapshot = DesktopWallpaperSnapshot {
        position: WallpaperPosition::Fill,
        background_color: color,
        monitors: vec![
            MonitorWallpaperInfo {
                monitor_device_path: "mon_a".into(),
                monitor_rect: mon_a,
                wallpaper_path: Some(PathBuf::from(r"C:\wp_a.jpg")),
            },
            MonitorWallpaperInfo {
                monitor_device_path: "mon_b".into(),
                monitor_rect: mon_b,
                wallpaper_path: None,
            },
        ],
    };

    assert_eq!(
        match_wallpaper_for_monitor(&snapshot, mon_b)
            .unwrap()
            .monitor_device_path,
        "mon_b"
    );
    assert!(
        match_wallpaper_for_monitor(
            &snapshot,
            RectI32 {
                left: 1,
                top: 1,
                right: 2,
                bottom: 2
            }
        )
        .is_none()
    );
}

#[test]
fn pure_hit_test_region_map_handles_empty_cards_negative_monitors_and_full_capture() {
    let mut map = HitTestRegionMap::new();
    assert_eq!(map.test_client_point(50, 50), HitTestDecision::PassThrough);

    map.set_regions(vec![RectI32 {
        left: 100,
        top: 100,
        right: 300,
        bottom: 300,
    }]);
    assert_eq!(
        map.test_client_point(100, 100),
        HitTestDecision::ClientInteractive
    );
    // Exclusive right/bottom boundary passes through.
    assert_eq!(
        map.test_client_point(300, 300),
        HitTestDecision::PassThrough
    );

    // Negative multi-monitor origin (-1920, 0): screen (-1720, 150) -> client (200, 150) -> interactive.
    assert_eq!(
        map.test_screen_point(-1920, 0, -1720, 150),
        HitTestDecision::ClientInteractive
    );
    assert_eq!(
        map.test_screen_point(-1920, 0, -1910, 10),
        HitTestDecision::PassThrough
    );

    // Full capture overrides empty areas.
    map.set_full_capture(true);
    assert_eq!(
        map.test_client_point(0, 0),
        HitTestDecision::ClientInteractive
    );
}

#[test]
fn pure_url_parser_aumid_validator_and_icon_helpers() {
    let valid_ini = "[InternetShortcut]\r\nURL=https://github.com/rust-lang/rust\r\n";
    assert_eq!(
        parse_url_shortcut_content(valid_ini).unwrap(),
        "https://github.com/rust-lang/rust"
    );

    assert!(matches!(
        parse_url_shortcut_content("[InternetShortcut]\nURL=javascript:alert(1)\n"),
        Err(DomainError::Validation(_))
    ));
    assert!(matches!(
        parse_url_shortcut_content("[InternetShortcut]\nURL=file:///C:/Windows/win.ini\n"),
        Err(DomainError::Validation(_))
    ));
    assert!(matches!(
        parse_url_shortcut_content("[OtherSection]\nURL=https://example.com\n"),
        Err(DomainError::Validation(_))
    ));

    assert!(validate_store_aumid("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App").is_ok());
    assert!(validate_store_aumid("NoBangSeparator").is_err());
    assert!(validate_store_aumid("Bad\\Path!App").is_err());

    let aumid_desc = descriptor_for_store_aumid(
        "Calculator",
        "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App",
    )
    .unwrap();
    assert_eq!(aumid_desc.target_type, AppTargetType::StoreAppAumid);

    // Deterministic icon cache filename (case-insensitive path normalization).
    let t1 = AppTarget {
        target_type: AppTargetType::Exe,
        path_or_aumid: r"C:\Windows\Notepad.exe".into(),
        arguments: None,
    };
    let t2 = AppTarget {
        target_type: AppTargetType::Exe,
        path_or_aumid: r"c:\windows\notepad.exe".into(),
        arguments: None,
    };
    assert_eq!(icon_cache_filename(&t1), icon_cache_filename(&t2));
    assert!(icon_cache_filename(&t1).ends_with(".png"));

    // BGRA -> RGBA conversion + all-zero legacy alpha fixup.
    let mut legacy_bgra = vec![10u8, 20, 30, 0, 40, 50, 60, 0];
    bgra_to_rgba_in_place(&mut legacy_bgra);
    assert_eq!(legacy_bgra, vec![30, 20, 10, 255, 60, 50, 40, 255]);

    let mut alpha_bgra = vec![10u8, 20, 30, 128, 40, 50, 60, 0];
    bgra_to_rgba_in_place(&mut alpha_bgra);
    assert_eq!(alpha_bgra, vec![30, 20, 10, 128, 60, 50, 40, 0]);
}

#[test]
fn live_win32_shell_resolution_and_256px_icon_extraction_cache() {
    let notepad = Path::new(r"C:\Windows\notepad.exe");
    let exe_desc = resolve_dropped_path(notepad).expect("resolve notepad.exe");
    assert_eq!(exe_desc.target_type, AppTargetType::Exe);
    assert_eq!(exe_desc.label.to_ascii_lowercase(), "notepad");

    let win_dir = resolve_dropped_path(Path::new(r"C:\Windows")).expect("resolve C:\\Windows");
    assert_eq!(win_dir.target_type, AppTargetType::Folder);

    let temp_dir =
        std::env::temp_dir().join(format!("glassdesk_wp21_shell_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&temp_dir);
    fs::create_dir_all(&temp_dir).expect("create temp dir");

    let url_path = temp_dir.join("RustDocs.url");
    fs::write(
        &url_path,
        "[InternetShortcut]\r\nURL=https://doc.rust-lang.org\r\n",
    )
    .expect("write .url");
    let url_desc = resolve_dropped_path(&url_path).expect("resolve .url");
    assert_eq!(url_desc.target_type, AppTargetType::Url);
    assert_eq!(url_desc.target_path_or_aumid, "https://doc.rust-lang.org");

    let target = AppTarget {
        target_type: AppTargetType::Exe,
        path_or_aumid: r"C:\Windows\notepad.exe".into(),
        arguments: None,
    };
    validate_launch_target(&target).expect("notepad launch target valid");

    let cache_dir = temp_dir.join("icon_cache");
    let first = extract_and_cache_icon(&target, &cache_dir, 256).expect("extract 256px icon");
    assert!(!first.reused_cache);
    assert!(first.cache_path.is_file());
    assert!(first.width >= 32 && first.height >= 32);

    let second = extract_and_cache_icon(&target, &cache_dir, 256).expect("reuse cached icon");
    assert!(second.reused_cache);
    assert_eq!(first.cache_path, second.cache_path);

    let _ = fs::remove_dir_all(&temp_dir);
}

#[test]
fn pure_focus_overlay_message_translation_decodes_keys_activation_and_signed_coords() {
    const WM_KEYDOWN: u32 = 0x0100;
    const WM_ACTIVATE: u32 = 0x0006;
    const WM_MOUSEMOVE: u32 = 0x0200;
    const WM_LBUTTONDOWN: u32 = 0x0201;
    const WM_RBUTTONUP: u32 = 0x0205;

    assert_eq!(
        translate_virtual_key(0x08),
        Some(FocusOverlayKey::Backspace)
    );
    assert_eq!(translate_virtual_key(0x1B), Some(FocusOverlayKey::Escape));
    assert_eq!(
        translate_virtual_key(0x25),
        Some(FocusOverlayKey::ArrowLeft)
    );
    assert_eq!(
        translate_virtual_key(0x27),
        Some(FocusOverlayKey::ArrowRight)
    );
    assert_eq!(translate_virtual_key(0x0D), Some(FocusOverlayKey::Enter));
    assert_eq!(translate_virtual_key(0x41), None);

    assert_eq!(
        translate_overlay_message(WM_KEYDOWN, 0x1B, 0),
        Some(FocusOverlayEvent::KeyPressed(FocusOverlayKey::Escape))
    );
    assert_eq!(translate_overlay_message(WM_KEYDOWN, 0x41, 0), None);

    assert_eq!(
        translate_overlay_message(WM_ACTIVATE, 0, 0),
        Some(FocusOverlayEvent::FocusLost)
    );
    assert_eq!(
        translate_overlay_message(WM_ACTIVATE, 0x0001_0000, 0),
        Some(FocusOverlayEvent::FocusLost)
    );
    assert_eq!(translate_overlay_message(WM_ACTIVATE, 1, 0), None);
    assert_eq!(translate_overlay_message(WM_ACTIVATE, 2, 0), None);

    let lparam = ((300i16 as u16 as isize) << 16) | (-5i16 as u16 as isize);
    assert_eq!(
        translate_overlay_message(WM_MOUSEMOVE, 0, lparam),
        Some(FocusOverlayEvent::PointerMoved {
            client_x: -5,
            client_y: 300,
        })
    );
    assert_eq!(
        translate_overlay_message(WM_LBUTTONDOWN, 0, lparam),
        Some(FocusOverlayEvent::MouseButton {
            button: MouseButtonKind::Left,
            pressed: true,
            client_x: -5,
            client_y: 300,
        })
    );
    assert_eq!(
        translate_overlay_message(WM_RBUTTONUP, 0, lparam),
        Some(FocusOverlayEvent::MouseButton {
            button: MouseButtonKind::Right,
            pressed: false,
            client_x: -5,
            client_y: 300,
        })
    );
}

#[test]
fn focus_overlay_rejects_degenerate_bounds() {
    let result = FocusOverlayWindow::create(FocusOverlayConfig {
        bounds: RectI32 {
            left: 10,
            top: 10,
            right: 10,
            bottom: 400,
        },
        initially_visible: false,
    });
    assert!(matches!(result, Err(DomainError::Validation(_))));
}

#[test]
fn live_win32_focus_overlay_smoke_test_and_repeated_create_drop() {
    enable_per_monitor_v2_dpi_awareness();
    let monitors = enumerate_monitors().expect("enumerate_monitors should succeed");
    let primary = &monitors[0];

    let report = run_focus_overlay_smoke_test(primary).expect("focus overlay smoke test");
    assert!(!report.visual_ptr.as_raw_ptr().is_null());
    assert!(report.commit_succeeded);
    assert!(report.ex_style_is_focusable_topmost_tool);
    assert!(report.escape_event_queued);
    assert!(report.arrow_events_queued);
    assert!(report.focus_lost_queued);
    assert!(report.vietnamese_char_events_queued);
    assert!(report.backspace_event_queued);

    for _ in 0..5 {
        let mut overlay =
            FocusOverlayWindow::create(FocusOverlayConfig::for_monitor(primary, false))
                .expect("create focus overlay");
        assert_eq!(overlay.bounds(), primary.rc_work);
        assert!(!overlay.visual_ptr().expect("visual").as_raw_ptr().is_null());
        overlay.commit_composition().expect("commit");
        assert!(overlay.pump_pending_messages().is_empty());
    }
}

#[test]
fn pure_vietnamese_utf16_char_and_ime_byte_decoding() {
    let mut pending = None;
    // Control chars must be ignored so Enter/Backspace/Escape do not emit TextCommitted.
    assert_eq!(decode_utf16_char_unit(&mut pending, 0x0008), None);
    assert_eq!(decode_utf16_char_unit(&mut pending, 0x000D), None);
    assert_eq!(decode_utf16_char_unit(&mut pending, 0x001B), None);
    assert_eq!(decode_utf16_char_unit(&mut pending, 0x007F), None);

    // Vietnamese BMP precomposed characters ('ệ', 'Đ', 'ữ', 'ở').
    assert_eq!(
        decode_utf16_char_unit(&mut pending, 0x1EC7).as_deref(),
        Some("ệ")
    );
    assert_eq!(
        decode_utf16_char_unit(&mut pending, 0x0110).as_deref(),
        Some("Đ")
    );
    assert_eq!(
        decode_utf16_char_unit(&mut pending, 0x1EEF).as_deref(),
        Some("ữ")
    );
    assert_eq!(
        decode_utf16_char_unit(&mut pending, 0x1EDF).as_deref(),
        Some("ở")
    );

    // Surrogate pair decoding for Emoji ('🚀' = U+1F680 -> 0xD83D, 0xDE80).
    assert_eq!(decode_utf16_char_unit(&mut pending, 0xD83D), None);
    assert_eq!(pending, Some(0xD83D));
    assert_eq!(
        decode_utf16_char_unit(&mut pending, 0xDE80).as_deref(),
        Some("🚀")
    );
    assert_eq!(pending, None);

    // Little-endian UTF-16 bytes from ImmGetCompositionStringW with trailing NUL.
    let mut le_bytes = Vec::new();
    for unit in "Công việc\0".encode_utf16() {
        le_bytes.extend_from_slice(&unit.to_le_bytes());
    }
    assert_eq!(decode_ime_utf16_bytes(&le_bytes), "Công việc");
}

#[test]
fn pure_https_url_validation_enforces_adr006_https_only() {
    let parsed = parse_https_url("https://api.open-meteo.com/v1/forecast?latitude=21.0")
        .expect("valid HTTPS URL");
    assert_eq!(parsed.host, "api.open-meteo.com");
    assert_eq!(parsed.port, 443);
    assert_eq!(parsed.path_and_query, "/v1/forecast?latitude=21.0");

    let custom_port = parse_https_url("https://example.com:8443").expect("custom port valid");
    assert_eq!(custom_port.host, "example.com");
    assert_eq!(custom_port.port, 8443);
    assert_eq!(custom_port.path_and_query, "/");

    for bad in [
        "http://api.open-meteo.com/v1/forecast",
        "file:///C:/Windows/notepad.exe",
        "https://",
        "https://user:pass@example.com/path",
        "https://example.com/bad path",
        "https://example.com:0/path",
        "https://example.com:notaport/path",
    ] {
        assert!(
            matches!(parse_https_url(bad), Err(DomainError::Validation(_))),
            "expected Validation error for '{bad}'"
        );
    }

    // http_get_https must reject non-HTTPS before touching WinHTTP.
    assert!(matches!(
        http_get_https("http://example.com", 5000),
        Err(DomainError::Validation(_))
    ));
}

#[test]
fn pure_mutex_autostart_tooltip_and_hotkey_helpers_validate_invariants() {
    validate_mutex_name(r"Local\GlassDesk.Test.v1").expect("valid mutex name");
    assert!(validate_mutex_name("").is_err());
    assert!(validate_mutex_name("bad\0name").is_err());
    assert!(validate_mutex_name(&"a".repeat(201)).is_err());

    let cmd = format_autostart_command(
        Path::new(r"C:\Program Files\GlassDesk\glassdesk.exe"),
        &["--minimized"],
    )
    .expect("quoted autostart cmd");
    assert_eq!(
        cmd,
        "\"C:\\Program Files\\GlassDesk\\glassdesk.exe\" --minimized"
    );
    assert!(format_autostart_command(Path::new(r#"C:\bad"path\g.exe"#), &[]).is_err());
    assert!(format_autostart_command(Path::new(r"C:\g.exe"), &["--bad arg"]).is_err());

    // Vietnamese + Emoji tooltip truncation never splits UTF-16 surrogate pairs and ends with NUL.
    let long_tip = "GlassDesk — Lớp kính lỏng đẹp mắt 🌟".repeat(8);
    let encoded = encode_tray_tooltip_utf16(&long_tip);
    assert_eq!(encoded[127], 0);
    let decoded_len = encoded.iter().position(|&u| u == 0).unwrap_or(127);
    assert!(decoded_len <= 127);
    assert!(String::from_utf16(&encoded[..decoded_len]).is_ok());

    let mask = modifiers_to_win32_mask(HotkeyModifiers {
        ctrl: true,
        alt: true,
        shift: false,
        win: false,
    });
    // MOD_ALT (0x1) | MOD_CONTROL (0x2) | MOD_NOREPEAT (0x4000)
    assert_eq!(mask, 0x4003);
}

#[test]
fn live_win32_single_instance_autostart_roundtrip_and_tray_smoke_test() {
    let pid = std::process::id();
    let mutex_name = format!(r"Local\GlassDesk.UnitTest.{pid}");

    let guard = match acquire_single_instance(&mutex_name).expect("acquire mutex") {
        SingleInstanceAcquireResult::Acquired(g) => g,
        SingleInstanceAcquireResult::AlreadyRunning => {
            panic!("fresh PID-scoped mutex should not already be running")
        }
    };
    assert!(matches!(
        acquire_single_instance(&mutex_name).expect("second acquire"),
        SingleInstanceAcquireResult::AlreadyRunning
    ));
    drop(guard);
    assert!(matches!(
        acquire_single_instance(&mutex_name).expect("reacquire after drop"),
        SingleInstanceAcquireResult::Acquired(_)
    ));

    // Self-cleaning HKCU\...\Run test.
    struct RegCleanup(String, PathBuf);
    impl Drop for RegCleanup {
        fn drop(&mut self) {
            let _ = set_autostart_enabled(&self.0, &self.1, false);
        }
    }
    let reg_name = format!("GlassDeskTest_{pid}");
    let exe_path = std::env::current_exe().expect("current_exe");
    let _cleanup = RegCleanup(reg_name.clone(), exe_path.clone());

    assert!(!is_autostart_enabled(&reg_name).expect("initial false"));
    set_autostart_enabled(&reg_name, &exe_path, true).expect("enable autostart");
    assert!(is_autostart_enabled(&reg_name).expect("enabled true"));
    let queried = query_autostart_command(&reg_name)
        .expect("query cmd")
        .expect("cmd present");
    assert!(queried.starts_with('"') && queried.ends_with('"'));
    set_autostart_enabled(&reg_name, &exe_path, false).expect("disable autostart");
    assert!(!is_autostart_enabled(&reg_name).expect("disabled false"));

    let tray = run_system_tray_smoke_test().expect("tray smoke test");
    assert!(tray.tray_added);
    assert!(tray.taskbar_created_msg_registered);
    assert!(tray.hotkey_event_queued);
    assert!(tray.clean_teardown);
}

#[test]
fn event_wait_clamps_timeouts_and_sleeps_cleanly_on_win32_queue() {
    assert_eq!(clamp_wait_timeout_ms(None, 60_000), 60_000);
    assert_eq!(clamp_wait_timeout_ms(Some(500), 60_000), 500);
    assert_eq!(clamp_wait_timeout_ms(Some(120_000), 60_000), 60_000);

    let reason = wait_for_messages_or_timeout(15).expect("MsgWaitForMultipleObjectsEx succeeds");
    assert!(matches!(
        reason,
        WaitWakeReason::Timeout | WaitWakeReason::MessagesAvailable
    ));
}

#[test]
fn live_win32_inspect_native_desktop_icons_discovers_syslistview32() {
    let info = glassdesk_win32::inspect_native_desktop_icons()
        .expect("inspect_native_desktop_icons should not fail");
    let info = info.expect("SysListView32 should be present on live Windows desktop");
    assert_ne!(info.def_view_hwnd.as_raw(), 0);
    assert_ne!(info.list_view_hwnd.as_raw(), 0);
}
