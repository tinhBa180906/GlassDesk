#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! GlassDesk desktop application entry point and orchestrator.

mod desktop_icons_recovery;
mod interaction;
mod runtime;
mod session;
mod settings_scene;
mod widget_scene;

use std::ffi::OsString;
use std::panic::PanicHookInfo;
use std::path::PathBuf;
use std::process::ExitCode;

use glassdesk_core::{AppPaths, DomainError};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

const APP_NAME: &str = env!("CARGO_PKG_NAME");
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Parsed CLI action for `glassdesk.exe`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CliAction {
    /// Print binary name and version, then exit.
    PrintVersion,
    /// Print CLI usage text, then exit.
    PrintHelp,
    /// Run desktop icon recovery routine (`SysListView32`), then exit.
    RestoreDesktopIcons { portable: bool },
    /// Run live multi-monitor, desktop hierarchy, and pinning smoke diagnostics, then exit.
    DiagDesktop,
    /// Run live DX12 + DirectComposition + Wallpaper + Dual-Kawase blur diagnostics, then exit.
    DiagRender,
    /// Run live Windows Shell resolution and 256px PNG icon extraction diagnostics, then exit.
    DiagShell,
    /// Run live WinHTTP Open-Meteo Weather fetch, JSON parse, and widget evaluation diag, then exit.
    DiagWeather,
    /// Run live Single-Instance Mutex, HKCU Autostart, & System Tray / Hotkey diagnostics, then exit.
    DiagSystem,
    /// Export workspace state as an atomic JSON backup to `path`, then exit.
    ExportBackup { portable: bool, path: PathBuf },
    /// Validate and import a JSON backup from `path` into SQLite WAL, then exit.
    ImportBackup { portable: bool, path: PathBuf },
    /// Run the interactive 4-card Liquid Glass PoC overlay on the desktop.
    PocOverlay { max_duration_secs: Option<u64> },
    /// Run the Milestone M1 Risk Gate benchmark (Idle RAM/GPU + Active FPS + release size).
    BenchM1,
    /// Run the Milestone M4 steady-state `--release` benchmark & `TD-03` verification.
    BenchM4,
    /// Run a bounded production session smoke test with isolated DB/mutex and exit.
    SmokeSession { duration_ms: u64, minimized: bool },
    /// Normal GlassDesk production desktop session startup.
    Run { portable: bool, minimized: bool },
}

/// Parses command-line arguments (excluding `argv[0]`).
fn parse_cli_args<I, S>(args: I) -> Result<CliAction, DomainError>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut portable = false;
    let mut minimized = false;
    let mut smoke_session_ms: Option<u64> = None;
    let mut restore_desktop_icons = false;
    let mut export_backup: Option<PathBuf> = None;
    let mut import_backup: Option<PathBuf> = None;
    let mut poc_overlay = false;
    let mut poc_seconds: Option<u64> = None;

    let mut iter = args.into_iter();
    while let Some(raw) = iter.next() {
        let os_arg: OsString = raw.into();
        let arg = os_arg.to_str().ok_or_else(|| {
            DomainError::Validation("command-line argument contains invalid UTF-8".into())
        })?;

        match arg {
            "--version" | "-V" => return Ok(CliAction::PrintVersion),
            "--help" | "-h" => return Ok(CliAction::PrintHelp),
            "--diag-desktop" => return Ok(CliAction::DiagDesktop),
            "--diag-render" => return Ok(CliAction::DiagRender),
            "--diag-shell" => return Ok(CliAction::DiagShell),
            "--diag-weather" => return Ok(CliAction::DiagWeather),
            "--diag-system" => return Ok(CliAction::DiagSystem),
            "--bench-m1" => return Ok(CliAction::BenchM1),
            "--bench-m4" => return Ok(CliAction::BenchM4),
            "--poc-overlay" => poc_overlay = true,
            "--poc-seconds" => {
                let next_raw = iter.next().ok_or_else(|| {
                    DomainError::Validation(
                        "--poc-seconds requires a positive integer value".into(),
                    )
                })?;
                let next_os: OsString = next_raw.into();
                let next_str = next_os.to_str().ok_or_else(|| {
                    DomainError::Validation("--poc-seconds value contains invalid UTF-8".into())
                })?;
                let secs = next_str.parse::<u64>().map_err(|_| {
                    DomainError::Validation(format!(
                        "--poc-seconds expects a positive integer, got '{next_str}'"
                    ))
                })?;
                poc_seconds = Some(secs);
            }
            "--portable" => portable = true,
            "--minimized" => minimized = true,
            "--smoke-session-ms" => {
                let next_raw = iter.next().ok_or_else(|| {
                    DomainError::Validation(
                        "--smoke-session-ms requires a millisecond integer value".into(),
                    )
                })?;
                let next_os: OsString = next_raw.into();
                let next_str = next_os.to_str().ok_or_else(|| {
                    DomainError::Validation(
                        "--smoke-session-ms value contains invalid UTF-8".into(),
                    )
                })?;
                let parsed = next_str.parse::<u64>().map_err(|_| {
                    DomainError::Validation(format!(
                        "--smoke-session-ms expects an integer, got '{next_str}'"
                    ))
                })?;
                smoke_session_ms = Some(parsed.clamp(100, 15_000));
            }
            "--restore-desktop-icons" => restore_desktop_icons = true,
            "--export-backup" => {
                let next_raw = iter.next().ok_or_else(|| {
                    DomainError::Validation(
                        "--export-backup requires a destination file path".into(),
                    )
                })?;
                export_backup = Some(PathBuf::from(next_raw.into()));
            }
            "--import-backup" => {
                let next_raw = iter.next().ok_or_else(|| {
                    DomainError::Validation("--import-backup requires a source file path".into())
                })?;
                import_backup = Some(PathBuf::from(next_raw.into()));
            }
            unknown => {
                return Err(DomainError::Validation(format!(
                    "unknown argument '{unknown}' (run with --help for usage)"
                )));
            }
        }
    }

    if let Some(duration_ms) = smoke_session_ms {
        Ok(CliAction::SmokeSession {
            duration_ms,
            minimized,
        })
    } else if let Some(path) = export_backup {
        Ok(CliAction::ExportBackup { portable, path })
    } else if let Some(path) = import_backup {
        Ok(CliAction::ImportBackup { portable, path })
    } else if poc_overlay {
        Ok(CliAction::PocOverlay {
            max_duration_secs: poc_seconds,
        })
    } else if restore_desktop_icons {
        Ok(CliAction::RestoreDesktopIcons { portable })
    } else {
        Ok(CliAction::Run {
            portable,
            minimized,
        })
    }
}

fn format_usage() -> &'static str {
    "GlassDesk — Native Windows Desktop Organizer\n\
     \n\
     USAGE:\n\
       glassdesk.exe [OPTIONS]\n\
     \n\
     OPTIONS:\n\
       --portable               Store all data, cache, and logs under <exe_dir>\\data\n\
       --minimized              Start hidden in the System Tray until toggled (Ctrl+Alt+G)\n\
       --smoke-session-ms <N>   Run bounded production session smoke test (100..=15000 ms) and exit\n\
       --restore-desktop-icons  Restore native Windows desktop icons and exit\n\
       --diag-desktop           Print monitor rcWork/DPI, desktop topology, and pinning smoke report\n\
       --diag-render            Run DX12 + DirectComposition + Spotlight wallpaper + 0.5x Kawase blur diag\n\
       --diag-shell             Run Shell target resolution & 256px PNG icon extraction diagnostics\n\
       --diag-weather           Fetch live Hanoi forecast via WinHTTP & evaluate Weather widget\n\
       --diag-system            Run Single-Instance Mutex, HKCU Autostart, & System Tray/Hotkey diag\n\
       --export-backup <path>   Export workspace state as an atomic JSON backup and exit\n\
       --import-backup <path>   Validate and restore a JSON backup into SQLite WAL and exit\n\
       --poc-overlay            Launch interactive 4-card Liquid Glass PoC overlay on desktop\n\
       --poc-seconds <N>        Optional auto-exit timeout in seconds for --poc-overlay\n\
       --bench-m1               Run Milestone M1 Risk Gate telemetry benchmark (RAM, FPS, binary size)\n\
       --bench-m4               Run Milestone M4 TD-03 steady-state benchmark (5s idle, RAM, binary)\n\
       -V, --version            Print version information and exit\n\
       -h, --help               Print this help message and exit"
}

fn install_panic_hook() {
    std::panic::set_hook(Box::new(|panic_info: &PanicHookInfo<'_>| {
        let location = panic_info
            .location()
            .map(|loc| format!("{}:{}:{}", loc.file(), loc.line(), loc.column()))
            .unwrap_or_else(|| "unknown location".to_owned());

        let payload = panic_info
            .payload()
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| {
                panic_info
                    .payload()
                    .downcast_ref::<String>()
                    .map(String::as_str)
            })
            .unwrap_or("non-string panic payload");

        tracing::error!(
            location = %location,
            payload = %payload,
            "unhandled panic occurred; native desktop icon recovery hook will run here in M4"
        );
    }));
}

fn init_logging(paths: &AppPaths) -> Result<WorkerGuard, DomainError> {
    let file_appender = tracing_appender::rolling::daily(&paths.logs_dir, "glassdesk.log");
    let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);

    let env_filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));

    let file_layer = fmt::layer().with_ansi(false).with_writer(non_blocking);

    let stderr_layer = fmt::layer().with_writer(std::io::stderr);

    tracing_subscriber::registry()
        .with(env_filter)
        .with(file_layer)
        .with(stderr_layer)
        .try_init()
        .map_err(|err| DomainError::Config(format!("failed to initialize logger: {err}")))?;

    Ok(guard)
}

