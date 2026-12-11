//! On-Demand Rendering runtime, 4-card Liquid Glass PoC overlay, and Milestone M1 Risk Gate benchmark.
//!
//! 100% Safe Rust. All `unsafe` Win32/DirectComposition/wgpu surface code remains strictly
//! isolated inside `glassdesk-win32` and `glassdesk-render/src/context.rs`.

use std::path::Path;
use std::time::{Duration, Instant};

use glassdesk_core::models::{GlassThemeConfig, GroupDisplayStyle};
use glassdesk_core::{
    AppCommand, AppEffect, AppTarget, Database, DomainError, FocusMode, GridEntityId, GridMetrics,
    GridPlacement, GridPos, GridRect, GridSolver, GridSpan, PointF32, RectF32, RectI32,
    WorkspaceStateStore,
};
use glassdesk_render::{
    BackdropTexture, BuiltDesktopScene, BuiltModalScene, CompositionSurface,
    DualKawaseBlurPipeline, GlassCardDraw, IconRenderPipeline, LiquidGlassPipeline, ModalHitTarget,
    ModalTextInputMode, ModalTextOverlay, RenderContext, SceneHitTarget, SpringConfig, SpringRect,
    TextLabelSpec, TextRenderEngine, WallpaperFitMode, WallpaperSource, build_desktop_scene,
    build_expanded_group_modal_scene, compute_expanded_modal_rect, hit_test_modal_scene,
    hit_test_scene,
};
use glassdesk_win32::{
    DesktopSurfaceEvent, DesktopSurfaceWindow, FocusOverlayConfig, FocusOverlayEvent,
    FocusOverlayKey, FocusOverlayWindow, MonitorDescriptor, MouseButtonKind, NativeHwnd,
    SurfaceConfig, WallpaperPosition, Win32SystemEvent,
};
use uuid::Uuid;

use crate::interaction::{
    ContextMenuAction, DragInteractionController, DragVisualFeedback, TextInputBuffer,
    build_group_context_menu, build_item_context_menu, map_group_context_menu_choice,
    map_item_context_menu_choice,
};

/// `ADR-003` fallback sequence for base grid cell size on small or high-DPI displays.
const CELL_SIZE_FALLBACK_PX: [u16; 4] = [96, 72, 64, 48];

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

fn load_monitor_backdrop(
    ctx: &RenderContext,
    monitor: &MonitorDescriptor,
    width: u32,
    height: u32,
) -> Result<BackdropTexture, DomainError> {
    let wp_snapshot = glassdesk_win32::query_desktop_wallpaper()?;
    let bg = wp_snapshot.background_color;
    let bg_rgba = [bg.r, bg.g, bg.b, bg.a];
    let fit = map_wallpaper_position(wp_snapshot.position);

    let wp_source =
        match glassdesk_win32::match_wallpaper_for_monitor(&wp_snapshot, monitor.rc_monitor)
            .and_then(|info| info.wallpaper_path.clone())
        {
            Some(path) => WallpaperSource::ImageFile {
                path,
                fit,
                background_rgba: bg_rgba,
            },
            None => WallpaperSource::SolidColor { rgba: bg_rgba },
        };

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

fn sample_memory_mb() -> (f64, f64) {
    match memory_stats::memory_stats() {
        Some(usage) => (
            usage.physical_mem as f64 / (1024.0 * 1024.0),
            usage.virtual_mem as f64 / (1024.0 * 1024.0),
        ),
        None => (0.0, 0.0),
    }
}

/// Bridges `WorkspaceStateStore`, `DragInteractionController`, `SceneBuilder`,
/// `IconRenderPipeline`, `show_context_menu`, `launch_app_target`, transient `FocusOverlayWindow`,
/// and SQLite WAL persistence for a live monitor layout.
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
    /// Most recently built desktop scene.
    pub scene: BuiltDesktopScene,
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
        let scene = build_desktop_scene(&store, layout_id, &metrics, None)?;
        Ok(Self {
            store,
            layout_id,
            metrics,
            drag: DragInteractionController::new(),
            scene,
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
        })
    }

    /// Attaches the SQLite WAL [`Database`] that receives `AppEffect::PersistStateAsync` writes.
    #[must_use]
    pub fn with_database(mut self, database: Database) -> Self {
        self.database = Some(database);
        self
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
        let scene = build_expanded_group_modal_scene(
            &self.store,
            view.group_id,
            view.current_page,
            anim.spring.rect(),
            self.modal_viewport(),
            self.metrics.dpi_scale,
            filter,
            text_overlay,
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

    /// Rebuilds the desktop scene reflecting any state or drag-feedback changes.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if theme tint parsing fails.
    pub fn rebuild_scene(
        &mut self,
        merge_highlight: Option<(RectF32, f32)>,
    ) -> Result<(), DomainError> {
        self.scene =
            build_desktop_scene(&self.store, self.layout_id, &self.metrics, merge_highlight)?;
        Ok(())
    }

    /// Renders `self.scene` (Liquid Glass cards -> GPU Icon Atlas -> Vietnamese Text) onto `surface`.
    ///
    /// # Errors
    /// Returns [`DomainError::Platform`] or [`DomainError::Validation`] if rendering fails.
    #[allow(clippy::too_many_arguments)]
    pub fn render_scene_frame(
        &self,
        ctx: &RenderContext,
        surface: &CompositionSurface,
        glass_pipeline: &LiquidGlassPipeline,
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
            &self.scene.cards,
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
            &self.scene.labels,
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
                if let Some(target) = hit_test_scene(&self.scene, local_pt) {
                    match target {
                        SceneHitTarget::LibraryQuickLaunch { item_id, .. } => {
                            return self.dispatch_command(AppCommand::LaunchAppItem {
                                item_id,
                                run_as_admin: false,
                            });
                        }
                        SceneHitTarget::GroupOpenModal { group_id } => {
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
                let screen_pt = self.client_to_screen(client_x, client_y);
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
                {
                    if let Some((_, pos)) = targets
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
                }
                Ok(Vec::new())
            }
            DesktopSurfaceEvent::MouseButton {
                button: MouseButtonKind::Left,
                pressed: false,
                client_x,
                client_y,
            } => {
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
                let local_pt = PointF32 {
                    x: client_x as f32,
                    y: client_y as f32,
                };
                let screen_x = self.metrics.rc_work.left.saturating_add(client_x);
                let screen_y = self.metrics.rc_work.top.saturating_add(client_y);
                if let Some(target) = hit_test_scene(&self.scene, local_pt) {
                    return self.handle_context_menu(owner_hwnd, screen_x, screen_y, target);
                }
                Ok(Vec::new())
            }
            DesktopSurfaceEvent::ExternalDragOver { client_x, client_y } => {
                let screen_pt = self.client_to_screen(client_x, client_y);
                let targets = self.layout_drag_targets();
                let _ =
                    self.drag
                        .update_external_drag_hover(screen_pt, &self.metrics, &targets.groups);
                Ok(Vec::new())
            }
            DesktopSurfaceEvent::ExternalDragLeave => {
                self.drag.cancel_drag();
                Ok(Vec::new())
            }
            DesktopSurfaceEvent::ExternalFilesDropped {
                client_x,
                client_y,
                paths,
            } => {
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
                    let effects = self.dispatch_command(cmd)?;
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
                        ContextMenuAction::OpenTargetLocation(_) => {}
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
                        ContextMenuAction::BeginInlineRenameGroup(_) => {}
                    }
                }
            }
        }
        Ok(Vec::new())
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
}
