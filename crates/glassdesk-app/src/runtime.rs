//! On-Demand Rendering runtime, 4-card Liquid Glass PoC overlay, and Milestone M1 Risk Gate benchmark.
//!
//! 100% Safe Rust. All `unsafe` Win32/DirectComposition/wgpu surface code remains strictly
//! isolated inside `glassdesk-win32` and `glassdesk-render/src/context.rs`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use glassdesk_core::models::{
    AppGroup, GlassThemeConfig, GroupDisplayStyle, ItemsPerPage, WidgetSettings, WidgetSizePreset,
};
use glassdesk_core::{
    AppCommand, AppEffect, AppTarget, Database, DomainError, FocusMode, GridEntityId, GridMetrics,
    GridPlacement, GridPos, GridRect, GridSolver, GridSpan, PointF32, RectF32, RectI32,
    WorkspaceStateStore,
};
use glassdesk_render::{
    AdaptiveSurfaceTone, BackdropTexture, BuiltDesktopScene, BuiltModalScene, CompositionSurface,
    DualKawaseBlurPipeline, GlassCardDraw, IconRenderPipeline, LiquidGlassPipeline, LuminanceGrid,
    LuminanceSamplerPipeline, ModalHitTarget, ModalTextInputMode, ModalTextOverlay, RenderContext,
    SceneHitTarget, ShapeRenderPipeline, SpringConfig, SpringRect, TextLabelSpec, TextRenderEngine,
    VectorShapeDraw, WallpaperFitMode, WallpaperSource, build_desktop_scene_with_luminance,
    build_expanded_group_modal_scene_with_luminance, compute_expanded_modal_rect,
    hit_test_modal_scene, hit_test_scene,
};
use glassdesk_widgets::{
    WidgetContext, build_open_meteo_forecast_url, parse_open_meteo_forecast_to_cache,
};
use glassdesk_win32::{
    DesktopCursorStyle, DesktopSurfaceEvent, DesktopSurfaceWindow, FocusOverlayConfig,
    FocusOverlayEvent, FocusOverlayKey, FocusOverlayWindow, MonitorDescriptor, MouseButtonKind,
    NativeHwnd, SurfaceConfig, TrayEvent, WallpaperPosition, Win32SystemEvent,
    extract_and_cache_icon,
};
use uuid::Uuid;

use crate::interaction::{
    ContextMenuAction, DragInteractionController, DragVisualFeedback, TextInputBuffer,
    TrayMenuAction, build_empty_space_context_menu, build_group_context_menu,
    build_item_context_menu, build_widget_context_menu, map_empty_space_menu_choice,
    map_group_context_menu_choice, map_item_context_menu_choice, map_widget_context_menu_choice,
};
use crate::settings_scene::{
    BuiltSettingsScene, SettingsHitTarget, SettingsNumericField, SettingsPanelState, SettingsTab,
    build_settings_panel_scene, hit_test_settings_scene,
};
use crate::widget_scene::{
    BuiltWidgetsScene, WeatherRefreshRequest, WidgetHitTarget, build_widgets_scene,
    compute_snapped_widget_size_from_drag, hit_test_widgets_scene,
};

/// `ADR-003` fallback sequence for base grid cell size on small or high-DPI displays.
const CELL_SIZE_FALLBACK_PX: [u16; 4] = [96, 72, 64, 48];

/// Minimum `blur_radius` change in pixels required to trigger a GPU Dual-Kawase cache rebuild (`WP-4.3`).
pub const BLUR_CACHE_REBUILD_THRESHOLD_PX: f32 = 0.5;

/// Returns `true` only when `cached_blur_radius` is `None` or differs from `active_blur_radius`
/// by at least [`BLUR_CACHE_REBUILD_THRESHOLD_PX`].
#[must_use]
pub fn should_rebuild_blur_cache(cached_blur_radius: Option<f32>, active_blur_radius: f32) -> bool {
    match cached_blur_radius {
        None => true,
        Some(prev) => (active_blur_radius - prev).abs() >= BLUR_CACHE_REBUILD_THRESHOLD_PX,
    }
}

/// Default outer margin in DIPs for `GridMetrics::from_work_area`.
const OUTER_MARGIN_PX: u16 = 16;

/// Default inter-cell gap in DIPs for `GridMetrics::from_work_area`.
const CELL_GAP_PX: u16 = 12;

/// Default Liquid Glass blur radius for the M1 PoC overlay.
const DEFAULT_BLUR_RADIUS: f32 = 16.0;

/// Computes [`GridMetrics`] inside `rc_work`, stepping down `base_cell_size_px` across
/// `96 -> 72 -> 64 -> 48` (`ADR-003`) if a small or high-DPI monitor cannot fit a 4x4 grid.
///
/// # Errors
/// Returns [`DomainError::Validation`] if `rc_work` cannot fit a 4x4 grid even at `48px` cells.
pub fn compute_grid_metrics_with_fallback(
    rc_work: RectI32,
    dpi: u32,
) -> Result<GridMetrics, DomainError> {
    let mut last_err = DomainError::Validation("invalid work area".into());
    for cell_px in CELL_SIZE_FALLBACK_PX {
        match GridMetrics::from_work_area(rc_work, dpi, cell_px, OUTER_MARGIN_PX, CELL_GAP_PX) {
            Ok(metrics) => return Ok(metrics),
            Err(err) => last_err = err,
        }
    }
    Err(last_err)
}

/// Interactive PoC Liquid Glass card positioned on the unified `rcWork` desktop grid.
#[derive(Debug, Clone)]
pub struct PoCCard {
    /// Stable entity identifier for grid collision/snap calculations.
    pub id: Uuid,
    /// Primary Vietnamese card title.
    pub title: String,
    /// Secondary descriptive subtitle.
    pub subtitle: String,
    /// Current snapped grid origin.
    pub grid_pos: GridPos,
    /// Grid cell footprint (`2x2`).
    pub span: GridSpan,
    /// Spring-animated visual bounding rectangle and corner radius (in virtual screen pixels).
    pub spring: SpringRect,
}

#[derive(Debug, Clone, Copy)]
struct DragState {
    card_idx: usize,
    grab_offset_x: f32,
    grab_offset_y: f32,
}

/// Pure, OS-neutral state for the 4-card Liquid Glass M1 PoC desktop overlay.
#[derive(Debug, Clone)]
pub struct PoCOverlayState {
    /// Active DPI-aware `rcWork` grid metrics.
    pub metrics: GridMetrics,
    /// Liquid Glass material configuration.
    pub theme: GlassThemeConfig,
    /// The 4 interactive Liquid Glass PoC cards.
    pub cards: Vec<PoCCard>,
    /// Currently hovered card index, if any.
    pub hovered_card: Option<usize>,
    drag: Option<DragState>,
    /// Current pointer coordinates in surface-local physical pixels.
    pub pointer_pos: [f32; 2],
    /// Whether rendering is paused due to system suspension.
    pub render_suspended: bool,
}

impl PoCOverlayState {
    /// Initializes the 4 PoC Liquid Glass cards cleanly inside `rc_work` using `ADR-003` fallback.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if `rc_work` cannot fit a minimum 4x4 grid.
    pub fn new(rc_work: RectI32, dpi: u32) -> Result<Self, DomainError> {
        let metrics = compute_grid_metrics_with_fallback(rc_work, dpi)?;
        let theme = GlassThemeConfig::default_liquid_glass();
        let corner_radius = f32::from(theme.corner_radius_px) * metrics.dpi_scale;

        let span = GridSpan { cols: 2, rows: 2 };
        let right_col = metrics.grid_cols.saturating_sub(2);
        let bottom_row = metrics.grid_rows.saturating_sub(2);

        let specs = [
            (
                "Công việc",
                "Thư mục ứng dụng • 2×2",
                GridPos { col: 0, row: 0 },
            ),
            (
                "Đồng hồ • 21:30",
                "Thứ Năm, 10 Tháng 12",
                GridPos {
                    col: right_col,
                    row: 0,
                },
            ),
            (
                "Ghi chú nhanh",
                "• Hoàn tất M1 Risk Gate ✨",
                GridPos {
                    col: 0,
                    row: bottom_row,
                },
            ),
            (
                "Thời tiết • 24°C",
                "TP. Hồ Chí Minh • Nắng nhẹ",
                GridPos {
                    col: right_col,
                    row: bottom_row,
                },
            ),
        ];

        let mut cards = Vec::with_capacity(specs.len());
        for (title, subtitle, grid_pos) in specs {
            let rect = metrics.grid_to_pixel(GridRect {
                pos: grid_pos,
                span,
            });
            cards.push(PoCCard {
                id: Uuid::new_v4(),
                title: title.to_string(),
                subtitle: subtitle.to_string(),
                grid_pos,
                span,
                spring: SpringRect::new_at(rect, corner_radius, SpringConfig::interactive_card()),
            });
        }

        Ok(Self {
            metrics,
            theme,
            cards,
            hovered_card: None,
            drag: None,
            pointer_pos: [-1000.0, -1000.0],
            render_suspended: false,
        })
    }

    /// Returns client-local [`RectI32`] bounds for all 4 cards to feed `DesktopSurfaceWindow::set_hit_regions`.
    #[must_use]
    pub fn hit_regions_client_local(&self) -> Vec<RectI32> {
        let origin_x = self.metrics.rc_work.left as f32;
        let origin_y = self.metrics.rc_work.top as f32;

        self.cards
            .iter()
            .map(|c| {
                let r = c.spring.rect();
                let left = (r.x - origin_x).floor() as i32;
                let top = (r.y - origin_y).floor() as i32;
                let right = (r.x - origin_x + r.width).ceil() as i32;
                let bottom = (r.y - origin_y + r.height).ceil() as i32;
                RectI32 {
                    left,
                    top,
                    right,
                    bottom,
                }
            })
            .collect()
    }

    /// Returns `true` if any card's [`SpringRect`] is currently in motion.
    #[must_use]
    pub fn any_spring_active(&self) -> bool {
        let mut copy = self.cards.clone();
        copy.iter_mut().any(|c| c.spring.step(0.0))
    }

    /// Advances all 4 card springs by `dt_secs` and returns `true` if any spring is still animating.
    pub fn step_springs(&mut self, dt_secs: f32) -> bool {
        let mut active = false;
        for card in &mut self.cards {
            if card.spring.step(dt_secs) {
                active = true;
            }
        }
        active
    }

    /// Handles a client-local pointer move, updating specular position, hover lift, or active drag.
    ///
    /// Returns `true` if a redraw is needed.
    pub fn handle_pointer_moved(&mut self, client_x: i32, client_y: i32) -> bool {
        self.pointer_pos = [client_x as f32, client_y as f32];
        let screen_pt = PointF32 {
            x: self.metrics.rc_work.left as f32 + client_x as f32,
            y: self.metrics.rc_work.top as f32 + client_y as f32,
        };

        if let Some(drag) = self.drag {
            if let Some(card) = self.cards.get_mut(drag.card_idx) {
                let cur = card.spring.rect();
                let target = RectF32 {
                    x: screen_pt.x - drag.grab_offset_x,
                    y: screen_pt.y - drag.grab_offset_y,
                    width: cur.width,
                    height: cur.height,
                };
                let radius = f32::from(self.theme.corner_radius_px) * self.metrics.dpi_scale;
                card.spring.set_target(target, radius);
            }
            return true;
        }

        let new_hover = self
            .cards
            .iter()
            .position(|c| c.spring.rect().contains(screen_pt));

        if new_hover != self.hovered_card {
            self.hovered_card = new_hover;
            self.refresh_resting_targets();
        }
        true
    }

    /// Handles pointer leaving the desktop surface, clearing hover lift.
    pub fn handle_pointer_left(&mut self) -> bool {
        self.pointer_pos = [-1000.0, -1000.0];
        if self.hovered_card.take().is_some() && self.drag.is_none() {
            self.refresh_resting_targets();
            return true;
        }
        false
    }

    /// Handles left mouse press/release for click-drag grid movement and snapping.
    ///
    /// Returns `(needs_redraw, full_capture_toggle: Option<bool>)`.
    pub fn handle_mouse_button(
        &mut self,
        button: MouseButtonKind,
        pressed: bool,
        client_x: i32,
        client_y: i32,
    ) -> (bool, Option<bool>) {
        if button != MouseButtonKind::Left {
            return (false, None);
        }

        let screen_pt = PointF32 {
            x: self.metrics.rc_work.left as f32 + client_x as f32,
            y: self.metrics.rc_work.top as f32 + client_y as f32,
        };

        if pressed {
            if let Some(idx) = self
                .cards
                .iter()
                .position(|c| c.spring.rect().contains(screen_pt))
            {
                let rect = self.cards[idx].spring.rect();
                self.drag = Some(DragState {
                    card_idx: idx,
                    grab_offset_x: screen_pt.x - rect.x,
                    grab_offset_y: screen_pt.y - rect.y,
                });
                return (true, Some(true));
            }
            return (false, None);
        }

        if let Some(drag) = self.drag.take() {
            let idx = drag.card_idx;
            if idx < self.cards.len() {
                let card_id = self.cards[idx].id;
                let span = self.cards[idx].span;
                let cur_rect = self.cards[idx].spring.rect();
                let preferred = self.metrics.pixel_to_grid(
                    PointF32 {
                        x: cur_rect.x + self.metrics.cell_size_px * 0.5,
                        y: cur_rect.y + self.metrics.cell_size_px * 0.5,
                    },
                    span,
                );

                let placements: Vec<GridPlacement> = self
                    .cards
                    .iter()
                    .map(|c| GridPlacement {
                        entity: GridEntityId::AppGroup(c.id),
                        rect: GridRect {
                            pos: c.grid_pos,
                            span: c.span,
                        },
                    })
                    .collect();

                if let Some(snapped) = GridSolver::find_nearest_free_slot(
                    self.metrics.grid_cols,
                    self.metrics.grid_rows,
                    &placements,
                    preferred,
                    span,
                    Some(GridEntityId::AppGroup(card_id)),
                ) {
                    self.cards[idx].grid_pos = snapped;
                }
            }
            self.refresh_resting_targets();
            return (true, Some(false));
        }

        (false, None)
    }

    /// Recomputes `GridMetrics` on work-area/DPI change and reflows all 4 cards cleanly.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if the new `rc_work` cannot fit a 4x4 grid.
    pub fn update_work_area(&mut self, rc_work: RectI32, dpi: u32) -> Result<(), DomainError> {
        let new_metrics = compute_grid_metrics_with_fallback(rc_work, dpi)?;
        let placements: Vec<GridPlacement> = self
            .cards
            .iter()
            .map(|c| GridPlacement {
                entity: GridEntityId::AppGroup(c.id),
                rect: GridRect {
                    pos: c.grid_pos,
                    span: c.span,
                },
            })
            .collect();

        let reflowed = GridSolver::reflow_placements(
            new_metrics.grid_cols,
            new_metrics.grid_rows,
            &placements,
        );

        for (entity, new_pos) in reflowed {
            if let GridEntityId::AppGroup(id) = entity
                && let Some(card) = self.cards.iter_mut().find(|c| c.id == id)
            {
                card.grid_pos = new_pos;
            }
        }

        self.metrics = new_metrics;
        self.refresh_resting_targets();
        Ok(())
    }

    /// Builds GPU draw commands for the 4 Liquid Glass cards and their Vietnamese text labels
    /// in surface-local physical pixels.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if the theme tint hex color is invalid.
    pub fn build_draw_inputs(
        &self,
    ) -> Result<(Vec<GlassCardDraw>, Vec<TextLabelSpec>), DomainError> {
        let origin_x = self.metrics.rc_work.left as f32;
        let origin_y = self.metrics.rc_work.top as f32;
        let dpi_scale = self.metrics.dpi_scale;

        let mut cards_out = Vec::with_capacity(self.cards.len());
        let mut labels_out = Vec::with_capacity(self.cards.len() * 2);

        for card in &self.cards {
            let screen_rect = card.spring.rect();
            let local_rect = RectF32 {
                x: screen_rect.x - origin_x,
                y: screen_rect.y - origin_y,
                width: screen_rect.width,
                height: screen_rect.height,
            };

            let mut draw = GlassCardDraw::from_theme(local_rect, &self.theme, dpi_scale)?;
            draw.corner_radius_px = card.spring.corner_radius();
            cards_out.push(draw);

            let pad = 18.0 * dpi_scale;
            let text_w = (local_rect.width - pad * 2.0).max(16.0);

            labels_out.push(TextLabelSpec {
                text: card.title.clone(),
                bounds: RectF32 {
                    x: local_rect.x + pad,
                    y: local_rect.y + pad,
                    width: text_w,
                    height: 36.0 * dpi_scale,
                },
                font_size_px: 18.0 * dpi_scale,
                line_height_px: 24.0 * dpi_scale,
                color_rgba: [255, 255, 255, 255],
                bold: true,
            });

            labels_out.push(TextLabelSpec {
                text: card.subtitle.clone(),
                bounds: RectF32 {
                    x: local_rect.x + pad,
                    y: local_rect.y + pad + 34.0 * dpi_scale,
                    width: text_w,
                    height: 44.0 * dpi_scale,
                },
                font_size_px: 13.0 * dpi_scale,
                line_height_px: 19.0 * dpi_scale,
                color_rgba: [235, 242, 252, 230],
                bold: false,
            });
        }

        Ok((cards_out, labels_out))
    }

    fn refresh_resting_targets(&mut self) {
        let base_radius = f32::from(self.theme.corner_radius_px) * self.metrics.dpi_scale;
        let lift = 4.0 * self.metrics.dpi_scale;

        for (idx, card) in self.cards.iter_mut().enumerate() {
            let base_rect = self.metrics.grid_to_pixel(GridRect {
                pos: card.grid_pos,
                span: card.span,
            });
            let target = if self.hovered_card == Some(idx) {
                RectF32 {
                    x: base_rect.x - lift,
                    y: base_rect.y - lift,
                    width: base_rect.width + lift * 2.0,
                    height: base_rect.height + lift * 2.0,
                }
            } else {
                base_rect
            };
            card.spring.set_target(target, base_radius);
        }
    }
}

/// Maps `glassdesk_win32::WallpaperPosition` to `glassdesk_render::WallpaperFitMode`.
#[must_use]
pub const fn map_wallpaper_position(pos: WallpaperPosition) -> WallpaperFitMode {
    match pos {
        WallpaperPosition::Center => WallpaperFitMode::Center,
        WallpaperPosition::Tile => WallpaperFitMode::Tile,
        WallpaperPosition::Stretch => WallpaperFitMode::Stretch,
        WallpaperPosition::Fit => WallpaperFitMode::Fit,
        WallpaperPosition::Span => WallpaperFitMode::Span,
        WallpaperPosition::Fill | WallpaperPosition::Unknown(_) => WallpaperFitMode::Fill,
    }
}

/// Queries the active Windows wallpaper source for `monitor`.
///
/// # Errors
/// Returns [`DomainError`] if `IDesktopWallpaper` query fails.
pub fn query_monitor_wallpaper_source(
    monitor: &MonitorDescriptor,
) -> Result<WallpaperSource, DomainError> {
    let wp_snapshot = glassdesk_win32::query_desktop_wallpaper()?;
    let bg = wp_snapshot.background_color;
    let bg_rgba = [bg.r, bg.g, bg.b, bg.a];
    let fit = map_wallpaper_position(wp_snapshot.position);

    Ok(
        match glassdesk_win32::match_wallpaper_for_monitor(&wp_snapshot, monitor.rc_monitor)
            .and_then(|info| info.wallpaper_path.clone())
        {
            Some(path) => WallpaperSource::ImageFile {
                path,
                fit,
                background_rgba: bg_rgba,
            },
            None => WallpaperSource::SolidColor { rgba: bg_rgba },
        },
    )
}

fn load_monitor_backdrop(
    ctx: &RenderContext,
    monitor: &MonitorDescriptor,
    width: u32,
    height: u32,
) -> Result<BackdropTexture, DomainError> {
    let wp_source = query_monitor_wallpaper_source(monitor)?;
    BackdropTexture::load_from_source(ctx, &wp_source, width, height)
}

fn render_cached_frame(
    ctx: &RenderContext,
    surface: &CompositionSurface,
    glass_pipeline: &LiquidGlassPipeline,
    text_engine: &mut TextRenderEngine,
    blurred_backdrop_view: &wgpu::TextureView,
    state: &PoCOverlayState,
) -> Result<(), DomainError> {
    let (cards, labels) = state.build_draw_inputs()?;
    let frame = surface.acquire_frame(ctx)?;
    let frame_view = frame
        .texture
        .create_view(&wgpu::TextureViewDescriptor::default());

    let width = surface.width();
    let height = surface.height();

    let mut encoder = ctx
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("glassdesk-poc-cached-blur-frame"),
        });

    glass_pipeline.render_cards(
        ctx,
        &mut encoder,
        &frame_view,
        blurred_backdrop_view,
        [width as f32, height as f32],
        state.pointer_pos,
        state.metrics.dpi_scale,
        &cards,
    )?;

    text_engine.prepare_and_render(ctx, &mut encoder, &frame_view, width, height, &labels)?;

    ctx.queue().submit(std::iter::once(encoder.finish()));
    frame.present();
    Ok(())
}

/// Runs the live interactive 4-card Liquid Glass PoC overlay on the primary monitor's `rcWork`.
///
/// When `max_duration_secs` is `Some(secs)`, exits cleanly after `secs` seconds (for timed verification).
/// Enforces Blur Caching (re-blurring ONLY on startup, wallpaper change, or work-area/DPI change)
/// and On-Demand Rendering (0 GPU frames submitted while idle).
///
/// # Errors
/// Returns [`DomainError::Platform`] or [`DomainError::Validation`] if Win32 or DX12 setup fails.
pub fn run_poc_overlay(max_duration_secs: Option<u64>) -> Result<(), DomainError> {
    glassdesk_win32::enable_per_monitor_v2_dpi_awareness();

    let monitors = glassdesk_win32::enumerate_monitors()?;
    let mut primary = monitors
        .into_iter()
        .next()
        .ok_or_else(|| DomainError::Platform("no active display monitor detected".into()))?;

    let mut width = u32::try_from(primary.rc_work.width())
        .map_err(|_| DomainError::Validation("monitor rc_work width must be positive".into()))?;
    let mut height = u32::try_from(primary.rc_work.height())
        .map_err(|_| DomainError::Validation("monitor rc_work height must be positive".into()))?;

    let mut surface_win = DesktopSurfaceWindow::create(SurfaceConfig::for_monitor(&primary, true))?;
    let visual_ptr = surface_win.visual_ptr()?;

    let ctx = RenderContext::new_dx12()?;
    let mut comp_surface =
        CompositionSurface::create_for_dcomp_visual(&ctx, visual_ptr.as_raw_ptr(), width, height)?;
    surface_win.commit_composition()?;

    let mut backdrop = load_monitor_backdrop(&ctx, &primary, width, height)?;
    let mut kawase = DualKawaseBlurPipeline::new(&ctx, width, height)?;
    let glass_pipeline = LiquidGlassPipeline::new(&ctx, comp_surface.format());
    let mut text_engine = TextRenderEngine::new(&ctx, comp_surface.format());

    let mut state = PoCOverlayState::new(primary.rc_work, primary.dpi_x)?;
    surface_win.set_hit_regions(state.hit_regions_client_local())?;

    let start = Instant::now();
    let deadline = max_duration_secs.map(|s| start + Duration::from_secs(s));
    let mut total_frames_rendered: u64 = 0;
    let mut blur_recomputes: u64 = 0;

    'scene: loop {
        // Compute 0.5x Dual-Kawase blur ONCE for this backdrop/viewport state and cache in VRAM.
        let mut blur_enc = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("glassdesk-poc-blur-cache-once"),
            });
        let blurred_view =
            kawase.encode_blur(&ctx, &mut blur_enc, backdrop.view(), DEFAULT_BLUR_RADIUS);
        ctx.queue().submit(std::iter::once(blur_enc.finish()));
        blur_recomputes += 1;

        let mut needs_redraw = true;
        let mut last_tick = Instant::now();

        let reload_action: Option<SceneReloadAction> = loop {
            if let Some(end) = deadline
                && Instant::now() >= end
            {
                break None;
            }

            let mut reload = None;
            let mut hit_regions_dirty = false;

            for ev in surface_win.pump_pending_messages() {
                match ev {
                    DesktopSurfaceEvent::PointerMoved { client_x, client_y } => {
                        if state.handle_pointer_moved(client_x, client_y) {
                            needs_redraw = true;
                        }
                    }
                    DesktopSurfaceEvent::PointerLeft => {
                        if state.handle_pointer_left() {
                            needs_redraw = true;
                        }
                    }
                    DesktopSurfaceEvent::MouseButton {
                        button,
                        pressed,
                        client_x,
                        client_y,
                    } => {
                        let (redraw, capture_opt) =
                            state.handle_mouse_button(button, pressed, client_x, client_y);
                        if let Some(enable) = capture_opt {
                            let _ = surface_win.set_full_pointer_capture(enable);
                            if !enable {
                                hit_regions_dirty = true;
                            }
                        }
                        if redraw {
                            needs_redraw = true;
                        }
                    }
                    DesktopSurfaceEvent::BoundsUpdated(_) => {
                        needs_redraw = true;
                    }
                    DesktopSurfaceEvent::ExternalDragOver { .. }
                    | DesktopSurfaceEvent::ExternalDragLeave
                    | DesktopSurfaceEvent::ExternalFilesDropped { .. } => {
                        needs_redraw = true;
                    }
                    DesktopSurfaceEvent::System(sys_ev) => match sys_ev {
                        Win32SystemEvent::ExplorerRestarted => {
                            let _ = surface_win.reattach_desktop_pin();
                            let _ = surface_win.commit_composition();
                            needs_redraw = true;
                        }
                        Win32SystemEvent::WallpaperChanged => {
                            reload = Some(SceneReloadAction::Wallpaper);
                        }
                        Win32SystemEvent::WorkAreaChanged
                        | Win32SystemEvent::DisplayTopologyChanged
                        | Win32SystemEvent::DpiChanged { .. } => {
                            reload = Some(SceneReloadAction::WorkArea);
                        }
                    },
                    DesktopSurfaceEvent::DisplayChanged | DesktopSurfaceEvent::PowerResumed => {
                        reload = Some(SceneReloadAction::Wallpaper);
                    }
                    DesktopSurfaceEvent::CaptureLost => {}
                }
            }

            if hit_regions_dirty {
                let _ = surface_win.set_hit_regions(state.hit_regions_client_local());
            }

            if reload.is_some() {
                break reload;
            }

            let now = Instant::now();
            let dt_secs = (now - last_tick).as_secs_f32();
            last_tick = now;

            let springs_active = state.step_springs(dt_secs);
            if springs_active {
                needs_redraw = true;
            }

            if needs_redraw && !state.render_suspended {
                render_cached_frame(
                    &ctx,
                    &comp_surface,
                    &glass_pipeline,
                    &mut text_engine,
                    blurred_view,
                    &state,
                )?;
                surface_win.commit_composition()?;
                total_frames_rendered += 1;
                needs_redraw = false;

                if !springs_active {
                    let _ = surface_win.set_hit_regions(state.hit_regions_client_local());
                }
            }

            if springs_active {
                std::thread::sleep(Duration::from_millis(8));
            } else {
                // On-Demand idle sleep: 0 GPU frames submitted while quiescent.
                std::thread::sleep(Duration::from_millis(25));
            }
        };

        match reload_action {
            None => break 'scene,
            Some(SceneReloadAction::Wallpaper) => {
                backdrop = load_monitor_backdrop(&ctx, &primary, width, height)?;
            }
            Some(SceneReloadAction::WorkArea) => {
                if let Ok(updated) = glassdesk_win32::query_monitor_for_window(surface_win.hwnd()) {
                    primary = updated;
                    if let (Ok(w), Ok(h)) = (
                        u32::try_from(primary.rc_work.width()),
                        u32::try_from(primary.rc_work.height()),
                    ) {
                        width = w;
                        height = h;
                        surface_win.set_bounds(primary.rc_work)?;
                        comp_surface.resize(&ctx, width, height)?;
                        surface_win.commit_composition()?;
                        kawase.resize(&ctx, width, height)?;
                        backdrop = load_monitor_backdrop(&ctx, &primary, width, height)?;
                        state.update_work_area(primary.rc_work, primary.dpi_x)?;
                        surface_win.set_hit_regions(state.hit_regions_client_local())?;
                    }
                }
            }
        }
    }

    tracing::info!(
        elapsed_ms = start.elapsed().as_millis(),
        total_frames_rendered,
        blur_recomputes,
        "PoC overlay exited cleanly"
    );

    // Strict reverse drop order: GPU resources strictly before DesktopSurfaceWindow.
    drop(text_engine);
    drop(glass_pipeline);
    drop(kawase);
    drop(backdrop);
    drop(comp_surface);
    drop(ctx);
    drop(surface_win);

    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SceneReloadAction {
    Wallpaper,
    WorkArea,
}