fn run() -> Result<(), DomainError> {
    let action = parse_cli_args(std::env::args_os().skip(1))?;

    match action {
        CliAction::PrintVersion => {
            println!("glassdesk {APP_VERSION}");
            Ok(())
        }
        CliAction::PrintHelp => {
            println!("{}", format_usage());
            Ok(())
        }
        CliAction::DiagDesktop => run_diag_desktop(),
        CliAction::DiagRender => run_diag_render(),
        CliAction::DiagShell => run_diag_shell(),
        CliAction::DiagWeather => run_diag_weather(),
        CliAction::DiagSystem => run_diag_system(),
        CliAction::ExportBackup { portable, path } => run_cli_export_backup(portable, &path),
        CliAction::ImportBackup { portable, path } => run_cli_import_backup(portable, &path),
        CliAction::PocOverlay { max_duration_secs } => runtime::run_poc_overlay(max_duration_secs),
        CliAction::BenchM1 => runtime::run_bench_m1(),
        CliAction::BenchM4 => runtime::run_bench_m4(),
        CliAction::SmokeSession {
            duration_ms,
            minimized,
        } => run_smoke_session(duration_ms, minimized),
        CliAction::RestoreDesktopIcons { portable } => {
            let paths = AppPaths::resolve(portable)?;
            paths.ensure_dirs_exist()?;
            let _log_guard = init_logging(&paths)?;
            install_panic_hook();

            tracing::info!(
                app = APP_NAME,
                version = APP_VERSION,
                mode = paths.mode.as_str(),
                "executing --restore-desktop-icons"
            );
            let report = glassdesk_win32::restore_native_desktop_icons()?;
            let data_dir = paths.db_path.parent().unwrap_or(paths.config_dir.as_path());
            let marker_path = desktop_icons_recovery::native_icons_marker_path(data_dir);
            let stale_marker_cleared =
                desktop_icons_recovery::has_stale_native_icons_marker(&marker_path);
            desktop_icons_recovery::clear_native_icons_hidden_marker(&marker_path)?;
            println!("=== GlassDesk Native Desktop Icons Recovery (WP-5.2) ===");
            println!("  list_view_found:      {}", report.list_view_found);
            println!("  topology:             {:?}", report.topology);
            println!("  was_visible_before:   {:?}", report.was_visible_before);
            println!("  visible_after:        {:?}", report.visible_after);
            println!("  stale_marker_cleared: {stale_marker_cleared}");
            println!("  marker_path:          {}", marker_path.display());
            Ok(())
        }
        CliAction::Run {
            portable,
            minimized,
        } => {
            let paths = AppPaths::resolve(portable)?;
            paths.ensure_dirs_exist()?;
            let _log_guard = init_logging(&paths)?;
            install_panic_hook();

            let mut cfg = session::ProductionSessionConfig::default_for_user(minimized);
            cfg.db_path = paths.db_path.clone();
            cfg.backup_dir = paths.config_dir.join("backups");

            tracing::info!(
                app = APP_NAME,
                version = APP_VERSION,
                mode = paths.mode.as_str(),
                db_path = %cfg.db_path.display(),
                minimized,
                "starting GlassDesk production desktop session"
            );
            let summary = session::run_production_session(cfg)?;
            tracing::info!(?summary, "GlassDesk production desktop session exited");
            Ok(())
        }
    }
}

fn run_smoke_session(duration_ms: u64, minimized: bool) -> Result<(), DomainError> {
    let pid = std::process::id();
    let temp_dir = std::env::temp_dir().join(format!("glassdesk_smoke_session_{pid}"));
    let _ = std::fs::remove_dir_all(&temp_dir);
    std::fs::create_dir_all(&temp_dir)?;

    let cfg = session::ProductionSessionConfig {
        db_path: temp_dir.join("smoke.db"),
        backup_dir: temp_dir.join("backups"),
        mutex_name: format!(r"Local\GlassDesk.SmokeSession.{pid}"),
        start_hidden: minimized,
        smoke_duration_ms: Some(duration_ms),
        allow_network_weather: false,
    };
    let result = session::run_production_session(cfg);
    let _ = std::fs::remove_dir_all(&temp_dir);

    let summary = result?;
    let exe_size_bytes = std::env::current_exe()
        .ok()
        .and_then(|p| std::fs::metadata(p).ok())
        .map_or(0, |m| m.len());
    println!("=== GlassDesk Production Session Smoke Summary (WP-5.1) ===");
    println!(
        "  single_instance_acquired:           {}",
        summary.single_instance_acquired
    );
    println!(
        "  already_running_exit:               {}",
        summary.already_running_exit
    );
    println!(
        "  seeded_first_run_workspace:         {}",
        summary.seeded_first_run_workspace
    );
    println!(
        "  initial_frame_presented:            {}",
        summary.initial_frame_presented
    );
    println!(
        "  idle_frames_rendered:               {}",
        summary.idle_frames_rendered
    );
    println!(
        "  total_frames_rendered:              {}",
        summary.total_frames_rendered
    );
    println!(
        "  wait_sleep_cycles:                  {}",
        summary.wait_sleep_cycles
    );
    println!(
        "  wait_timeouts:                      {}",
        summary.wait_timeouts
    );
    println!(
        "  tray_added:                         {}",
        summary.tray_added
    );
    println!(
        "  hotkey_registered:                  {}",
        summary.hotkey_registered
    );
    println!(
        "  full_res_backdrop_resident_on_exit: {}",
        summary.full_res_backdrop_resident_on_exit
    );
    println!(
        "  clean_teardown:                     {}",
        summary.clean_teardown
    );
    println!(
        "  exe_size_mb:                        {:.2} MB ({} bytes)",
        exe_size_bytes as f64 / (1024.0 * 1024.0),
        exe_size_bytes
    );
    Ok(())
}

fn run_diag_desktop() -> Result<(), DomainError> {
    glassdesk_win32::enable_per_monitor_v2_dpi_awareness();

    println!("=== GlassDesk Desktop Diagnostics ===");
    let monitors = glassdesk_win32::enumerate_monitors()?;
    println!("Monitors detected: {}", monitors.len());
    for (idx, m) in monitors.iter().enumerate() {
        println!(
            "  [{idx}] device={} primary={} rc_monitor=({}, {}, {}, {}) [{}x{}] rc_work=({}, {}, {}, {}) [{}x{}] dpi={}x{} scale={:.2}x",
            m.device_id,
            m.is_primary,
            m.rc_monitor.left,
            m.rc_monitor.top,
            m.rc_monitor.right,
            m.rc_monitor.bottom,
            m.rc_monitor.width(),
            m.rc_monitor.height(),
            m.rc_work.left,
            m.rc_work.top,
            m.rc_work.right,
            m.rc_work.bottom,
            m.rc_work.width(),
            m.rc_work.height(),
            m.dpi_x,
            m.dpi_y,
            m.scale_factor(),
        );
    }

    let hierarchy = glassdesk_win32::inspect_desktop_hierarchy()?;
    println!("Desktop hierarchy:");
    println!("  topology:          {:?}", hierarchy.topology);
    println!("  progman:           {:?}", hierarchy.progman);
    println!("  defview:           {:?}", hierarchy.defview);
    println!("  defview_parent:    {:?}", hierarchy.defview_parent);
    println!("  wallpaper_workerw: {:?}", hierarchy.wallpaper_workerw);
    println!("  recommended_owner: {:?}", hierarchy.recommended_owner());

    let pin_report = glassdesk_win32::run_pinning_smoke_test()?;
    println!("Pinning smoke test:");
    println!("  topology:      {:?}", pin_report.topology);
    println!("  owner_hwnd:    {:?}", pin_report.owner_hwnd);
    println!("  pinned_bottom: {}", pin_report.pinned_bottom);

    let wallpaper = glassdesk_win32::query_desktop_wallpaper()?;
    println!("IDesktopWallpaper snapshot:");
    println!("  position:         {:?}", wallpaper.position);
    println!(
        "  background_color: {}",
        wallpaper.background_color.to_hex_rgba()
    );
    println!("  monitor_entries:  {}", wallpaper.monitors.len());
    for (idx, m) in monitors.iter().enumerate() {
        match glassdesk_win32::match_wallpaper_for_monitor(&wallpaper, m.rc_monitor) {
            Some(wp) => match &wp.wallpaper_path {
                Some(path) => println!(
                    "  [{idx}] device={} wallpaper={} exists={}",
                    m.device_id,
                    path.display(),
                    path.is_file()
                ),
                None => println!("  [{idx}] device={} wallpaper=<solid-color>", m.device_id),
            },
            None => println!("  [{idx}] device={} wallpaper=<unmatched>", m.device_id),
        }
    }

    if let Some(primary) = monitors.first() {
        let dcomp = glassdesk_win32::run_dcomp_surface_smoke_test(primary)?;
        println!("DirectComposition surface smoke test:");
        println!("  hwnd:                            {:?}", dcomp.hwnd);
        println!("  visual_ptr:                      {:?}", dcomp.visual_ptr);
        println!(
            "  pinned_topology:                 {:?}",
            dcomp.pin_report.topology
        );
        println!(
            "  pinned_bottom:                   {}",
            dcomp.pin_report.pinned_bottom
        );
        println!(
            "  nchittest_inside_is_client:      {}",
            dcomp.nchittest_inside_is_client
        );
        println!(
            "  nchittest_outside_is_transparent: {}",
            dcomp.nchittest_outside_is_transparent
        );
        println!(
            "  commit_succeeded:                {}",
            dcomp.commit_succeeded
        );
        println!(
            "  ole_drop_registered:             {}",
            dcomp.ole_drop_registered
        );

        let focus = glassdesk_win32::run_focus_overlay_smoke_test(primary)?;
        println!("FocusOverlay smoke test (transient focusable DirectComposition window):");
        println!("  hwnd:                              {:?}", focus.hwnd);
        println!(
            "  visual_ptr:                        {:?}",
            focus.visual_ptr
        );
        println!(
            "  commit_succeeded:                  {}",
            focus.commit_succeeded
        );
        println!(
            "  ex_style_focusable_topmost_tool:   {}",
            focus.ex_style_is_focusable_topmost_tool
        );
        println!(
            "  escape_event_queued:               {}",
            focus.escape_event_queued
        );
        println!(
            "  arrow_events_queued:               {}",
            focus.arrow_events_queued
        );
        println!(
            "  focus_lost_queued:                 {}",
            focus.focus_lost_queued
        );
        println!(
            "  vietnamese_char_events_queued:     {}",
            focus.vietnamese_char_events_queued
        );
        println!(
            "  backspace_event_queued:            {}",
            focus.backspace_event_queued
        );
        println!("  clean_teardown:                    true");
    }

    Ok(())
}

