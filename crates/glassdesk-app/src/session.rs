//! Production Interactive Desktop Session Main Loop (`WP-5.1`).
//!
//! 100% Safe Rust. Orchestrates `SingleInstanceGuard`, SQLite WAL + safe first-run seeding,
//! `SystemTrayHost` + `Ctrl+Alt+G` global hotkey, `DesktopSurfaceWindow` + DX12 Liquid Glass
//! pipelines, `MsgWaitForMultipleObjectsEx` on-demand sleep (`~0.0%` idle CPU), transient
//! `FocusOverlayHost` (expanded modals & Settings Panel), and strict reverse-order teardown.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use glassdesk_core::models::{
    AppGroup, AppItem, AppTargetType, CalendarEvent, CalendarEventSource, CalendarSettings,
    CalendarViewMode, ClockSettings, ClockStyle, GroupDisplayStyle, ItemsPerPage, MonitorLayout,
    NoteEntry, NotesSettings, TemperatureUnit, TimezoneEntry, WeatherLocationMode, WeatherSettings,
    WeekStartDay, WidgetInstance, WidgetSettings, WidgetSizePreset, WidgetType,
};
use glassdesk_core::{AppCommand, Database, DomainError, RectI32, WorkspaceStateStore};
use glassdesk_render::{
    CompositionSurface, DualKawaseBlurPipeline, IconRenderPipeline, LiquidGlassPipeline,
    LuminanceSamplerPipeline, RenderContext, ShapeRenderPipeline, TextRenderEngine,
};
use glassdesk_widgets::{WidgetContext, parse_open_meteo_forecast_to_cache};
use glassdesk_win32::{
    DEFAULT_AUTOSTART_VALUE_NAME, DEFAULT_INSTANCE_MUTEX_NAME, DesktopSurfaceEvent,
    DesktopSurfaceWindow, HotkeySpec, MonitorDescriptor, SingleInstanceAcquireResult,
    SurfaceConfig, SystemTrayConfig, SystemTrayHost, TrayEvent, WaitWakeReason, Win32SystemEvent,
    acquire_single_instance, clamp_wait_timeout_ms, enable_per_monitor_v2_dpi_awareness,
    enumerate_monitors, is_autostart_enabled, set_autostart_enabled, wait_for_messages_or_timeout,
};
use uuid::Uuid;

use crate::desktop_icons_recovery::{
    DesktopIconsSessionManager, Win32DesktopIconsBackend, install_desktop_icons_panic_hook,
    native_icons_marker_path,
};
use crate::interaction::{TrayMenuAction, build_tray_context_menu, map_tray_menu_choice};
use crate::runtime::{
    DesktopSessionController, compute_grid_metrics_with_fallback, query_monitor_wallpaper_source,
};

const MAX_IDLE_WAIT_MS: u32 = 60_000;
const ACTIVE_ANIMATION_STEP_MS: u32 = 16;
const IN_FLIGHT_WEATHER_POLL_MS: u32 = 250;

/// Configuration for [`run_production_session`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductionSessionConfig {
    /// Path to the SQLite WAL workspace database.
    pub db_path: PathBuf,
    /// Directory for automatic pre-restore / user JSON backups.
    pub backup_dir: PathBuf,
    /// Named Win32 mutex for single-instance enforcement.
    pub mutex_name: String,
    /// Start hidden in the System Tray until toggled via tray icon or `Ctrl+Alt+G`.
    pub start_hidden: bool,
    /// Optional bounded runtime in milliseconds (`--smoke-session-ms`) for automated verification.
    pub smoke_duration_ms: Option<u64>,
    /// Whether due Weather widgets may issue live WinHTTP requests (`false` in offline smoke tests).
    pub allow_network_weather: bool,
}

impl ProductionSessionConfig {
    /// Constructs the default per-user production configuration under `%LOCALAPPDATA%\GlassDesk`.
    #[must_use]
    pub fn default_for_user(start_hidden: bool) -> Self {
        let base = resolve_default_app_data_dir(std::env::var("LOCALAPPDATA").ok().as_deref());
        Self {
            db_path: base.join("glassdesk.db"),
            backup_dir: base.join("backups"),
            mutex_name: DEFAULT_INSTANCE_MUTEX_NAME.to_string(),
            start_hidden,
            smoke_duration_ms: None,
            allow_network_weather: true,
        }
    }
}