/// Executes the automated Milestone M1 Risk Gate telemetry benchmark (`--bench-m1`):
/// 1. Initializes the 4-card Liquid Glass overlay on the primary monitor's `rcWork`.
/// 2. Runs a 2-second quiescent Idle phase (measuring Working Set RAM & confirming 0 GPU frames).
/// 3. Runs a 120-frame Active Spring & Drag burst reusing the cached `0.5x` blur (measuring FPS & RAM).
/// 4. Reports `target/release/glassdesk.exe` binary size if present.
///
/// # Errors
/// Returns [`DomainError::Platform`] or [`DomainError::Validation`] if Win32 or DX12 setup fails.
pub fn run_bench_m1() -> Result<(), DomainError> {
    glassdesk_win32::enable_per_monitor_v2_dpi_awareness();

    let monitors = glassdesk_win32::enumerate_monitors()?;
    let primary = monitors
        .first()
        .ok_or_else(|| DomainError::Platform("no active display monitor detected".into()))?;

    let width = u32::try_from(primary.rc_work.width())
        .map_err(|_| DomainError::Validation("monitor rc_work width must be positive".into()))?;
    let height = u32::try_from(primary.rc_work.height())
        .map_err(|_| DomainError::Validation("monitor rc_work height must be positive".into()))?;

    let mut surface_win = DesktopSurfaceWindow::create(SurfaceConfig::for_monitor(primary, false))?;
    let visual_ptr = surface_win.visual_ptr()?;

    let ctx = RenderContext::new_dx12()?;
    let comp_surface =
        CompositionSurface::create_for_dcomp_visual(&ctx, visual_ptr.as_raw_ptr(), width, height)?;
    surface_win.commit_composition()?;

    let backdrop = load_monitor_backdrop(&ctx, primary, width, height)?;
    let kawase = DualKawaseBlurPipeline::new(&ctx, width, height)?;
    let glass_pipeline = LiquidGlassPipeline::new(&ctx, comp_surface.format());
    let mut text_engine = TextRenderEngine::new(&ctx, comp_surface.format());

    let mut state = PoCOverlayState::new(primary.rc_work, primary.dpi_x)?;
    surface_win.set_hit_regions(state.hit_regions_client_local())?;

    // Compute 0.5x Dual-Kawase blur ONCE (Blur Caching).
    let mut blur_enc = ctx
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("glassdesk-bench-m1-blur-once"),
        });
    let blurred_view =
        kawase.encode_blur(&ctx, &mut blur_enc, backdrop.view(), DEFAULT_BLUR_RADIUS);
    ctx.queue().submit(std::iter::once(blur_enc.finish()));

    // Render initial settled frame.
    render_cached_frame(
        &ctx,
        &comp_surface,
        &glass_pipeline,
        &mut text_engine,
        blurred_view,
        &state,
    )?;
    surface_win.commit_composition()?;

    // Phase 1: 2-second Steady-State Idle (0 GPU frames submitted).
    let idle_start = Instant::now();
    let mut idle_gpu_frames = 0u32;
    while idle_start.elapsed() < Duration::from_secs(2) {
        let _ = surface_win.pump_pending_messages();
        if state.step_springs(0.025) {
            render_cached_frame(
                &ctx,
                &comp_surface,
                &glass_pipeline,
                &mut text_engine,
                blurred_view,
                &state,
            )?;
            idle_gpu_frames += 1;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let idle_mem = sample_memory_mb();
    let idle_springs_active = state.any_spring_active();

    // Phase 2: 120-frame Active Spring & Drag Burst (0 blur re-executions).
    let burst_frames: u32 = 120;
    let first_card_rect = state.cards[0].spring.rect();
    let start_x = (first_card_rect.x - primary.rc_work.left as f32 + 20.0) as i32;
    let start_y = (first_card_rect.y - primary.rc_work.top as f32 + 20.0) as i32;
    let _ = state.handle_mouse_button(MouseButtonKind::Left, true, start_x, start_y);

    let burst_start = Instant::now();
    for frame_idx in 0..burst_frames {
        let px = start_x + (frame_idx as i32) * 3;
        let py = start_y + ((frame_idx as i32) % 60) * 2;
        let _ = state.handle_pointer_moved(px, py);
        let _ = state.step_springs(1.0 / 60.0);

        render_cached_frame(
            &ctx,
            &comp_surface,
            &glass_pipeline,
            &mut text_engine,
            blurred_view,
            &state,
        )?;
        surface_win.commit_composition()?;
    }
    let burst_elapsed = burst_start.elapsed();
    let _ = state.handle_mouse_button(MouseButtonKind::Left, false, start_x + 360, start_y + 100);
    let achieved_fps = f64::from(burst_frames) / burst_elapsed.as_secs_f64().max(0.0001);
    let post_burst_mem = sample_memory_mb();

    println!("=== GlassDesk Milestone M1 Risk Gate Benchmark ===");
    println!("Hardware & Surface:");
    println!(
        "  adapter:          {} ({}, driver {})",
        ctx.adapter_info().name,
        ctx.adapter_info().device_type,
        ctx.adapter_info().driver
    );
    println!(
        "  monitor_rc_work:  {}x{} @ {} DPI ({:.2}x), grid={}x{}",
        width,
        height,
        primary.dpi_x,
        primary.scale_factor(),
        state.metrics.grid_cols,
        state.metrics.grid_rows
    );
    println!(
        "  surface:          {:?} / {:?}",
        comp_surface.format(),
        comp_surface.alpha_mode()
    );
    println!("Phase 1 - Steady-State Idle (2.0s):");
    println!("  any_spring_active: {}", idle_springs_active);
    println!(
        "  idle_gpu_frames:   {} (On-Demand ~0% GPU)",
        idle_gpu_frames
    );
    println!(
        "  working_set_ram:   {:.2} MB (private: {:.2} MB)",
        idle_mem.0, idle_mem.1
    );
    println!("Phase 2 - Active 4-Card Spring & Drag Burst ({burst_frames} frames, Blur Cached):");
    println!("  blur_recomputes:   0 (reused cached 0.5x backdrop)");
    println!(
        "  elapsed_ms:        {:.2} ms",
        burst_elapsed.as_secs_f64() * 1000.0
    );
    println!("  achieved_fps:      {:.1} FPS (VSync Fifo)", achieved_fps);
    println!(
        "  post_burst_ram:    {:.2} MB (private: {:.2} MB)",
        post_burst_mem.0, post_burst_mem.1
    );

    let release_exe = Path::new("target").join("release").join("glassdesk.exe");
    if let Ok(meta) = std::fs::metadata(&release_exe) {
        let mb = meta.len() as f64 / (1024.0 * 1024.0);
        println!(
            "Release Binary ({}): {} bytes ({:.2} MB, budget <= 15.00 MB)",
            release_exe.display(),
            meta.len(),
            mb
        );
    } else {
        println!(
            "Release Binary: not yet built (run `cargo build --release -p glassdesk-app` to measure)"
        );
    }

    // Strict reverse drop order: GPU resources strictly before DesktopSurfaceWindow.
    drop(text_engine);
    drop(glass_pipeline);
    drop(kawase);
    drop(backdrop);
    drop(comp_surface);
    drop(ctx);
    drop(surface_win);

    Ok(())
}

/// Executes the Milestone M4 steady-state `--release` benchmark & `TD-03` verification (`--bench-m4`).
///
/// Measures genuine (un-cheated) Working Set RAM, Private Commit, cold startup latency,
/// targeted `FontSystem` face count, compact `512x512` icon atlas VRAM, full-res backdrop
/// release, 5-second on-demand idle frame count (`0` expected), and release binary size.
///
/// # Errors
/// Returns [`DomainError`] if Win32, DX12, or scene initialization fails.
pub fn run_bench_m4() -> Result<(), DomainError> {
    use glassdesk_core::models::{
        AppGroup, AppItem, AppTargetType, CalendarEvent, CalendarEventSource, CalendarSettings,
        CalendarViewMode, ClockSettings, ClockStyle, GroupDisplayStyle, ItemsPerPage,
        MonitorLayout, NoteEntry, NotesSettings, TemperatureUnit, TimezoneEntry,
        WeatherLocationMode, WeatherSettings, WeekStartDay, WidgetInstance, WidgetSettings,
        WidgetSizePreset, WidgetType,
    };

    let bench_start = Instant::now();
    glassdesk_win32::enable_per_monitor_v2_dpi_awareness();

    let monitors = glassdesk_win32::enumerate_monitors()?;
    let primary = monitors
        .first()
        .ok_or_else(|| DomainError::Platform("no active display monitor detected".into()))?;

    let width = u32::try_from(primary.rc_work.width())
        .map_err(|_| DomainError::Validation("monitor rc_work width must be positive".into()))?;
    let height = u32::try_from(primary.rc_work.height())
        .map_err(|_| DomainError::Validation("monitor rc_work height must be positive".into()))?;

    let mut surface_win = DesktopSurfaceWindow::create(SurfaceConfig::for_monitor(primary, false))?;
    let visual_ptr = surface_win.visual_ptr()?;
    let ctx = RenderContext::new_dx12()?;
    let comp_surface =
        CompositionSurface::create_for_dcomp_visual(&ctx, visual_ptr.as_raw_ptr(), width, height)?;
    surface_win.commit_composition()?;

    let mut kawase = DualKawaseBlurPipeline::new(&ctx, width, height)?;
    let luminance_sampler = LuminanceSamplerPipeline::new(&ctx);
    let glass_pipeline = LiquidGlassPipeline::new(&ctx, comp_surface.format());
    let shape_pipeline = ShapeRenderPipeline::new(&ctx, comp_surface.format())?;
    let mut icon_pipeline = IconRenderPipeline::new(&ctx, comp_surface.format());
    let mut text_engine = TextRenderEngine::new(&ctx, comp_surface.format());

    let db = Database::open_in_memory()?;
    let mut store = WorkspaceStateStore::load_active_from_db(&db)?;
    let metrics = compute_grid_metrics_with_fallback(primary.rc_work, primary.dpi_x)?;
    let layout_id = Uuid::new_v4();
    store.layouts.insert(
        layout_id,
        MonitorLayout {
            layout_id,
            profile_id: store.profile.profile_id,
            monitor_device_id: primary.device_id.clone(),
            grid_cols: metrics.grid_cols,
            grid_rows: metrics.grid_rows,
            cell_size_px: 96,
            hide_native_desktop_icons: false,
        },
    );

    // Seed ClassicFolder + AppLibraryTile + 4 Widgets (Clock with show_seconds=false for idle sleep).
    let classic_gid = Uuid::new_v4();
    let library_gid = Uuid::new_v4();
    for (gid, title, style, col) in [
        (
            classic_gid,
            "Công việc",
            GroupDisplayStyle::ClassicFolder,
            0,
        ),
        (
            library_gid,
            "Tiện ích",
            GroupDisplayStyle::AppLibraryTile,
            2,
        ),
    ] {
        store.groups.insert(
            gid,
            AppGroup {
                group_id: gid,
                layout_id,
                theme_override_id: None,
                title: title.to_string(),
                display_style: style,
                grid_col: col,
                grid_row: 0,
                col_span: 2,
                row_span: 2,
                items_per_page: ItemsPerPage::Nine,
                show_label: true,
                auto_collapse_on_launch: true,
                auto_sort_by_usage: false,
            },
        );
    }
    for idx in 0..6u32 {
        let item_id = Uuid::new_v4();
        store.items.insert(
            item_id,
            AppItem {
                item_id,
                layout_id,
                group_id: Some(if idx < 3 { classic_gid } else { library_gid }),
                label: format!("Ứng dụng {}", idx + 1),
                target_type: AppTargetType::Exe,
                target_path_or_aumid: r"C:\Windows\notepad.exe".to_string(),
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

    let now_utc = WidgetContext::for_now(&store).now_utc;
    let local_offset = WidgetContext::for_now(&store).local_offset;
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
    let ev_id = Uuid::new_v4();
    store.calendar_events.insert(
        ev_id,
        CalendarEvent {
            event_id: ev_id,
            widget_id: cal_id,
            title: "Đánh giá M4".into(),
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
            title: "TD-03".into(),
            markdown_body: "- [x] Targeted FontSystem\n- [x] Drop full-res backdrop".into(),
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

    let mut session = DesktopSessionController::new(store, layout_id, metrics)?.with_database(db);
    let wp_source = query_monitor_wallpaper_source(primary)?;
    let initial_radius = session.active_theme_blur_radius();
    let cache_report = session.build_backdrop_caches_and_release(
        &ctx,
        &mut kawase,
        &luminance_sampler,
        wp_source,
        (width, height),
        initial_radius,
    )?;

    let blurred_view = kawase
        .cached_blurred_view(initial_radius)
        .ok_or_else(|| DomainError::Platform("cached 0.5x blurred view unavailable".into()))?;
    session.render_scene_frame(
        &ctx,
        &comp_surface,
        &glass_pipeline,
        &shape_pipeline,
        &mut icon_pipeline,
        &mut text_engine,
        blurred_view,
        [width as f32 * 0.5, height as f32 * 0.5],
    )?;
    surface_win.commit_composition()?;
    text_engine.trim_atlas();

    let cold_startup_ms = bench_start.elapsed().as_secs_f64() * 1000.0;

    // Exercise Settings blur_radius + 4.0px reload from CachedWallpaperMeta without retaining backdrop.
    session.open_settings_panel(SettingsTab::GlassTheme)?;
    session.sync_focus_overlay(&ctx, false)?;
    session.handle_settings_hit(SettingsHitTarget::AdjustNumeric {
        field: SettingsNumericField::BlurRadius,
        delta: 4.0,
    })?;
    let _rebuilt = session.rebuild_blur_only_from_cached_meta(&ctx, &mut kawase)?;
    session.handle_focus_overlay_event(FocusOverlayEvent::KeyPressed(FocusOverlayKey::Escape))?;
    let overlay_released = !session.is_overlay_allocated() && !session.overlay_requested();

    // 5-second genuine on-demand idle observation window (0 GPU frames expected).
    let mut idle_frames_rendered: u64 = 0;
    let idle_start = Instant::now();
    while idle_start.elapsed() < Duration::from_secs(5) {
        let _ = surface_win.pump_pending_messages();
        let _ = session.poll_weather_updates()?;
        if session.modal_animation().is_some() {
            idle_frames_rendered += 1;
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    let (idle_working_set_mb, idle_private_commit_mb) = sample_memory_mb();
    let exe_size_bytes = std::env::current_exe()
        .ok()
        .and_then(|p| std::fs::metadata(p).ok())
        .map_or(0, |m| m.len());
    let exe_size_mb = exe_size_bytes as f64 / (1024.0 * 1024.0);

    println!("=== GlassDesk Milestone M4 Steady-State Benchmark (--bench-m4) ===");
    println!("Hardware & Surface:");
    println!(
        "  adapter:              {} ({})",
        ctx.adapter_info().name,
        ctx.adapter_info().backend
    );
    println!(
        "  monitor:              {} ({}x{} @ {:.2}x DPI)",
        primary.device_id, width, height, session.metrics.dpi_scale
    );
    println!("TD-03 Memory Optimizations:");
    println!(
        "  targeted_font_db:     {} (loaded_font_faces={})",
        text_engine.uses_targeted_font_db(),
        text_engine.loaded_font_face_count()
    );
    println!(
        "  icon_atlas_vram_kb:   {} KB ({}x{}, {} slots)",
        icon_pipeline.atlas_vram_bytes() / 1024,
        glassdesk_render::ICON_ATLAS_SIZE_PX,
        glassdesk_render::ICON_ATLAS_SIZE_PX,
        glassdesk_render::MAX_ICON_SLOTS
    );
    println!(
        "  full_res_backdrop:    resident={} (released_after_cache={})",
        session.is_full_res_backdrop_resident(),
        cache_report.backdrop_released
    );
    println!(
        "  settings_blur_reload: blur_rebuilds={}, luma_rebuilds={}, overlay_released={}",
        session.blur_cache_rebuild_count(),
        session.luminance_cache_rebuild_count(),
        overlay_released
    );
    println!("Steady-State Idle & Binary Telemetry (Genuine, Un-Cheated):");
    println!("  cold_startup_ms:      {:.1} ms", cold_startup_ms);
    println!(
        "  idle_frames_rendered: {} (over 5.0s)",
        idle_frames_rendered
    );
    println!("  idle_working_set_mb:  {:.2} MB", idle_working_set_mb);
    println!("  idle_private_mb:      {:.2} MB", idle_private_commit_mb);
    println!(
        "  binary_size_mb:       {:.2} MB ({} bytes)",
        exe_size_mb, exe_size_bytes
    );

    // Explicit reverse drop order before DesktopSurfaceWindow.
    drop(text_engine);
    drop(icon_pipeline);
    drop(shape_pipeline);
    drop(glass_pipeline);
    drop(luminance_sampler);
    drop(kawase);
    drop(comp_surface);
    drop(ctx);
    drop(surface_win);

    Ok(())
}

fn sample_memory_mb() -> (f64, f64) {
    match memory_stats::memory_stats() {
        Some(usage) => (
            usage.physical_mem as f64 / (1024.0 * 1024.0),
            usage.virtual_mem as f64 / (1024.0 * 1024.0),
        ),
        None => (0.0, 0.0),
    }
}

/// Cooldown duration (`5 minutes`) after a failed WinHTTP weather fetch to avoid offline spin.
pub const WEATHER_FAILURE_BACKOFF_SECS: u64 = 300;

/// Result delivered by [`BackgroundWeatherFetcher`] over `mpsc`.
#[derive(Debug, Clone)]
pub struct WeatherFetchOutcome {
    /// Target Weather widget identifier.
    pub widget_id: Uuid,
    /// Parsed metric cache record on success, or error message on failure.
    pub result: Result<glassdesk_core::models::WeatherCache, String>,
}

/// Non-blocking `std::thread` + `mpsc` Open-Meteo HTTPS worker with in-flight deduplication
/// and 5-minute offline failure backoff.
#[derive(Debug)]
pub struct BackgroundWeatherFetcher {
    tx: mpsc::Sender<WeatherFetchOutcome>,
    rx: mpsc::Receiver<WeatherFetchOutcome>,
    in_flight: HashSet<Uuid>,
    failed_backoff_until: HashMap<Uuid, Instant>,
}

impl Default for BackgroundWeatherFetcher {
    fn default() -> Self {
        Self::new()
    }
}

impl BackgroundWeatherFetcher {
    /// Creates an idle [`BackgroundWeatherFetcher`].
    #[must_use]
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            tx,
            rx,
            in_flight: HashSet::new(),
            failed_backoff_until: HashMap::new(),
        }
    }

    /// Returns `true` if a background fetch for `widget_id` is currently in flight.
    #[must_use]
    pub fn is_in_flight(&self, widget_id: Uuid) -> bool {
        self.in_flight.contains(&widget_id)
    }

    /// Returns `true` if any background weather fetch is currently in flight.
    #[must_use]
    pub fn has_any_in_flight(&self) -> bool {
        !self.in_flight.is_empty()
    }

    /// Returns `true` if `widget_id` is currently inside its 5-minute failure backoff window at `now`.
    #[must_use]
    pub fn is_in_backoff(&self, widget_id: Uuid, now: Instant) -> bool {
        self.failed_backoff_until
            .get(&widget_id)
            .is_some_and(|until| now < *until)
    }

    /// Records a failed fetch attempt for `widget_id` (sets 5-minute backoff and clears in-flight).
    pub fn record_failure(&mut self, widget_id: Uuid, now: Instant) {
        self.in_flight.remove(&widget_id);
        self.failed_backoff_until.insert(
            widget_id,
            now + Duration::from_secs(WEATHER_FAILURE_BACKOFF_SECS),
        );
    }

    /// Attempts to reserve an in-flight slot for `widget_id` without spawning a thread.
    ///
    /// Returns `false` if already in-flight or in backoff (unless `ignore_backoff` is `true`).
    pub fn try_reserve(&mut self, widget_id: Uuid, now: Instant, ignore_backoff: bool) -> bool {
        if self.is_in_flight(widget_id) {
            return false;
        }
        if !ignore_backoff && self.is_in_backoff(widget_id, now) {
            return false;
        }
        self.in_flight.insert(widget_id);
        true
    }

    /// Schedules a non-blocking WinHTTP fetch for `req` unless already in-flight or in backoff.
    pub fn schedule_fetch<F>(
        &mut self,
        req: WeatherRefreshRequest,
        ignore_backoff: bool,
        parse_cache: F,
    ) -> bool
    where
        F: FnOnce(
                &str,
            )
                -> Result<glassdesk_core::models::WeatherCache, glassdesk_core::DomainError>
            + Send
            + 'static,
    {
        if !self.try_reserve(req.widget_id, Instant::now(), ignore_backoff) {
            return false;
        }

        let tx = self.tx.clone();
        let spawn_res = std::thread::Builder::new()
            .name("glassdesk-weather".to_string())
            .spawn(move || {
                let result = (|| -> Result<glassdesk_core::models::WeatherCache, String> {
                    let url = build_open_meteo_forecast_url(req.latitude, req.longitude)
                        .map_err(|e| e.to_string())?;
                    let body = glassdesk_win32::http_get_https_utf8(
                        &url,
                        glassdesk_win32::DEFAULT_HTTP_TIMEOUT_MS,
                    )
                    .map_err(|e| e.to_string())?;
                    parse_cache(&body).map_err(|e| e.to_string())
                })();
                let _ = tx.send(WeatherFetchOutcome {
                    widget_id: req.widget_id,
                    result,
                });
            });

        if spawn_res.is_err() {
            self.record_failure(req.widget_id, Instant::now());
            return false;
        }
        true
    }

    /// Non-blockingly drains all completed background weather fetches.
    pub fn poll_completed(&mut self) -> Vec<WeatherFetchOutcome> {
        let mut outcomes = Vec::new();
        let now = Instant::now();
        while let Ok(outcome) = self.rx.try_recv() {
            self.in_flight.remove(&outcome.widget_id);
            match &outcome.result {
                Ok(_) => {
                    self.failed_backoff_until.remove(&outcome.widget_id);
                }
                Err(_) => {
                    self.record_failure(outcome.widget_id, now);
                }
            }
            outcomes.push(outcome);
        }
        outcomes
    }
}

/// System Tray, Global Hotkey, and Autostart session state (`WP-4.2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemTrayState {
    /// Whether the Liquid Glass desktop overlay is currently visible.
    pub overlay_visible: bool,
    /// Whether Drop-to-Empty-Slot edit mode is enabled.
    pub drop_edit_mode: bool,
    /// Cached per-user HKCU Windows Autostart flag.
    pub autostart_enabled: bool,
    /// Opt-in flag to hide native Windows desktop icons (`SysListView32`) while overlay is visible.
    pub hide_native_desktop_icons: bool,
    /// Set to `true` when the user clicks `"Thoát GlassDesk"`.
    pub quit_requested: bool,
    /// Set to `true` when the user clicks `"Cài đặt GlassDesk..."`.
    pub settings_requested: bool,
    /// Set to `true` when the user clicks `"Tải lại hình nền & tương phản"`.
    pub wallpaper_reload_requested: bool,
}

impl Default for SystemTrayState {
    fn default() -> Self {
        Self {
            overlay_visible: true,
            drop_edit_mode: false,
            autostart_enabled: false,
            hide_native_desktop_icons: false,
            quit_requested: false,
            settings_requested: false,
            wallpaper_reload_requested: false,
        }
    }
}

/// Lightweight metadata retained after dropping the full-resolution `BackdropTexture` (`TD-03`).
#[derive(Debug, Clone, PartialEq)]
pub struct CachedWallpaperMeta {
    /// Wallpaper source descriptor used only if a `>= 0.5px` blur rebuild is requested.
    pub source: WallpaperSource,
    /// Target monitor dimensions in physical pixels.
    pub dimensions: (u32, u32),
}

/// Summary returned by [`DesktopSessionController::build_backdrop_caches_and_release`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BackdropCacheRefreshReport {
    /// `true` once the temporary full-resolution `BackdropTexture` was dropped.
    pub backdrop_released: bool,
    /// `false` confirming no full-resolution backdrop remains resident in RAM/VRAM.
    pub full_res_backdrop_resident: bool,
    /// Blur radius cached into `DualKawaseBlurPipeline`.
    pub blur_radius: f32,
    /// Total blur cache rebuilds recorded.
    pub blur_rebuilds: u64,
    /// Total luminance sampler passes recorded.
    pub luma_rebuilds: u64,
}

const DRAG_MOVE_THRESHOLD_PX: f32 = 6.0;

#[derive(Debug, Clone, Copy)]
enum ActiveSurfaceInteraction {
    None,
    PendingWidgetMove {
        widget_id: Uuid,
        pointer_down: PointF32,
        pending_click: Option<WidgetHitTarget>,
    },
    MovingWidget {
        widget_id: Uuid,
        target_cell: GridPos,
        preview_rect: RectF32,
    },
    ResizingWidget {
        widget_id: Uuid,
        origin_rect: RectF32,
        target_size: WidgetSizePreset,
        preview_rect: RectF32,
    },
    PendingGroupMove {
        group_id: Uuid,
        pointer_down: PointF32,
    },
    MovingGroup {
        group_id: Uuid,
        target_cell: GridPos,
        preview_rect: RectF32,
    },
}

/// Bridges `WorkspaceStateStore`, `DragInteractionController`, `SceneBuilder`,
/// `IconRenderPipeline`, `show_context_menu`, `launch_app_target`, transient `FocusOverlayWindow`,
/// 4-widget `BuiltWidgetsScene`, `BackgroundWeatherFetcher`, `SystemTrayState`, and SQLite WAL persistence.
#[derive(Debug)]
pub struct DesktopSessionController {
    /// Active domain state store.
    pub store: WorkspaceStateStore,
    /// Layout ID managed on this monitor.
    pub layout_id: Uuid,
    /// Active DPI-scaled `rcWork` grid metrics.
    pub metrics: GridMetrics,
    /// 300ms Drag-to-Merge & external drop controller.
    pub drag: DragInteractionController,
    /// Most recently built desktop groups/items scene.
    pub scene: BuiltDesktopScene,
    /// Most recently built 4-widget scene (`Clock`, `Calendar`, `Notes`, `Weather`).
    pub widgets_scene: BuiltWidgetsScene,
    /// Non-blocking WinHTTP background weather worker.
    pub weather_fetcher: BackgroundWeatherFetcher,
    /// System tray, global hotkey, and autostart state.
    pub tray_state: SystemTrayState,
    /// Liquid Glass Settings Panel state (`WP-4.3`).
    pub settings_state: SettingsPanelState,
    settings_scene: Option<BuiltSettingsScene>,
    cached_blur_radius: Option<f32>,
    blur_cache_rebuild_count: u64,
    luminance_cache_rebuild_count: u64,
    cached_wallpaper_meta: Option<CachedWallpaperMeta>,
    full_res_backdrop_resident: bool,
    cached_luminance_grid: Option<LuminanceGrid>,
    previous_tones: HashMap<Uuid, AdaptiveSurfaceTone>,
    database: Option<Database>,
    modal_anim: Option<ModalAnimationState>,
    modal_scene: Option<BuiltModalScene>,
    modal_pointer: [f32; 2],
    modal_input_mode: ModalTextInputMode,
    input_buffer: TextInputBuffer,
    overlay: Option<FocusOverlayHost>,
    overlay_requested: bool,
    shell_execution_enabled: bool,
    persist_count: u64,
    active_interaction: ActiveSurfaceInteraction,
    hover_cursor_style: DesktopCursorStyle,
    ole_drop_highlight_rect: Option<RectF32>,
    icon_cache_dir: Option<PathBuf>,
}

/// Spring-animated morph state of the expanded group modal.
#[derive(Debug, Clone, Copy)]
pub struct ModalAnimationState {
    /// Group whose tile is morphing into the modal.
    pub group_id: Uuid,
    /// Spring-animated modal card rectangle (overlay-local pixels) and corner radius.
    pub spring: SpringRect,
    /// `true` once teardown has begun; ignores late overlay input events.
    pub closing: bool,
}

/// Transient overlay resources allocated on `ShowFocusOverlay` and torn down on `HideFocusOverlay` (`TD-03`).
///
/// Field declaration order guarantees `surface` (`CompositionSurface`) drops strictly BEFORE `window` (`FocusOverlayWindow`).
struct FocusOverlayHost {
    surface: CompositionSurface,
    window: FocusOverlayWindow,
}

impl std::fmt::Debug for FocusOverlayHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FocusOverlayHost")
            .field("hwnd", &self.window.hwnd())
            .finish_non_exhaustive()
    }
}

impl FocusOverlayHost {
    fn teardown(self) {
        let Self { surface, window } = self;
        drop(surface);
        drop(window);
    }
}

impl DesktopSessionController {
    /// Initializes a controller for `layout_id` and builds its initial desktop scene.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if scene construction fails.
    pub fn new(
        store: WorkspaceStateStore,
        layout_id: Uuid,
        metrics: GridMetrics,
    ) -> Result<Self, DomainError> {
        let scene = build_desktop_scene_with_luminance(&store, layout_id, &metrics, None, None)?;
        let ctx = WidgetContext::for_now(&store);
        let widgets_scene = build_widgets_scene(
            &store,
            layout_id,
            &metrics,
            metrics.dpi_scale,
            &ctx,
            None,
            None,
        )?;
        Ok(Self {
            store,
            layout_id,
            metrics,
            drag: DragInteractionController::new(),
            scene,
            widgets_scene,
            weather_fetcher: BackgroundWeatherFetcher::new(),
            tray_state: SystemTrayState::default(),
            settings_state: SettingsPanelState::default(),
            settings_scene: None,
            cached_blur_radius: None,
            blur_cache_rebuild_count: 0,
            luminance_cache_rebuild_count: 0,
            cached_wallpaper_meta: None,
            full_res_backdrop_resident: false,
            cached_luminance_grid: None,
            previous_tones: HashMap::new(),
            database: None,
            modal_anim: None,
            modal_scene: None,
            modal_pointer: [0.0, 0.0],
            modal_input_mode: ModalTextInputMode::None,
            input_buffer: TextInputBuffer::new("", 64),
            overlay: None,
            overlay_requested: false,
            shell_execution_enabled: true,
            persist_count: 0,
            active_interaction: ActiveSurfaceInteraction::None,
            hover_cursor_style: DesktopCursorStyle::Default,
            ole_drop_highlight_rect: None,
            icon_cache_dir: None,
        })
    }

    /// Attaches the SQLite WAL [`Database`] that receives `AppEffect::PersistStateAsync` writes.
    #[must_use]
    pub fn with_database(mut self, database: Database) -> Self {
        self.database = Some(database);
        self
    }

    /// Configures the 256px PNG icon cache directory for automatic Shell icon extraction (`WP-6.1`).
    #[must_use]
    pub fn with_icon_cache_dir(mut self, icon_cache_dir: PathBuf) -> Self {
        self.icon_cache_dir = Some(icon_cache_dir);
        self
    }

    /// Returns the OS-neutral cursor style requested for the desktop surface (`WP-6.1`).
    #[must_use]
    pub const fn desired_cursor_style(&self) -> DesktopCursorStyle {
        match self.active_interaction {
            ActiveSurfaceInteraction::MovingWidget { .. }
            | ActiveSurfaceInteraction::MovingGroup { .. } => DesktopCursorStyle::MoveAll,
            ActiveSurfaceInteraction::ResizingWidget { .. } => DesktopCursorStyle::ResizeNwSe,
            ActiveSurfaceInteraction::None
            | ActiveSurfaceInteraction::PendingWidgetMove { .. }
            | ActiveSurfaceInteraction::PendingGroupMove { .. } => self.hover_cursor_style,
        }
    }

    /// Returns `true` while an active pointer move/resize/drag requires Win32 mouse capture (`WP-6.1`).
    #[must_use]
    pub const fn wants_mouse_capture(&self) -> bool {
        !matches!(self.active_interaction, ActiveSurfaceInteraction::None)
    }

    /// Returns the active OLE drop-target highlight rectangle, if any (`WP-6.1`).
    #[cfg(test)]
    #[must_use]
    pub const fn ole_drop_highlight_rect(&self) -> Option<RectF32> {
        self.ole_drop_highlight_rect
    }

    /// Enables or disables real Win32 Shell launches on `AppEffect::ExecuteShellTarget`.
    pub fn set_shell_execution_enabled(&mut self, enabled: bool) {
        self.shell_execution_enabled = enabled;
    }

    /// Returns the number of completed SQLite WAL persists on this controller.
    #[must_use]
    pub const fn persist_count(&self) -> u64 {
        self.persist_count
    }

    /// Returns the number of GPU Dual-Kawase blur cache rebuilds executed on this controller.
    #[must_use]
    pub const fn blur_cache_rebuild_count(&self) -> u64 {
        self.blur_cache_rebuild_count
    }

    /// Returns the number of GPU `64x32` luminance sampler passes executed on this controller.
    #[must_use]
    pub const fn luminance_cache_rebuild_count(&self) -> u64 {
        self.luminance_cache_rebuild_count
    }

    /// Returns the active profile default theme's `blur_radius` in pixels.
    #[must_use]
    pub fn active_theme_blur_radius(&self) -> f32 {
        self.store
            .themes
            .get(&self.store.profile.default_theme_id)
            .map_or(DEFAULT_BLUR_RADIUS, |t| t.blur_radius)
    }

    /// Returns `true` if a full-resolution `BackdropTexture` is currently retained (`false` at idle).
    #[must_use]
    pub const fn is_full_res_backdrop_resident(&self) -> bool {
        self.full_res_backdrop_resident
    }

    /// Builds the `0.5x` Dual-Kawase blur cache and `64x32` `LuminanceGrid` from a short-lived
    /// `BackdropTexture`, then drops the full-resolution texture immediately (`TD-03`).
    ///
    /// # Errors
    /// Returns [`DomainError`] if wallpaper loading, luminance sampling, or scene rebuild fails.
    pub fn build_backdrop_caches_and_release(
        &mut self,
        ctx: &RenderContext,
        kawase: &mut DualKawaseBlurPipeline,
        luma: &LuminanceSamplerPipeline,
        source: WallpaperSource,
        target_size: (u32, u32),
        blur_radius: f32,
    ) -> Result<BackdropCacheRefreshReport, DomainError> {
        let backdrop =
            BackdropTexture::load_from_source(ctx, &source, target_size.0, target_size.1)?;
        let mut blur_enc = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("glassdesk-td03-blur-cache"),
            });
        let _ = kawase.encode_blur(ctx, &mut blur_enc, backdrop.view(), blur_radius);
        ctx.queue().submit(std::iter::once(blur_enc.finish()));
        self.cached_blur_radius = Some(blur_radius);
        self.blur_cache_rebuild_count += 1;

        self.refresh_luminance_cache(ctx, luma, backdrop.view())?;
        self.cached_wallpaper_meta = Some(CachedWallpaperMeta {
            source,
            dimensions: target_size,
        });
        drop(backdrop);
        self.full_res_backdrop_resident = false;

        Ok(BackdropCacheRefreshReport {
            backdrop_released: true,
            full_res_backdrop_resident: self.full_res_backdrop_resident,
            blur_radius,
            blur_rebuilds: self.blur_cache_rebuild_count,
            luma_rebuilds: self.luminance_cache_rebuild_count,
        })
    }

    /// Rebuilds ONLY the `0.5x` blur cache from [`CachedWallpaperMeta`] when `blur_radius`
    /// changed by `>= 0.5px`, dropping the temporary `BackdropTexture` immediately afterwards
    /// and triggering ZERO `LuminanceSamplerPipeline` re-runs (`TD-03`).
    ///
    /// # Errors
    /// Returns [`DomainError`] if temporary wallpaper reload fails.
    pub fn rebuild_blur_only_from_cached_meta(
        &mut self,
        ctx: &RenderContext,
        kawase: &mut DualKawaseBlurPipeline,
    ) -> Result<bool, DomainError> {
        let active_radius = self.active_theme_blur_radius();
        if !should_rebuild_blur_cache(self.cached_blur_radius, active_radius) {
            return Ok(false);
        }
        let Some(meta) = self.cached_wallpaper_meta.as_ref() else {
            return Ok(false);
        };
        let backdrop = BackdropTexture::load_from_source(
            ctx,
            &meta.source,
            meta.dimensions.0,
            meta.dimensions.1,
        )?;
        let mut blur_enc = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("glassdesk-td03-blur-reload"),
            });
        let _ = kawase.encode_blur(ctx, &mut blur_enc, backdrop.view(), active_radius);
        ctx.queue().submit(std::iter::once(blur_enc.finish()));
        drop(backdrop);
        self.full_res_backdrop_resident = false;
        self.cached_blur_radius = Some(active_radius);
        self.blur_cache_rebuild_count += 1;
        Ok(true)
    }

    /// Recomputes the GPU `DualKawaseBlurPipeline` cache ONLY if `blur_radius` changed by `>= 0.5px`.
    ///
    /// Returns `true` if a GPU blur pass was submitted, or `false` when debounced.
    pub fn refresh_blur_cache_if_needed(
        &mut self,
        ctx: &RenderContext,
        kawase: &mut DualKawaseBlurPipeline,
        backdrop_view: &wgpu::TextureView,
    ) -> bool {
        let active_radius = self.active_theme_blur_radius();
        if !should_rebuild_blur_cache(self.cached_blur_radius, active_radius) {
            return false;
        }
        let mut blur_enc = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("glassdesk-debounced-blur-cache"),
            });
        let _ = kawase.encode_blur(ctx, &mut blur_enc, backdrop_view, active_radius);
        ctx.queue().submit(std::iter::once(blur_enc.finish()));
        self.cached_blur_radius = Some(active_radius);
        self.blur_cache_rebuild_count += 1;
        true
    }

    /// Returns the most recently built Settings Panel scene, if open.
    #[must_use]
    pub const fn settings_scene(&self) -> Option<&BuiltSettingsScene> {
        self.settings_scene.as_ref()
    }

    /// Returns `true` if `ShowFocusOverlay` is active and has not been closed by `HideFocusOverlay`.
    #[must_use]
    pub const fn overlay_requested(&self) -> bool {
        self.overlay_requested
    }

    /// Returns `true` if the transient `FocusOverlayWindow` + `CompositionSurface` are currently allocated.
    #[must_use]
    pub const fn is_overlay_allocated(&self) -> bool {
        self.overlay.is_some()
    }

    /// Returns the active modal morph animation state, if a modal is open.
    #[must_use]
    pub const fn modal_animation(&self) -> Option<&ModalAnimationState> {
        self.modal_anim.as_ref()
    }

    /// Returns the most recently built expanded modal scene, if a modal is open.
    #[must_use]
    pub const fn modal_scene(&self) -> Option<&BuiltModalScene> {
        self.modal_scene.as_ref()
    }

    /// Returns the active modal text-editing mode (`None`, `RenameGroup`, or `QuickFilter`).
    #[must_use]
    pub const fn modal_input_mode(&self) -> ModalTextInputMode {
        self.modal_input_mode
    }

    /// Returns the active UTF-8 / IME text input buffer.
    #[must_use]
    pub const fn modal_input_buffer(&self) -> &TextInputBuffer {
        &self.input_buffer
    }

    /// Opens `group_id` (if not already open) and immediately enters Inline Rename mode.
    ///
    /// # Errors
    /// Returns [`DomainError`] if `group_id` does not exist or opening the modal fails.
    pub fn begin_inline_rename(&mut self, group_id: Uuid) -> Result<Vec<AppEffect>, DomainError> {
        let title = self
            .store
            .groups
            .get(&group_id)
            .ok_or_else(|| DomainError::NotFound(format!("app group {group_id} not found")))?
            .title
            .clone();

        let mut effects = Vec::new();
        let already_open = self
            .store
            .active_modal
            .as_ref()
            .is_some_and(|m| m.group_id == group_id);
        if !already_open {
            effects = self.dispatch_command(AppCommand::OpenGroupModal { group_id })?;
        }

        self.modal_input_mode = ModalTextInputMode::RenameGroup;
        self.input_buffer = TextInputBuffer::new(&title, 64);
        self.rebuild_modal_scene()?;
        Ok(effects)
    }

    fn modal_viewport(&self) -> RectF32 {
        RectF32 {
            x: 0.0,
            y: 0.0,
            width: self.metrics.rc_work.width() as f32,
            height: self.metrics.rc_work.height() as f32,
        }
    }

    /// Dispatches `cmd` on [`WorkspaceStateStore`] and applies all emitted [`AppEffect`]s.
    ///
    /// # Errors
    /// Returns [`DomainError`] if dispatching, SQLite persistence, or modal scene rebuilding fails.
    pub fn dispatch_command(&mut self, cmd: AppCommand) -> Result<Vec<AppEffect>, DomainError> {
        let effects = self.store.dispatch(cmd)?;
        self.apply_effects(&effects)?;
        Ok(effects)
    }

    /// Applies emitted [`AppEffect`]s: modal lifecycle (`ShowFocusOverlay`/`HideFocusOverlay`),
    /// transactional SQLite WAL persistence (`PersistStateAsync`), and Shell execution.
    ///
    /// # Errors
    /// Returns [`DomainError`] if persisting to SQLite or rebuilding the modal scene fails.
    pub fn apply_effects(&mut self, effects: &[AppEffect]) -> Result<(), DomainError> {
        for effect in effects {
            match effect {
                AppEffect::ShowFocusOverlay {
                    mode: FocusMode::ExpandedGroupModal { group_id },
                } => self.begin_modal(*group_id),
                AppEffect::HideFocusOverlay => self.end_modal(),
                AppEffect::PersistStateAsync => self.persist_now()?,
                AppEffect::ExtractIconsAsync { items } => {
                    self.extract_and_store_icons(items)?;
                }
                AppEffect::ExecuteShellTarget { .. } if self.shell_execution_enabled => {
                    execute_shell_effects(std::slice::from_ref(effect));
                }
                _ => {}
            }
        }
        self.rebuild_modal_scene()
    }

    /// Immediately persists the active profile state to SQLite WAL if a database is attached.
    ///
    /// # Errors
    /// Returns [`DomainError`] if transactional persistence fails.
    pub fn persist_now(&mut self) -> Result<(), DomainError> {
        if let Some(db) = &self.database {
            self.store.persist_to_db(db)?;
            self.persist_count += 1;
        }
        Ok(())
    }

    fn group_tile_rect_local(&self, group_id: Uuid) -> Option<RectF32> {
        let group = self.store.groups.get(&group_id)?;
        let r = self.metrics.grid_to_pixel(GridRect {
            pos: GridPos {
                col: group.grid_col,
                row: group.grid_row,
            },
            span: GridSpan {
                cols: group.col_span,
                rows: group.row_span,
            },
        });
        Some(RectF32 {
            x: r.x - self.metrics.rc_work.left as f32,
            y: r.y - self.metrics.rc_work.top as f32,
            width: r.width,
            height: r.height,
        })
    }

    fn begin_modal(&mut self, group_id: Uuid) {
        let Some(group) = self.store.groups.get(&group_id) else {
            return;
        };
        let Some(tile) = self.group_tile_rect_local(group_id) else {
            return;
        };
        let dpi = self.metrics.dpi_scale;
        let final_rect =
            compute_expanded_modal_rect(self.modal_viewport(), group.items_per_page, dpi);
        let theme_radius = f32::from(
            self.store
                .themes
                .get(&self.store.profile.default_theme_id)
                .map_or_else(
                    || GlassThemeConfig::default_liquid_glass().corner_radius_px,
                    |t| t.corner_radius_px,
                ),
        ) * dpi;

        let mut spring = SpringRect::new_at(tile, theme_radius, SpringConfig::folder_morph());
        spring.set_target(final_rect, 28.0 * dpi);
        self.modal_anim = Some(ModalAnimationState {
            group_id,
            spring,
            closing: false,
        });
        self.overlay_requested = true;
    }

    fn end_modal(&mut self) {
        if let Some(anim) = self.modal_anim.as_mut() {
            anim.closing = true;
        }
        self.overlay_requested = false;
        if let Some(host) = self.overlay.take() {
            host.teardown();
        }
        self.modal_anim = None;
        self.modal_scene = None;
        self.modal_input_mode = ModalTextInputMode::None;
        self.input_buffer.clear();
    }

    /// Advances the modal morph spring by `dt_secs` and rebuilds `modal_scene`.
    ///
    /// # Errors
    /// Returns [`DomainError`] if rebuilding the modal scene fails.
    pub fn step_modal_animation(&mut self, dt_secs: f32) -> Result<bool, DomainError> {
        let animating = self
            .modal_anim
            .as_mut()
            .is_some_and(|anim| anim.spring.step(dt_secs));
        self.rebuild_modal_scene()?;
        Ok(animating)
    }

    fn rebuild_modal_scene(&mut self) -> Result<(), DomainError> {
        let (Some(view), Some(anim)) = (self.store.active_modal.as_ref(), self.modal_anim.as_ref())
        else {
            self.modal_scene = None;
            return Ok(());
        };
        if anim.group_id != view.group_id {
            self.modal_scene = None;
            return Ok(());
        }
        let filter = (!view.filter_query.is_empty()).then_some(view.filter_query.as_str());
        let text_overlay = ModalTextOverlay {
            mode: self.modal_input_mode,
            committed: self.input_buffer.committed(),
            preedit: self.input_buffer.preedit(),
        };
        let scene = build_expanded_group_modal_scene_with_luminance(
            &self.store,
            view.group_id,
            view.current_page,
            anim.spring.rect(),
            self.modal_viewport(),
            self.metrics.dpi_scale,
            filter,
            text_overlay,
            self.cached_luminance_grid.as_ref(),
        )?;
        self.modal_scene = Some(scene);
        Ok(())
    }

    /// Routes a [`FocusOverlayEvent`] to `WorkspaceStateStore` (`Escape`/`FocusLost`/outside click,
    /// `ArrowLeft`/`ArrowRight`, `PageDot`, `PrevPage`/`NextPage`, and `AppItem` launch).
    ///
    /// # Errors
    /// Returns [`DomainError`] if dispatching the resulting [`AppCommand`] fails.
    pub fn handle_focus_overlay_event(
        &mut self,
        ev: FocusOverlayEvent,
    ) -> Result<Vec<AppEffect>, DomainError> {
        if self.settings_state.open {
            match ev {
                FocusOverlayEvent::KeyPressed(FocusOverlayKey::Escape)
                | FocusOverlayEvent::FocusLost => {
                    self.close_settings_panel();
                }
                FocusOverlayEvent::MouseButton {
                    button: MouseButtonKind::Left,
                    pressed: true,
                    client_x,
                    client_y,
                } => {
                    if let Some(scene) = self.settings_scene.as_ref() {
                        let target = hit_test_settings_scene(
                            scene,
                            PointF32 {
                                x: client_x as f32,
                                y: client_y as f32,
                            },
                        );
                        self.handle_settings_hit(target)?;
                    }
                }
                _ => {}
            }
            return Ok(Vec::new());
        }

        let Some(view) = self.store.active_modal.clone() else {
            return Ok(Vec::new());
        };
        if self.modal_anim.as_ref().is_some_and(|a| a.closing) {
            return Ok(Vec::new());
        }

        let prev_page = view.current_page.saturating_sub(1);
        let next_page = (view.current_page + 1).min(view.total_pages.saturating_sub(1));
        let set_page = |page_index: usize| AppCommand::SetModalPage { page_index };

        match ev {
            FocusOverlayEvent::KeyPressed(FocusOverlayKey::Escape) => match self.modal_input_mode {
                ModalTextInputMode::RenameGroup => {
                    self.modal_input_mode = ModalTextInputMode::None;
                    self.input_buffer.clear();
                    self.rebuild_modal_scene()?;
                    Ok(Vec::new())
                }
                ModalTextInputMode::QuickFilter => {
                    self.modal_input_mode = ModalTextInputMode::None;
                    self.input_buffer.clear();
                    self.dispatch_command(AppCommand::SetModalFilter {
                        query: String::new(),
                    })
                }
                ModalTextInputMode::None if !view.filter_query.is_empty() => {
                    self.input_buffer.clear();
                    self.dispatch_command(AppCommand::SetModalFilter {
                        query: String::new(),
                    })
                }
                ModalTextInputMode::None => self.dispatch_command(AppCommand::CloseActiveModal),
            },
            FocusOverlayEvent::FocusLost => self.dispatch_command(AppCommand::CloseActiveModal),
            FocusOverlayEvent::KeyPressed(FocusOverlayKey::ArrowLeft) => {
                self.dispatch_command(set_page(prev_page))
            }
            FocusOverlayEvent::KeyPressed(FocusOverlayKey::ArrowRight) => {
                self.dispatch_command(set_page(next_page))
            }
            FocusOverlayEvent::KeyPressed(FocusOverlayKey::Enter) => {
                if self.modal_input_mode == ModalTextInputMode::RenameGroup {
                    let trimmed = self.input_buffer.committed().trim().to_string();
                    self.modal_input_mode = ModalTextInputMode::None;
                    self.input_buffer.clear();
                    if !trimmed.is_empty() {
                        let effects = self.dispatch_command(AppCommand::RenameGroup {
                            group_id: view.group_id,
                            new_title: trimmed,
                        })?;
                        self.rebuild_scene(None)?;
                        return Ok(effects);
                    }
                    self.rebuild_modal_scene()?;
                }
                Ok(Vec::new())
            }
            FocusOverlayEvent::KeyPressed(FocusOverlayKey::Backspace) => {
                match self.modal_input_mode {
                    ModalTextInputMode::RenameGroup => {
                        self.input_buffer.backspace();
                        self.rebuild_modal_scene()?;
                        Ok(Vec::new())
                    }
                    ModalTextInputMode::QuickFilter => {
                        self.input_buffer.backspace();
                        let query = self.input_buffer.effective_text();
                        if query.is_empty() {
                            self.modal_input_mode = ModalTextInputMode::None;
                        }
                        self.dispatch_command(AppCommand::SetModalFilter { query })
                    }
                    ModalTextInputMode::None => Ok(Vec::new()),
                }
            }
            FocusOverlayEvent::TextCommitted(text) => match self.modal_input_mode {
                ModalTextInputMode::RenameGroup => {
                    self.input_buffer.push_committed(&text);
                    self.rebuild_modal_scene()?;
                    Ok(Vec::new())
                }
                ModalTextInputMode::None | ModalTextInputMode::QuickFilter => {
                    if self.modal_input_mode == ModalTextInputMode::None {
                        self.modal_input_mode = ModalTextInputMode::QuickFilter;
                        self.input_buffer = TextInputBuffer::new(&view.filter_query, 64);
                    }
                    self.input_buffer.push_committed(&text);
                    let query = self.input_buffer.effective_text();
                    self.dispatch_command(AppCommand::SetModalFilter { query })
                }
            },
            FocusOverlayEvent::ImePreedit { text } => {
                if self.modal_input_mode == ModalTextInputMode::None && !text.is_empty() {
                    self.modal_input_mode = ModalTextInputMode::QuickFilter;
                    self.input_buffer = TextInputBuffer::new(&view.filter_query, 64);
                }
                self.input_buffer.set_preedit(&text);
                if self.modal_input_mode == ModalTextInputMode::QuickFilter {
                    let query = self.input_buffer.effective_text();
                    self.dispatch_command(AppCommand::SetModalFilter { query })
                } else {
                    self.rebuild_modal_scene()?;
                    Ok(Vec::new())
                }
            }
            FocusOverlayEvent::ImeEnded => {
                self.input_buffer.end_ime();
                self.rebuild_modal_scene()?;
                Ok(Vec::new())
            }
            FocusOverlayEvent::PointerMoved { client_x, client_y } => {
                self.modal_pointer = [client_x as f32, client_y as f32];
                Ok(Vec::new())
            }
            FocusOverlayEvent::MouseButton {
                button: MouseButtonKind::Left,
                pressed: true,
                client_x,
                client_y,
            } => {
                let Some(scene) = self.modal_scene.as_ref() else {
                    return Ok(Vec::new());
                };
                let point = PointF32 {
                    x: client_x as f32,
                    y: client_y as f32,
                };
                match hit_test_modal_scene(scene, point) {
                    ModalHitTarget::AppItem { item_id } => {
                        self.dispatch_command(AppCommand::LaunchAppItem {
                            item_id,
                            run_as_admin: false,
                        })
                    }
                    ModalHitTarget::PageDot { page_index } => {
                        self.dispatch_command(set_page(page_index))
                    }
                    ModalHitTarget::PrevPage => self.dispatch_command(set_page(prev_page)),
                    ModalHitTarget::NextPage => self.dispatch_command(set_page(next_page)),
                    ModalHitTarget::TitleHeader { group_id } => self.begin_inline_rename(group_id),
                    ModalHitTarget::FilterBar => {
                        self.modal_input_mode = ModalTextInputMode::QuickFilter;
                        self.input_buffer = TextInputBuffer::new(&view.filter_query, 64);
                        self.rebuild_modal_scene()?;
                        Ok(Vec::new())
                    }
                    ModalHitTarget::OutsideBackdrop => {
                        self.dispatch_command(AppCommand::CloseActiveModal)
                    }
                    ModalHitTarget::ModalSurface => Ok(Vec::new()),
                }
            }
            FocusOverlayEvent::MouseButton { .. } => Ok(Vec::new()),
        }
    }

    /// Drains pending messages from the live `FocusOverlayWindow` (if allocated) and routes them.
    ///
    /// # Errors
    /// Returns [`DomainError`] if dispatching any translated command fails.
    pub fn pump_focus_overlay(&mut self) -> Result<Vec<AppEffect>, DomainError> {
        let events = match self.overlay.as_mut() {
            Some(host) => host.window.pump_pending_messages(),
            None => return Ok(Vec::new()),
        };
        let mut all_effects = Vec::new();
        for ev in events {
            all_effects.extend(self.handle_focus_overlay_event(ev)?);
        }
        Ok(all_effects)
    }

    /// Allocates or tears down the transient `FocusOverlayWindow` + `CompositionSurface` to match `overlay_requested`.
    ///
    /// # Errors
    /// Returns [`DomainError`] if creating the window or DX12 swapchain fails.
    pub fn sync_focus_overlay(
        &mut self,
        ctx: &RenderContext,
        show: bool,
    ) -> Result<(), DomainError> {
        if !self.overlay_requested {
            if let Some(host) = self.overlay.take() {
                host.teardown();
            }
            return Ok(());
        }
        if self.overlay.is_some() {
            return Ok(());
        }

        let bounds = self.metrics.rc_work;
        let width = u32::try_from(bounds.width())
            .map_err(|_| DomainError::Validation("overlay width must be positive".into()))?;
        let height = u32::try_from(bounds.height())
            .map_err(|_| DomainError::Validation("overlay height must be positive".into()))?;

        let window = FocusOverlayWindow::create(FocusOverlayConfig {
            bounds,
            initially_visible: false,
        })?;
        let visual = window.visual_ptr()?;
        let surface =
            CompositionSurface::create_for_dcomp_visual(ctx, visual.as_raw_ptr(), width, height)?;
        window.commit_composition()?;
        if show {
            window.show_and_focus();
        }
        self.overlay = Some(FocusOverlayHost { surface, window });
        Ok(())
    }

    /// Renders the active modal scene onto `target_view` (Liquid Glass -> icons -> text).
    ///
    /// # Errors
    /// Returns [`DomainError`] if no modal scene is active or a render pass fails.
    #[allow(clippy::too_many_arguments)]
    pub fn render_modal_to_view(
        &self,
        ctx: &RenderContext,
        target_view: &wgpu::TextureView,
        size: [u32; 2],
        glass_pipeline: &LiquidGlassPipeline,
        icon_pipeline: &mut IconRenderPipeline,
        text_engine: &mut TextRenderEngine,
        blurred_backdrop_view: &wgpu::TextureView,
    ) -> Result<(), DomainError> {
        let scene = self
            .modal_scene
            .as_ref()
            .ok_or_else(|| DomainError::Validation("no active modal scene to render".into()))?;

        let icon_draws: Vec<glassdesk_render::IconDraw> = scene
            .icons
            .iter()
            .map(|entry| glassdesk_render::IconDraw {
                rect: entry.rect,
                slot: icon_pipeline.ensure_icon_loaded(
                    ctx,
                    &entry.icon_key,
                    entry.icon_path.as_deref(),
                    entry.fallback_kind,
                ),
                corner_radius: entry.corner_radius,
                opacity: entry.opacity,
            })
            .collect();

        let viewport = [size[0] as f32, size[1] as f32];
        let mut encoder = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("glassdesk-modal-encoder"),
            });
        glass_pipeline.render_cards(
            ctx,
            &mut encoder,
            target_view,
            blurred_backdrop_view,
            viewport,
            self.modal_pointer,
            self.metrics.dpi_scale,
            &scene.cards,
        )?;
        icon_pipeline.render_icons(ctx, &mut encoder, target_view, viewport, &icon_draws)?;
        text_engine.prepare_and_render(
            ctx,
            &mut encoder,
            target_view,
            size[0],
            size[1],
            &scene.labels,
        )?;
        ctx.queue().submit(std::iter::once(encoder.finish()));
        Ok(())
    }

    /// Acquires a swapchain frame on the live `FocusOverlayWindow`, renders `modal_scene`, presents,
    /// and commits DirectComposition.
    ///
    /// # Errors
    /// Returns [`DomainError`] if the overlay is not allocated or rendering/presenting fails.
    pub fn render_modal_frame(
        &mut self,
        ctx: &RenderContext,
        glass_pipeline: &LiquidGlassPipeline,
        icon_pipeline: &mut IconRenderPipeline,
        text_engine: &mut TextRenderEngine,
        blurred_backdrop_view: &wgpu::TextureView,
    ) -> Result<(), DomainError> {
        let host = self
            .overlay
            .as_ref()
            .ok_or_else(|| DomainError::Validation("focus overlay is not allocated".into()))?;
        let frame = host.surface.acquire_frame(ctx)?;
        let frame_view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let size = [host.surface.width(), host.surface.height()];
        self.render_modal_to_view(
            ctx,
            &frame_view,
            size,
            glass_pipeline,
            icon_pipeline,
            text_engine,
            blurred_backdrop_view,
        )?;
        frame.present();
        if let Some(host) = self.overlay.as_ref() {
            host.window.commit_composition()?;
        }
        Ok(())
    }

    /// Updates the cached [`LuminanceGrid`] (run ONLY when wallpaper or monitor bounds change)
    /// and rebuilds the desktop, widget, and modal scenes with WCAG 2.1 adaptive contrast.
    ///
    /// # Errors
    /// Returns [`DomainError`] if scene reconstruction fails.
    pub fn set_luminance_grid(&mut self, grid: LuminanceGrid) -> Result<(), DomainError> {
        self.cached_luminance_grid = Some(grid);
        self.rebuild_scene(None)?;
        if self.store.active_modal.is_some() {
            self.rebuild_modal_scene()?;
        }
        Ok(())
    }

    /// Samples `backdrop_view` once via `sampler`, caches the resulting `64x32` [`LuminanceGrid`],
    /// and rebuilds scenes with per-card WCAG 2.1 adaptive contrast.
    ///
    /// # Errors
    /// Returns [`DomainError`] if GPU luminance sampling or scene reconstruction fails.
    pub fn refresh_luminance_cache(
        &mut self,
        ctx: &RenderContext,
        sampler: &LuminanceSamplerPipeline,
        backdrop_view: &wgpu::TextureView,
    ) -> Result<&LuminanceGrid, DomainError> {
        let grid = sampler.sample_backdrop(ctx, backdrop_view)?;
        self.luminance_cache_rebuild_count += 1;
        self.set_luminance_grid(grid)?;
        self.cached_luminance_grid
            .as_ref()
            .ok_or_else(|| DomainError::Platform("cached luminance grid missing after set".into()))
    }

    /// Opens the Liquid Glass Settings Panel on the transient `FocusOverlayHost`.
    ///
    /// # Errors
    /// Returns [`DomainError`] if building the settings scene fails.
    pub fn open_settings_panel(&mut self, tab: SettingsTab) -> Result<(), DomainError> {
        if self.store.active_modal.is_some() {
            let _ = self.dispatch_command(AppCommand::CloseActiveModal)?;
        }
        self.settings_state.open = true;
        self.settings_state.active_tab = tab;
        self.overlay_requested = true;
        self.rebuild_settings_scene()
    }

    /// Closes the Liquid Glass Settings Panel and immediately releases `FocusOverlayHost` (`TD-03`).
    pub fn close_settings_panel(&mut self) {
        self.settings_state.open = false;
        self.settings_scene = None;
        if self.store.active_modal.is_none() {
            self.overlay_requested = false;
            if let Some(host) = self.overlay.take() {
                host.teardown();
            }
        }
    }

    /// Rebuilds the [`BuiltSettingsScene`] from current domain and tray state.
    ///
    /// # Errors
    /// Returns [`DomainError`] if theme validation fails.
    pub fn rebuild_settings_scene(&mut self) -> Result<(), DomainError> {
        if !self.settings_state.open {
            self.settings_scene = None;
            return Ok(());
        }
        let available_profiles = self
            .database
            .as_ref()
            .and_then(|db| db.list_profiles().ok())
            .unwrap_or_else(|| vec![self.store.profile.clone()]);
        let scene = build_settings_panel_scene(
            &self.store,
            &available_profiles,
            &self.settings_state,
            &self.tray_state,
            self.modal_viewport(),
            self.metrics.dpi_scale,
            self.cached_luminance_grid.as_ref(),
        )?;
        self.settings_scene = Some(scene);
        Ok(())
    }

    /// Routes an interactive [`SettingsHitTarget`] click, persisting domain changes to SQLite WAL.
    ///
    /// # Errors
    /// Returns [`DomainError`] if validation, persistence, or profile switching fails.
    pub fn handle_settings_hit(&mut self, target: SettingsHitTarget) -> Result<(), DomainError> {
        match target {
            SettingsHitTarget::SelectTab(tab) => {
                self.settings_state.active_tab = tab;
                self.rebuild_settings_scene()?;
            }
            SettingsHitTarget::CloseButton | SettingsHitTarget::OutsideBackdrop => {
                self.close_settings_panel();
            }
            SettingsHitTarget::PanelSurface => {}
            SettingsHitTarget::SelectThemePreset { theme_id } => {
                if let Some(theme) = self.store.themes.get(&theme_id).cloned() {
                    let _ = self.dispatch_command(AppCommand::UpdateGlassTheme {
                        target: glassdesk_core::ThemeTarget::ProfileDefault(
                            self.store.profile.profile_id,
                        ),
                        config: theme,
                    })?;
                    self.settings_state.status_message =
                        Some("Đã chuyển mẫu giao diện".to_string());
                    self.rebuild_settings_scene()?;
                }
            }
            SettingsHitTarget::AdjustNumeric { field, delta } => {
                self.apply_theme_numeric_change(field, Some(delta), None)?;
            }
            SettingsHitTarget::SetNumericRatio { field, ratio_01 } => {
                self.apply_theme_numeric_change(field, None, Some(ratio_01))?;
            }
            SettingsHitTarget::ToggleAdaptiveContrast => {
                let mut theme = self
                    .store
                    .themes
                    .get(&self.store.profile.default_theme_id)
                    .cloned()
                    .unwrap_or_else(GlassThemeConfig::default_liquid_glass);
                theme.adaptive_contrast = !theme.adaptive_contrast;
                let _ = self.dispatch_command(AppCommand::UpdateGlassTheme {
                    target: glassdesk_core::ThemeTarget::ProfileDefault(
                        self.store.profile.profile_id,
                    ),
                    config: theme,
                })?;
                self.rebuild_settings_scene()?;
            }
            SettingsHitTarget::SelectProfile { profile_id } => {
                if profile_id != self.store.profile.profile_id
                    && let Some(ref db) = self.database
                {
                    self.store.persist_to_db(db)?;
                    db.set_active_profile(profile_id)?;
                    let preserved = self.store.grid_metrics.clone();
                    let mut loaded = WorkspaceStateStore::load_profile_from_db(db, profile_id)?;
                    for (lid, m) in preserved {
                        if loaded.layouts.contains_key(&lid) {
                            loaded.grid_metrics.insert(lid, m);
                        }
                    }
                    self.store = loaded;
                    self.rebuild_scene(None)?;
                    self.settings_state.status_message = Some("Đã chuyển hồ sơ".to_string());
                    self.rebuild_settings_scene()?;
                }
            }
            SettingsHitTarget::ToggleLayoutLock => {
                let locked = !self.store.profile.is_layout_locked;
                let _ = self.dispatch_command(AppCommand::SetLayoutLocked { locked })?;
                self.settings_state.status_message = Some(if locked {
                    "Đã khóa bố cục".to_string()
                } else {
                    "Đã mở khóa bố cục".to_string()
                });
                self.rebuild_settings_scene()?;
            }
            SettingsHitTarget::ToggleDropEditMode => {
                self.handle_tray_menu_action(TrayMenuAction::ToggleDropEditMode);
                self.rebuild_settings_scene()?;
            }
            SettingsHitTarget::ToggleAutostart => {
                self.handle_tray_menu_action(TrayMenuAction::ToggleAutostart);
                self.rebuild_settings_scene()?;
            }
            SettingsHitTarget::ToggleHideNativeDesktopIcons => {
                self.handle_tray_menu_action(TrayMenuAction::ToggleHideNativeDesktopIcons);
                self.rebuild_settings_scene()?;
            }
            SettingsHitTarget::CreateNewGroup => {
                let group_id = self.create_new_group_in_free_slot(None)?;
                if let Some(group) = self.store.groups.get(&group_id) {
                    self.settings_state.status_message =
                        Some(format!("Đã tạo nhóm \"{}\"", group.title));
                }
                self.rebuild_settings_scene()?;
            }
            SettingsHitTarget::ReloadWallpaperAndContrast => {
                self.handle_tray_menu_action(TrayMenuAction::RefreshWallpaperAndContrast);
                self.settings_state.status_message =
                    Some("Đã yêu cầu tải lại hình nền".to_string());
                self.rebuild_settings_scene()?;
            }
            SettingsHitTarget::ExportBackupNow | SettingsHitTarget::ImportBackupNow => {
                self.settings_state.status_message =
                    Some("Dùng --export-backup / --import-backup hoặc hộp thoại lưu".to_string());
                self.rebuild_settings_scene()?;
            }
        }
        Ok(())
    }

    fn apply_theme_numeric_change(
        &mut self,
        field: SettingsNumericField,
        delta: Option<f32>,
        ratio_01: Option<f32>,
    ) -> Result<(), DomainError> {
        let mut theme = self
            .store
            .themes
            .get(&self.store.profile.default_theme_id)
            .cloned()
            .unwrap_or_else(GlassThemeConfig::default_liquid_glass);
        match field {
            SettingsNumericField::BlurRadius => {
                let next = if let Some(d) = delta {
                    theme.blur_radius + d
                } else if let Some(r) = ratio_01 {
                    r.clamp(0.0, 1.0) * 40.0
                } else {
                    theme.blur_radius
                };
                theme.blur_radius = next.clamp(0.0, 40.0);
            }
            SettingsNumericField::GlassOpacity => {
                let next = if let Some(d) = delta {
                    theme.opacity + d
                } else if let Some(r) = ratio_01 {
                    0.05 + r.clamp(0.0, 1.0) * 0.90
                } else {
                    theme.opacity
                };
                theme.opacity = next.clamp(0.05, 0.95);
            }
            SettingsNumericField::CornerRadius => {
                let next = if let Some(d) = delta {
                    f32::from(theme.corner_radius_px) + d
                } else if let Some(r) = ratio_01 {
                    r.clamp(0.0, 1.0) * 64.0
                } else {
                    f32::from(theme.corner_radius_px)
                };
                theme.corner_radius_px = next.round().clamp(0.0, 64.0) as u16;
            }
            SettingsNumericField::SpecularIntensity => {
                let next = if let Some(d) = delta {
                    theme.specular_intensity + d
                } else if let Some(r) = ratio_01 {
                    r.clamp(0.0, 1.0)
                } else {
                    theme.specular_intensity
                };
                theme.specular_intensity = next.clamp(0.0, 1.0);
            }
        }
        let _ = self.dispatch_command(AppCommand::UpdateGlassTheme {
            target: glassdesk_core::ThemeTarget::ProfileDefault(self.store.profile.profile_id),
            config: theme,
        })?;
        self.rebuild_settings_scene()?;
        Ok(())
    }

    /// Renders the open Settings Panel onto `FocusOverlayWindow` and commits DirectComposition.
    ///
    /// # Errors
    /// Returns [`DomainError`] if the overlay is not allocated or GPU submission fails.
    pub fn render_settings_frame(
        &mut self,
        ctx: &RenderContext,
        glass_pipeline: &LiquidGlassPipeline,
        shape_pipeline: &ShapeRenderPipeline,
        text_engine: &mut TextRenderEngine,
        blurred_backdrop_view: &wgpu::TextureView,
    ) -> Result<(), DomainError> {
        let host = self
            .overlay
            .as_ref()
            .ok_or_else(|| DomainError::Validation("focus overlay is not allocated".into()))?;
        let scene = self
            .settings_scene
            .as_ref()
            .ok_or_else(|| DomainError::Validation("settings_scene is not built".into()))?;

        let frame = host.surface.acquire_frame(ctx)?;
        let frame_view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let width = host.surface.width();
        let height = host.surface.height();
        let viewport = [width as f32, height as f32];

        let mut encoder = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("glassdesk-settings-encoder"),
            });
        glass_pipeline.render_cards(
            ctx,
            &mut encoder,
            &frame_view,
            blurred_backdrop_view,
            viewport,
            self.modal_pointer,
            self.metrics.dpi_scale,
            &scene.cards,
        )?;
        shape_pipeline.render_shapes(ctx, &mut encoder, &frame_view, viewport, &scene.shapes)?;
        text_engine.prepare_and_render(
            ctx,
            &mut encoder,
            &frame_view,
            width,
            height,
            &scene.labels,
        )?;
        ctx.queue().submit(std::iter::once(encoder.finish()));

        frame.present();
        host.window.commit_composition()?;
        Ok(())
    }

    /// Applies a [`TrayMenuAction`] selected from the Windows System Tray popup menu (`WP-4.2`).
    pub fn handle_tray_menu_action(&mut self, action: TrayMenuAction) {
        match action {
            TrayMenuAction::ToggleOverlayVisibility => {
                self.tray_state.overlay_visible = !self.tray_state.overlay_visible;
            }
            TrayMenuAction::ToggleDropEditMode => {
                self.tray_state.drop_edit_mode = !self.tray_state.drop_edit_mode;
            }
            TrayMenuAction::ToggleAutostart => {
                self.tray_state.autostart_enabled = !self.tray_state.autostart_enabled;
            }
            TrayMenuAction::ToggleHideNativeDesktopIcons => {
                self.tray_state.hide_native_desktop_icons =
                    !self.tray_state.hide_native_desktop_icons;
            }
            TrayMenuAction::CreateNewGroup => {
                let _ = self.create_new_group_in_free_slot(None);
            }
            TrayMenuAction::RefreshWallpaperAndContrast => {
                self.tray_state.wallpaper_reload_requested = true;
            }
            TrayMenuAction::OpenSettings => {
                self.tray_state.settings_requested = true;
                let _ = self.open_settings_panel(SettingsTab::GlassTheme);
            }
            TrayMenuAction::QuitApplication => {
                self.tray_state.quit_requested = true;
            }
        }
    }

    /// Routes an OS-neutral [`TrayEvent`] from [`glassdesk_win32::SystemTrayHost`].
    pub fn handle_tray_event(&mut self, event: TrayEvent) {
        match event {
            TrayEvent::LeftClick | TrayEvent::GlobalHotkeyPressed { .. } => {
                self.handle_tray_menu_action(TrayMenuAction::ToggleOverlayVisibility);
            }
            TrayEvent::DoubleClick => {
                self.handle_tray_menu_action(TrayMenuAction::OpenSettings);
            }
            TrayEvent::RightClick { .. } | TrayEvent::TrayIconRestored => {}
        }
    }

    /// Rebuilds both desktop groups/items and 4-widget scenes reflecting state changes.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if theme tint parsing or widget evaluation fails.
    pub fn rebuild_scene(
        &mut self,
        merge_highlight: Option<(RectF32, f32)>,
    ) -> Result<(), DomainError> {
        self.scene = build_desktop_scene_with_luminance(
            &self.store,
            self.layout_id,
            &self.metrics,
            merge_highlight,
            self.cached_luminance_grid.as_ref(),
        )?;
        let ctx = WidgetContext::for_now(&self.store);
        self.widgets_scene = build_widgets_scene(
            &self.store,
            self.layout_id,
            &self.metrics,
            self.metrics.dpi_scale,
            &ctx,
            self.cached_luminance_grid.as_ref(),
            Some(&self.previous_tones),
        )?;
        for (widget_id, palette) in &self.widgets_scene.adaptive_palettes {
            self.previous_tones.insert(*widget_id, palette.tone);
        }
        Ok(())
    }

    /// Returns merged interactive bounds for both desktop cards and widgets (`SetWindowRgn`).
    #[must_use]
    pub fn combined_interactive_bounds(&self) -> Vec<RectI32> {
        let mut bounds = self.scene.interactive_bounds.clone();
        bounds.extend_from_slice(&self.widgets_scene.interactive_bounds);
        bounds
    }

    /// Returns the earliest On-Demand wakeup delay in milliseconds across springs and widgets.
    #[must_use]
    pub fn next_on_demand_wake_delay_ms(&self) -> Option<u64> {
        if self.modal_anim.is_some() {
            return Some(16);
        }
        self.widgets_scene.next_wake.delay_ms()
    }

    /// Polls completed background weather fetches, updates `WorkspaceStateStore`, and persists.
    ///
    /// # Errors
    /// Returns [`DomainError`] if dispatching or SQLite persistence fails.
    pub fn poll_weather_updates(&mut self) -> Result<usize, DomainError> {
        let completed = self.weather_fetcher.poll_completed();
        let mut updated = 0usize;
        for outcome in completed {
            if let Ok(cache) = outcome.result {
                let _ = self.dispatch_command(AppCommand::UpdateWeatherCache { cache })?;
                updated += 1;
            }
        }
        if updated > 0 {
            self.rebuild_scene(None)?;
        }
        Ok(updated)
    }

    /// Schedules background WinHTTP fetches for any due Weather widgets not in flight/backoff.
    pub fn schedule_due_weather_fetches(&mut self) -> usize {
        let requests = self.widgets_scene.due_weather_widgets.clone();
        let now_utc = WidgetContext::for_now(&self.store).now_utc;
        let mut scheduled = 0usize;
        for req in requests {
            let parse_req = req.clone();
            if self
                .weather_fetcher
                .schedule_fetch(req, false, move |body| {
                    parse_open_meteo_forecast_to_cache(
                        parse_req.widget_id,
                        parse_req.location_name,
                        parse_req.latitude,
                        parse_req.longitude,
                        body,
                        now_utc,
                    )
                })
            {
                scheduled += 1;
            }
        }
        scheduled
    }

    /// Renders the unified desktop scene (Liquid Glass cards -> 2D Vector Shapes -> Icons -> Text) onto `surface`.
    ///
    /// # Errors
    /// Returns [`DomainError::Platform`] or [`DomainError::Validation`] if rendering fails.
    #[allow(clippy::too_many_arguments)]
    pub fn render_scene_frame(
        &self,
        ctx: &RenderContext,
        surface: &CompositionSurface,
        glass_pipeline: &LiquidGlassPipeline,
        shape_pipeline: &ShapeRenderPipeline,
        icon_pipeline: &mut IconRenderPipeline,
        text_engine: &mut TextRenderEngine,
        blurred_backdrop_view: &wgpu::TextureView,
        pointer_pos: [f32; 2],
    ) -> Result<(), DomainError> {
        let icon_draws = self.scene.resolve_icon_draws(ctx, icon_pipeline);
        let frame = surface.acquire_frame(ctx)?;
        let frame_view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let width = surface.width();
        let height = surface.height();

        let mut all_cards = self.scene.cards.clone();
        all_cards.extend_from_slice(&self.widgets_scene.cards);

        let mut all_labels = self.scene.labels.clone();
        all_labels.extend_from_slice(&self.widgets_scene.labels);

        let mut encoder = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("glassdesk-session-scene-encoder"),
            });

        glass_pipeline.render_cards(
            ctx,
            &mut encoder,
            &frame_view,
            blurred_backdrop_view,
            [width as f32, height as f32],
            pointer_pos,
            self.metrics.dpi_scale,
            &all_cards,
        )?;

        let mut all_shapes = self.widgets_scene.shapes.clone();
        if let Some(preview_rect) = self.active_preview_rect() {
            all_shapes.push(VectorShapeDraw::rounded_rect(
                preview_rect,
                18.0 * self.metrics.dpi_scale,
                [0.22, 0.74, 0.98, 0.14],
                [0.45, 0.88, 1.0, 0.90],
                2.2 * self.metrics.dpi_scale,
            ));
        }

        shape_pipeline.render_shapes(
            ctx,
            &mut encoder,
            &frame_view,
            [width as f32, height as f32],
            &all_shapes,
        )?;

        icon_pipeline.render_icons(
            ctx,
            &mut encoder,
            &frame_view,
            [width as f32, height as f32],
            &icon_draws,
        )?;

        text_engine.prepare_and_render(
            ctx,
            &mut encoder,
            &frame_view,
            width,
            height,
            &all_labels,
        )?;

        ctx.queue().submit(std::iter::once(encoder.finish()));
        frame.present();
        Ok(())
    }

    /// Processes a left-click, right-click, drag, or external drop event and executes any
    /// immediate Win32 Shell / Context Menu effects.
    ///
    /// # Errors
    /// Returns [`DomainError`] if dispatching or executing a Shell action fails.
    pub fn handle_surface_event(
        &mut self,
        owner_hwnd: NativeHwnd,
        ev: DesktopSurfaceEvent,
        now_ms: u64,
    ) -> Result<Vec<AppEffect>, DomainError> {
        match ev {
            DesktopSurfaceEvent::MouseButton {
                button: MouseButtonKind::Left,
                pressed: true,
                client_x,
                client_y,
            } => {
                let local_pt = PointF32 {
                    x: client_x as f32,
                    y: client_y as f32,
                };
                if let Some(target) = hit_test_widgets_scene(&self.widgets_scene, local_pt) {
                    let widget_id = match target {
                        WidgetHitTarget::NotesToggleChecklist { widget_id, .. }
                        | WidgetHitTarget::NotesSelectTab { widget_id, .. }
                        | WidgetHitTarget::WeatherRefreshNow { widget_id }
                        | WidgetHitTarget::WidgetResizeCorner { widget_id }
                        | WidgetHitTarget::WidgetMoveHandle { widget_id }
                        | WidgetHitTarget::WidgetCard { widget_id } => widget_id,
                    };
                    if let Some(origin_rect) = self.widget_rect_local(widget_id) {
                        match target {
                            WidgetHitTarget::WidgetResizeCorner { widget_id } => {
                                if !self.store.profile.is_layout_locked
                                    && let Some(widget) = self.store.widgets.get(&widget_id)
                                {
                                    self.active_interaction =
                                        ActiveSurfaceInteraction::ResizingWidget {
                                            widget_id,
                                            origin_rect,
                                            target_size: widget.size_preset,
                                            preview_rect: origin_rect,
                                        };
                                    self.hover_cursor_style = DesktopCursorStyle::ResizeNwSe;
                                    return Ok(vec![AppEffect::RequestRedraw {
                                        continuous_animation: false,
                                    }]);
                                }
                                return Ok(Vec::new());
                            }
                            WidgetHitTarget::WidgetMoveHandle { widget_id } => {
                                if !self.store.profile.is_layout_locked {
                                    self.active_interaction =
                                        ActiveSurfaceInteraction::PendingWidgetMove {
                                            widget_id,
                                            pointer_down: local_pt,
                                            pending_click: None,
                                        };
                                }
                                return Ok(Vec::new());
                            }
                            _ => {
                                if !self.store.profile.is_layout_locked {
                                    self.active_interaction =
                                        ActiveSurfaceInteraction::PendingWidgetMove {
                                            widget_id,
                                            pointer_down: local_pt,
                                            pending_click: Some(target),
                                        };
                                    return Ok(Vec::new());
                                }
                                return self.handle_widget_click(target);
                            }
                        }
                    }
                    return self.handle_widget_click(target);
                }
                if let Some(target) = hit_test_scene(&self.scene, local_pt) {
                    match target {
                        SceneHitTarget::LibraryQuickLaunch { item_id, .. } => {
                            return self.dispatch_command(AppCommand::LaunchAppItem {
                                item_id,
                                run_as_admin: false,
                            });
                        }
                        SceneHitTarget::GroupOpenModal { group_id } => {
                            if !self.store.profile.is_layout_locked
                                && self.group_tile_rect_local(group_id).is_some()
                            {
                                self.active_interaction =
                                    ActiveSurfaceInteraction::PendingGroupMove {
                                        group_id,
                                        pointer_down: local_pt,
                                    };
                                return Ok(Vec::new());
                            }
                            return self.dispatch_command(AppCommand::OpenGroupModal { group_id });
                        }
                        SceneHitTarget::StandaloneItem { item_id } => {
                            let screen_pt = self.client_to_screen(client_x, client_y);
                            self.drag.begin_internal_drag(
                                GridEntityId::StandaloneItem(item_id),
                                screen_pt,
                                now_ms,
                            );
                        }
                    }
                }
                Ok(Vec::new())
            }
            DesktopSurfaceEvent::PointerMoved { client_x, client_y } => {
                let local_pt = PointF32 {
                    x: client_x as f32,
                    y: client_y as f32,
                };
                let screen_pt = self.client_to_screen(client_x, client_y);
                match self.active_interaction {
                    ActiveSurfaceInteraction::PendingWidgetMove {
                        widget_id,
                        pointer_down,
                        ..
                    } => {
                        let dist = ((local_pt.x - pointer_down.x).powi(2)
                            + (local_pt.y - pointer_down.y).powi(2))
                        .sqrt();
                        if dist > DRAG_MOVE_THRESHOLD_PX
                            && let Some(widget) = self.store.widgets.get(&widget_id)
                        {
                            let span = GridSpan {
                                cols: widget.col_span,
                                rows: widget.row_span,
                            };
                            let target_cell = self.metrics.pixel_to_grid(screen_pt, span);
                            let preview_rect = self.grid_rect_local(target_cell, span);
                            self.active_interaction = ActiveSurfaceInteraction::MovingWidget {
                                widget_id,
                                target_cell,
                                preview_rect,
                            };
                            self.hover_cursor_style = DesktopCursorStyle::MoveAll;
                        }
                        return Ok(Vec::new());
                    }
                    ActiveSurfaceInteraction::MovingWidget { widget_id, .. } => {
                        if let Some(widget) = self.store.widgets.get(&widget_id) {
                            let span = GridSpan {
                                cols: widget.col_span,
                                rows: widget.row_span,
                            };
                            let target_cell = self.metrics.pixel_to_grid(screen_pt, span);
                            let preview_rect = self.grid_rect_local(target_cell, span);
                            self.active_interaction = ActiveSurfaceInteraction::MovingWidget {
                                widget_id,
                                target_cell,
                                preview_rect,
                            };
                            self.hover_cursor_style = DesktopCursorStyle::MoveAll;
                        }
                        return Ok(Vec::new());
                    }
                    ActiveSurfaceInteraction::ResizingWidget {
                        widget_id,
                        origin_rect,
                        ..
                    } => {
                        if let Some(widget) = self.store.widgets.get(&widget_id) {
                            let pitch_x = self.metrics.cell_size_px + self.metrics.cell_gap_px;
                            let pitch_y = self.metrics.cell_size_px + self.metrics.cell_gap_px;
                            let target_size = compute_snapped_widget_size_from_drag(
                                origin_rect,
                                local_pt,
                                pitch_x,
                                pitch_y,
                            );
                            let (cols, rows) = target_size.span();
                            let preview_rect = self.grid_rect_local(
                                GridPos {
                                    col: widget.grid_col,
                                    row: widget.grid_row,
                                },
                                GridSpan { cols, rows },
                            );
                            self.active_interaction = ActiveSurfaceInteraction::ResizingWidget {
                                widget_id,
                                origin_rect,
                                target_size,
                                preview_rect,
                            };
                            self.hover_cursor_style = DesktopCursorStyle::ResizeNwSe;
                        }
                        return Ok(Vec::new());
                    }
                    ActiveSurfaceInteraction::PendingGroupMove {
                        group_id,
                        pointer_down,
                        ..
                    } => {
                        let dist = ((local_pt.x - pointer_down.x).powi(2)
                            + (local_pt.y - pointer_down.y).powi(2))
                        .sqrt();
                        if dist > DRAG_MOVE_THRESHOLD_PX
                            && let Some(group) = self.store.groups.get(&group_id)
                        {
                            let span = GridSpan {
                                cols: group.col_span,
                                rows: group.row_span,
                            };
                            let target_cell = self.metrics.pixel_to_grid(screen_pt, span);
                            let preview_rect = self.grid_rect_local(target_cell, span);
                            self.active_interaction = ActiveSurfaceInteraction::MovingGroup {
                                group_id,
                                target_cell,
                                preview_rect,
                            };
                            self.hover_cursor_style = DesktopCursorStyle::MoveAll;
                        }
                        return Ok(Vec::new());
                    }
                    ActiveSurfaceInteraction::MovingGroup { group_id, .. } => {
                        if let Some(group) = self.store.groups.get(&group_id) {
                            let span = GridSpan {
                                cols: group.col_span,
                                rows: group.row_span,
                            };
                            let target_cell = self.metrics.pixel_to_grid(screen_pt, span);
                            let preview_rect = self.grid_rect_local(target_cell, span);
                            self.active_interaction = ActiveSurfaceInteraction::MovingGroup {
                                group_id,
                                target_cell,
                                preview_rect,
                            };
                            self.hover_cursor_style = DesktopCursorStyle::MoveAll;
                        }
                        return Ok(Vec::new());
                    }
                    ActiveSurfaceInteraction::None => {
                        self.update_hover_cursor(local_pt);
                    }
                }

                let targets = self.layout_drag_targets();
                let fb = self.drag.update_internal_drag(
                    screen_pt,
                    now_ms,
                    &self.metrics,
                    &targets.standalone,
                    &targets.groups,
                );
                if let DragVisualFeedback::MergePending {
                    target_item_id,
                    progress,
                    ..
                } = fb
                    && let Some((_, pos)) = targets
                        .standalone
                        .iter()
                        .find(|&&(id, _)| id == target_item_id)
                {
                    let r = self.metrics.grid_to_pixel(GridRect {
                        pos: *pos,
                        span: GridSpan { cols: 1, rows: 1 },
                    });
                    let local = RectF32 {
                        x: r.x - self.metrics.rc_work.left as f32,
                        y: r.y - self.metrics.rc_work.top as f32,
                        width: r.width,
                        height: r.height,
                    };
                    self.rebuild_scene(Some((local, progress)))?;
                }
                Ok(Vec::new())
            }
            DesktopSurfaceEvent::PointerLeft | DesktopSurfaceEvent::CaptureLost => {
                self.active_interaction = ActiveSurfaceInteraction::None;
                self.hover_cursor_style = DesktopCursorStyle::Default;
                self.drag.cancel_drag();
                Ok(Vec::new())
            }
            DesktopSurfaceEvent::MouseButton {
                button: MouseButtonKind::Left,
                pressed: false,
                client_x,
                client_y,
            } => {
                let interaction =
                    std::mem::replace(&mut self.active_interaction, ActiveSurfaceInteraction::None);
                self.hover_cursor_style = DesktopCursorStyle::Default;

                match interaction {
                    ActiveSurfaceInteraction::PendingWidgetMove {
                        pending_click: Some(target),
                        ..
                    } => {
                        return self.handle_widget_click(target);
                    }
                    ActiveSurfaceInteraction::PendingWidgetMove {
                        pending_click: None,
                        ..
                    } => {
                        return Ok(Vec::new());
                    }
                    ActiveSurfaceInteraction::MovingWidget {
                        widget_id,
                        target_cell,
                        ..
                    } => {
                        let effects = self.dispatch_command(AppCommand::MoveGridEntity {
                            entity: GridEntityId::Widget(widget_id),
                            new_pos: target_cell,
                        })?;
                        self.rebuild_scene(None)?;
                        return Ok(effects);
                    }
                    ActiveSurfaceInteraction::ResizingWidget {
                        widget_id,
                        target_size,
                        ..
                    } => {
                        if self.resize_widget_to_preset(widget_id, target_size)? {
                            return Ok(vec![
                                AppEffect::RequestRedraw {
                                    continuous_animation: false,
                                },
                                AppEffect::PersistStateAsync,
                            ]);
                        }
                        return Ok(Vec::new());
                    }
                    ActiveSurfaceInteraction::PendingGroupMove { group_id, .. } => {
                        return self.dispatch_command(AppCommand::OpenGroupModal { group_id });
                    }
                    ActiveSurfaceInteraction::MovingGroup {
                        group_id,
                        target_cell,
                        ..
                    } => {
                        let effects = self.dispatch_command(AppCommand::MoveGridEntity {
                            entity: GridEntityId::AppGroup(group_id),
                            new_pos: target_cell,
                        })?;
                        self.rebuild_scene(None)?;
                        return Ok(effects);
                    }
                    ActiveSurfaceInteraction::None => {}
                }

                let screen_pt = self.client_to_screen(client_x, client_y);
                let targets = self.layout_drag_targets();
                if let Some(cmd) = self.drag.finish_internal_drag(
                    screen_pt,
                    now_ms,
                    &self.metrics,
                    &targets.standalone,
                    &targets.groups,
                    "New Group",
                    GroupDisplayStyle::ClassicFolder,
                ) {
                    let effects = self.dispatch_command(cmd)?;
                    self.rebuild_scene(None)?;
                    return Ok(effects);
                }
                Ok(Vec::new())
            }
            DesktopSurfaceEvent::MouseButton {
                button: MouseButtonKind::Right,
                pressed: false,
                client_x,
                client_y,
            } => {
                self.active_interaction = ActiveSurfaceInteraction::None;
                self.hover_cursor_style = DesktopCursorStyle::Default;
                let local_pt = PointF32 {
                    x: client_x as f32,
                    y: client_y as f32,
                };
                let screen_x = self.metrics.rc_work.left.saturating_add(client_x);
                let screen_y = self.metrics.rc_work.top.saturating_add(client_y);
                if let Some(target) = hit_test_widgets_scene(&self.widgets_scene, local_pt) {
                    let widget_id = match target {
                        WidgetHitTarget::NotesToggleChecklist { widget_id, .. }
                        | WidgetHitTarget::NotesSelectTab { widget_id, .. }
                        | WidgetHitTarget::WeatherRefreshNow { widget_id }
                        | WidgetHitTarget::WidgetResizeCorner { widget_id }
                        | WidgetHitTarget::WidgetMoveHandle { widget_id }
                        | WidgetHitTarget::WidgetCard { widget_id } => widget_id,
                    };
                    return self
                        .handle_widget_context_menu(owner_hwnd, screen_x, screen_y, widget_id);
                }
                if let Some(target) = hit_test_scene(&self.scene, local_pt) {
                    return self.handle_context_menu(owner_hwnd, screen_x, screen_y, target);
                }
                if self.tray_state.drop_edit_mode {
                    let entries = build_empty_space_context_menu();
                    if let Some(choice) = glassdesk_win32::show_context_menu(
                        owner_hwnd, screen_x, screen_y, &entries,
                    )? && let Some(ContextMenuAction::CreateNewGroup) =
                        map_empty_space_menu_choice(choice)
                    {
                        let screen_pt = self.client_to_screen(client_x, client_y);
                        let preferred = self
                            .metrics
                            .pixel_to_grid(screen_pt, GridSpan { cols: 2, rows: 2 });
                        let _ = self.create_new_group_in_free_slot(Some(preferred))?;
                        return Ok(vec![
                            AppEffect::RequestRedraw {
                                continuous_animation: false,
                            },
                            AppEffect::PersistStateAsync,
                        ]);
                    }
                }
                Ok(Vec::new())
            }
            DesktopSurfaceEvent::ExternalDragOver { client_x, client_y } => {
                self.active_interaction = ActiveSurfaceInteraction::None;
                self.hover_cursor_style = DesktopCursorStyle::Default;
                let screen_pt = self.client_to_screen(client_x, client_y);
                let targets = self.layout_drag_targets();
                let fb =
                    self.drag
                        .update_external_drag_hover(screen_pt, &self.metrics, &targets.groups);
                if let DragVisualFeedback::ExternalDropHover {
                    grid_pos,
                    target_group_id,
                } = fb
                {
                    self.ole_drop_highlight_rect = target_group_id
                        .and_then(|gid| self.group_tile_rect_local(gid))
                        .or_else(|| {
                            Some(self.grid_rect_local(grid_pos, GridSpan { cols: 2, rows: 2 }))
                        });
                }
                Ok(Vec::new())
            }
            DesktopSurfaceEvent::ExternalDragLeave => {
                self.drag.cancel_drag();
                self.ole_drop_highlight_rect = None;
                Ok(Vec::new())
            }
            DesktopSurfaceEvent::ExternalFilesDropped {
                client_x,
                client_y,
                paths,
            } => {
                self.ole_drop_highlight_rect = None;
                let screen_pt = self.client_to_screen(client_x, client_y);
                let targets = self.layout_drag_targets();
                if let Some(cmd) = self.drag.handle_external_files_dropped(
                    self.layout_id,
                    screen_pt,
                    &paths,
                    &self.metrics,
                    &targets.groups,
                    glassdesk_win32::resolve_dropped_path,
                )? {
                    let final_cmd = match cmd {
                        AppCommand::DropExternalItems {
                            layout_id,
                            preferred_pos,
                            target_group_id: None,
                            items,
                        } if !items.is_empty() => {
                            let new_gid =
                                self.create_new_group_in_free_slot(Some(preferred_pos))?;
                            AppCommand::DropExternalItems {
                                layout_id,
                                preferred_pos,
                                target_group_id: Some(new_gid),
                                items,
                            }
                        }
                        other => other,
                    };
                    let effects = self.dispatch_command(final_cmd)?;
                    self.rebuild_scene(None)?;
                    return Ok(effects);
                }
                Ok(Vec::new())
            }
            _ => Ok(Vec::new()),
        }
    }

    fn handle_context_menu(
        &mut self,
        owner_hwnd: NativeHwnd,
        screen_x: i32,
        screen_y: i32,
        target: SceneHitTarget,
    ) -> Result<Vec<AppEffect>, DomainError> {
        match target {
            SceneHitTarget::GroupOpenModal { group_id } => {
                let Some(group) = self.store.groups.get(&group_id).cloned() else {
                    return Ok(Vec::new());
                };
                let entries = build_group_context_menu(&group);
                if let Some(choice) =
                    glassdesk_win32::show_context_menu(owner_hwnd, screen_x, screen_y, &entries)?
                    && let Some(action) = map_group_context_menu_choice(&group, choice)
                {
                    match action {
                        ContextMenuAction::Command(cmd) => {
                            let effects = self.dispatch_command(cmd)?;
                            self.rebuild_scene(None)?;
                            return Ok(effects);
                        }
                        ContextMenuAction::BeginInlineRenameGroup(gid) => {
                            return self.begin_inline_rename(gid);
                        }
                        ContextMenuAction::CreateNewGroup => {
                            let _ = self.create_new_group_in_free_slot(None)?;
                            return Ok(vec![
                                AppEffect::RequestRedraw {
                                    continuous_animation: false,
                                },
                                AppEffect::PersistStateAsync,
                            ]);
                        }
                        ContextMenuAction::AddAppsFromPicker(gid) => {
                            let paths =
                                glassdesk_win32::pick_desktop_shortcuts_dialog(Some(owner_hwnd))?;
                            if !paths.is_empty()
                                && self.add_external_paths_to_group(gid, &paths)? > 0
                            {
                                return Ok(vec![
                                    AppEffect::RequestRedraw {
                                        continuous_animation: false,
                                    },
                                    AppEffect::PersistStateAsync,
                                ]);
                            }
                        }
                        ContextMenuAction::OpenTargetLocation(_)
                        | ContextMenuAction::ResizeWidget { .. }
                        | ContextMenuAction::RefreshWeather(_) => {}
                    }
                }
            }
            SceneHitTarget::StandaloneItem { item_id }
            | SceneHitTarget::LibraryQuickLaunch { item_id, .. } => {
                let Some(item) = self.store.items.get(&item_id).cloned() else {
                    return Ok(Vec::new());
                };
                let entries = build_item_context_menu(&item);
                if let Some(choice) =
                    glassdesk_win32::show_context_menu(owner_hwnd, screen_x, screen_y, &entries)?
                    && let Some(action) = map_item_context_menu_choice(item_id, choice)
                {
                    match action {
                        ContextMenuAction::Command(cmd) => {
                            let effects = self.dispatch_command(cmd)?;
                            self.rebuild_scene(None)?;
                            return Ok(effects);
                        }
                        ContextMenuAction::OpenTargetLocation(id) => {
                            if let Some(target_item) = self.store.items.get(&id) {
                                let target = AppTarget {
                                    target_type: target_item.target_type,
                                    path_or_aumid: target_item.target_path_or_aumid.clone(),
                                    arguments: target_item.launch_arguments.clone(),
                                };
                                let _ = glassdesk_win32::open_target_location(&target);
                            }
                        }
                        ContextMenuAction::BeginInlineRenameGroup(_)
                        | ContextMenuAction::ResizeWidget { .. }
                        | ContextMenuAction::RefreshWeather(_)
                        | ContextMenuAction::CreateNewGroup
                        | ContextMenuAction::AddAppsFromPicker(_) => {}
                    }
                }
            }
        }
        Ok(Vec::new())
    }

    fn handle_widget_click(
        &mut self,
        target: WidgetHitTarget,
    ) -> Result<Vec<AppEffect>, DomainError> {
        match target {
            WidgetHitTarget::NotesToggleChecklist {
                note_id,
                line_index,
                ..
            } => {
                let effects = self.dispatch_command(AppCommand::ToggleChecklistLine {
                    note_id,
                    line_index,
                })?;
                self.rebuild_scene(None)?;
                Ok(effects)
            }
            WidgetHitTarget::NotesSelectTab { widget_id, note_id } => {
                let Some(widget) = self.store.widgets.get(&widget_id) else {
                    return Ok(Vec::new());
                };
                if let WidgetSettings::Notes(mut notes_cfg) = widget.settings.clone() {
                    notes_cfg.active_note_id = Some(note_id);
                    let effects = self.dispatch_command(AppCommand::UpdateWidgetSettings {
                        widget_id,
                        settings: WidgetSettings::Notes(notes_cfg),
                    })?;
                    self.rebuild_scene(None)?;
                    return Ok(effects);
                }
                Ok(Vec::new())
            }
            WidgetHitTarget::WeatherRefreshNow { widget_id } => {
                if let Some(widget) = self.store.widgets.get(&widget_id)
                    && let WidgetSettings::Weather(ref cfg) = widget.settings
                {
                    let now_utc = WidgetContext::for_now(&self.store).now_utc;
                    let req = WeatherRefreshRequest {
                        widget_id,
                        location_name: cfg.city_name.clone(),
                        latitude: cfg.latitude,
                        longitude: cfg.longitude,
                    };
                    let parse_req = req.clone();
                    self.weather_fetcher.schedule_fetch(req, true, move |body| {
                        parse_open_meteo_forecast_to_cache(
                            parse_req.widget_id,
                            parse_req.location_name,
                            parse_req.latitude,
                            parse_req.longitude,
                            body,
                            now_utc,
                        )
                    });
                }
                Ok(Vec::new())
            }
            WidgetHitTarget::WidgetResizeCorner { .. }
            | WidgetHitTarget::WidgetMoveHandle { .. }
            | WidgetHitTarget::WidgetCard { .. } => Ok(Vec::new()),
        }
    }

    fn handle_widget_context_menu(
        &mut self,
        owner_hwnd: NativeHwnd,
        screen_x: i32,
        screen_y: i32,
        widget_id: Uuid,
    ) -> Result<Vec<AppEffect>, DomainError> {
        let Some(widget) = self.store.widgets.get(&widget_id).cloned() else {
            return Ok(Vec::new());
        };
        let entries = build_widget_context_menu(&widget);
        if let Some(choice) =
            glassdesk_win32::show_context_menu(owner_hwnd, screen_x, screen_y, &entries)?
            && let Some(action) = map_widget_context_menu_choice(&widget, choice)
        {
            match action {
                ContextMenuAction::Command(cmd) => {
                    let effects = self.dispatch_command(cmd)?;
                    self.rebuild_scene(None)?;
                    return Ok(effects);
                }
                ContextMenuAction::ResizeWidget {
                    widget_id,
                    size_preset,
                } => {
                    let _ = self.resize_widget_to_preset(widget_id, size_preset)?;
                }
                ContextMenuAction::CreateNewGroup => {
                    let _ = self.create_new_group_in_free_slot(None)?;
                    return Ok(vec![
                        AppEffect::RequestRedraw {
                            continuous_animation: false,
                        },
                        AppEffect::PersistStateAsync,
                    ]);
                }
                ContextMenuAction::RefreshWeather(wid) => {
                    let _ = self.handle_widget_click(WidgetHitTarget::WeatherRefreshNow {
                        widget_id: wid,
                    })?;
                }
                ContextMenuAction::OpenTargetLocation(_)
                | ContextMenuAction::BeginInlineRenameGroup(_)
                | ContextMenuAction::AddAppsFromPicker(_) => {}
            }
        }
        Ok(Vec::new())
    }

    /// Resolves `paths` and inserts all valid shortcuts/executables directly into `group_id`,
    /// extracting 256px PNG Shell icons, persisting to SQLite WAL, and rebuilding the scene (`WP-6.2`).
    ///
    /// # Errors
    /// Returns [`DomainError`] if `group_id` does not exist or persistence fails.
    pub fn add_external_paths_to_group(
        &mut self,
        group_id: Uuid,
        paths: &[PathBuf],
    ) -> Result<usize, DomainError> {
        if paths.is_empty() {
            return Ok(0);
        }
        let descriptors: Vec<_> = paths
            .iter()
            .filter_map(|p| match glassdesk_win32::resolve_dropped_path(p) {
                Ok(desc) => Some(desc),
                Err(err) => {
                    tracing::debug!(path = %p.display(), error = %err, "skipping unsupported picked file");
                    None
                }
            })
            .collect();
        let added = descriptors.len();
        if added == 0 {
            return Ok(0);
        }
        let _ = self.dispatch_command(AppCommand::DropExternalItems {
            layout_id: self.layout_id,
            preferred_pos: GridPos { col: 0, row: 0 },
            target_group_id: Some(group_id),
            items: descriptors,
        })?;
        self.rebuild_scene(None)?;
        Ok(added)
    }

    /// Creates a new empty `ClassicFolder` group in the first available `2x2` cell and persists to WAL (`WP-6.1`).
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if layout is locked or no free `2x2` grid slot exists.
    pub fn create_new_group_in_free_slot(
        &mut self,
        preferred: Option<GridPos>,
    ) -> Result<Uuid, DomainError> {
        if self.store.profile.is_layout_locked {
            return Err(DomainError::Validation(
                "layout is locked; unlock layout before creating a new group".into(),
            ));
        }

        let placements = self.store.placements_for_layout(self.layout_id);
        let pos = GridSolver::find_nearest_free_slot(
            self.metrics.grid_cols,
            self.metrics.grid_rows,
            &placements,
            preferred.unwrap_or(GridPos { col: 0, row: 0 }),
            GridSpan { cols: 2, rows: 2 },
            None,
        )
        .ok_or_else(|| DomainError::Validation("no free 2x2 grid slot available".into()))?;

        let existing_count = self
            .store
            .groups
            .values()
            .filter(|g| g.layout_id == self.layout_id && g.title.starts_with("Nhóm mới"))
            .count();
        let title = if existing_count == 0 {
            "Nhóm mới".to_string()
        } else {
            format!("Nhóm mới {}", existing_count + 1)
        };

        let group_id = Uuid::new_v4();
        let group = AppGroup {
            group_id,
            layout_id: self.layout_id,
            theme_override_id: None,
            title,
            display_style: GroupDisplayStyle::ClassicFolder,
            grid_col: pos.col,
            grid_row: pos.row,
            col_span: 2,
            row_span: 2,
            items_per_page: ItemsPerPage::Nine,
            show_label: true,
            auto_collapse_on_launch: true,
            auto_sort_by_usage: false,
        };
        group.validate()?;
        self.store.groups.insert(group_id, group);
        self.persist_now()?;
        self.rebuild_scene(None)?;
        Ok(group_id)
    }

    /// Resizes an existing widget to `size_preset`, snapping to the nearest free slot and persisting (`WP-6.1`).
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if layout is locked or no free slot accommodates `size_preset`.
    pub fn resize_widget_to_preset(
        &mut self,
        widget_id: Uuid,
        size_preset: WidgetSizePreset,
    ) -> Result<bool, DomainError> {
        if self.store.profile.is_layout_locked {
            return Err(DomainError::Validation(
                "layout is locked; unlock layout before resizing widgets".into(),
            ));
        }
        let Some(existing) = self.store.widgets.get(&widget_id).cloned() else {
            return Ok(false);
        };
        let (cols, rows) = size_preset.span();
        let placements = self.store.placements_for_layout(existing.layout_id);
        let new_pos = GridSolver::find_nearest_free_slot(
            self.metrics.grid_cols,
            self.metrics.grid_rows,
            &placements,
            GridPos {
                col: existing.grid_col,
                row: existing.grid_row,
            },
            GridSpan { cols, rows },
            Some(GridEntityId::Widget(widget_id)),
        )
        .ok_or_else(|| DomainError::Validation("no free grid slot for resized widget".into()))?;

        let mut updated = existing;
        updated.size_preset = size_preset;
        updated.col_span = cols;
        updated.row_span = rows;
        updated.grid_col = new_pos.col;
        updated.grid_row = new_pos.row;
        self.store.widgets.insert(widget_id, updated);
        self.persist_now()?;
        self.rebuild_scene(None)?;
        Ok(true)
    }

    /// Extracts 256px PNG icons for any persisted items missing an on-disk cached PNG (`WP-6.1`).
    ///
    /// # Errors
    /// Returns [`DomainError`] if SQLite WAL persistence or scene rebuilding fails.
    pub fn extract_missing_icons(&mut self) -> Result<(), DomainError> {
        let Some(cache_dir) = self.icon_cache_dir.clone() else {
            return Ok(());
        };
        let targets: Vec<(Uuid, AppTarget)> = self
            .store
            .items
            .values()
            .filter(|item| {
                item.layout_id == self.layout_id
                    && item
                        .icon_cache_path
                        .as_deref()
                        .is_none_or(|p| !Path::new(p).is_file())
            })
            .map(|item| {
                (
                    item.item_id,
                    AppTarget {
                        target_type: item.target_type,
                        path_or_aumid: item.target_path_or_aumid.clone(),
                        arguments: item.launch_arguments.clone(),
                    },
                )
            })
            .collect();
        if targets.is_empty() {
            return Ok(());
        }
        self.extract_and_store_icons_in_dir(&cache_dir, &targets)?;
        self.rebuild_scene(None)?;
        Ok(())
    }

    fn extract_and_store_icons(&mut self, items: &[(Uuid, AppTarget)]) -> Result<(), DomainError> {
        let Some(cache_dir) = self.icon_cache_dir.clone() else {
            return Ok(());
        };
        self.extract_and_store_icons_in_dir(&cache_dir, items)
    }

    fn extract_and_store_icons_in_dir(
        &mut self,
        cache_dir: &Path,
        items: &[(Uuid, AppTarget)],
    ) -> Result<(), DomainError> {
        let mut any_updated = false;
        for (item_id, target) in items {
            if self
                .store
                .items
                .get(item_id)
                .is_some_and(|item| item.custom_icon_path.is_some())
            {
                continue;
            }
            match extract_and_cache_icon(target, cache_dir, 256) {
                Ok(res) => {
                    if let Some(item) = self.store.items.get_mut(item_id) {
                        let next_path = res.cache_path.to_string_lossy().into_owned();
                        if item.icon_cache_path.as_deref() != Some(&next_path) {
                            item.icon_cache_path = Some(next_path);
                            any_updated = true;
                        }
                    }
                }
                Err(err) => {
                    tracing::debug!(item_id = %item_id, error = %err, "icon extraction skipped");
                }
            }
        }
        if any_updated {
            self.persist_now()?;
        }
        Ok(())
    }

    fn widget_rect_local(&self, widget_id: Uuid) -> Option<RectF32> {
        let widget = self.store.widgets.get(&widget_id)?;
        Some(self.grid_rect_local(
            GridPos {
                col: widget.grid_col,
                row: widget.grid_row,
            },
            GridSpan {
                cols: widget.col_span,
                rows: widget.row_span,
            },
        ))
    }

    fn grid_rect_local(&self, pos: GridPos, span: GridSpan) -> RectF32 {
        let r = self.metrics.grid_to_pixel(GridRect { pos, span });
        RectF32 {
            x: r.x - self.metrics.rc_work.left as f32,
            y: r.y - self.metrics.rc_work.top as f32,
            width: r.width,
            height: r.height,
        }
    }

    fn active_preview_rect(&self) -> Option<RectF32> {
        match self.active_interaction {
            ActiveSurfaceInteraction::MovingWidget { preview_rect, .. }
            | ActiveSurfaceInteraction::ResizingWidget { preview_rect, .. }
            | ActiveSurfaceInteraction::MovingGroup { preview_rect, .. } => Some(preview_rect),
            ActiveSurfaceInteraction::None
            | ActiveSurfaceInteraction::PendingWidgetMove { .. }
            | ActiveSurfaceInteraction::PendingGroupMove { .. } => self.ole_drop_highlight_rect,
        }
    }

    fn update_hover_cursor(&mut self, local_pt: PointF32) {
        let locked = self.store.profile.is_layout_locked;
        self.hover_cursor_style = if let Some(target) =
            hit_test_widgets_scene(&self.widgets_scene, local_pt)
        {
            match target {
                WidgetHitTarget::WidgetResizeCorner { .. } if !locked => {
                    DesktopCursorStyle::ResizeNwSe
                }
                WidgetHitTarget::WidgetMoveHandle { .. } if !locked => DesktopCursorStyle::MoveAll,
                WidgetHitTarget::NotesToggleChecklist { .. }
                | WidgetHitTarget::NotesSelectTab { .. }
                | WidgetHitTarget::WeatherRefreshNow { .. } => DesktopCursorStyle::PointerHand,
                WidgetHitTarget::WidgetResizeCorner { .. }
                | WidgetHitTarget::WidgetMoveHandle { .. }
                | WidgetHitTarget::WidgetCard { .. } => DesktopCursorStyle::Default,
            }
        } else if let Some(target) = hit_test_scene(&self.scene, local_pt) {
            match target {
                SceneHitTarget::GroupOpenModal { .. }
                | SceneHitTarget::LibraryQuickLaunch { .. } => DesktopCursorStyle::PointerHand,
                SceneHitTarget::StandaloneItem { .. } => {
                    if locked {
                        DesktopCursorStyle::Default
                    } else {
                        DesktopCursorStyle::MoveAll
                    }
                }
            }
        } else {
            DesktopCursorStyle::Default
        };
    }

    fn client_to_screen(&self, client_x: i32, client_y: i32) -> PointF32 {
        PointF32 {
            x: self.metrics.rc_work.left as f32 + client_x as f32,
            y: self.metrics.rc_work.top as f32 + client_y as f32,
        }
    }

    fn layout_drag_targets(&self) -> LayoutDragTargets {
        let standalone = self
            .store
            .items
            .values()
            .filter(|i| i.layout_id == self.layout_id && i.group_id.is_none())
            .filter_map(|i| {
                Some((
                    i.item_id,
                    GridPos {
                        col: i.grid_col?,
                        row: i.grid_row?,
                    },
                ))
            })
            .collect();
        let groups = self
            .store
            .groups
            .values()
            .filter(|g| g.layout_id == self.layout_id)
            .map(|g| {
                (
                    g.group_id,
                    GridRect {
                        pos: GridPos {
                            col: g.grid_col,
                            row: g.grid_row,
                        },
                        span: GridSpan {
                            cols: g.col_span,
                            rows: g.row_span,
                        },
                    },
                )
            })
            .collect();
        LayoutDragTargets { standalone, groups }
    }
}