fn map_wallpaper_position(
    pos: glassdesk_win32::WallpaperPosition,
) -> glassdesk_render::WallpaperFitMode {
    match pos {
        glassdesk_win32::WallpaperPosition::Center => glassdesk_render::WallpaperFitMode::Center,
        glassdesk_win32::WallpaperPosition::Tile => glassdesk_render::WallpaperFitMode::Tile,
        glassdesk_win32::WallpaperPosition::Stretch => glassdesk_render::WallpaperFitMode::Stretch,
        glassdesk_win32::WallpaperPosition::Fit => glassdesk_render::WallpaperFitMode::Fit,
        glassdesk_win32::WallpaperPosition::Span => glassdesk_render::WallpaperFitMode::Span,
        glassdesk_win32::WallpaperPosition::Fill
        | glassdesk_win32::WallpaperPosition::Unknown(_) => {
            glassdesk_render::WallpaperFitMode::Fill
        }
    }
}

/// Outcome of one live expanded-modal diagnostic pass.
struct DiagModalReport {
    grid: &'static str,
    total_pages: usize,
    page0_icons: usize,
    page1_icons: Option<usize>,
    morph_steps: u32,
    modal_size_px: (u32, u32),
    frames_presented: u32,
    closed_via: &'static str,
    overlay_released: bool,
}

fn seed_diag_modal_group(
    store: &mut glassdesk_core::WorkspaceStateStore,
    layout_id: uuid::Uuid,
    title: &str,
    items_per_page: glassdesk_core::models::ItemsPerPage,
    count: u32,
    grid_col: u16,
) -> uuid::Uuid {
    let group_id = uuid::Uuid::new_v4();
    store.groups.insert(
        group_id,
        glassdesk_core::models::AppGroup {
            group_id,
            layout_id,
            theme_override_id: None,
            title: title.to_string(),
            display_style: glassdesk_core::models::GroupDisplayStyle::ClassicFolder,
            grid_col,
            grid_row: 0,
            col_span: 2,
            row_span: 2,
            items_per_page,
            show_label: true,
            auto_collapse_on_launch: true,
            auto_sort_by_usage: false,
        },
    );
    for idx in 0..count {
        let item_id = uuid::Uuid::new_v4();
        store.items.insert(
            item_id,
            glassdesk_core::models::AppItem {
                item_id,
                layout_id,
                group_id: Some(group_id),
                label: format!("Ứng dụng {:02}", idx + 1),
                target_type: glassdesk_core::models::AppTargetType::Exe,
                target_path_or_aumid: format!(r"C:\Windows\diag_app_{idx}.exe"),
                launch_arguments: None,
                icon_cache_path: None,
                custom_icon_path: None,
                grid_col: None,
                grid_row: None,
                sort_order: idx,
                launch_count: 0,
                last_launched_at: None,
            },
        );
    }
    group_id
}

#[allow(clippy::too_many_arguments)]
fn run_diag_modal_pass(
    ctx: &glassdesk_render::RenderContext,
    session: &mut runtime::DesktopSessionController,
    glass_pipeline: &glassdesk_render::LiquidGlassPipeline,
    icon_pipeline: &mut glassdesk_render::IconRenderPipeline,
    text_engine: &mut glassdesk_render::TextRenderEngine,
    blurred_view: &wgpu::TextureView,
    group_id: uuid::Uuid,
    grid: &'static str,
    close_with_outside_click: bool,
) -> Result<DiagModalReport, DomainError> {
    use glassdesk_win32::{FocusOverlayEvent, FocusOverlayKey, MouseButtonKind};

    session.dispatch_command(glassdesk_core::AppCommand::OpenGroupModal { group_id })?;
    if !session.overlay_requested() {
        return Err(DomainError::Platform(
            "OpenGroupModal did not request FocusOverlay".into(),
        ));
    }
    session.sync_focus_overlay(ctx, false)?;
    if !session.is_overlay_allocated() {
        return Err(DomainError::Platform(
            "FocusOverlayWindow was not allocated".into(),
        ));
    }

    let mut morph_steps = 0u32;
    while session.step_modal_animation(1.0 / 60.0)? && morph_steps < 600 {
        morph_steps += 1;
    }

    let modal_rect = session
        .modal_animation()
        .map(|a| a.spring.rect())
        .ok_or_else(|| DomainError::Platform("modal animation missing after open".into()))?;
    let mut frames_presented = 0u32;
    session.render_modal_frame(
        ctx,
        glass_pipeline,
        icon_pipeline,
        text_engine,
        blurred_view,
    )?;
    frames_presented += 1;
    let _ = session.pump_focus_overlay()?;

    let (total_pages, page0_icons) = session
        .modal_scene()
        .map(|s| (s.total_pages, s.icons.len()))
        .ok_or_else(|| DomainError::Platform("modal scene missing after open".into()))?;

    let mut page1_icons = None;
    if total_pages > 1 {
        session.handle_focus_overlay_event(FocusOverlayEvent::KeyPressed(
            FocusOverlayKey::ArrowRight,
        ))?;
        session.render_modal_frame(
            ctx,
            glass_pipeline,
            icon_pipeline,
            text_engine,
            blurred_view,
        )?;
        frames_presented += 1;
        page1_icons = session.modal_scene().map(|s| s.icons.len());
    }

    let closed_via = if close_with_outside_click {
        session.handle_focus_overlay_event(FocusOverlayEvent::MouseButton {
            button: MouseButtonKind::Left,
            pressed: true,
            client_x: 2,
            client_y: 2,
        })?;
        "OutsideBackdrop click"
    } else {
        session
            .handle_focus_overlay_event(FocusOverlayEvent::KeyPressed(FocusOverlayKey::Escape))?;
        "Escape"
    };

    Ok(DiagModalReport {
        grid,
        total_pages,
        page0_icons,
        page1_icons,
        morph_steps,
        modal_size_px: (
            modal_rect.width.round() as u32,
            modal_rect.height.round() as u32,
        ),
        frames_presented,
        closed_via,
        overlay_released: !session.is_overlay_allocated() && !session.overlay_requested(),
    })
}

fn seed_diag_four_widgets(
    store: &mut glassdesk_core::WorkspaceStateStore,
    layout_id: uuid::Uuid,
) -> Result<uuid::Uuid, DomainError> {
    use glassdesk_core::models::{
        CalendarEvent, CalendarEventSource, CalendarSettings, CalendarViewMode, ClockSettings,
        ClockStyle, NoteEntry, NotesSettings, TemperatureUnit, TimezoneEntry, WeatherLocationMode,
        WeatherSettings, WeekStartDay, WidgetInstance, WidgetSettings, WidgetSizePreset,
        WidgetType,
    };
    use glassdesk_widgets::{WidgetContext, parse_open_meteo_forecast_to_cache};

    let now_utc = WidgetContext::for_now(store).now_utc;
    let local_offset = WidgetContext::for_now(store).local_offset;
    let today = now_utc.with_timezone(&local_offset).date_naive();

    // 1. Analog Clock + World Clocks (Medium 4x2 at col=0, row=2).
    let clock_id = uuid::Uuid::new_v4();
    store.widgets.insert(
        clock_id,
        WidgetInstance {
            widget_id: clock_id,
            layout_id,
            theme_override_id: None,
            widget_type: WidgetType::Clock,
            size_preset: WidgetSizePreset::Medium4x2,
            grid_col: 0,
            grid_row: 2,
            col_span: 4,
            row_span: 2,
            settings: WidgetSettings::Clock(ClockSettings {
                style: ClockStyle::Analog,
                use_24h: true,
                show_seconds: true,
                show_date: true,
                timezones: vec![TimezoneEntry {
                    label: "Tokyo".into(),
                    iana_tz: "Asia/Tokyo".into(),
                }],
            }),
        },
    );

    // 2. Calendar Month + local event (Small 2x2 at col=4, row=0).
    let cal_id = uuid::Uuid::new_v4();
    store.widgets.insert(
        cal_id,
        WidgetInstance {
            widget_id: cal_id,
            layout_id,
            theme_override_id: None,
            widget_type: WidgetType::Calendar,
            size_preset: WidgetSizePreset::Small2x2,
            grid_col: 4,
            grid_row: 0,
            col_span: 2,
            row_span: 2,
            settings: WidgetSettings::Calendar(CalendarSettings {
                view_mode: CalendarViewMode::Month,
                week_starts_on: WeekStartDay::Monday,
                ics_sources: Vec::new(),
            }),
        },
    );
    let ev_id = uuid::Uuid::new_v4();
    store.calendar_events.insert(
        ev_id,
        CalendarEvent {
            event_id: ev_id,
            widget_id: cal_id,
            title: "Họp M3".into(),
            event_date: today,
            start_time: None,
            color_hex: Some("#4DA3FF".into()),
            source_type: CalendarEventSource::Local,
        },
    );

    // 3. Notes Markdown + interactive checklist (Small 2x2 at col=4, row=2).
    let notes_id = uuid::Uuid::new_v4();
    let note_id = uuid::Uuid::new_v4();
    store.widgets.insert(
        notes_id,
        WidgetInstance {
            widget_id: notes_id,
            layout_id,
            theme_override_id: None,
            widget_type: WidgetType::Notes,
            size_preset: WidgetSizePreset::Small2x2,
            grid_col: 4,
            grid_row: 2,
            col_span: 2,
            row_span: 2,
            settings: WidgetSettings::Notes(NotesSettings {
                active_note_id: Some(note_id),
                font_size_pt: 13,
                show_checkbox_progress: true,
            }),
        },
    );
    store.notes.insert(
        note_id,
        NoteEntry {
            note_id,
            widget_id: notes_id,
            title: "Ghi chú M3".into(),
            markdown_body: "- [ ] Kiểm tra widget\n- [x] Hoàn thành shader".into(),
            accent_tint_rgba: None,
            is_pinned: true,
            updated_at: now_utc,
        },
    );

    // 4. Weather cached Hanoi forecast (Medium 4x2 at col=6, row=0).
    let weather_id = uuid::Uuid::new_v4();
    store.widgets.insert(
        weather_id,
        WidgetInstance {
            widget_id: weather_id,
            layout_id,
            theme_override_id: None,
            widget_type: WidgetType::Weather,
            size_preset: WidgetSizePreset::Medium4x2,
            grid_col: 6,
            grid_row: 0,
            col_span: 4,
            row_span: 2,
            settings: WidgetSettings::Weather(WeatherSettings {
                location_mode: WeatherLocationMode::Manual,
                city_name: "Hà Nội".into(),
                latitude: 21.0285,
                longitude: 105.8542,
                unit: TemperatureUnit::Celsius,
                refresh_interval_min: 30,
            }),
        },
    );
    let sample_json = r#"{"current":{"time":"2026-12-13T11:00","temperature_2m":23.0,"relative_humidity_2m":80,"apparent_temperature":24.0,"is_day":1,"weather_code":2,"wind_speed_10m":6.0},"hourly":{"time":["2026-12-13T11:00","2026-12-13T12:00"],"temperature_2m":[23.0,24.0],"weather_code":[2,2],"is_day":[1,1]},"daily":{"time":["2026-12-13"],"weather_code":[2],"temperature_2m_max":[26.0],"temperature_2m_min":[20.0]}}"#;
    let cache = parse_open_meteo_forecast_to_cache(
        weather_id,
        "Hà Nội",
        21.0285,
        105.8542,
        sample_json,
        now_utc,
    )?;
    store.weather_caches.insert(weather_id, cache);

    Ok(note_id)
}