/// Telemetry summary returned when [`run_production_session`] exits cleanly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SessionLoopSummary {
    /// `true` when this process acquired the single-instance Win32 mutex.
    pub single_instance_acquired: bool,
    /// `true` when another instance was already running and this process exited cleanly.
    pub already_running_exit: bool,
    /// `true` when an empty database was seeded with the first-run starter workspace.
    pub seeded_first_run_workspace: bool,
    /// `true` when the initial desktop frame was rendered and committed to DirectComposition.
    pub initial_frame_presented: bool,
    /// Number of extra frames rendered purely during idle (expected `0`).
    pub idle_frames_rendered: u64,
    /// Total desktop/overlay frames presented during the session.
    pub total_frames_rendered: u64,
    /// Number of `MsgWaitForMultipleObjectsEx` idle-sleep cycles entered.
    pub wait_sleep_cycles: u64,
    /// Number of `MsgWaitForMultipleObjectsEx` cycles that woke on timeout.
    pub wait_timeouts: u64,
    /// `true` when `SystemTrayHost` registered the tray icon successfully.
    pub tray_added: bool,
    /// `true` when the default `Ctrl+Alt+G` global hotkey registered without conflict.
    pub hotkey_registered: bool,
    /// `false` confirming no full-resolution `BackdropTexture` remained resident on exit.
    pub full_res_backdrop_resident_on_exit: bool,
    /// `true` once all Win32/DX12/SQLite resources tore down cleanly in reverse order.
    pub clean_teardown: bool,
}

/// Resolves `%LOCALAPPDATA%\GlassDesk`, falling back to `<temp_dir>\GlassDesk` if unset.
#[must_use]
pub fn resolve_default_app_data_dir(local_app_data_env: Option<&str>) -> PathBuf {
    match local_app_data_env.map(str::trim).filter(|s| !s.is_empty()) {
        Some(base) => PathBuf::from(base).join("GlassDesk"),
        None => std::env::temp_dir().join("GlassDesk"),
    }
}

/// Purely computes the next `MsgWaitForMultipleObjectsEx` sleep duration in milliseconds.
#[must_use]
pub fn compute_session_sleep_ms(
    needs_redraw: bool,
    has_active_animation: bool,
    has_pending_merge_dwell: bool,
    has_in_flight_weather: bool,
    next_widget_wake_ms: Option<u64>,
    remaining_smoke_ms: Option<u64>,
) -> u32 {
    if needs_redraw {
        return 0;
    }

    let base = if has_active_animation || has_pending_merge_dwell {
        ACTIVE_ANIMATION_STEP_MS
    } else if has_in_flight_weather {
        IN_FLIGHT_WEATHER_POLL_MS
    } else {
        clamp_wait_timeout_ms(next_widget_wake_ms, MAX_IDLE_WAIT_MS)
    };

    match remaining_smoke_ms {
        Some(rem) => base.min(rem.min(u64::from(u32::MAX)) as u32),
        None => base,
    }
}

