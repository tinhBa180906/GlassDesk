//! GlassDesk desktop application entry point and orchestrator.

use std::ffi::OsString;
use std::panic::PanicHookInfo;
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CliAction {
    /// Print binary name and version, then exit.
    PrintVersion,
    /// Print CLI usage text, then exit.
    PrintHelp,
    /// Run desktop icon recovery routine (`SysListView32`), then exit.
    RestoreDesktopIcons { portable: bool },
    /// Run live multi-monitor, desktop hierarchy, and pinning smoke diagnostics, then exit.
    DiagDesktop,
    /// Normal GlassDesk startup.
    Run { portable: bool },
}

/// Parses command-line arguments (excluding `argv[0]`).
fn parse_cli_args<I, S>(args: I) -> Result<CliAction, DomainError>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut portable = false;
    let mut restore_desktop_icons = false;

    for raw in args {
        let os_arg: OsString = raw.into();
        let arg = os_arg.to_str().ok_or_else(|| {
            DomainError::Validation("command-line argument contains invalid UTF-8".into())
        })?;

        match arg {
            "--version" | "-V" => return Ok(CliAction::PrintVersion),
            "--help" | "-h" => return Ok(CliAction::PrintHelp),
            "--diag-desktop" => return Ok(CliAction::DiagDesktop),
            "--portable" => portable = true,
            "--restore-desktop-icons" => restore_desktop_icons = true,
            unknown => {
                return Err(DomainError::Validation(format!(
                    "unknown argument '{unknown}' (run with --help for usage)"
                )));
            }
        }
    }

    if restore_desktop_icons {
        Ok(CliAction::RestoreDesktopIcons { portable })
    } else {
        Ok(CliAction::Run { portable })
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
       --restore-desktop-icons  Restore native Windows desktop icons and exit\n\
       --diag-desktop           Print monitor rcWork/DPI, desktop topology, and pinning smoke report\n\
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
            glassdesk_win32::restore_native_desktop_icons_stub()?;
            Ok(())
        }
        CliAction::Run { portable } => {
            let paths = AppPaths::resolve(portable)?;
            paths.ensure_dirs_exist()?;
            let _log_guard = init_logging(&paths)?;
            install_panic_hook();

            let widgets = glassdesk_widgets::builtin_widget_metadata();
            let backend = glassdesk_render::backend_summary();

            tracing::info!(
                app = APP_NAME,
                version = APP_VERSION,
                mode = paths.mode.as_str(),
                config_dir = %paths.config_dir.display(),
                db_path = %paths.db_path.display(),
                logs_dir = %paths.logs_dir.display(),
                builtin_widget_count = widgets.len(),
                render_backend = backend,
                "GlassDesk WP-0.1 scaffold initialized cleanly"
            );
            Ok(())
        }
    }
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
    }

    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("glassdesk error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn parse_empty_args_runs_standard_mode() {
        let action = parse_cli_args(std::iter::empty::<&str>()).expect("empty args valid");
        assert_eq!(action, CliAction::Run { portable: false });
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
        assert_eq!(portable, CliAction::Run { portable: true });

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
    fn parse_unknown_flag_returns_validation_error() {
        let err = parse_cli_args(["--unknown-flag"]).expect_err("unknown flag must fail");
        assert!(matches!(err, DomainError::Validation(_)));
    }
}