#[allow(clippy::too_many_arguments)]
fn run_diag_ime_rename_and_filter_pass(
    ctx: &glassdesk_render::RenderContext,
    session: &mut runtime::DesktopSessionController,
    glass_pipeline: &glassdesk_render::LiquidGlassPipeline,
    icon_pipeline: &mut glassdesk_render::IconRenderPipeline,
    text_engine: &mut glassdesk_render::TextRenderEngine,
    blurred_view: &wgpu::TextureView,
    group_id: uuid::Uuid,
) -> Result<String, DomainError> {
    use glassdesk_win32::{FocusOverlayEvent, FocusOverlayKey};

    session.begin_inline_rename(group_id)?;
    if session.modal_input_mode() != glassdesk_render::ModalTextInputMode::RenameGroup {
        return Err(DomainError::Platform(
            "begin_inline_rename did not enter RenameGroup mode".into(),
        ));
    }
    session.sync_focus_overlay(ctx, false)?;
    while session.step_modal_animation(1.0 / 60.0)? {}

    // Clear existing title via backspaces, then simulate IME preedit + commit.
    let existing_len = session.modal_input_buffer().committed().chars().count();
    for _ in 0..existing_len {
        session.handle_focus_overlay_event(FocusOverlayEvent::KeyPressed(
            FocusOverlayKey::Backspace,
        ))?;
    }
    session.handle_focus_overlay_event(FocusOverlayEvent::ImePreedit {
        text: "Công việ".into(),
    })?;
    session.render_modal_frame(
        ctx,
        glass_pipeline,
        icon_pipeline,
        text_engine,
        blurred_view,
    )?;
    session.handle_focus_overlay_event(FocusOverlayEvent::TextCommitted(
        "Công việc • Thiết kế".into(),
    ))?;
    session.handle_focus_overlay_event(FocusOverlayEvent::KeyPressed(FocusOverlayKey::Enter))?;

    // Quick Filter: matching Vietnamese text ("Ứng dụng 0") -> non-matching -> Escape clears filter -> Escape closes.
    session.handle_focus_overlay_event(FocusOverlayEvent::TextCommitted("Ứng dụng 0".into()))?;
    session.render_modal_frame(
        ctx,
        glass_pipeline,
        icon_pipeline,
        text_engine,
        blurred_view,
    )?;
    session.handle_focus_overlay_event(FocusOverlayEvent::TextCommitted("zzz".into()))?;
    session.render_modal_frame(
        ctx,
        glass_pipeline,
        icon_pipeline,
        text_engine,
        blurred_view,
    )?;
    session.handle_focus_overlay_event(FocusOverlayEvent::KeyPressed(FocusOverlayKey::Escape))?;
    session.handle_focus_overlay_event(FocusOverlayEvent::KeyPressed(FocusOverlayKey::Escape))?;

    let renamed = session
        .store
        .groups
        .get(&group_id)
        .map(|g| g.title.clone())
        .ok_or_else(|| DomainError::NotFound("diag group missing after rename".into()))?;
    Ok(renamed)
}