/// Seeds a starter Liquid Glass workspace ONLY when `store` has zero groups, items, and widgets.
///
/// Always ensures a [`MonitorLayout`] exists for `monitor_key`. Returns `Ok(true)` if first-run
/// starter content was seeded, or `Ok(false)` if existing user data was preserved untouched.
///
/// # Errors
/// Returns [`DomainError`] if grid calculation or SQLite WAL persistence fails.
pub fn ensure_first_run_workspace_seeded(
    store: &mut WorkspaceStateStore,
    db: &Database,
    monitor_key: &str,
    work_area: RectI32,
    dpi: u32,
) -> Result<(Uuid, bool), DomainError> {
    let metrics = compute_grid_metrics_with_fallback(work_area, dpi)?;
    let layout_id = if let Some(existing) = store
        .layouts
        .values()
        .find(|l| l.monitor_device_id == monitor_key)
        .or_else(|| store.layouts.values().next())
    {
        existing.layout_id
    } else {
        let new_id = Uuid::new_v4();
        store.layouts.insert(
            new_id,
            MonitorLayout {
                layout_id: new_id,
                profile_id: store.profile.profile_id,
                monitor_device_id: monitor_key.to_string(),
                grid_cols: metrics.grid_cols,
                grid_rows: metrics.grid_rows,
                cell_size_px: 96,
                hide_native_desktop_icons: false,
            },
        );
        new_id
    };

    let has_user_entities =
        !store.groups.is_empty() || !store.items.is_empty() || !store.widgets.is_empty();
    if has_user_entities {
        store.persist_to_db(db)?;
        return Ok((layout_id, false));
    }

    // First-run starter workspace: 1 ClassicFolder + 4 Native Widgets (Clock show_seconds=false).
    let starter_gid = Uuid::new_v4();
    store.groups.insert(
        starter_gid,
        AppGroup {
            group_id: starter_gid,
            layout_id,
            theme_override_id: None,
            title: "Khởi đầu".to_string(),
            display_style: GroupDisplayStyle::ClassicFolder,
            grid_col: 0,
            grid_row: 0,
            col_span: 2,
            row_span: 2,
            items_per_page: ItemsPerPage::Nine,
            show_label: true,
            auto_collapse_on_launch: true,
            auto_sort_by_usage: false,
        },
    );
    let notepad_id = Uuid::new_v4();
    store.items.insert(
        notepad_id,
        AppItem {
            item_id: notepad_id,
            layout_id,
            group_id: Some(starter_gid),
            label: "Notepad".to_string(),
            target_type: AppTargetType::Exe,
            target_path_or_aumid: r"C:\Windows\notepad.exe".to_string(),
            launch_arguments: None,
            icon_cache_path: None,
            custom_icon_path: None,
            grid_col: None,
            grid_row: None,
            sort_order: 0,
            launch_count: 0,
            last_launched_at: None,
        },
    );

    let now_utc = WidgetContext::for_now(store).now_utc;
    let local_offset = WidgetContext::for_now(store).local_offset;
    let today = now_utc.with_timezone(&local_offset).date_naive();

    let clock_id = Uuid::new_v4();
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
                style: ClockStyle::Digital,
                use_24h: true,
                show_seconds: false,
                show_date: true,
                timezones: vec![TimezoneEntry {
                    label: "Tokyo".into(),
                    iana_tz: "Asia/Tokyo".into(),
                }],
            }),
        },
    );

    let cal_id = Uuid::new_v4();
    store.widgets.insert(
        cal_id,
        WidgetInstance {
            widget_id: cal_id,
            layout_id,
            theme_override_id: None,
            widget_type: WidgetType::Calendar,
            size_preset: WidgetSizePreset::Small2x2,
            grid_col: 2,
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
    let ev_id = Uuid::new_v4();
    store.calendar_events.insert(
        ev_id,
        CalendarEvent {
            event_id: ev_id,
            widget_id: cal_id,
            title: "Chào mừng đến với GlassDesk".into(),
            event_date: today,
            start_time: None,
            color_hex: Some("#4DA3FF".into()),
            source_type: CalendarEventSource::Local,
        },
    );

    let notes_id = Uuid::new_v4();
    let note_id = Uuid::new_v4();
    store.widgets.insert(
        notes_id,
        WidgetInstance {
            widget_id: notes_id,
            layout_id,
            theme_override_id: None,
            widget_type: WidgetType::Notes,
            size_preset: WidgetSizePreset::Small2x2,
            grid_col: 4,
            grid_row: 0,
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
            title: "Hướng dẫn nhanh".into(),
            markdown_body: "- [ ] Kéo thả ứng dụng vào nhóm\n- [ ] Nhấn Ctrl+Alt+G để ẩn/hiện"
                .into(),
            accent_tint_rgba: None,
            is_pinned: true,
            updated_at: now_utc,
        },
    );

    let weather_id = Uuid::new_v4();
    store.widgets.insert(
        weather_id,
        WidgetInstance {
            widget_id: weather_id,
            layout_id,
            theme_override_id: None,
            widget_type: WidgetType::Weather,
            size_preset: WidgetSizePreset::Medium4x2,
            grid_col: 4,
            grid_row: 2,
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
    let sample_json = r#"{"current":{"time":"2026-12-13T12:00","temperature_2m":23.0,"relative_humidity_2m":78,"apparent_temperature":24.0,"is_day":1,"weather_code":2,"wind_speed_10m":6.0},"hourly":{"time":["2026-12-13T12:00"],"temperature_2m":[23.0],"weather_code":[2],"is_day":[1]},"daily":{"time":["2026-12-13"],"weather_code":[2],"temperature_2m_max":[26.0],"temperature_2m_min":[20.0]}}"#;
    let cache = parse_open_meteo_forecast_to_cache(
        weather_id,
        "Hà Nội",
        21.0285,
        105.8542,
        sample_json,
        now_utc,
    )?;
    store.weather_caches.insert(weather_id, cache);

    store.persist_to_db(db)?;
    Ok((layout_id, true))
}

/// Runs GlassDesk's production interactive desktop session loop.
///
/// # Errors
/// Returns [`DomainError`] if Win32, DX12, DirectComposition, or SQLite WAL setup fails.
pub fn run_production_session(
    config: ProductionSessionConfig,
) -> Result<SessionLoopSummary, DomainError> {
    let mut summary = SessionLoopSummary::default();

    // 1. Single-Instance Named Mutex enforcement.
    let single_instance_guard = match acquire_single_instance(&config.mutex_name)? {
        SingleInstanceAcquireResult::Acquired(guard) => {
            summary.single_instance_acquired = true;
            guard
        }
        SingleInstanceAcquireResult::AlreadyRunning => {
            summary.already_running_exit = true;
            summary.clean_teardown = true;
            return Ok(summary);
        }
    };

    // 2. SQLite WAL open + safe first-run starter workspace seeding.
    if let Some(parent) = config.db_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let db = Database::open(&config.db_path)?;
    let mut store = WorkspaceStateStore::load_active_from_db(&db)?;

    enable_per_monitor_v2_dpi_awareness();
    let monitors = enumerate_monitors()?;
    let primary: &MonitorDescriptor = monitors
        .first()
        .ok_or_else(|| DomainError::Platform("no active display monitor detected".into()))?;

    let (layout_id, seeded) = ensure_first_run_workspace_seeded(
        &mut store,
        &db,
        &primary.device_id,
        primary.rc_work,
        primary.dpi_x,
    )?;
    summary.seeded_first_run_workspace = seeded;

    let metrics = compute_grid_metrics_with_fallback(primary.rc_work, primary.dpi_x)?;
    let width = u32::try_from(primary.rc_work.width())
        .map_err(|_| DomainError::Validation("monitor rc_work width must be positive".into()))?;
    let height = u32::try_from(primary.rc_work.height())
        .map_err(|_| DomainError::Validation("monitor rc_work height must be positive".into()))?;

    // 3. System Tray + Ctrl+Alt+G Global Hotkey + Autostart state.
    let mut tray_host = SystemTrayHost::create(SystemTrayConfig::default())?;
    summary.tray_added = true;
    let hotkey_status = tray_host.register_hotkey(HotkeySpec::default_toggle_overlay())?;
    summary.hotkey_registered = hotkey_status.registered;
    let initial_autostart = is_autostart_enabled(DEFAULT_AUTOSTART_VALUE_NAME).unwrap_or(false);

    // 4. DesktopSurfaceWindow + DX12 Liquid Glass Pipelines.
    let mut surface_win = DesktopSurfaceWindow::create(SurfaceConfig::for_monitor(primary, false))?;
    let visual_ptr = surface_win.visual_ptr()?;
    let ctx = RenderContext::new_dx12()?;
    let mut comp_surface =
        CompositionSurface::create_for_dcomp_visual(&ctx, visual_ptr.as_raw_ptr(), width, height)?;
    surface_win.commit_composition()?;

    let mut kawase = DualKawaseBlurPipeline::new(&ctx, width, height)?;
    let luminance_sampler = LuminanceSamplerPipeline::new(&ctx);
    let glass_pipeline = LiquidGlassPipeline::new(&ctx, comp_surface.format());
    let shape_pipeline = ShapeRenderPipeline::new(&ctx, comp_surface.format())?;
    let mut icon_pipeline = IconRenderPipeline::new(&ctx, comp_surface.format());
    let mut text_engine = TextRenderEngine::new(&ctx, comp_surface.format());

    let data_dir = config.db_path.parent().unwrap_or_else(|| Path::new("."));
    let icon_cache_dir = data_dir.join("icons");
    let mut session = DesktopSessionController::new(store, layout_id, metrics)?
        .with_database(db)
        .with_icon_cache_dir(icon_cache_dir);
    session.tray_state.overlay_visible = !config.start_hidden;
    session.tray_state.autostart_enabled = initial_autostart;
    if config.smoke_duration_ms.is_none() {
        let _ = session.extract_missing_icons();
    }

    let marker_path = native_icons_marker_path(data_dir);
    let mut icons_mgr = DesktopIconsSessionManager::new(
        Win32DesktopIconsBackend::default(),
        marker_path.clone(),
        config.smoke_duration_ms.is_none(),
    );
    if config.smoke_duration_ms.is_none() {
        install_desktop_icons_panic_hook(marker_path);
        if let Err(err) = icons_mgr.reconcile_stale_marker_on_startup() {
            tracing::warn!("failed to reconcile stale desktop-icons recovery marker: {err}");
        }
    }

    let wp_source = query_monitor_wallpaper_source(primary)?;
    let initial_radius = session.active_theme_blur_radius();
    let _ = session.build_backdrop_caches_and_release(
        &ctx,
        &mut kawase,
        &luminance_sampler,
        wp_source,
        (width, height),
        initial_radius,
    )?;

    surface_win.set_visible(!config.start_hidden)?;
    surface_win.set_hit_regions(session.combined_interactive_bounds())?;

    let mut pointer_pos = [width as f32 * 0.5, height as f32 * 0.5];
    if !config.start_hidden
        && let Some(blurred_view) = kawase.cached_blurred_view(session.active_theme_blur_radius())
    {
        session.render_scene_frame(
            &ctx,
            &comp_surface,
            &glass_pipeline,
            &shape_pipeline,
            &mut icon_pipeline,
            &mut text_engine,
            blurred_view,
            pointer_pos,
        )?;
        surface_win.commit_composition()?;
        text_engine.trim_atlas();
        summary.initial_frame_presented = true;
        summary.total_frames_rendered += 1;
    }

    // 5. MsgWaitForMultipleObjectsEx On-Demand Event Loop.
    let loop_start = Instant::now();
    let smoke_deadline = config
        .smoke_duration_ms
        .map(|ms| loop_start + Duration::from_millis(ms));
    let mut mouse_capture_active = false;
    let mut last_tick = Instant::now();
    let mut needs_redraw = false;
    let mut needs_overlay_redraw = false;
    let mut backdrop_dirty = false;
    let mut cur_width = width;
    let mut cur_height = height;

    loop {
        let remaining_smoke_ms = smoke_deadline.map(|end| {
            end.saturating_duration_since(Instant::now())
                .as_millis()
                .min(u128::from(u64::MAX)) as u64
        });
        if matches!(remaining_smoke_ms, Some(0)) {
            break;
        }

        let sleep_ms = compute_session_sleep_ms(
            needs_redraw || needs_overlay_redraw || backdrop_dirty,
            session.modal_animation().is_some(),
            false,
            session.weather_fetcher.has_any_in_flight(),
            session.next_on_demand_wake_delay_ms(),
            remaining_smoke_ms,
        );

        if sleep_ms > 0 {
            let reason = wait_for_messages_or_timeout(sleep_ms)?;
            summary.wait_sleep_cycles += 1;
            if reason == WaitWakeReason::Timeout {
                summary.wait_timeouts += 1;
            }
        }

        let now = Instant::now();
        let dt_secs = (now - last_tick).as_secs_f32();
        let now_ms = now.duration_since(loop_start).as_millis() as u64;
        last_tick = now;

        // A. Drain DesktopSurfaceWindow events.
        for ev in surface_win.pump_pending_messages() {
            match ev {
                DesktopSurfaceEvent::System(sys_ev) => match sys_ev {
                    Win32SystemEvent::ExplorerRestarted => {
                        let _ = surface_win.reattach_desktop_pin();
                        let _ = surface_win.commit_composition();
                        needs_redraw = true;
                    }
                    Win32SystemEvent::WallpaperChanged => {
                        backdrop_dirty = true;
                    }
                    Win32SystemEvent::WorkAreaChanged
                    | Win32SystemEvent::DpiChanged { .. }
                    | Win32SystemEvent::DisplayTopologyChanged => {
                        if let Ok(mons) = enumerate_monitors()
                            && let Some(mon) = mons.first()
                            && let (Ok(nw), Ok(nh)) = (
                                u32::try_from(mon.rc_work.width()),
                                u32::try_from(mon.rc_work.height()),
                            )
                        {
                            cur_width = nw;
                            cur_height = nh;
                            let _ = surface_win.set_bounds(mon.rc_work);
                            let _ = comp_surface.resize(&ctx, cur_width, cur_height);
                            let _ = kawase.resize(&ctx, cur_width, cur_height);
                            let _ = session.dispatch_command(AppCommand::SystemWorkAreaChanged {
                                monitor_device_id: mon.device_id.clone(),
                                rc_work: mon.rc_work,
                                dpi: mon.dpi_x,
                            });
                            backdrop_dirty = true;
                        }
                    }
                },
                DesktopSurfaceEvent::DisplayChanged | DesktopSurfaceEvent::PowerResumed => {
                    backdrop_dirty = true;
                }
                DesktopSurfaceEvent::PointerMoved { client_x, client_y } => {
                    pointer_pos = [client_x as f32, client_y as f32];
                    let _ = session.handle_surface_event(surface_win.hwnd(), ev, now_ms)?;
                    surface_win.set_cursor_style(session.desired_cursor_style());
                    needs_redraw = true;
                }
                DesktopSurfaceEvent::ExternalDragOver { .. }
                | DesktopSurfaceEvent::ExternalDragLeave => {
                    let _ = session.handle_surface_event(surface_win.hwnd(), ev, now_ms)?;
                    needs_redraw = true;
                }
                DesktopSurfaceEvent::ExternalFilesDropped { .. } => {
                    let effects = session.handle_surface_event(surface_win.hwnd(), ev, now_ms)?;
                    surface_win.set_hit_regions(session.combined_interactive_bounds())?;
                    needs_redraw = true;
                    if !effects.is_empty() && session.overlay_requested() {
                        needs_overlay_redraw = true;
                    }
                }
                other => {
                    let effects =
                        session.handle_surface_event(surface_win.hwnd(), other, now_ms)?;
                    surface_win.set_cursor_style(session.desired_cursor_style());
                    let wants_capture = session.wants_mouse_capture();
                    if wants_capture != mouse_capture_active {
                        surface_win.set_mouse_capture(wants_capture);
                        mouse_capture_active = wants_capture;
                    }
                    if !effects.is_empty() {
                        surface_win.set_hit_regions(session.combined_interactive_bounds())?;
                        needs_redraw = true;
                        if session.overlay_requested() {
                            needs_overlay_redraw = true;
                        }
                    }
                }
            }
        }

        // B. Drain SystemTrayHost & Ctrl+Alt+G hotkey events.
        for tray_ev in tray_host.pump_events() {
            match tray_ev {
                TrayEvent::LeftClick | TrayEvent::GlobalHotkeyPressed { .. } => {
                    session.handle_tray_event(tray_ev);
                    let visible = session.tray_state.overlay_visible;
                    surface_win.set_visible(visible)?;
                    if visible {
                        needs_redraw = true;
                    }
                }
                TrayEvent::DoubleClick => {
                    session.handle_tray_event(tray_ev);
                    needs_overlay_redraw = true;
                }
                TrayEvent::RightClick { screen_x, screen_y } => {
                    let entries = build_tray_context_menu(
                        session.tray_state.overlay_visible,
                        session.tray_state.drop_edit_mode,
                        session.tray_state.autostart_enabled,
                        session.tray_state.hide_native_desktop_icons,
                    );
                    if let Some(cmd_id) =
                        tray_host.show_context_menu(screen_x, screen_y, &entries)?
                        && let Some(action) = map_tray_menu_choice(cmd_id)
                    {
                        session.handle_tray_menu_action(action);
                        match action {
                            TrayMenuAction::ToggleOverlayVisibility => {
                                let visible = session.tray_state.overlay_visible;
                                surface_win.set_visible(visible)?;
                                if visible {
                                    needs_redraw = true;
                                }
                            }
                            TrayMenuAction::ToggleAutostart => {
                                if let Ok(exe_path) = std::env::current_exe() {
                                    let _ = set_autostart_enabled(
                                        DEFAULT_AUTOSTART_VALUE_NAME,
                                        &exe_path,
                                        session.tray_state.autostart_enabled,
                                    );
                                }
                            }
                            TrayMenuAction::RefreshWallpaperAndContrast => {
                                backdrop_dirty = true;
                            }
                            TrayMenuAction::OpenSettings => {
                                needs_overlay_redraw = true;
                            }
                            TrayMenuAction::CreateNewGroup => {
                                surface_win
                                    .set_hit_regions(session.combined_interactive_bounds())?;
                                needs_redraw = true;
                            }
                            TrayMenuAction::ToggleDropEditMode => {
                                surface_win
                                    .set_full_pointer_capture(session.tray_state.drop_edit_mode)?;
                            }
                            TrayMenuAction::ToggleHideNativeDesktopIcons
                            | TrayMenuAction::QuitApplication => {}
                        }
                    }
                }
                TrayEvent::TrayIconRestored => {
                    tracing::info!("SystemTrayHost restored tray icon after Explorer restart");
                }
            }
        }

        if session.tray_state.quit_requested {
            break;
        }

        // C. Reload wallpaper + luminance caches on demand (drops full-res BackdropTexture immediately).
        if backdrop_dirty {
            let mons = enumerate_monitors()?;
            let mon = mons.first().unwrap_or(primary);
            let src = query_monitor_wallpaper_source(mon)?;
            let radius = session.active_theme_blur_radius();
            let _ = session.build_backdrop_caches_and_release(
                &ctx,
                &mut kawase,
                &luminance_sampler,
                src,
                (cur_width, cur_height),
                radius,
            )?;
            backdrop_dirty = false;
            needs_redraw = true;
        } else if session
            .rebuild_blur_only_from_cached_meta(&ctx, &mut kawase)
            .unwrap_or(false)
        {
            needs_redraw = true;
        }

        // D. Transient FocusOverlayHost events & modal morph animation.
        if session.overlay_requested() && !session.is_overlay_allocated() {
            session.sync_focus_overlay(&ctx, !config.start_hidden)?;
            needs_overlay_redraw = true;
        }
        if session.is_overlay_allocated() {
            let overlay_effects = session.pump_focus_overlay()?;
            if !overlay_effects.is_empty() {
                surface_win.set_hit_regions(session.combined_interactive_bounds())?;
                surface_win.set_full_pointer_capture(session.tray_state.drop_edit_mode)?;
                needs_redraw = true;
                needs_overlay_redraw = true;
            }
            if session.step_modal_animation(dt_secs)? {
                needs_overlay_redraw = true;
            }
        }

        // E. Non-blocking background Weather updates.
        if session.poll_weather_updates()? > 0 {
            needs_redraw = true;
        }
        if config.allow_network_weather {
            let _ = session.schedule_due_weather_fetches();
        }

        // F. Render ONLY when dirty while visible.
        if needs_redraw
            && session.tray_state.overlay_visible
            && let Some(blurred_view) =
                kawase.cached_blurred_view(session.active_theme_blur_radius())
        {
            session.render_scene_frame(
                &ctx,
                &comp_surface,
                &glass_pipeline,
                &shape_pipeline,
                &mut icon_pipeline,
                &mut text_engine,
                blurred_view,
                pointer_pos,
            )?;
            surface_win.commit_composition()?;
            surface_win.set_hit_regions(session.combined_interactive_bounds())?;
            needs_redraw = false;
            summary.total_frames_rendered += 1;
        }

        if needs_overlay_redraw
            && session.is_overlay_allocated()
            && let Some(blurred_view) =
                kawase.cached_blurred_view(session.active_theme_blur_radius())
        {
            if session.settings_state.open {
                session.render_settings_frame(
                    &ctx,
                    &glass_pipeline,
                    &shape_pipeline,
                    &mut text_engine,
                    blurred_view,
                )?;
            } else if session.modal_scene().is_some() {
                session.render_modal_frame(
                    &ctx,
                    &glass_pipeline,
                    &mut icon_pipeline,
                    &mut text_engine,
                    blurred_view,
                )?;
            }
            needs_overlay_redraw = false;
            summary.total_frames_rendered += 1;
        }

        if config.smoke_duration_ms.is_none() {
            let should_hide_icons =
                session.tray_state.overlay_visible && session.tray_state.hide_native_desktop_icons;
            if let Err(err) = icons_mgr.set_hidden_requested(should_hide_icons) {
                tracing::warn!("failed to sync native desktop icons visibility: {err}");
            }
        }
    }

    summary.full_res_backdrop_resident_on_exit = session.is_full_res_backdrop_resident();

    // 6. Strict reverse-order teardown: transient overlay -> native icons restore -> session -> GPU -> surface -> tray -> mutex.
    session.close_settings_panel();
    drop(icons_mgr);
    drop(session);
    drop(text_engine);
    drop(icon_pipeline);
    drop(shape_pipeline);
    drop(glass_pipeline);
    drop(luminance_sampler);
    drop(kawase);
    drop(comp_surface);
    drop(ctx);
    drop(surface_win);
    drop(tray_host);
    drop(single_instance_guard);
    summary.clean_teardown = true;

    Ok(summary)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn resolve_default_app_data_dir_uses_local_appdata_or_temp_fallback() {
        assert_eq!(
            resolve_default_app_data_dir(Some(r"C:\Users\Test\AppData\Local")),
            PathBuf::from(r"C:\Users\Test\AppData\Local").join("GlassDesk")
        );
        let fallback = resolve_default_app_data_dir(None);
        assert!(fallback.ends_with("GlassDesk"));
    }

    #[test]
    fn compute_session_sleep_ms_respects_redraw_animation_weather_and_smoke_cap() {
        assert_eq!(
            compute_session_sleep_ms(true, false, false, false, Some(5_000), None),
            0
        );
        assert_eq!(
            compute_session_sleep_ms(false, true, false, false, Some(5_000), None),
            16
        );
        assert_eq!(
            compute_session_sleep_ms(false, false, true, false, Some(5_000), None),
            16
        );
        assert_eq!(
            compute_session_sleep_ms(false, false, false, true, Some(5_000), None),
            250
        );
        assert_eq!(
            compute_session_sleep_ms(false, false, false, false, Some(12_345), None),
            12_345
        );
        assert_eq!(
            compute_session_sleep_ms(false, false, false, false, None, None),
            60_000
        );
        assert_eq!(
            compute_session_sleep_ms(false, false, false, false, None, Some(750)),
            750
        );
    }

    #[test]
    fn ensure_first_run_workspace_seeded_seeds_empty_db_and_preserves_existing_data() {
        let db = Database::open_in_memory().expect("in-memory db");
        let mut store = WorkspaceStateStore::load_active_from_db(&db).expect("load store");
        let work_area = RectI32 {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1200,
        };

        let (layout_id, seeded1) =
            ensure_first_run_workspace_seeded(&mut store, &db, r"\\.\DISPLAY1", work_area, 144)
                .expect("first seed");
        assert!(seeded1);
        assert_eq!(store.groups.len(), 1);
        assert_eq!(store.items.len(), 1);
        assert_eq!(store.widgets.len(), 4);

        // Second invocation must NOT overwrite or duplicate existing entities.
        let (layout_id2, seeded2) =
            ensure_first_run_workspace_seeded(&mut store, &db, r"\\.\DISPLAY1", work_area, 144)
                .expect("second seed check");
        assert!(!seeded2);
        assert_eq!(layout_id, layout_id2);
        assert_eq!(store.groups.len(), 1);
        assert_eq!(store.widgets.len(), 4);
    }
}