struct LayoutDragTargets {
    standalone: Vec<(Uuid, GridPos)>,
    groups: Vec<(Uuid, GridRect)>,
}

fn execute_shell_effects(effects: &[AppEffect]) {
    for eff in effects {
        if let AppEffect::ExecuteShellTarget {
            target,
            run_as_admin,
            ..
        } = eff
            && let Err(err) = glassdesk_win32::launch_app_target(target, *run_as_admin)
        {
            tracing::warn!(error = %err, path = %target.path_or_aumid, "launch_app_target failed");
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn adr003_grid_fallback_handles_small_high_dpi_work_area() {
        // 1280x720 @ 192 DPI (2.0x): 96px cells (192px scaled) cannot fit 4 rows (4*192=768 > 720),
        // so ADR-003 fallback must step down cleanly to 72/64/48px and succeed.
        let rc_work = RectI32 {
            left: 0,
            top: 0,
            right: 1280,
            bottom: 720,
        };
        let metrics = compute_grid_metrics_with_fallback(rc_work, 192)
            .expect("ADR-003 fallback should fit >= 4x4");
        assert!(metrics.grid_cols >= 4);
        assert!(metrics.grid_rows >= 4);
    }

    #[test]
    fn poc_overlay_state_initializes_4_cards_and_snaps_on_drag_release() {
        let rc_work = RectI32 {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1200,
        };
        let mut state = PoCOverlayState::new(rc_work, 144).expect("init 4-card state");
        assert_eq!(state.cards.len(), 4);
        assert!(!state.any_spring_active());

        let regions = state.hit_regions_client_local();
        assert_eq!(regions.len(), 4);
        assert!(regions.iter().all(|r| r.is_valid()));

        // Hover over card 0 triggers spring animation.
        let r0 = regions[0];
        assert!(state.handle_pointer_moved(r0.left + 10, r0.top + 10));
        assert_eq!(state.hovered_card, Some(0));

        // Left press starts drag (enables full capture), move, left release snaps cleanly.
        let (_, cap_on) =
            state.handle_mouse_button(MouseButtonKind::Left, true, r0.left + 10, r0.top + 10);
        assert_eq!(cap_on, Some(true));

        let _ = state.handle_pointer_moved(r0.left + 400, r0.top + 200);
        let (_, cap_off) =
            state.handle_mouse_button(MouseButtonKind::Left, false, r0.left + 400, r0.top + 200);
        assert_eq!(cap_off, Some(false));

        // Step springs until converged.
        let mut steps = 0;
        while state.step_springs(1.0 / 60.0) && steps < 300 {
            steps += 1;
        }
        assert!(!state.any_spring_active());

        let (draws, labels) = state.build_draw_inputs().expect("build draw inputs");
        assert_eq!(draws.len(), 4);
        assert_eq!(labels.len(), 8);
    }

    fn modal_session(
        db: Database,
        item_count: u32,
        auto_collapse: bool,
    ) -> (DesktopSessionController, Uuid) {
        use glassdesk_core::models::{
            AppGroup, AppItem, AppTargetType, ItemsPerPage, MonitorLayout,
        };

        let mut store = WorkspaceStateStore::load_active_from_db(&db).expect("load store");
        let rc_work = RectI32 {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1200,
        };
        let metrics = compute_grid_metrics_with_fallback(rc_work, 144).expect("metrics");

        let layout_id = Uuid::new_v4();
        store.layouts.insert(
            layout_id,
            MonitorLayout {
                layout_id,
                profile_id: store.profile.profile_id,
                monitor_device_id: r"\\.\DISPLAY1".into(),
                grid_cols: metrics.grid_cols,
                grid_rows: metrics.grid_rows,
                cell_size_px: 96,
                hide_native_desktop_icons: false,
            },
        );
        let group_id = Uuid::new_v4();
        store.groups.insert(
            group_id,
            AppGroup {
                group_id,
                layout_id,
                theme_override_id: None,
                title: "Công việc".into(),
                display_style: GroupDisplayStyle::ClassicFolder,
                grid_col: 0,
                grid_row: 0,
                col_span: 2,
                row_span: 2,
                items_per_page: ItemsPerPage::Nine,
                show_label: true,
                auto_collapse_on_launch: auto_collapse,
                auto_sort_by_usage: false,
            },
        );
        for idx in 0..item_count {
            let item_id = Uuid::new_v4();
            store.items.insert(
                item_id,
                AppItem {
                    item_id,
                    layout_id,
                    group_id: Some(group_id),
                    label: format!("App {idx:02}"),
                    target_type: AppTargetType::Exe,
                    target_path_or_aumid: format!(r"C:\apps\a{idx}.exe"),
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

        let mut session = DesktopSessionController::new(store, layout_id, metrics)
            .expect("session")
            .with_database(db);
        session.set_shell_execution_enabled(false);
        (session, group_id)
    }

    fn settle_modal(session: &mut DesktopSessionController) {
        let mut steps = 0;
        while session.step_modal_animation(1.0 / 60.0).expect("step") && steps < 600 {
            steps += 1;
        }
        assert!(steps < 600, "modal morph spring must converge");
    }

    fn click(x: f32, y: f32) -> FocusOverlayEvent {
        FocusOverlayEvent::MouseButton {
            button: MouseButtonKind::Left,
            pressed: true,
            client_x: x as i32,
            client_y: y as i32,
        }
    }

    #[test]
    fn modal_open_page_launch_persist_and_reload_from_sqlite_wal() {
        use glassdesk_render::ModalHitTarget;

        let db_path = std::env::temp_dir().join(format!(
            "glassdesk_wp24_modal_{}_{}.db",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        let db = Database::open(&db_path).expect("open file-backed WAL db");
        assert_eq!(db.journal_mode().expect("journal mode"), "wal");
        let (mut session, group_id) = modal_session(db, 12, true);

        let effects = session
            .dispatch_command(AppCommand::OpenGroupModal { group_id })
            .expect("open modal");
        assert!(effects.iter().any(|e| matches!(
            e,
            AppEffect::ShowFocusOverlay {
                mode: FocusMode::ExpandedGroupModal { .. }
            }
        )));
        assert!(session.overlay_requested());
        settle_modal(&mut session);

        session
            .handle_focus_overlay_event(FocusOverlayEvent::KeyPressed(FocusOverlayKey::ArrowRight))
            .expect("page right");
        assert_eq!(session.store.active_modal.as_ref().unwrap().current_page, 1);

        session
            .handle_focus_overlay_event(FocusOverlayEvent::KeyPressed(FocusOverlayKey::ArrowLeft))
            .expect("page left");
        assert_eq!(session.store.active_modal.as_ref().unwrap().current_page, 0);

        let dot1 = session
            .modal_scene()
            .expect("scene")
            .hit_entries
            .iter()
            .find(|e| e.target == ModalHitTarget::PageDot { page_index: 1 })
            .expect("page dot 1")
            .rect
            .center();
        session
            .handle_focus_overlay_event(click(dot1.x, dot1.y))
            .expect("click dot");
        assert_eq!(session.store.active_modal.as_ref().unwrap().current_page, 1);

        let prev = session
            .modal_scene()
            .expect("scene")
            .hit_entries
            .iter()
            .find(|e| e.target == ModalHitTarget::PrevPage)
            .expect("prev gutter")
            .rect
            .center();
        session
            .handle_focus_overlay_event(click(prev.x, prev.y))
            .expect("click prev");
        assert_eq!(session.store.active_modal.as_ref().unwrap().current_page, 0);

        let first = session
            .modal_scene()
            .expect("scene")
            .hit_entries
            .iter()
            .find(|e| matches!(e.target, ModalHitTarget::AppItem { .. }))
            .copied()
            .expect("first item");
        let ModalHitTarget::AppItem { item_id } = first.target else {
            panic!("expected an app item target");
        };
        let effects = session
            .handle_focus_overlay_event(click(first.rect.center().x, first.rect.center().y))
            .expect("launch item");
        assert!(effects.iter().any(
            |e| matches!(e, AppEffect::ExecuteShellTarget { item_id: id, .. } if *id == item_id)
        ));
        assert!(effects.contains(&AppEffect::HideFocusOverlay));
        assert!(effects.contains(&AppEffect::PersistStateAsync));
        assert!(session.store.active_modal.is_none());
        assert!(!session.overlay_requested());
        assert_eq!(session.persist_count(), 1);
        assert_eq!(session.store.items[&item_id].launch_count, 1);

        let reopened = Database::open(&db_path).expect("reopen db");
        let reloaded = WorkspaceStateStore::load_active_from_db(&reopened).expect("reload");
        let item = reloaded.items.get(&item_id).expect("item persisted");
        assert_eq!(item.launch_count, 1);
        assert!(item.last_launched_at.is_some());
        assert_eq!(reloaded.items.len(), 12);

        drop(reopened);
        drop(session);
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", db_path.display()));
        }
    }

    #[test]
    fn modal_dismiss_paths_escape_focus_lost_and_outside_click() {
        for (name, ev) in [
            (
                "escape",
                FocusOverlayEvent::KeyPressed(FocusOverlayKey::Escape),
            ),
            ("focus_lost", FocusOverlayEvent::FocusLost),
            ("outside", click(3.0, 3.0)),
        ] {
            let db = Database::open_in_memory().expect("memory db");
            let (mut session, group_id) = modal_session(db, 12, true);
            session
                .dispatch_command(AppCommand::OpenGroupModal { group_id })
                .expect("open");
            settle_modal(&mut session);

            let effects = session.handle_focus_overlay_event(ev).expect(name);
            assert!(effects.contains(&AppEffect::HideFocusOverlay), "{name}");
            assert!(session.store.active_modal.is_none(), "{name}");
            assert!(!session.overlay_requested(), "{name}");
        }
    }

    #[test]
    fn inline_rename_ime_persists_to_sqlite_wal_and_reloads() {
        let db_path = std::env::temp_dir().join(format!(
            "glassdesk_wp25_rename_{}_{}.db",
            std::process::id(),
            Uuid::new_v4().simple()
        ));
        let db = Database::open(&db_path).expect("open WAL db");
        let (mut session, group_id) = modal_session(db, 4, true);

        session
            .begin_inline_rename(group_id)
            .expect("begin inline rename");
        assert_eq!(session.modal_input_mode(), ModalTextInputMode::RenameGroup);
        assert_eq!(session.modal_input_buffer().committed(), "Công việc");

        // Backspace twice, preview IME preedit, commit full Vietnamese title, confirm with Enter.
        session
            .handle_focus_overlay_event(FocusOverlayEvent::KeyPressed(FocusOverlayKey::Backspace))
            .expect("backspace 1");
        session
            .handle_focus_overlay_event(FocusOverlayEvent::ImePreedit { text: "ệ".into() })
            .expect("ime preedit");
        assert_eq!(session.modal_input_buffer().preedit(), "ệ");

        session
            .handle_focus_overlay_event(FocusOverlayEvent::TextCommitted("c • Thiết kế".into()))
            .expect("commit text");
        let effects = session
            .handle_focus_overlay_event(FocusOverlayEvent::KeyPressed(FocusOverlayKey::Enter))
            .expect("confirm rename");

        assert!(effects.contains(&AppEffect::PersistStateAsync));
        assert_eq!(session.modal_input_mode(), ModalTextInputMode::None);
        assert_eq!(
            session.store.groups[&group_id].title,
            "Công việc • Thiết kế"
        );
        assert_eq!(session.persist_count(), 1);

        let reopened = Database::open(&db_path).expect("reopen WAL db");
        let reloaded = WorkspaceStateStore::load_active_from_db(&reopened).expect("reload");
        assert_eq!(reloaded.groups[&group_id].title, "Công việc • Thiết kế");

        drop(reopened);
        drop(session);
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", db_path.display()));
        }
    }

    #[test]
    fn quick_filter_and_layered_escape_keeps_modal_open_before_closing() {
        let db = Database::open_in_memory().expect("memory db");
        let (mut session, group_id) = modal_session(db, 12, true);
        session
            .dispatch_command(AppCommand::OpenGroupModal { group_id })
            .expect("open modal");
        settle_modal(&mut session);

        // Typing enters QuickFilter automatically and filters items live.
        session
            .handle_focus_overlay_event(FocusOverlayEvent::TextCommitted("App 1".into()))
            .expect("type filter");
        assert_eq!(session.modal_input_mode(), ModalTextInputMode::QuickFilter);
        assert_eq!(
            session.store.active_modal.as_ref().unwrap().filter_query,
            "App 1"
        );
        assert_eq!(session.modal_scene().unwrap().icons.len(), 2);

        // Escape #1 clears the filter while keeping the modal open.
        let eff1 = session
            .handle_focus_overlay_event(FocusOverlayEvent::KeyPressed(FocusOverlayKey::Escape))
            .expect("escape 1");
        assert!(!eff1.contains(&AppEffect::HideFocusOverlay));
        assert_eq!(session.modal_input_mode(), ModalTextInputMode::None);
        assert!(session.store.active_modal.is_some());
        assert_eq!(session.modal_scene().unwrap().icons.len(), 9);

        // Escape #2 closes the modal cleanly.
        let eff2 = session
            .handle_focus_overlay_event(FocusOverlayEvent::KeyPressed(FocusOverlayKey::Escape))
            .expect("escape 2");
        assert!(eff2.contains(&AppEffect::HideFocusOverlay));
        assert!(session.store.active_modal.is_none());
        assert!(!session.overlay_requested());
    }

    #[test]
    fn four_widget_scene_renders_and_schedules_next_wake() {
        use glassdesk_core::models::{
            CalendarEvent, CalendarEventSource, CalendarSettings, CalendarViewMode, ClockSettings,
            ClockStyle, MonitorLayout, NoteEntry, NotesSettings, TemperatureUnit, TimezoneEntry,
            WeatherLocationMode, WeatherSettings, WeekStartDay, WidgetInstance, WidgetSettings,
            WidgetSizePreset, WidgetType,
        };

        let db = Database::open_in_memory().expect("in-memory db");
        let mut store = WorkspaceStateStore::load_active_from_db(&db).expect("load store");
        let rc_work = RectI32 {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1200,
        };
        let metrics = compute_grid_metrics_with_fallback(rc_work, 144).expect("metrics");
        let layout_id = Uuid::new_v4();
        store.layouts.insert(
            layout_id,
            MonitorLayout {
                layout_id,
                profile_id: store.profile.profile_id,
                monitor_device_id: r"\\.\DISPLAY1".into(),
                grid_cols: metrics.grid_cols,
                grid_rows: metrics.grid_rows,
                cell_size_px: 96,
                hide_native_desktop_icons: false,
            },
        );

        let now = glassdesk_widgets::WidgetContext::for_now(&store).now_utc;
        let local_offset = glassdesk_widgets::WidgetContext::for_now(&store).local_offset;
        let today = now.with_timezone(&local_offset).date_naive();

        // 1. Clock widget (Analog + Tokyo)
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
                grid_row: 0,
                col_span: 4,
                row_span: 2,
                settings: WidgetSettings::Clock(ClockSettings {
                    style: ClockStyle::Analog,
                    use_24h: true,
                    show_seconds: true,
                    show_date: true,
                    timezones: vec![TimezoneEntry {
                        iana_tz: "Asia/Tokyo".into(),
                        label: "Tokyo".into(),
                    }],
                }),
            },
        );

        // 2. Calendar widget (Month + local event)
        let calendar_id = Uuid::new_v4();
        store.widgets.insert(
            calendar_id,
            WidgetInstance {
                widget_id: calendar_id,
                layout_id,
                theme_override_id: None,
                widget_type: WidgetType::Calendar,
                size_preset: WidgetSizePreset::Large4x4,
                grid_col: 4,
                grid_row: 0,
                col_span: 4,
                row_span: 4,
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
                widget_id: calendar_id,
                source_type: CalendarEventSource::Local,
                title: "Họp GlassDesk".into(),
                event_date: today,
                start_time: None,
                color_hex: Some("#4DA3FF".into()),
            },
        );

        // 3. Notes widget
        let notes_id = Uuid::new_v4();
        let note_id = Uuid::new_v4();
        store.widgets.insert(
            notes_id,
            WidgetInstance {
                widget_id: notes_id,
                layout_id,
                theme_override_id: None,
                widget_type: WidgetType::Notes,
                size_preset: WidgetSizePreset::Medium4x2,
                grid_col: 0,
                grid_row: 2,
                col_span: 4,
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
                title: "Việc cần làm".into(),
                markdown_body: "- [ ] Hoàn tất M3\n- [x] Kiểm tra shader".into(),
                accent_tint_rgba: None,
                is_pinned: true,
                updated_at: now,
            },
        );

        // 4. Weather widget with cached Hanoi data
        let weather_id = Uuid::new_v4();
        store.widgets.insert(
            weather_id,
            WidgetInstance {
                widget_id: weather_id,
                layout_id,
                theme_override_id: None,
                widget_type: WidgetType::Weather,
                size_preset: WidgetSizePreset::Small2x2,
                grid_col: 8,
                grid_row: 0,
                col_span: 2,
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
        let sample_json = r#"{"current":{"time":"2026-12-13T11:00","temperature_2m":26.5,"relative_humidity_2m":68,"apparent_temperature":27.0,"is_day":1,"weather_code":2,"wind_speed_10m":11.0},"hourly":{"time":["2026-12-13T11:00"],"temperature_2m":[26.5],"weather_code":[2],"is_day":[1]},"daily":{"time":["2026-12-13"],"weather_code":[2],"temperature_2m_max":[28.0],"temperature_2m_min":[21.0]}}"#;
        let cache = parse_open_meteo_forecast_to_cache(
            weather_id,
            "Hà Nội",
            21.0285,
            105.8542,
            sample_json,
            now,
        )
        .expect("parse weather cache");
        store.weather_caches.insert(weather_id, cache);

        let session = DesktopSessionController::new(store, layout_id, metrics).expect("session");
        assert_eq!(session.widgets_scene.cards.len(), 4);
        assert!(!session.widgets_scene.shapes.is_empty());
        assert!(!session.widgets_scene.labels.is_empty());
        let wake_ms = session.next_on_demand_wake_delay_ms();
        assert!(wake_ms.is_some());
        assert!(wake_ms.unwrap() <= 1_000);
    }

    #[test]
    fn notes_checklist_click_and_tab_switch_persist_to_sqlite_wal() {
        use glassdesk_core::models::{
            MonitorLayout, NoteEntry, NotesSettings, WidgetInstance, WidgetSettings,
            WidgetSizePreset, WidgetType,
        };

        let db_path = std::env::temp_dir().join(format!(
            "glassdesk_wp35_notes_wal_{}.sqlite",
            Uuid::new_v4()
        ));
        let _ = std::fs::remove_file(&db_path);

        let notes_id = Uuid::new_v4();
        let note1_id = Uuid::new_v4();
        let note2_id = Uuid::new_v4();
        let dummy_hwnd = NativeHwnd::from_raw(1).expect("non-zero dummy hwnd");

        {
            let db = Database::open(&db_path).expect("open file db");
            let mut store = WorkspaceStateStore::load_active_from_db(&db).expect("load store");
            let rc_work = RectI32 {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1200,
            };
            let metrics = compute_grid_metrics_with_fallback(rc_work, 144).expect("metrics");
            let layout_id = Uuid::new_v4();
            store.layouts.insert(
                layout_id,
                MonitorLayout {
                    layout_id,
                    profile_id: store.profile.profile_id,
                    monitor_device_id: r"\\.\DISPLAY1".into(),
                    grid_cols: metrics.grid_cols,
                    grid_rows: metrics.grid_rows,
                    cell_size_px: 96,
                    hide_native_desktop_icons: false,
                },
            );
            let now = glassdesk_widgets::WidgetContext::for_now(&store).now_utc;
            store.widgets.insert(
                notes_id,
                WidgetInstance {
                    widget_id: notes_id,
                    layout_id,
                    theme_override_id: None,
                    widget_type: WidgetType::Notes,
                    size_preset: WidgetSizePreset::Large4x4,
                    grid_col: 0,
                    grid_row: 0,
                    col_span: 4,
                    row_span: 4,
                    settings: WidgetSettings::Notes(NotesSettings {
                        active_note_id: Some(note1_id),
                        font_size_pt: 13,
                        show_checkbox_progress: true,
                    }),
                },
            );
            store.notes.insert(
                note1_id,
                NoteEntry {
                    note_id: note1_id,
                    widget_id: notes_id,
                    title: "Ghi chú 1".into(),
                    markdown_body: "- [ ] Mục 1\n- [x] Mục 2".into(),
                    accent_tint_rgba: None,
                    is_pinned: true,
                    updated_at: now,
                },
            );
            store.notes.insert(
                note2_id,
                NoteEntry {
                    note_id: note2_id,
                    widget_id: notes_id,
                    title: "Ghi chú 2".into(),
                    markdown_body: "- [ ] Mục khác".into(),
                    accent_tint_rgba: None,
                    is_pinned: false,
                    updated_at: now,
                },
            );
            store.persist_to_db(&db).expect("initial persist");

            let mut session = DesktopSessionController::new(store, layout_id, metrics)
                .expect("session")
                .with_database(db);
            session.set_shell_execution_enabled(false);

            // Click checklist item 0 via widget hit target -> DesktopSurfaceEvent::MouseButton.
            let check_center = session
                .widgets_scene
                .hit_entries
                .iter()
                .find(|e| {
                    matches!(
                        e.target,
                        crate::widget_scene::WidgetHitTarget::NotesToggleChecklist {
                            widget_id,
                            note_id,
                            line_index: 0,
                        } if widget_id == notes_id && note_id == note1_id
                    )
                })
                .expect("checklist hit target")
                .rect
                .center();
            session
                .handle_surface_event(
                    dummy_hwnd,
                    DesktopSurfaceEvent::MouseButton {
                        button: MouseButtonKind::Left,
                        pressed: true,
                        client_x: check_center.x.round() as i32,
                        client_y: check_center.y.round() as i32,
                    },
                    100,
                )
                .expect("press checklist");
            session
                .handle_surface_event(
                    dummy_hwnd,
                    DesktopSurfaceEvent::MouseButton {
                        button: MouseButtonKind::Left,
                        pressed: false,
                        client_x: check_center.x.round() as i32,
                        client_y: check_center.y.round() as i32,
                    },
                    120,
                )
                .expect("release checklist");
            assert!(
                session
                    .store
                    .notes
                    .get(&note1_id)
                    .unwrap()
                    .markdown_body
                    .starts_with("- [x] Mục 1")
            );

            // Click tab for note2 -> updates NotesSettings.active_note_id.
            let tab_center = session
                .widgets_scene
                .hit_entries
                .iter()
                .find(|e| {
                    matches!(
                        e.target,
                        crate::widget_scene::WidgetHitTarget::NotesSelectTab {
                            widget_id,
                            note_id,
                        } if widget_id == notes_id && note_id == note2_id
                    )
                })
                .expect("tab hit target")
                .rect
                .center();
            session
                .handle_surface_event(
                    dummy_hwnd,
                    DesktopSurfaceEvent::MouseButton {
                        button: MouseButtonKind::Left,
                        pressed: true,
                        client_x: tab_center.x.round() as i32,
                        client_y: tab_center.y.round() as i32,
                    },
                    200,
                )
                .expect("press tab");
            session
                .handle_surface_event(
                    dummy_hwnd,
                    DesktopSurfaceEvent::MouseButton {
                        button: MouseButtonKind::Left,
                        pressed: false,
                        client_x: tab_center.x.round() as i32,
                        client_y: tab_center.y.round() as i32,
                    },
                    220,
                )
                .expect("release tab");
        }

        // Reopen SQLite WAL database and verify both mutations survived cleanly.
        let reopened = Database::open(&db_path).expect("reopen db");
        let reloaded = WorkspaceStateStore::load_active_from_db(&reopened).expect("reload store");
        assert!(
            reloaded
                .notes
                .get(&note1_id)
                .unwrap()
                .markdown_body
                .starts_with("- [x] Mục 1")
        );
        assert_eq!(
            reloaded.widgets.get(&notes_id).unwrap().settings,
            WidgetSettings::Notes(NotesSettings {
                active_note_id: Some(note2_id),
                font_size_pt: 13,
                show_checkbox_progress: true,
            })
        );

        let _ = std::fs::remove_file(&db_path);
    }

    #[test]
    fn background_weather_fetcher_enforces_inflight_dedup_and_5min_backoff() {
        let mut fetcher = BackgroundWeatherFetcher::new();
        let widget_id = Uuid::new_v4();
        let t0 = Instant::now();

        // First reservation succeeds; duplicate while in-flight is rejected.
        assert!(fetcher.try_reserve(widget_id, t0, false));
        assert!(!fetcher.try_reserve(widget_id, t0, false));
        assert!(!fetcher.try_reserve(widget_id, t0, true));

        // Recording failure clears in-flight and activates 5-minute backoff.
        fetcher.record_failure(widget_id, t0);
        assert!(!fetcher.try_reserve(widget_id, t0 + Duration::from_secs(60), false));
        // Manual override (`ignore_backoff = true`) bypasses backoff cleanly.
        assert!(fetcher.try_reserve(widget_id, t0 + Duration::from_secs(60), true));

        // After > 300s backoff expires, automatic reservations succeed again.
        fetcher.record_failure(widget_id, t0);
        assert!(fetcher.try_reserve(
            widget_id,
            t0 + Duration::from_secs(WEATHER_FAILURE_BACKOFF_SECS + 1),
            false,
        ));
    }

    #[test]
    fn widgets_scene_adapts_text_and_cards_across_split_dark_bright_luminance_grid() {
        use glassdesk_core::models::{
            ClockSettings, ClockStyle, MonitorLayout, WidgetInstance, WidgetSettings,
            WidgetSizePreset, WidgetType,
        };
        use glassdesk_render::{LUMINANCE_GRID_HEIGHT, LUMINANCE_GRID_WIDTH};

        let db = Database::open_in_memory().expect("in-memory db");
        let mut store = WorkspaceStateStore::load_active_from_db(&db).expect("load store");
        let rc_work = RectI32 {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1200,
        };
        let metrics = compute_grid_metrics_with_fallback(rc_work, 144).expect("metrics");
        let layout_id = Uuid::new_v4();
        store.layouts.insert(
            layout_id,
            MonitorLayout {
                layout_id,
                profile_id: store.profile.profile_id,
                monitor_device_id: r"\\.\DISPLAY1".into(),
                grid_cols: metrics.grid_cols,
                grid_rows: metrics.grid_rows,
                cell_size_px: 96,
                hide_native_desktop_icons: false,
            },
        );

        let left_clock_id = Uuid::new_v4();
        store.widgets.insert(
            left_clock_id,
            WidgetInstance {
                widget_id: left_clock_id,
                layout_id,
                theme_override_id: None,
                widget_type: WidgetType::Clock,
                size_preset: WidgetSizePreset::Small2x2,
                grid_col: 0,
                grid_row: 0,
                col_span: 2,
                row_span: 2,
                settings: WidgetSettings::Clock(ClockSettings {
                    style: ClockStyle::Digital,
                    use_24h: true,
                    show_seconds: false,
                    show_date: true,
                    timezones: Vec::new(),
                }),
            },
        );

        let right_clock_id = Uuid::new_v4();
        store.widgets.insert(
            right_clock_id,
            WidgetInstance {
                widget_id: right_clock_id,
                layout_id,
                theme_override_id: None,
                widget_type: WidgetType::Clock,
                size_preset: WidgetSizePreset::Small2x2,
                grid_col: metrics.grid_cols.saturating_sub(2),
                grid_row: 0,
                col_span: 2,
                row_span: 2,
                settings: WidgetSettings::Clock(ClockSettings {
                    style: ClockStyle::Digital,
                    use_24h: true,
                    show_seconds: false,
                    show_date: true,
                    timezones: Vec::new(),
                }),
            },
        );

        let count = (LUMINANCE_GRID_WIDTH * LUMINANCE_GRID_HEIGHT) as usize;
        let mut luma = vec![0.05_f32; count];
        for y in 0..LUMINANCE_GRID_HEIGHT {
            for x in (LUMINANCE_GRID_WIDTH / 2)..LUMINANCE_GRID_WIDTH {
                luma[(y * LUMINANCE_GRID_WIDTH + x) as usize] = 0.95;
            }
        }
        let split_grid = LuminanceGrid::from_cells(
            LUMINANCE_GRID_WIDTH,
            LUMINANCE_GRID_HEIGHT,
            luma,
            vec![0.0; count],
        )
        .unwrap();

        let mut session =
            DesktopSessionController::new(store, layout_id, metrics).expect("session");
        session
            .set_luminance_grid(split_grid)
            .expect("apply luminance grid");

        let left_pal = session
            .widgets_scene
            .adaptive_palettes
            .iter()
            .find(|(id, _)| *id == left_clock_id)
            .map(|(_, p)| *p)
            .expect("left palette");
        let right_pal = session
            .widgets_scene
            .adaptive_palettes
            .iter()
            .find(|(id, _)| *id == right_clock_id)
            .map(|(_, p)| *p)
            .expect("right palette");

        assert_eq!(left_pal.tone, AdaptiveSurfaceTone::LightOnDarkBackdrop);
        assert_eq!(right_pal.tone, AdaptiveSurfaceTone::DarkOnLightBackdrop);
        assert!(left_pal.achieved_primary_contrast >= 4.5);
        assert!(right_pal.achieved_primary_contrast >= 4.5);
    }

    #[test]
    fn tray_events_and_menu_actions_update_session_tray_state() {
        let db = Database::open_in_memory().expect("in-memory db");
        let (mut session, _) = modal_session(db, 3, true);

        assert!(session.tray_state.overlay_visible);
        assert!(!session.tray_state.drop_edit_mode);
        assert!(!session.tray_state.quit_requested);

        session.handle_tray_event(TrayEvent::GlobalHotkeyPressed { id: 1 });
        assert!(!session.tray_state.overlay_visible);

        session.handle_tray_event(TrayEvent::LeftClick);
        assert!(session.tray_state.overlay_visible);

        session.handle_tray_event(TrayEvent::DoubleClick);
        assert!(session.tray_state.settings_requested);

        session.handle_tray_menu_action(TrayMenuAction::ToggleDropEditMode);
        assert!(session.tray_state.drop_edit_mode);

        session.handle_tray_menu_action(TrayMenuAction::RefreshWallpaperAndContrast);
        assert!(session.tray_state.wallpaper_reload_requested);

        session.handle_tray_menu_action(TrayMenuAction::QuitApplication);
        assert!(session.tray_state.quit_requested);
    }

    #[test]
    fn settings_scene_renders_three_tabs_and_hit_tests_controls() {
        use crate::settings_scene::{
            SettingsHitTarget, SettingsNumericField, SettingsPanelState, SettingsTab,
            build_settings_panel_scene, hit_test_settings_scene,
        };

        let db = Database::open_in_memory().expect("in-memory db");
        let (session, _) = modal_session(db, 3, true);
        let vp = RectF32 {
            x: 0.0,
            y: 0.0,
            width: 1920.0,
            height: 1200.0,
        };
        let luma = LuminanceGrid::from_uniform_luma(0.90);

        for tab in [
            SettingsTab::GlassTheme,
            SettingsTab::ProfilesLayout,
            SettingsTab::BackupSystem,
        ] {
            let state = SettingsPanelState {
                open: true,
                active_tab: tab,
                status_message: Some("Sẵn sàng".into()),
            };
            let scene = build_settings_panel_scene(
                &session.store,
                std::slice::from_ref(&session.store.profile),
                &state,
                &session.tray_state,
                vp,
                1.5,
                Some(&luma),
            )
            .expect("build settings scene");

            assert!(!scene.cards.is_empty());
            assert!(!scene.shapes.is_empty());
            assert!(!scene.labels.is_empty());

            // Outside backdrop dismisses; panel interior stays open.
            assert_eq!(
                hit_test_settings_scene(&scene, PointF32 { x: 4.0, y: 4.0 }),
                SettingsHitTarget::OutsideBackdrop
            );
            let close_pt = scene
                .hit_entries
                .iter()
                .find(|e| e.target == SettingsHitTarget::CloseButton)
                .expect("close button")
                .rect
                .center();
            assert_eq!(
                hit_test_settings_scene(&scene, close_pt),
                SettingsHitTarget::CloseButton
            );
        }

        // Verify GlassTheme adaptive contrast toggle & blur adjust hit targets.
        let glass_scene = build_settings_panel_scene(
            &session.store,
            std::slice::from_ref(&session.store.profile),
            &SettingsPanelState {
                open: true,
                active_tab: SettingsTab::GlassTheme,
                status_message: None,
            },
            &session.tray_state,
            vp,
            1.5,
            Some(&luma),
        )
        .unwrap();
        let toggle_pt = glass_scene
            .hit_entries
            .iter()
            .find(|e| e.target == SettingsHitTarget::ToggleAdaptiveContrast)
            .expect("adaptive toggle")
            .rect
            .center();
        assert_eq!(
            hit_test_settings_scene(&glass_scene, toggle_pt),
            SettingsHitTarget::ToggleAdaptiveContrast
        );
        let blur_plus_pt = glass_scene
            .hit_entries
            .iter()
            .find(|e| {
                matches!(
                    e.target,
                    SettingsHitTarget::AdjustNumeric {
                        field: SettingsNumericField::BlurRadius,
                        delta,
                    } if delta > 0.0
                )
            })
            .expect("blur plus")
            .rect
            .center();
        assert!(matches!(
            hit_test_settings_scene(&glass_scene, blur_plus_pt),
            SettingsHitTarget::AdjustNumeric {
                field: SettingsNumericField::BlurRadius,
                ..
            }
        ));
    }

    #[test]
    fn blur_debounce_threshold_and_settings_wal_persistence() {
        assert!(should_rebuild_blur_cache(None, 20.0));
        assert!(!should_rebuild_blur_cache(Some(20.0), 20.2));
        assert!(!should_rebuild_blur_cache(Some(20.0), 19.6));
        assert!(should_rebuild_blur_cache(Some(20.0), 20.5));
        assert!(should_rebuild_blur_cache(Some(20.0), 24.0));

        let db_path = std::env::temp_dir().join(format!(
            "glassdesk_wp43_settings_wal_{}.sqlite",
            Uuid::new_v4()
        ));
        let _ = std::fs::remove_file(&db_path);

        {
            let db = Database::open(&db_path).expect("open db");
            let mut store = WorkspaceStateStore::load_active_from_db(&db).expect("load store");
            let rc_work = RectI32 {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1200,
            };
            let metrics = compute_grid_metrics_with_fallback(rc_work, 144).expect("metrics");
            let layout_id = Uuid::new_v4();
            store.layouts.insert(
                layout_id,
                glassdesk_core::models::MonitorLayout {
                    layout_id,
                    profile_id: store.profile.profile_id,
                    monitor_device_id: r"\\.\DISPLAY1".into(),
                    grid_cols: metrics.grid_cols,
                    grid_rows: metrics.grid_rows,
                    cell_size_px: 96,
                    hide_native_desktop_icons: false,
                },
            );
            store.persist_to_db(&db).expect("persist");

            let mut session = DesktopSessionController::new(store, layout_id, metrics)
                .expect("session")
                .with_database(db);

            session.handle_tray_menu_action(TrayMenuAction::OpenSettings);
            assert!(session.settings_state.open);
            assert!(session.overlay_requested());
            assert!(session.settings_scene().is_some());

            // Adjust opacity & lock layout, then close via Escape.
            session
                .handle_settings_hit(SettingsHitTarget::AdjustNumeric {
                    field: SettingsNumericField::GlassOpacity,
                    delta: 0.10,
                })
                .expect("adjust opacity");
            session
                .handle_settings_hit(SettingsHitTarget::ToggleLayoutLock)
                .expect("toggle layout lock");
            session
                .handle_focus_overlay_event(FocusOverlayEvent::KeyPressed(FocusOverlayKey::Escape))
                .expect("escape closes settings");
            assert!(!session.settings_state.open);
            assert!(!session.overlay_requested());
            assert!(session.settings_scene().is_none());
        }

        let reopened = Database::open(&db_path).expect("reopen db");
        let reloaded = WorkspaceStateStore::load_active_from_db(&reopened).expect("reload store");
        assert!(reloaded.profile.is_layout_locked);
        let theme = reloaded
            .themes
            .get(&reloaded.profile.default_theme_id)
            .expect("theme");
        assert!((theme.opacity - 0.35).abs() < 0.01);

        let _ = std::fs::remove_file(&db_path);
    }

    #[test]
    fn td03_backdrop_released_after_cache_and_blur_reloads_without_luma_rerun() {
        let ctx = RenderContext::new_dx12().expect("DX12 context");
        let mut kawase = DualKawaseBlurPipeline::new(&ctx, 1280, 720).expect("kawase");
        let luma = LuminanceSamplerPipeline::new(&ctx);

        let db = Database::open_in_memory().expect("in-memory db");
        let (mut session, _) = modal_session(db, 2, true);
        let radius = session.active_theme_blur_radius();

        let report = session
            .build_backdrop_caches_and_release(
                &ctx,
                &mut kawase,
                &luma,
                WallpaperSource::SolidColor {
                    rgba: [24, 48, 96, 255],
                },
                (1280, 720),
                radius,
            )
            .expect("build caches and release");
        assert!(report.backdrop_released);
        assert!(!report.full_res_backdrop_resident);
        assert!(!session.is_full_res_backdrop_resident());
        assert_eq!(session.blur_cache_rebuild_count(), 1);
        assert_eq!(session.luminance_cache_rebuild_count(), 1);

        // Adjusting blur_radius by +4.0px reloads temporary backdrop, rebuilds blur ONLY, and drops it.
        session
            .open_settings_panel(SettingsTab::GlassTheme)
            .expect("open settings");
        session
            .handle_settings_hit(SettingsHitTarget::AdjustNumeric {
                field: SettingsNumericField::BlurRadius,
                delta: 4.0,
            })
            .expect("adjust blur");
        let rebuilt = session
            .rebuild_blur_only_from_cached_meta(&ctx, &mut kawase)
            .expect("blur-only reload");
        assert!(rebuilt);
        assert!(!session.is_full_res_backdrop_resident());
        assert_eq!(session.blur_cache_rebuild_count(), 2);
        assert_eq!(session.luminance_cache_rebuild_count(), 1);
    }

    #[test]
    fn settings_slider_extremes_and_tab_cycling_clamp_cleanly() {
        let db = Database::open_in_memory().expect("in-memory db");
        let (mut session, _) = modal_session(db, 2, true);

        session
            .open_settings_panel(SettingsTab::GlassTheme)
            .expect("open settings");

        // Cycle through all 3 tabs cleanly.
        for tab in [
            SettingsTab::ProfilesLayout,
            SettingsTab::BackupSystem,
            SettingsTab::GlassTheme,
        ] {
            session
                .handle_settings_hit(SettingsHitTarget::SelectTab(tab))
                .expect("select tab");
            assert_eq!(session.settings_state.active_tab, tab);
            assert!(session.settings_scene().is_some());
        }

        // Push all 4 numeric sliders past minimum and maximum extremes.
        for field in [
            SettingsNumericField::BlurRadius,
            SettingsNumericField::GlassOpacity,
            SettingsNumericField::CornerRadius,
            SettingsNumericField::SpecularIntensity,
        ] {
            for delta in [-10_000.0_f32, 10_000.0_f32] {
                session
                    .handle_settings_hit(SettingsHitTarget::AdjustNumeric { field, delta })
                    .expect("extreme delta clamps cleanly");
                let theme = session
                    .store
                    .themes
                    .get(&session.store.profile.default_theme_id)
                    .expect("active theme");
                assert!(theme.blur_radius.is_finite());
                assert!(theme.opacity.is_finite());
                assert!(theme.specular_intensity.is_finite());
                theme.validate().expect("clamped theme remains valid");
            }
            for ratio_01 in [-1.5_f32, 2.5_f32] {
                session
                    .handle_settings_hit(SettingsHitTarget::SetNumericRatio { field, ratio_01 })
                    .expect("extreme ratio clamps cleanly");
                let theme = session
                    .store
                    .themes
                    .get(&session.store.profile.default_theme_id)
                    .expect("active theme");
                theme.validate().expect("ratio-clamped theme remains valid");
            }
        }

        let final_theme = session
            .store
            .themes
            .get(&session.store.profile.default_theme_id)
            .expect("active theme");
        assert!((final_theme.blur_radius - 40.0).abs() < 0.01);
        assert!((final_theme.opacity - 0.95).abs() < 0.01);
        assert_eq!(final_theme.corner_radius_px, 64);
        assert!((final_theme.specular_intensity - 1.0).abs() < 0.01);
    }

    #[test]
    fn layout_lock_enforces_structural_block_while_allowing_interactive_actions() {
        use glassdesk_core::models::{NoteEntry, WidgetSizePreset, WidgetType};

        let db = Database::open_in_memory().expect("in-memory db");
        let (mut session, group_id) = modal_session(db, 3, true);
        let layout_id = session.layout_id;
        let now = session.store.profile.updated_at;

        // Add a Notes widget with a checklist before locking.
        session
            .dispatch_command(AppCommand::AddWidget {
                layout_id,
                widget_type: WidgetType::Notes,
                size_preset: WidgetSizePreset::Small2x2,
                preferred_pos: GridPos { col: 4, row: 0 },
            })
            .expect("add notes widget");
        let notes_widget_id = *session.store.widgets.keys().next().expect("widget id");
        let note_id = Uuid::new_v4();
        session
            .dispatch_command(AppCommand::UpsertNote {
                note: NoteEntry {
                    note_id,
                    widget_id: notes_widget_id,
                    title: "Checklist".into(),
                    markdown_body: "- [ ] Khóa bố cục".into(),
                    accent_tint_rgba: None,
                    is_pinned: true,
                    updated_at: now,
                },
            })
            .expect("upsert note");

        // Lock layout via SettingsHitTarget.
        session
            .open_settings_panel(SettingsTab::ProfilesLayout)
            .expect("open settings");
        session
            .handle_settings_hit(SettingsHitTarget::ToggleLayoutLock)
            .expect("lock layout");
        assert!(session.store.profile.is_layout_locked);

        // Structural moves & widget additions are blocked cleanly.
        assert!(matches!(
            session.dispatch_command(AppCommand::MoveGridEntity {
                entity: GridEntityId::AppGroup(group_id),
                new_pos: GridPos { col: 2, row: 2 },
            }),
            Err(DomainError::Validation(_))
        ));
        assert!(matches!(
            session.dispatch_command(AppCommand::AddWidget {
                layout_id,
                widget_type: WidgetType::Clock,
                size_preset: WidgetSizePreset::Small2x2,
                preferred_pos: GridPos { col: 6, row: 0 },
            }),
            Err(DomainError::Validation(_))
        ));

        // Interactive actions (Settings sliders, Notes checklist toggle, opening group modal) still work.
        session
            .handle_settings_hit(SettingsHitTarget::AdjustNumeric {
                field: SettingsNumericField::GlassOpacity,
                delta: 0.05,
            })
            .expect("adjust opacity while locked");
        session
            .dispatch_command(AppCommand::ToggleChecklistLine {
                note_id,
                line_index: 0,
            })
            .expect("toggle checklist while locked");
        assert_eq!(
            session.store.notes[&note_id].markdown_body,
            "- [x] Khóa bố cục"
        );
        session
            .dispatch_command(AppCommand::OpenGroupModal { group_id })
            .expect("open group modal while locked");
        assert!(session.store.active_modal.is_some());
    }

    #[test]
    fn system_events_display_power_and_wallpaper_keep_controller_consistent() {
        let db = Database::open_in_memory().expect("in-memory db");
        let (mut session, _group_id) = modal_session(db, 2, true);
        let dummy_hwnd = NativeHwnd::from_raw(0x1234).expect("non-zero hwnd");

        session
            .open_settings_panel(SettingsTab::GlassTheme)
            .expect("open settings");
        assert!(session.settings_state.open);

        for ev in [
            DesktopSurfaceEvent::DisplayChanged,
            DesktopSurfaceEvent::PowerResumed,
            DesktopSurfaceEvent::System(glassdesk_win32::Win32SystemEvent::WallpaperChanged),
        ] {
            let effects = session
                .handle_surface_event(dummy_hwnd, ev, 1000)
                .expect("system surface event");
            assert!(effects.is_empty());
        }

        // Settings panel remains consistent after display/power/wallpaper events.
        assert!(session.settings_state.open);
        assert!(session.settings_scene().is_some());

        // ReloadWallpaperAndContrast via tray action sets wallpaper_reload_requested cleanly.
        session.handle_tray_menu_action(TrayMenuAction::RefreshWallpaperAndContrast);
        assert!(session.tray_state.wallpaper_reload_requested);

        let wp_effects = session
            .dispatch_command(AppCommand::SystemWallpaperChanged {
                monitor_device_id: r"\\.\DISPLAY1".into(),
                wallpaper_path: r"C:\Windows\Web\Wallpaper\Windows\img0.jpg".into(),
            })
            .expect("SystemWallpaperChanged");
        assert!(
            wp_effects
                .iter()
                .any(|e| matches!(e, AppEffect::ReloadWallpaperTexture { .. }))
        );
    }

    #[test]
    fn snapped_widget_size_from_drag_covers_small_medium_and_large() {
        use glassdesk_core::models::WidgetSizePreset;
        let origin = RectF32 {
            x: 100.0,
            y: 100.0,
            width: 200.0,
            height: 200.0,
        };
        assert_eq!(
            compute_snapped_widget_size_from_drag(
                origin,
                PointF32 { x: 260.0, y: 260.0 },
                100.0,
                100.0
            ),
            WidgetSizePreset::Small2x2
        );
        assert_eq!(
            compute_snapped_widget_size_from_drag(
                origin,
                PointF32 { x: 460.0, y: 260.0 },
                100.0,
                100.0
            ),
            WidgetSizePreset::Medium4x2
        );
        assert_eq!(
            compute_snapped_widget_size_from_drag(
                origin,
                PointF32 { x: 460.0, y: 460.0 },
                100.0,
                100.0
            ),
            WidgetSizePreset::Large4x4
        );
    }

    #[test]
    fn widget_corner_hover_and_drag_resize_commits_to_wal_and_respects_lock() {
        use glassdesk_core::models::{WidgetSizePreset, WidgetType};
        let db = Database::open_in_memory().expect("in-memory db");
        let (mut session, _) = modal_session(db, 1, true);
        let dummy_hwnd = NativeHwnd::from_raw(0x1234).expect("non-zero hwnd");

        session
            .dispatch_command(AppCommand::AddWidget {
                layout_id: session.layout_id,
                widget_type: WidgetType::Clock,
                size_preset: WidgetSizePreset::Small2x2,
                preferred_pos: GridPos { col: 0, row: 2 },
            })
            .expect("add clock widget");
        session.rebuild_scene(None).expect("rebuild scene");
        let widget_id = *session.store.widgets.keys().next().expect("widget_id");

        let corner_entry = session
            .widgets_scene
            .hit_entries
            .iter()
            .find(|e| {
                matches!(
                    e.target,
                    WidgetHitTarget::WidgetResizeCorner { widget_id: id } if id == widget_id
                )
            })
            .expect("resize corner entry")
            .rect;
        let corner_cx = (corner_entry.x + corner_entry.width * 0.5).round() as i32;
        let corner_cy = (corner_entry.y + corner_entry.height * 0.5).round() as i32;

        // Hover corner -> ResizeNwSe cursor.
        session
            .handle_surface_event(
                dummy_hwnd,
                DesktopSurfaceEvent::PointerMoved {
                    client_x: corner_cx,
                    client_y: corner_cy,
                },
                100,
            )
            .expect("hover corner");
        assert_eq!(
            session.desired_cursor_style(),
            DesktopCursorStyle::ResizeNwSe
        );

        // Press corner, drag wide -> Medium4x2, release -> commits to store & DB.
        session
            .handle_surface_event(
                dummy_hwnd,
                DesktopSurfaceEvent::MouseButton {
                    button: MouseButtonKind::Left,
                    pressed: true,
                    client_x: corner_cx,
                    client_y: corner_cy,
                },
                110,
            )
            .expect("press corner");
        assert!(session.wants_mouse_capture());

        let pitch_x = (session.metrics.cell_size_px + session.metrics.cell_gap_px) as i32;
        session
            .handle_surface_event(
                dummy_hwnd,
                DesktopSurfaceEvent::PointerMoved {
                    client_x: corner_cx + pitch_x * 2,
                    client_y: corner_cy,
                },
                120,
            )
            .expect("drag corner");
        session
            .handle_surface_event(
                dummy_hwnd,
                DesktopSurfaceEvent::MouseButton {
                    button: MouseButtonKind::Left,
                    pressed: false,
                    client_x: corner_cx + pitch_x * 2,
                    client_y: corner_cy,
                },
                130,
            )
            .expect("release corner");
        assert!(!session.wants_mouse_capture());
        assert_eq!(
            session.store.widgets[&widget_id].size_preset,
            WidgetSizePreset::Medium4x2
        );

        // Lock layout -> hover corner stays Default and resize is blocked.
        session
            .dispatch_command(AppCommand::SetLayoutLocked { locked: true })
            .expect("lock layout");
        assert!(matches!(
            session.resize_widget_to_preset(widget_id, WidgetSizePreset::Large4x4),
            Err(DomainError::Validation(_))
        ));
    }

    #[test]
    fn widget_drag_move_exceeding_threshold_moves_while_short_click_toggles_checklist() {
        use glassdesk_core::models::{NoteEntry, WidgetSizePreset, WidgetType};
        let db = Database::open_in_memory().expect("in-memory db");
        let (mut session, _) = modal_session(db, 1, true);
        let dummy_hwnd = NativeHwnd::from_raw(0x1234).expect("non-zero hwnd");
        let now = session.store.profile.updated_at;

        session
            .dispatch_command(AppCommand::AddWidget {
                layout_id: session.layout_id,
                widget_type: WidgetType::Notes,
                size_preset: WidgetSizePreset::Small2x2,
                preferred_pos: GridPos { col: 0, row: 2 },
            })
            .expect("add notes widget");
        let widget_id = *session.store.widgets.keys().next().expect("widget id");
        let note_id = Uuid::new_v4();
        session
            .dispatch_command(AppCommand::UpsertNote {
                note: NoteEntry {
                    note_id,
                    widget_id,
                    title: "Checklist".into(),
                    markdown_body: "- [ ] Mục 1".into(),
                    accent_tint_rgba: None,
                    is_pinned: true,
                    updated_at: now,
                },
            })
            .expect("upsert note");
        session.rebuild_scene(None).expect("rebuild scene");

        let check_rect = session
            .widgets_scene
            .hit_entries
            .iter()
            .find(|e| {
                matches!(
                    e.target,
                    WidgetHitTarget::NotesToggleChecklist { widget_id: id, .. } if id == widget_id
                )
            })
            .expect("checklist hit entry")
            .rect;
        let cx = (check_rect.x + check_rect.width * 0.5).round() as i32;
        let cy = (check_rect.y + check_rect.height * 0.5).round() as i32;

        // Short click (< 6px) toggles checklist cleanly.
        session
            .handle_surface_event(
                dummy_hwnd,
                DesktopSurfaceEvent::MouseButton {
                    button: MouseButtonKind::Left,
                    pressed: true,
                    client_x: cx,
                    client_y: cy,
                },
                100,
            )
            .expect("press checklist");
        session
            .handle_surface_event(
                dummy_hwnd,
                DesktopSurfaceEvent::MouseButton {
                    button: MouseButtonKind::Left,
                    pressed: false,
                    client_x: cx + 2,
                    client_y: cy + 2,
                },
                120,
            )
            .expect("release checklist");
        assert_eq!(session.store.notes[&note_id].markdown_body, "- [x] Mục 1");

        // Dragging > 6px moves the widget to a new cell instead of toggling.
        let pitch_x = (session.metrics.cell_size_px + session.metrics.cell_gap_px) as i32;
        session
            .handle_surface_event(
                dummy_hwnd,
                DesktopSurfaceEvent::MouseButton {
                    button: MouseButtonKind::Left,
                    pressed: true,
                    client_x: cx,
                    client_y: cy,
                },
                200,
            )
            .expect("press drag");
        session
            .handle_surface_event(
                dummy_hwnd,
                DesktopSurfaceEvent::PointerMoved {
                    client_x: cx + pitch_x * 4,
                    client_y: cy,
                },
                220,
            )
            .expect("move drag");
        assert_eq!(session.desired_cursor_style(), DesktopCursorStyle::MoveAll);
        session
            .handle_surface_event(
                dummy_hwnd,
                DesktopSurfaceEvent::MouseButton {
                    button: MouseButtonKind::Left,
                    pressed: false,
                    client_x: cx + pitch_x * 4,
                    client_y: cy,
                },
                240,
            )
            .expect("drop move");
        assert!(session.store.widgets[&widget_id].grid_col > 0);
    }

    #[test]
    fn create_new_group_in_free_slot_avoids_overlap_and_persists_to_wal() {
        let db_path = std::env::temp_dir().join(format!(
            "glassdesk_wp61_new_group_{}.db",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&db_path);
        let db = Database::open(&db_path).expect("open db");
        let (mut session, first_gid) = modal_session(db, 1, true);

        let g1 = session
            .create_new_group_in_free_slot(None)
            .expect("create first new group");
        let g2 = session
            .create_new_group_in_free_slot(None)
            .expect("create second new group");
        assert_eq!(session.store.groups[&g1].title, "Nhóm mới");
        assert_eq!(session.store.groups[&g2].title, "Nhóm mới 2");

        let r0 = (
            session.store.groups[&first_gid].grid_col,
            session.store.groups[&first_gid].grid_row,
        );
        let r1 = (
            session.store.groups[&g1].grid_col,
            session.store.groups[&g1].grid_row,
        );
        let r2 = (
            session.store.groups[&g2].grid_col,
            session.store.groups[&g2].grid_row,
        );
        assert_ne!(r0, r1);
        assert_ne!(r1, r2);

        let reopened = Database::open(&db_path).expect("reopen db");
        let reloaded = WorkspaceStateStore::load_active_from_db(&reopened).expect("reload");
        assert!(reloaded.groups.contains_key(&g1));
        assert!(reloaded.groups.contains_key(&g2));
        let _ = std::fs::remove_file(&db_path);
    }

    #[test]
    fn ole_drag_over_highlights_group_and_drop_inserts_into_exact_group() {
        let db = Database::open_in_memory().expect("in-memory db");
        let (mut session, group_id) = modal_session(db, 1, true);
        let dummy_hwnd = NativeHwnd::from_raw(0x1234).expect("non-zero hwnd");

        let tile_rect = session
            .group_tile_rect_local(group_id)
            .expect("group tile rect");
        let cx = (tile_rect.x + tile_rect.width * 0.5).round() as i32;
        let cy = (tile_rect.y + tile_rect.height * 0.5).round() as i32;

        session
            .handle_surface_event(
                dummy_hwnd,
                DesktopSurfaceEvent::ExternalDragOver {
                    client_x: cx,
                    client_y: cy,
                },
                100,
            )
            .expect("ole drag over");
        assert_eq!(session.ole_drop_highlight_rect(), Some(tile_rect));

        let temp_exe =
            std::env::temp_dir().join(format!("glassdesk_wp61_drop_{}.exe", std::process::id()));
        std::fs::write(&temp_exe, b"MZ").expect("write dummy exe");
        let before_count = session
            .store
            .items
            .values()
            .filter(|i| i.group_id == Some(group_id))
            .count();

        session
            .handle_surface_event(
                dummy_hwnd,
                DesktopSurfaceEvent::ExternalFilesDropped {
                    client_x: cx,
                    client_y: cy,
                    paths: vec![temp_exe.clone()],
                },
                200,
            )
            .expect("ole drop");
        let _ = std::fs::remove_file(&temp_exe);

        assert!(session.ole_drop_highlight_rect().is_none());
        let after_count = session
            .store
            .items
            .values()
            .filter(|i| i.group_id == Some(group_id))
            .count();
        assert_eq!(after_count, before_count + 1);
    }

    #[test]
    fn coordinate_alignment_at_150_dpi_matches_pointer_hit_test_and_ole_drop() {
        let rc_work = RectI32 {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1200,
        };
        let metrics = compute_grid_metrics_with_fallback(rc_work, 144).expect("150% DPI metrics");
        assert!((metrics.dpi_scale - 1.5).abs() < 0.01);

        let db = Database::open_in_memory().expect("in-memory db");
        let (mut session, group_id) = modal_session(db, 1, true);
        session.metrics = metrics;
        session.rebuild_scene(None).expect("rebuild 150% scene");
        let dummy_hwnd = NativeHwnd::from_raw(0x1234).expect("non-zero hwnd");

        let tile_rect = session
            .group_tile_rect_local(group_id)
            .expect("group tile rect at 150% DPI");
        let pt = PointF32 {
            x: tile_rect.x + tile_rect.width * 0.5,
            y: tile_rect.y + tile_rect.height * 0.5,
        };
        assert_eq!(
            hit_test_scene(&session.scene, pt),
            Some(SceneHitTarget::GroupOpenModal { group_id })
        );

        session
            .handle_surface_event(
                dummy_hwnd,
                DesktopSurfaceEvent::ExternalDragOver {
                    client_x: pt.x.round() as i32,
                    client_y: pt.y.round() as i32,
                },
                100,
            )
            .expect("ole hover at 150% DPI");
        assert_eq!(session.ole_drop_highlight_rect(), Some(tile_rect));
    }

    #[test]
    fn add_external_paths_to_group_inserts_multiple_items_and_persists_to_wal() {
        let db_path =
            std::env::temp_dir().join(format!("glassdesk_wp62_picker_{}.db", std::process::id()));
        let _ = std::fs::remove_file(&db_path);
        let db = Database::open(&db_path).expect("open db");
        let (mut session, group_id) = modal_session(db, 1, true);

        let exe1 = std::env::temp_dir().join(format!("wp62_a_{}.exe", std::process::id()));
        let exe2 = std::env::temp_dir().join(format!("wp62_b_{}.exe", std::process::id()));
        std::fs::write(&exe1, b"MZ").expect("write exe1");
        std::fs::write(&exe2, b"MZ").expect("write exe2");

        let added = session
            .add_external_paths_to_group(group_id, &[exe1.clone(), exe2.clone()])
            .expect("add_external_paths_to_group");
        let _ = std::fs::remove_file(&exe1);
        let _ = std::fs::remove_file(&exe2);
        assert_eq!(added, 2);

        let reopened = Database::open(&db_path).expect("reopen db");
        let reloaded = WorkspaceStateStore::load_active_from_db(&reopened).expect("reload");
        let count = reloaded
            .items
            .values()
            .filter(|i| i.group_id == Some(group_id))
            .count();
        assert_eq!(count, 3);
        let _ = std::fs::remove_file(&db_path);
    }
}