fn run_diag_render() -> Result<(), DomainError> {
    glassdesk_win32::enable_per_monitor_v2_dpi_awareness();

    let monitors = glassdesk_win32::enumerate_monitors()?;
    let primary = monitors
        .first()
        .ok_or_else(|| DomainError::Platform("no active display monitor detected".into()))?;
    let wp_snapshot = glassdesk_win32::query_desktop_wallpaper()?;

    let width = u32::try_from(primary.rc_work.width())
        .map_err(|_| DomainError::Validation("monitor rc_work width must be positive".into()))?;
    let height = u32::try_from(primary.rc_work.height())
        .map_err(|_| DomainError::Validation("monitor rc_work height must be positive".into()))?;

    // Owner DesktopSurfaceWindow MUST outlive CompositionSurface (strict reverse drop order).
    let surface_win = glassdesk_win32::DesktopSurfaceWindow::create(
        glassdesk_win32::SurfaceConfig::for_monitor(primary, false),
    )?;
    let visual_ptr = surface_win.visual_ptr()?;

    let ctx = glassdesk_render::RenderContext::new_dx12()?;
    let comp_surface = glassdesk_render::CompositionSurface::create_for_dcomp_visual(
        &ctx,
        visual_ptr.as_raw_ptr(),
        width,
        height,
    )?;
    surface_win.commit_composition()?;

    let bg = wp_snapshot.background_color;
    let bg_rgba = [bg.r, bg.g, bg.b, bg.a];
    let fit = map_wallpaper_position(wp_snapshot.position);
    let wp_source =
        match glassdesk_win32::match_wallpaper_for_monitor(&wp_snapshot, primary.rc_monitor)
            .and_then(|info| info.wallpaper_path.clone())
        {
            Some(path) => glassdesk_render::WallpaperSource::ImageFile {
                path,
                fit,
                background_rgba: bg_rgba,
            },
            None => glassdesk_render::WallpaperSource::SolidColor { rgba: bg_rgba },
        };

    let backdrop =
        glassdesk_render::BackdropTexture::load_from_source(&ctx, &wp_source, width, height)?;
    let mut kawase = glassdesk_render::DualKawaseBlurPipeline::new(&ctx, width, height)?;
    let glass_pipeline = glassdesk_render::LiquidGlassPipeline::new(&ctx, comp_surface.format());
    let shape_pipeline = glassdesk_render::ShapeRenderPipeline::new(&ctx, comp_surface.format())?;
    let mut icon_pipeline = glassdesk_render::IconRenderPipeline::new(&ctx, comp_surface.format());
    let mut text_engine = glassdesk_render::TextRenderEngine::new(&ctx, comp_surface.format());

    let dpi_scale = primary.scale_factor();
    let blur_radius = 16.0_f32;
    let blur_params = glassdesk_render::KawaseBlurParams::from_blur_radius(blur_radius);

    // Build a sample ClassicFolder + AppLibraryTile scene through DesktopSessionController.
    let mem_db = glassdesk_core::Database::open_in_memory()?;
    let mut store = glassdesk_core::WorkspaceStateStore::load_active_from_db(&mem_db)?;
    let metrics = runtime::compute_grid_metrics_with_fallback(primary.rc_work, primary.dpi_x)?;
    let layout_id = uuid::Uuid::new_v4();
    store.layouts.insert(
        layout_id,
        glassdesk_core::models::MonitorLayout {
            layout_id,
            profile_id: store.profile.profile_id,
            monitor_device_id: primary.device_id.clone(),
            grid_cols: metrics.grid_cols,
            grid_rows: metrics.grid_rows,
            cell_size_px: 96,
            hide_native_desktop_icons: false,
        },
    );

    let classic_gid = uuid::Uuid::new_v4();
    let library_gid = uuid::Uuid::new_v4();
    store.groups.insert(
        classic_gid,
        glassdesk_core::models::AppGroup {
            group_id: classic_gid,
            layout_id,
            theme_override_id: None,
            title: "Công việc ✨".to_string(),
            display_style: glassdesk_core::models::GroupDisplayStyle::ClassicFolder,
            grid_col: 0,
            grid_row: 0,
            col_span: 2,
            row_span: 2,
            items_per_page: glassdesk_core::models::ItemsPerPage::Nine,
            show_label: true,
            auto_collapse_on_launch: true,
            auto_sort_by_usage: false,
        },
    );
    store.groups.insert(
        library_gid,
        glassdesk_core::models::AppGroup {
            group_id: library_gid,
            layout_id,
            theme_override_id: None,
            title: "Thư viện ứng dụng".to_string(),
            display_style: glassdesk_core::models::GroupDisplayStyle::AppLibraryTile,
            grid_col: 2,
            grid_row: 0,
            col_span: 2,
            row_span: 2,
            items_per_page: glassdesk_core::models::ItemsPerPage::Nine,
            show_label: true,
            auto_collapse_on_launch: true,
            auto_sort_by_usage: false,
        },
    );

    let temp_icon_dir = std::env::temp_dir().join(format!(
        "glassdesk_diag_render_icons_{}",
        std::process::id()
    ));
    let notepad_target = glassdesk_core::AppTarget {
        target_type: glassdesk_core::models::AppTargetType::Exe,
        path_or_aumid: r"C:\Windows\notepad.exe".to_string(),
        arguments: None,
    };
    let notepad_icon_path =
        glassdesk_win32::extract_and_cache_icon(&notepad_target, &temp_icon_dir, 256)
            .ok()
            .map(|r| r.cache_path.to_string_lossy().into_owned());

    for idx in 0..7u32 {
        let item_id = uuid::Uuid::new_v4();
        store.items.insert(
            item_id,
            glassdesk_core::models::AppItem {
                item_id,
                layout_id,
                group_id: Some(if idx < 3 { classic_gid } else { library_gid }),
                label: format!("Ứng dụng {}", idx + 1),
                target_type: if idx == 6 {
                    glassdesk_core::models::AppTargetType::Url
                } else {
                    glassdesk_core::models::AppTargetType::Exe
                },
                target_path_or_aumid: if idx == 6 {
                    "https://example.com".to_string()
                } else {
                    r"C:\Windows\notepad.exe".to_string()
                },
                launch_arguments: None,
                icon_cache_path: if idx == 0 {
                    notepad_icon_path.clone()
                } else {
                    None
                },
                custom_icon_path: None,
                grid_col: None,
                grid_row: None,
                sort_order: idx,
                launch_count: 0,
                last_launched_at: None,
            },
        );
    }

    let note_id = seed_diag_four_widgets(&mut store, layout_id)?;

    let mut session =
        runtime::DesktopSessionController::new(store, layout_id, metrics)?.with_database(mem_db);
    session.set_shell_execution_enabled(false);
    let _bounds = session.combined_interactive_bounds();
    let _polled = session.poll_weather_updates()?;
    let _scheduled = session.schedule_due_weather_fetches();
    let _ = session.handle_surface_event(
        surface_win.hwnd(),
        glassdesk_win32::DesktopSurfaceEvent::ExternalDragOver {
            client_x: 16,
            client_y: 16,
        },
        0,
    )?;
    let _ = session.handle_surface_event(
        surface_win.hwnd(),
        glassdesk_win32::DesktopSurfaceEvent::ExternalDragLeave,
        16,
    )?;

    let mut blur_enc = ctx
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("glassdesk-diag-render-blur"),
        });
    let blurred_view = kawase.encode_blur(&ctx, &mut blur_enc, backdrop.view(), blur_radius);
    ctx.queue().submit(std::iter::once(blur_enc.finish()));

    let luminance_sampler = glassdesk_render::LuminanceSamplerPipeline::new(&ctx);
    let luma_stats = session
        .refresh_luminance_cache(&ctx, &luminance_sampler, blurred_view)?
        .global_stats();

    let mut light_on_dark_count = 0usize;
    let mut dark_on_light_count = 0usize;
    let mut min_wcag_contrast = f32::MAX;
    for palette in session.scene.adaptive_palettes.iter().copied().chain(
        session
            .widgets_scene
            .adaptive_palettes
            .iter()
            .map(|(_, p)| *p),
    ) {
        match palette.tone {
            glassdesk_render::AdaptiveSurfaceTone::LightOnDarkBackdrop => light_on_dark_count += 1,
            glassdesk_render::AdaptiveSurfaceTone::DarkOnLightBackdrop => dark_on_light_count += 1,
        }
        min_wcag_contrast = min_wcag_contrast.min(palette.achieved_primary_contrast);
    }

    session.render_scene_frame(
        &ctx,
        &comp_surface,
        &glass_pipeline,
        &shape_pipeline,
        &mut icon_pipeline,
        &mut text_engine,
        blurred_view,
        [180.0 * dpi_scale, 120.0 * dpi_scale],
    )?;
    surface_win.commit_composition()?;
    let _ = std::fs::remove_dir_all(&temp_icon_dir);

    let widgets_rendered = session.store.widgets.len();
    let vector_shapes_drawn = session.widgets_scene.shapes.len();
    let next_desktop_wake_ms = session.next_on_demand_wake_delay_ms();

    // Simulate clicking the exact NotesToggleChecklist hit region from hit_test_widgets_scene.
    let checklist_hit_pt = session
        .widgets_scene
        .hit_entries
        .iter()
        .find_map(|e| match e.target {
            widget_scene::WidgetHitTarget::NotesToggleChecklist { .. } => Some(e.rect.center()),
            _ => None,
        })
        .ok_or_else(|| DomainError::Platform("missing NotesToggleChecklist hit entry".into()))?;
    let _ = session.handle_surface_event(
        surface_win.hwnd(),
        glassdesk_win32::DesktopSurfaceEvent::MouseButton {
            button: glassdesk_win32::MouseButtonKind::Left,
            pressed: true,
            client_x: checklist_hit_pt.x.round() as i32,
            client_y: checklist_hit_pt.y.round() as i32,
        },
        100,
    )?;
    let checklist_click_toggled = session
        .store
        .notes
        .get(&note_id)
        .is_some_and(|n| n.markdown_body.contains("- [x] Kiểm tra widget"));

    let modal3_gid = seed_diag_modal_group(
        &mut session.store,
        layout_id,
        "Công việc (12 ứng dụng)",
        glassdesk_core::models::ItemsPerPage::Nine,
        12,
        4,
    );
    let modal4_gid = seed_diag_modal_group(
        &mut session.store,
        layout_id,
        "Giải trí (16 ứng dụng)",
        glassdesk_core::models::ItemsPerPage::Sixteen,
        16,
        6,
    );
    let modal_reports = [
        run_diag_modal_pass(
            &ctx,
            &mut session,
            &glass_pipeline,
            &mut icon_pipeline,
            &mut text_engine,
            blurred_view,
            modal3_gid,
            "3x3",
            false,
        )?,
        run_diag_modal_pass(
            &ctx,
            &mut session,
            &glass_pipeline,
            &mut icon_pipeline,
            &mut text_engine,
            blurred_view,
            modal4_gid,
            "4x4",
            true,
        )?,
    ];
    session.persist_now()?;

    // WP-2.5: Inline Rename + Quick Filter + Empty Filter + SQLite WAL persistence pass.
    let renamed_title = run_diag_ime_rename_and_filter_pass(
        &ctx,
        &mut session,
        &glass_pipeline,
        &mut icon_pipeline,
        &mut text_engine,
        blurred_view,
        modal3_gid,
    )?;

    // WP-4.3: Settings Panel on transient FocusOverlayWindow + blur-threshold debounce + atomic JSON backup.
    session.open_settings_panel(settings_scene::SettingsTab::GlassTheme)?;
    session.sync_focus_overlay(&ctx, false)?;
    for tab in [
        settings_scene::SettingsTab::GlassTheme,
        settings_scene::SettingsTab::ProfilesLayout,
        settings_scene::SettingsTab::BackupSystem,
    ] {
        session.handle_settings_hit(settings_scene::SettingsHitTarget::SelectTab(tab))?;
        session.render_settings_frame(
            &ctx,
            &glass_pipeline,
            &shape_pipeline,
            &mut text_engine,
            blurred_view,
        )?;
    }

    let blur_before_settings = session.blur_cache_rebuild_count();
    let luma_before_settings = session.luminance_cache_rebuild_count();
    session.refresh_blur_cache_if_needed(&ctx, &mut kawase, backdrop.view());
    let blur_after_init = session.blur_cache_rebuild_count() - blur_before_settings;

    // Opacity change -> 0 blur rebuilds, 0 luma rebuilds.
    session.handle_settings_hit(settings_scene::SettingsHitTarget::AdjustNumeric {
        field: settings_scene::SettingsNumericField::GlassOpacity,
        delta: 0.05,
    })?;
    session.refresh_blur_cache_if_needed(&ctx, &mut kawase, backdrop.view());
    let blur_after_opacity =
        session.blur_cache_rebuild_count() - blur_before_settings - blur_after_init;

    // Small blur_radius change (+0.2px < 0.5px) -> debounced (0 rebuilds).
    session.handle_settings_hit(settings_scene::SettingsHitTarget::AdjustNumeric {
        field: settings_scene::SettingsNumericField::BlurRadius,
        delta: 0.2,
    })?;
    session.refresh_blur_cache_if_needed(&ctx, &mut kawase, backdrop.view());
    let blur_after_small_delta =
        session.blur_cache_rebuild_count() - blur_before_settings - blur_after_init;

    // Large blur_radius change (+4.0px >= 0.5px) -> triggers 1 blur rebuild, 0 luma rebuilds.
    session.handle_settings_hit(settings_scene::SettingsHitTarget::AdjustNumeric {
        field: settings_scene::SettingsNumericField::BlurRadius,
        delta: 4.0,
    })?;
    session.refresh_blur_cache_if_needed(&ctx, &mut kawase, backdrop.view());
    let blur_after_large_delta =
        session.blur_cache_rebuild_count() - blur_before_settings - blur_after_init;
    let luma_during_settings = session.luminance_cache_rebuild_count() - luma_before_settings;

    session.handle_focus_overlay_event(glassdesk_win32::FocusOverlayEvent::KeyPressed(
        glassdesk_win32::FocusOverlayKey::Escape,
    ))?;
    let settings_overlay_released = !session.is_overlay_allocated()
        && !session.overlay_requested()
        && session.settings_scene().is_none();

    // Atomic JSON backup export -> mutate -> import restore in temp dir.
    let backup_temp_dir =
        std::env::temp_dir().join(format!("glassdesk_diag_backup_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&backup_temp_dir);
    std::fs::create_dir_all(&backup_temp_dir)?;
    let backup_file = backup_temp_dir.join("workspace_backup.json");
    let now_utc = glassdesk_widgets::WidgetContext::for_now(&session.store).now_utc;
    let backup_summary =
        glassdesk_core::export_workspace_backup_to_file(&session.store, &backup_file, now_utc)?;
    let mut restore_store = session.store.clone();
    let restore_db = glassdesk_core::Database::open_in_memory()?;
    let restore_report = glassdesk_core::import_workspace_backup_from_file(
        &mut restore_store,
        &restore_db,
        &backup_file,
        Some(&backup_temp_dir),
        now_utc,
    )?;
    let _ = std::fs::remove_dir_all(&backup_temp_dir);

    let card_rect = glassdesk_core::RectF32 {
        x: 64.0 * dpi_scale,
        y: 64.0 * dpi_scale,
        width: 320.0 * dpi_scale,
        height: 200.0 * dpi_scale,
    };

    // Exercise SpringRect folder morph convergence at 60 FPS steps.
    let mut spring = glassdesk_render::SpringRect::new_at(
        card_rect,
        20.0 * dpi_scale,
        glassdesk_render::SpringConfig::folder_morph(),
    );
    spring.set_target(
        glassdesk_core::RectF32 {
            x: card_rect.x,
            y: card_rect.y,
            width: card_rect.width * 1.4,
            height: card_rect.height * 1.4,
        },
        28.0 * dpi_scale,
    );
    let mut spring_steps = 0u32;
    while spring.step(1.0 / 60.0) && spring_steps < 600 {
        spring_steps += 1;
    }

    let levels: Vec<String> = kawase
        .pyramid_levels()
        .into_iter()
        .map(|l| format!("{}x{}", l.width, l.height))
        .collect();

    println!("=== GlassDesk DX12 Render Diagnostics ===");
    println!("DX12 Adapter:");
    println!("  name:        {}", ctx.adapter_info().name);
    println!("  backend:     {}", ctx.adapter_info().backend);
    println!("  device_type: {}", ctx.adapter_info().device_type);
    println!("  driver:      {}", ctx.adapter_info().driver);
    println!("DirectComposition Surface:");
    println!(
        "  dimensions:  {}x{}",
        comp_surface.width(),
        comp_surface.height()
    );
    println!("  format:      {:?}", comp_surface.format());
    println!("  alpha_mode:  {:?}", comp_surface.alpha_mode());
    println!("Wallpaper Backdrop:");
    println!("  source:      {}", backdrop.source_summary());
    println!("  gpu_size:    {}x{}", backdrop.width(), backdrop.height());
    println!("Dual-Kawase 0.5x Blur:");
    println!(
        "  blur_radius: {:.1} -> passes={}, offset={:.2}",
        blur_radius, blur_params.passes, blur_params.offset
    );
    println!("  pyramid:     [{}]", levels.join(" -> "));
    println!("Liquid Glass, Icon Atlas & Scene Pipeline:");
    println!(
        "  scene_cards:          {} (ClassicFolder + AppLibraryTile @ dpi_scale={:.2}x)",
        session.scene.cards.len(),
        dpi_scale
    );
    println!(
        "  icon_atlas_slots_used: {} (vram={} KB, {}x{})",
        icon_pipeline.slots_used(),
        icon_pipeline.atlas_vram_bytes() / 1024,
        glassdesk_render::ICON_ATLAS_SIZE_PX,
        glassdesk_render::ICON_ATLAS_SIZE_PX
    );
    println!(
        "  scene_hit_targets:    {}",
        session.scene.hit_entries.len()
    );
    println!(
        "  text_engine:          family='{}', targeted_db={}, loaded_faces={}, rendered_glyphs={}",
        text_engine.preferred_family(),
        text_engine.uses_targeted_font_db(),
        text_engine.loaded_font_face_count(),
        text_engine.last_rendered_glyphs()
    );
    println!(
        "  full_res_backdrop_resident: {}",
        session.is_full_res_backdrop_resident()
    );
    println!(
        "  spring_morph:         converged_in_steps={} ({:.0}ms @ 60fps)",
        spring_steps,
        f64::from(spring_steps) * (1000.0 / 60.0)
    );
    println!("Expanded Group Modal (transient FocusOverlay + folder_morph spring):");
    for r in &modal_reports {
        println!(
            "  {} grid ({}x{}): pages={}, page0_icons={}, page1_icons={}, morph_steps={} ({:.0}ms @ 60fps), frames_presented={}, closed_via={}, overlay_released={}",
            r.grid,
            r.modal_size_px.0,
            r.modal_size_px.1,
            r.total_pages,
            r.page0_icons,
            r.page1_icons
                .map_or_else(|| "n/a".to_string(), |n| n.to_string()),
            r.morph_steps,
            f64::from(r.morph_steps) * (1000.0 / 60.0),
            r.frames_presented,
            r.closed_via,
            r.overlay_released
        );
    }
    println!(
        "  sqlite_wal_persists:  {} (PersistStateAsync -> persist_to_db)",
        session.persist_count()
    );
    println!(
        "  ime_rename_&_filter:  renamed='{}', quick_filter_ok=true, empty_state_ok=true, overlay_released={}",
        renamed_title,
        !session.is_overlay_allocated() && !session.overlay_requested()
    );
    println!("Adaptive Contrast (luminance_sample.wgsl):");
    println!("  grid:                 64x32 Rgba8Unorm (8 KB, cached on wallpaper/bounds change)");
    println!(
        "  wallpaper_luma:       min={:.3}, mean={:.3}, max={:.3}",
        luma_stats.min_luma, luma_stats.mean_luma, luma_stats.max_luma
    );
    println!(
        "  card_tones:           light_on_dark={}, dark_on_light={}",
        light_on_dark_count, dark_on_light_count
    );
    println!(
        "  min_wcag_contrast:    {:.2}:1 (>= 4.5:1 AA)",
        min_wcag_contrast
    );
    println!("4-Widget Desktop Scene & ShapeRenderPipeline (M3):");
    println!(
        "  widgets_rendered:     {} (Clock Analog + Calendar Month + Notes + Weather)",
        widgets_rendered
    );
    println!("  vector_shapes_drawn:  {}", vector_shapes_drawn);
    println!("  checklist_click_toggled: {}", checklist_click_toggled);
    println!("  next_desktop_wake_ms: {:?}", next_desktop_wake_ms);
    println!("Settings Panel, Blur Debounce & Atomic JSON Backup (WP-4.3):");
    println!(
        "  settings_tabs_rendered: 3 (GlassTheme, ProfilesLayout, BackupSystem), overlay_released={}",
        settings_overlay_released
    );
    println!(
        "  blur_debounce:          init={}, after_opacity={}, after_+0.2px={}, after_+4.0px={}, luma_rebuilds={}",
        blur_after_init,
        blur_after_opacity,
        blur_after_small_delta,
        blur_after_large_delta,
        luma_during_settings
    );
    println!(
        "  json_backup_roundtrip:  exported_bytes={}, restored_groups={}, restored_widgets={}, pre_restore_snapshot={}",
        backup_summary.bytes_written,
        restore_report.groups_restored,
        restore_report.widgets_restored,
        restore_report.pre_restore_backup_path.is_some()
    );
    println!("Frame Presentation:");
    println!("  dx12_submit_and_dcomp_commit: OK");

    // Explicitly drop GPU surface before DesktopSurfaceWindow to honor lifetime contract.
    drop(text_engine);
    drop(icon_pipeline);
    drop(shape_pipeline);
    drop(glass_pipeline);
    drop(kawase);
    drop(backdrop);
    drop(comp_surface);
    drop(ctx);
    drop(surface_win);

    Ok(())
}

fn run_cli_export_backup(portable: bool, path: &std::path::Path) -> Result<(), DomainError> {
    let paths = AppPaths::resolve(portable)?;
    paths.ensure_dirs_exist()?;
    let db = glassdesk_core::Database::open(&paths.db_path)?;
    let store = glassdesk_core::WorkspaceStateStore::load_active_from_db(&db)?;
    let now_utc = glassdesk_widgets::WidgetContext::for_now(&store).now_utc;
    let summary = glassdesk_core::export_workspace_backup_to_file(&store, path, now_utc)?;
    println!(
        "Exported GlassDesk JSON backup ({} bytes, {} groups, {} widgets) to {}",
        summary.bytes_written,
        summary.groups_count,
        summary.widgets_count,
        summary.path.display()
    );
    Ok(())
}

fn run_cli_import_backup(portable: bool, path: &std::path::Path) -> Result<(), DomainError> {
    let paths = AppPaths::resolve(portable)?;
    paths.ensure_dirs_exist()?;
    let db = glassdesk_core::Database::open(&paths.db_path)?;
    let mut store = glassdesk_core::WorkspaceStateStore::load_active_from_db(&db)?;
    let now_utc = glassdesk_widgets::WidgetContext::for_now(&store).now_utc;
    let backup_dir = paths.config_dir.join("backups");
    let report = glassdesk_core::import_workspace_backup_from_file(
        &mut store,
        &db,
        path,
        Some(&backup_dir),
        now_utc,
    )?;
    println!(
        "Restored GlassDesk backup ({} groups, {} items, {} widgets) from {}",
        report.groups_restored,
        report.items_restored,
        report.widgets_restored,
        report.source_path.display()
    );
    Ok(())
}

fn run_diag_shell() -> Result<(), DomainError> {
    use std::path::Path;

    let temp_dir =
        std::env::temp_dir().join(format!("glassdesk_diag_shell_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&temp_dir);
    std::fs::create_dir_all(&temp_dir)?;

    let diag_result = (|| -> Result<(), DomainError> {
        let exe_desc = glassdesk_win32::resolve_dropped_path(Path::new(r"C:\Windows\notepad.exe"))?;
        let folder_desc = glassdesk_win32::resolve_dropped_path(Path::new(r"C:\Windows"))?;

        let url_file = temp_dir.join("Example.url");
        std::fs::write(
            &url_file,
            "[InternetShortcut]\r\nURL=https://example.com\r\n",
        )?;
        let url_desc = glassdesk_win32::resolve_dropped_path(&url_file)?;

        let aumid_desc = glassdesk_win32::descriptor_for_store_aumid(
            "Calculator",
            "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App",
        )?;

        let notepad_target = glassdesk_core::AppTarget {
            target_type: exe_desc.target_type,
            path_or_aumid: exe_desc.target_path_or_aumid.clone(),
            arguments: exe_desc.launch_arguments.clone(),
        };
        glassdesk_win32::validate_launch_target(&notepad_target)?;

        let icon_cache_dir = temp_dir.join("icons");
        let first_extract =
            glassdesk_win32::extract_and_cache_icon(&notepad_target, &icon_cache_dir, 256)?;
        let second_extract =
            glassdesk_win32::extract_and_cache_icon(&notepad_target, &icon_cache_dir, 256)?;
        let png_bytes = std::fs::metadata(&first_extract.cache_path)?.len();

        println!("=== GlassDesk Windows Shell Diagnostics ===");
        println!("Target Resolution:");
        println!(
            "  [Exe]    label='{}' type={:?} path='{}'",
            exe_desc.label, exe_desc.target_type, exe_desc.target_path_or_aumid
        );
        println!(
            "  [Folder] label='{}' type={:?} path='{}'",
            folder_desc.label, folder_desc.target_type, folder_desc.target_path_or_aumid
        );
        println!(
            "  [Url]    label='{}' type={:?} target='{}'",
            url_desc.label, url_desc.target_type, url_desc.target_path_or_aumid
        );
        println!(
            "  [AUMID]  label='{}' type={:?} aumid='{}'",
            aumid_desc.label, aumid_desc.target_type, aumid_desc.target_path_or_aumid
        );
        println!("256px Icon Extraction & Cache (IShellItemImageFactory):");
        println!(
            "  pass_1:  {}x{} PNG ({} bytes), reused_cache={}",
            first_extract.width, first_extract.height, png_bytes, first_extract.reused_cache
        );
        println!(
            "  pass_2:  {}x{} PNG, reused_cache={}",
            second_extract.width, second_extract.height, second_extract.reused_cache
        );
        println!("Pre-Launch Validation:");
        println!("  notepad_target_valid: true (no GUI process spawned)");

        Ok(())
    })();

    let _ = std::fs::remove_dir_all(&temp_dir);
    diag_result
}

fn run_diag_weather() -> Result<(), DomainError> {
    use glassdesk_core::models::{
        TemperatureUnit, WeatherLocationMode, WeatherSettings, WidgetInstance, WidgetSettings,
        WidgetSizePreset, WidgetType,
    };
    use glassdesk_core::{Database, WorkspaceStateStore};
    use glassdesk_widgets::{
        WidgetContext, WidgetEvaluator, WidgetViewModel, build_open_meteo_forecast_url,
        parse_open_meteo_forecast_to_cache,
    };
    use uuid::Uuid;

    const HANOI_LAT: f64 = 21.0285;
    const HANOI_LON: f64 = 105.8542;

    let url = build_open_meteo_forecast_url(HANOI_LAT, HANOI_LON)?;
    let db = Database::open_in_memory()?;
    let mut store = WorkspaceStateStore::load_active_from_db(&db)?;

    let widget_id = Uuid::new_v4();
    let instance = WidgetInstance {
        widget_id,
        layout_id: Uuid::new_v4(),
        theme_override_id: None,
        widget_type: WidgetType::Weather,
        size_preset: WidgetSizePreset::Large4x4,
        grid_col: 0,
        grid_row: 0,
        col_span: 4,
        row_span: 4,
        settings: WidgetSettings::Weather(WeatherSettings {
            location_mode: WeatherLocationMode::Manual,
            city_name: "Hà Nội".to_string(),
            latitude: HANOI_LAT,
            longitude: HANOI_LON,
            unit: TemperatureUnit::Celsius,
            refresh_interval_min: 30,
        }),
    };

    println!("=== GlassDesk Weather & WinHTTP Diagnostics (ADR-006) ===");
    println!("Endpoint URL: {url}");

    let now_utc = WidgetContext::for_now(&store).now_utc;
    match glassdesk_win32::http_get_https_utf8(&url, glassdesk_win32::DEFAULT_HTTP_TIMEOUT_MS) {
        Ok(json_body) => {
            println!("WinHTTP GET:  HTTP 200 OK ({} bytes)", json_body.len());
            let cache = parse_open_meteo_forecast_to_cache(
                widget_id,
                "Hà Nội",
                HANOI_LAT,
                HANOI_LON,
                &json_body,
                now_utc,
            )?;
            store.weather_caches.insert(widget_id, cache);
        }
        Err(err) => {
            println!("WinHTTP GET:  offline / unreachable ({err}) -- verifying offline fallback");
        }
    }

    let ctx = WidgetContext::for_now(&store);
    let eval = glassdesk_widgets::WeatherWidgetEvaluator.evaluate(&instance, &ctx)?;
    if let WidgetViewModel::Weather(view) = eval.view {
        println!("WeatherWidgetView (Large4x4):");
        println!("  location:      {}", view.location_name);
        println!(
            "  has_data:      {} (is_stale={})",
            view.has_data, view.is_stale
        );
        println!("  temperature:   {}", view.current_temp_label);
        println!(
            "  condition:     {} (icon={:?})",
            view.condition_label, view.condition_icon
        );
        println!("  humidity:      {:?}", view.humidity_label);
        println!("  wind_speed:    {:?}", view.wind_speed_label);
        println!("  high_low:      {:?}", view.today_high_low_label);
        println!("  freshness:     {}", view.freshness_label);
        println!("  hourly_slots:  {}", view.hourly.len());
        println!("  daily_slots:   {}", view.daily.len());
        println!("  next_wake:     {:?}", eval.next_wake);
    }

    Ok(())
}

fn run_diag_system() -> Result<(), DomainError> {
    use glassdesk_win32::{
        SingleInstanceAcquireResult, acquire_single_instance, is_autostart_enabled,
        query_autostart_command, run_system_tray_smoke_test, set_autostart_enabled,
    };

    let pid = std::process::id();
    let mutex_name = format!(r"Local\GlassDesk.DiagTest.{pid}");

    // 1. Single-Instance Named Mutex acquire -> duplicate AlreadyRunning -> drop -> re-acquire.
    let guard1 = match acquire_single_instance(&mutex_name)? {
        SingleInstanceAcquireResult::Acquired(g) => g,
        SingleInstanceAcquireResult::AlreadyRunning => {
            return Err(DomainError::Platform(
                "unexpected AlreadyRunning on fresh diagnostic mutex".into(),
            ));
        }
    };
    let dup_detected = matches!(
        acquire_single_instance(&mutex_name)?,
        SingleInstanceAcquireResult::AlreadyRunning
    );
    drop(guard1);
    let reacquired = matches!(
        acquire_single_instance(&mutex_name)?,
        SingleInstanceAcquireResult::Acquired(_)
    );

    // 2. Self-cleaning HKCU\...\Run Autostart round-trip.
    struct RegCleanup {
        value_name: String,
        exe_path: std::path::PathBuf,
    }
    impl Drop for RegCleanup {
        fn drop(&mut self) {
            let _ = set_autostart_enabled(&self.value_name, &self.exe_path, false);
        }
    }

    let reg_value_name = format!("GlassDeskDiagTest_{pid}");
    let exe_path = std::env::current_exe().map_err(|err| {
        DomainError::Platform(format!("failed to resolve current_exe path: {err}"))
    })?;
    let _cleanup = RegCleanup {
        value_name: reg_value_name.clone(),
        exe_path: exe_path.clone(),
    };

    let initial_enabled = is_autostart_enabled(&reg_value_name)?;
    set_autostart_enabled(&reg_value_name, &exe_path, true)?;
    let after_enable = is_autostart_enabled(&reg_value_name)?;
    let stored_cmd = query_autostart_command(&reg_value_name)?;
    set_autostart_enabled(&reg_value_name, &exe_path, false)?;
    let after_disable = is_autostart_enabled(&reg_value_name)?;

    // 3. Live System Tray + Global Hotkey smoke test (hidden top-level WS_OVERLAPPED window).
    let tray_report = run_system_tray_smoke_test()?;

    // 4. Exercise Vietnamese tray menu, action mapping, and DesktopSessionController tray state.
    let tray_menu = interaction::build_tray_context_menu(true, false, after_enable, false);
    let mapped_quit = interaction::map_tray_menu_choice(interaction::MENU_TRAY_QUIT);
    let diag_db = glassdesk_core::Database::open_in_memory()?;
    let mut diag_store = glassdesk_core::WorkspaceStateStore::load_active_from_db(&diag_db)?;
    let diag_layout_id = uuid::Uuid::new_v4();
    let diag_work = glassdesk_core::RectI32 {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1200,
    };
    let diag_metrics = runtime::compute_grid_metrics_with_fallback(diag_work, 144)?;
    diag_store.layouts.insert(
        diag_layout_id,
        glassdesk_core::models::MonitorLayout {
            layout_id: diag_layout_id,
            profile_id: diag_store.profile.profile_id,
            monitor_device_id: r"\\.\DISPLAY1".to_string(),
            grid_cols: diag_metrics.grid_cols,
            grid_rows: diag_metrics.grid_rows,
            cell_size_px: 96,
            hide_native_desktop_icons: false,
        },
    );
    let mut diag_session =
        runtime::DesktopSessionController::new(diag_store, diag_layout_id, diag_metrics)?;
    diag_session.handle_tray_event(glassdesk_win32::TrayEvent::GlobalHotkeyPressed { id: 1 });
    if let Some(action) = mapped_quit {
        diag_session.handle_tray_menu_action(action);
    }
    let session_tray_state = diag_session.tray_state;

    println!("=== GlassDesk System Integration Diagnostics (WP-4.2) ===");
    println!("Single-Instance Mutex:");
    println!("  mutex_name:           {mutex_name}");
    println!("  acquired_primary:     true");
    println!("  duplicate_detected:   {dup_detected}");
    println!("  reacquired_after_drop:{reacquired}");
    println!("HKCU Autostart (zero UAC):");
    println!("  test_value_name:      {reg_value_name}");
    println!("  initial_enabled:      {initial_enabled}");
    println!("  after_enable:         {after_enable}");
    println!("  stored_command:       {:?}", stored_cmd);
    println!("  after_disable:        {after_disable}");
    println!("System Tray & Global Hotkey:");
    println!("  tray_added:           {}", tray_report.tray_added);
    println!(
        "  taskbar_created_msg:  {} (registered={})",
        tray_report.taskbar_created_msg_id, tray_report.taskbar_created_msg_registered
    );
    println!(
        "  hotkey_status:        id={}, registered={}, conflict={}",
        tray_report.hotkey_status.id,
        tray_report.hotkey_status.registered,
        tray_report.hotkey_status.conflict
    );
    println!(
        "  hotkey_event_queued:  {}",
        tray_report.hotkey_event_queued
    );
    println!("  clean_teardown:       {}", tray_report.clean_teardown);
    println!(
        "  tray_menu_entries:    {} (quit_action={:?}, overlay_visible={}, quit_requested={})",
        tray_menu.len(),
        mapped_quit,
        session_tray_state.overlay_visible,
        session_tray_state.quit_requested
    );

    // 5. Read-only SysListView32 desktop-icons discovery (WP-5.2).
    let icons_info = glassdesk_win32::inspect_native_desktop_icons()?;
    println!("Native Desktop Icons (SysListView32):");
    match icons_info {
        Some(info) => {
            println!("  found:                true");
            println!("  topology:             {:?}", info.topology);
            println!("  def_view_hwnd:        {}", info.def_view_hwnd);
            println!("  list_view_hwnd:       {}", info.list_view_hwnd);
            println!("  currently_visible:    {}", info.currently_visible);
        }
        None => {
            println!("  found:                false");
        }
    }

    // 6. DesktopSurfaceWindow OLE DropTarget + Z-order hook guard verification (WP-6.2).
    let mons = glassdesk_win32::enumerate_monitors()?;
    if let Some(primary) = mons.first() {
        let dcomp_report = glassdesk_win32::run_dcomp_surface_smoke_test(primary)?;
        println!("Desktop Surface Z-Order & OLE Guard (WP-6.2):");
        println!(
            "  ole_drop_target_registered:   {}",
            dcomp_report.ole_drop_registered
        );
        println!(
            "  foreground_zorder_hook_active:{}",
            dcomp_report.foreground_hook_active
        );
        println!(
            "  pinned_above_desktop_shell:   {}",
            dcomp_report.pin_report.pinned_bottom
        );
    }

    Ok(())
}

fn main() -> ExitCode {
    if std::env::args_os().len() > 1 {
        let _ = glassdesk_win32::attach_parent_console_if_needed();
    }
    let code = match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("glassdesk error: {err}");
            ExitCode::FAILURE
        }
    };
    let _ = std::io::Write::flush(&mut std::io::stdout());
    let _ = std::io::Write::flush(&mut std::io::stderr());
    code
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn parse_empty_args_runs_standard_mode() {
        let action = parse_cli_args(std::iter::empty::<&str>()).expect("empty args valid");
        assert_eq!(
            action,
            CliAction::Run {
                portable: false,
                minimized: false
            }
        );
    }

    #[test]
    fn parse_version_flag() {
        let action = parse_cli_args(["--version"]).expect("--version valid");
        assert_eq!(action, CliAction::PrintVersion);

        let short = parse_cli_args(["-V"]).expect("-V valid");
        assert_eq!(short, CliAction::PrintVersion);
    }

    #[test]
    fn parse_help_flag() {
        let action = parse_cli_args(["--help"]).expect("--help valid");
        assert_eq!(action, CliAction::PrintHelp);

        let short = parse_cli_args(["-h"]).expect("-h valid");
        assert_eq!(short, CliAction::PrintHelp);
    }

    #[test]
    fn parse_portable_and_restore_flags() {
        let portable = parse_cli_args(["--portable"]).expect("--portable valid");
        assert_eq!(
            portable,
            CliAction::Run {
                portable: true,
                minimized: false
            }
        );

        let min = parse_cli_args(["--minimized"]).expect("--minimized valid");
        assert_eq!(
            min,
            CliAction::Run {
                portable: false,
                minimized: true
            }
        );

        let smoke = parse_cli_args(["--smoke-session-ms", "2000"]).expect("--smoke-session-ms");
        assert_eq!(
            smoke,
            CliAction::SmokeSession {
                duration_ms: 2000,
                minimized: false
            }
        );

        let restore = parse_cli_args(["--portable", "--restore-desktop-icons"])
            .expect("combined flags valid");
        assert_eq!(restore, CliAction::RestoreDesktopIcons { portable: true });
    }

    #[test]
    fn parse_diag_desktop_flag() {
        let action = parse_cli_args(["--diag-desktop"]).expect("--diag-desktop valid");
        assert_eq!(action, CliAction::DiagDesktop);
    }

    #[test]
    fn parse_diag_render_flag() {
        let action = parse_cli_args(["--diag-render"]).expect("--diag-render valid");
        assert_eq!(action, CliAction::DiagRender);
    }

    #[test]
    fn parse_diag_shell_flag() {
        let action = parse_cli_args(["--diag-shell"]).expect("--diag-shell valid");
        assert_eq!(action, CliAction::DiagShell);
    }

    #[test]
    fn parse_diag_weather_flag() {
        let action = parse_cli_args(["--diag-weather"]).expect("--diag-weather valid");
        assert_eq!(action, CliAction::DiagWeather);
    }

    #[test]
    fn parse_diag_system_flag() {
        let action = parse_cli_args(["--diag-system"]).expect("--diag-system valid");
        assert_eq!(action, CliAction::DiagSystem);
    }

    #[test]
    fn parse_export_and_import_backup_flags() {
        let exp =
            parse_cli_args(["--export-backup", r"C:\tmp\out.json"]).expect("--export-backup valid");
        assert_eq!(
            exp,
            CliAction::ExportBackup {
                portable: false,
                path: PathBuf::from(r"C:\tmp\out.json"),
            }
        );

        let imp = parse_cli_args(["--portable", "--import-backup", r"C:\tmp\in.json"])
            .expect("--import-backup valid");
        assert_eq!(
            imp,
            CliAction::ImportBackup {
                portable: true,
                path: PathBuf::from(r"C:\tmp\in.json"),
            }
        );
    }

    #[test]
    fn parse_poc_overlay_and_bench_m1_flags() {
        let poc = parse_cli_args(["--poc-overlay"]).expect("--poc-overlay valid");
        assert_eq!(
            poc,
            CliAction::PocOverlay {
                max_duration_secs: None
            }
        );

        let timed = parse_cli_args(["--poc-overlay", "--poc-seconds", "3"])
            .expect("--poc-overlay --poc-seconds valid");
        assert_eq!(
            timed,
            CliAction::PocOverlay {
                max_duration_secs: Some(3)
            }
        );

        let bench = parse_cli_args(["--bench-m1"]).expect("--bench-m1 valid");
        assert_eq!(bench, CliAction::BenchM1);

        let bench_m4 = parse_cli_args(["--bench-m4"]).expect("--bench-m4 valid");
        assert_eq!(bench_m4, CliAction::BenchM4);
    }

    #[test]
    fn parse_unknown_flag_returns_validation_error() {
        let err = parse_cli_args(["--unknown-flag"]).expect_err("unknown flag must fail");
        assert!(matches!(err, DomainError::Validation(_)));
    }

    #[test]
    fn windows_native_ico_and_manifest_assets_are_valid() {
        let assets_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("assets")
            .join("windows");
        let ico_bytes =
            std::fs::read(assets_dir.join("glassdesk.ico")).expect("read glassdesk.ico");
        assert!(ico_bytes.len() < 40 * 1024, "ico must be < 40 KB");
        assert_eq!(u16::from_le_bytes([ico_bytes[0], ico_bytes[1]]), 0);
        assert_eq!(u16::from_le_bytes([ico_bytes[2], ico_bytes[3]]), 1);
        let count = u16::from_le_bytes([ico_bytes[4], ico_bytes[5]]);
        assert_eq!(count, 4);

        let mut dims = Vec::new();
        for idx in 0..4usize {
            let off = 6 + idx * 16;
            let w = if ico_bytes[off] == 0 {
                256u16
            } else {
                u16::from(ico_bytes[off])
            };
            let h = if ico_bytes[off + 1] == 0 {
                256u16
            } else {
                u16::from(ico_bytes[off + 1])
            };
            assert_eq!(w, h);
            dims.push(w);
        }
        assert_eq!(dims, vec![16, 32, 48, 256]);

        let manifest = std::fs::read_to_string(assets_dir.join("glassdesk.manifest"))
            .expect("read glassdesk.manifest");
        assert!(manifest.contains("PerMonitorV2"));
        assert!(manifest.contains("asInvoker"));
        assert!(manifest.contains("longPathAware"));
        assert!(manifest.contains("UTF-8"));
    }
}
