//! Pure, deterministic desktop scene builder transforming `WorkspaceStateStore` entities
//! into Liquid Glass cards, rounded icon draws, Vietnamese labels, and hit-test targets
//! for Standalone items, `ClassicFolder` (3×3 preview), and `AppLibraryTile` (`DEC-03`).

use std::path::PathBuf;

use glassdesk_core::models::{AppGroup, AppItem, GlassThemeConfig, GroupDisplayStyle};
use glassdesk_core::{
    DomainError, GridMetrics, GridPos, GridRect, GridSpan, PointF32, RectF32, RectI32,
    WorkspaceStateStore,
};
use uuid::Uuid;

use crate::glass_pipeline::GlassCardDraw;
use crate::icon_atlas::{IconDraw, IconFallbackKind, IconRenderPipeline};
use crate::luminance::{
    AdaptiveCardPalette, LuminanceGrid, apply_palette_to_glass_card, solve_adaptive_card_palette,
};
use crate::text::TextLabelSpec;

/// Interactive target resolved by [`hit_test_scene`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneHitTarget {
    /// Standalone 1×1 application shortcut on the desktop grid.
    StandaloneItem {
        /// Item identifier.
        item_id: Uuid,
    },
    /// Opens the expanded folder modal (`ClassicFolder` tile or `AppLibraryTile` overflow quadrant).
    GroupOpenModal {
        /// Group identifier.
        group_id: Uuid,
    },
    /// One of the 3 large quick-launch icons inside an `AppLibraryTile` (single-click launch).
    LibraryQuickLaunch {
        /// Owning group identifier.
        group_id: Uuid,
        /// Quick-launch item identifier.
        item_id: Uuid,
    },
}

/// Associates a surface-local bounding rectangle with a [`SceneHitTarget`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SceneHitEntry {
    /// Surface-local bounding rectangle in physical pixels.
    pub rect: RectF32,
    /// Interactive target inside `rect`.
    pub target: SceneHitTarget,
}

/// Unresolved icon draw command emitted by [`build_desktop_scene`] before GPU atlas lookup.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneIconDraw {
    /// Surface-local bounding rectangle in physical pixels.
    pub rect: RectF32,
    /// Stable cache key for [`IconRenderPipeline::ensure_icon_loaded`].
    pub icon_key: String,
    /// Optional local PNG path (`custom_icon_path` prioritized over `icon_cache_path`).
    pub icon_path: Option<PathBuf>,
    /// Procedural fallback badge used if `icon_path` is absent or fails to load.
    pub fallback_kind: IconFallbackKind,
    /// Rounded-square clip radius in physical pixels.
    pub corner_radius: f32,
    /// Icon opacity (`0.0..=1.0`).
    pub opacity: f32,
}

/// Complete, pure desktop render scene built for a single monitor layout.
#[derive(Debug, Clone, Default)]
pub struct BuiltDesktopScene {
    /// Liquid Glass card draw commands (back-to-front order).
    pub cards: Vec<GlassCardDraw>,
    /// Unresolved icon draw commands (resolved against `IconRenderPipeline` during render).
    pub icons: Vec<SceneIconDraw>,
    /// Text labels (group titles and standalone item names).
    pub labels: Vec<TextLabelSpec>,
    /// Interactive hit-test entries (most-specific targets ordered before containers).
    pub hit_entries: Vec<SceneHitEntry>,
    /// Surface-local `RectI32` bounds of all interactive glass cards for `SetWindowRgn`.
    pub interactive_bounds: Vec<RectI32>,
    /// Per-card WCAG 2.1 adaptive palettes when a `LuminanceGrid` was supplied.
    pub adaptive_palettes: Vec<AdaptiveCardPalette>,
}

impl BuiltDesktopScene {
    /// Resolves all [`SceneIconDraw`] entries against `icon_pipeline` into GPU-ready [`IconDraw`]s.
    pub fn resolve_icon_draws(
        &self,
        ctx: &crate::RenderContext,
        icon_pipeline: &mut IconRenderPipeline,
    ) -> Vec<IconDraw> {
        self.icons
            .iter()
            .map(|entry| {
                let slot = icon_pipeline.ensure_icon_loaded(
                    ctx,
                    &entry.icon_key,
                    entry.icon_path.as_deref(),
                    entry.fallback_kind,
                );
                IconDraw {
                    rect: entry.rect,
                    slot,
                    corner_radius: entry.corner_radius,
                    opacity: entry.opacity,
                }
            })
            .collect()
    }
}

/// Purely builds a [`BuiltDesktopScene`] for `layout_id` from `store` and `metrics`.
///
/// `merge_highlight` optionally specifies a surface-local `(RectF32, progress)` highlight ring
/// for active 300ms Drag-to-Merge feedback.
///
/// # Errors
/// Returns [`DomainError::Validation`] if a referenced theme has an invalid `#RRGGBBAA` tint.
pub fn build_desktop_scene(
    store: &WorkspaceStateStore,
    layout_id: Uuid,
    metrics: &GridMetrics,
    merge_highlight: Option<(RectF32, f32)>,
) -> Result<BuiltDesktopScene, DomainError> {
    build_desktop_scene_with_luminance(store, layout_id, metrics, merge_highlight, None)
}

/// Purely builds a [`BuiltDesktopScene`] for `layout_id` from `store`, `metrics`, and an
/// optional cached [`LuminanceGrid`] for per-card WCAG 2.1 adaptive contrast.
///
/// # Errors
/// Returns [`DomainError::Validation`] if a referenced theme has an invalid `#RRGGBBAA` tint.
pub fn build_desktop_scene_with_luminance(
    store: &WorkspaceStateStore,
    layout_id: Uuid,
    metrics: &GridMetrics,
    merge_highlight: Option<(RectF32, f32)>,
    luminance_grid: Option<&LuminanceGrid>,
) -> Result<BuiltDesktopScene, DomainError> {
    let mut scene = BuiltDesktopScene::default();
    let default_theme = store
        .themes
        .get(&store.profile.default_theme_id)
        .cloned()
        .unwrap_or_else(GlassThemeConfig::default_liquid_glass);

    let origin_x = metrics.rc_work.left as f32;
    let origin_y = metrics.rc_work.top as f32;
    let dpi_scale = metrics.dpi_scale;
    let viewport = [
        metrics.rc_work.width().max(1) as f32,
        metrics.rc_work.height().max(1) as f32,
    ];

    let to_local_rect = |screen_rect: RectF32| -> RectF32 {
        RectF32 {
            x: screen_rect.x - origin_x,
            y: screen_rect.y - origin_y,
            width: screen_rect.width,
            height: screen_rect.height,
        }
    };

    // 1. Standalone 1x1 AppItems on this layout.
    for item in store
        .items
        .values()
        .filter(|i| i.layout_id == layout_id && i.group_id.is_none())
    {
        if let (Some(col), Some(row)) = (item.grid_col, item.grid_row) {
            let cell_local = to_local_rect(metrics.grid_to_pixel(GridRect {
                pos: GridPos { col, row },
                span: GridSpan { cols: 1, rows: 1 },
            }));
            append_standalone_item(
                &mut scene,
                item,
                cell_local,
                &default_theme,
                dpi_scale,
                viewport,
                luminance_grid,
            )?;
        }
    }

    // 2. AppGroups (ClassicFolder and AppLibraryTile) on this layout.
    for group in store.groups.values().filter(|g| g.layout_id == layout_id) {
        let group_theme = group
            .theme_override_id
            .and_then(|tid| store.themes.get(&tid))
            .unwrap_or(&default_theme);

        let card_local = to_local_rect(metrics.grid_to_pixel(GridRect {
            pos: GridPos {
                col: group.grid_col,
                row: group.grid_row,
            },
            span: GridSpan {
                cols: group.col_span,
                rows: group.row_span,
            },
        }));

        match group.display_style {
            GroupDisplayStyle::ClassicFolder => {
                append_classic_folder(
                    &mut scene,
                    store,
                    group,
                    card_local,
                    group_theme,
                    dpi_scale,
                    viewport,
                    luminance_grid,
                )?;
            }
            GroupDisplayStyle::AppLibraryTile => {
                append_app_library_tile(
                    &mut scene,
                    store,
                    group,
                    card_local,
                    group_theme,
                    dpi_scale,
                    viewport,
                    luminance_grid,
                )?;
            }
        }
    }

    // 3. Optional 300ms Drag-to-Merge highlight overlay.
    if let Some((rect, progress)) = merge_highlight {
        let p = progress.clamp(0.0, 1.0);
        let pad = 6.0 * dpi_scale * (1.0 - p * 0.35);
        let ring_rect = RectF32 {
            x: rect.x - pad,
            y: rect.y - pad,
            width: rect.width + pad * 2.0,
            height: rect.height + pad * 2.0,
        };
        let mut highlight_card = GlassCardDraw::from_theme(ring_rect, &default_theme, dpi_scale)?;
        highlight_card.opacity = 0.22 + 0.35 * p;
        highlight_card.specular_intensity = 0.95;
        scene.cards.push(highlight_card);
    }

    Ok(scene)
}

/// Hit-tests a surface-local physical pixel coordinate against `scene`.
///
/// Checks specific quick-launch targets before enclosing group/item containers.
#[must_use]
pub fn hit_test_scene(scene: &BuiltDesktopScene, point: PointF32) -> Option<SceneHitTarget> {
    // Pass 1: Specific quick-launch icons inside AppLibraryTile.
    for entry in &scene.hit_entries {
        if matches!(entry.target, SceneHitTarget::LibraryQuickLaunch { .. })
            && entry.rect.contains(point)
        {
            return Some(entry.target);
        }
    }
    // Pass 2: Standalone items and group modal triggers.
    for entry in &scene.hit_entries {
        if entry.rect.contains(point) {
            return Some(entry.target);
        }
    }
    None
}

fn rgba_f32_to_u8(rgba: [f32; 4]) -> [u8; 4] {
    [
        (rgba[0].clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgba[1].clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgba[2].clamp(0.0, 1.0) * 255.0).round() as u8,
        (rgba[3].clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

fn solve_card_adaptive(
    card: &mut GlassCardDraw,
    theme: &GlassThemeConfig,
    card_rect: RectF32,
    viewport: [f32; 2],
    luminance_grid: Option<&LuminanceGrid>,
    scene: &mut BuiltDesktopScene,
) -> [u8; 4] {
    if let Some(grid) = luminance_grid {
        let region = grid.sample_rect(card_rect, viewport);
        let palette = solve_adaptive_card_palette(theme, region, None);
        apply_palette_to_glass_card(card, &palette);
        scene.adaptive_palettes.push(palette);
        rgba_f32_to_u8(palette.primary_text_rgba)
    } else {
        [255, 255, 255, 245]
    }
}

fn append_standalone_item(
    scene: &mut BuiltDesktopScene,
    item: &AppItem,
    cell_rect: RectF32,
    theme: &GlassThemeConfig,
    dpi_scale: f32,
    viewport: [f32; 2],
    luminance_grid: Option<&LuminanceGrid>,
) -> Result<(), DomainError> {
    let mut card = GlassCardDraw::from_theme(cell_rect, theme, dpi_scale)?;
    card.opacity = (theme.opacity * 0.75).max(0.08);
    let label_color =
        solve_card_adaptive(&mut card, theme, cell_rect, viewport, luminance_grid, scene);
    scene.cards.push(card);
    scene.interactive_bounds.push(rect_f32_to_i32(cell_rect));

    let label_h = 20.0 * dpi_scale;
    let pad = 10.0 * dpi_scale;
    let icon_side = (cell_rect.width - pad * 2.0)
        .min(cell_rect.height - label_h - pad * 1.5)
        .max(24.0);
    let icon_rect = RectF32 {
        x: cell_rect.x + (cell_rect.width - icon_side) * 0.5,
        y: cell_rect.y + pad * 0.75,
        width: icon_side,
        height: icon_side,
    };

    scene
        .icons
        .push(icon_draw_for_item(item, icon_rect, icon_side * 0.22));

    scene.labels.push(TextLabelSpec {
        text: item.label.clone(),
        bounds: RectF32 {
            x: cell_rect.x + 4.0 * dpi_scale,
            y: icon_rect.y + icon_rect.height + 3.0 * dpi_scale,
            width: (cell_rect.width - 8.0 * dpi_scale).max(16.0),
            height: label_h,
        },
        font_size_px: 11.5 * dpi_scale,
        line_height_px: 15.0 * dpi_scale,
        color_rgba: label_color,
        bold: false,
    });

    scene.hit_entries.push(SceneHitEntry {
        rect: cell_rect,
        target: SceneHitTarget::StandaloneItem {
            item_id: item.item_id,
        },
    });

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn append_classic_folder(
    scene: &mut BuiltDesktopScene,
    store: &WorkspaceStateStore,
    group: &AppGroup,
    card_rect: RectF32,
    theme: &GlassThemeConfig,
    dpi_scale: f32,
    viewport: [f32; 2],
    luminance_grid: Option<&LuminanceGrid>,
) -> Result<(), DomainError> {
    let mut card = GlassCardDraw::from_theme(card_rect, theme, dpi_scale)?;
    let label_color =
        solve_card_adaptive(&mut card, theme, card_rect, viewport, luminance_grid, scene);
    scene.cards.push(card);
    scene.interactive_bounds.push(rect_f32_to_i32(card_rect));

    let pad = 14.0 * dpi_scale;
    let gap = 7.0 * dpi_scale;
    let label_reserve = if group.show_label {
        22.0 * dpi_scale
    } else {
        0.0
    };

    let inner_w = (card_rect.width - pad * 2.0).max(24.0);
    let inner_h = (card_rect.height - pad * 2.0 - label_reserve).max(24.0);
    let cell_w = ((inner_w - gap * 2.0) / 3.0).max(8.0);
    let cell_h = ((inner_h - gap * 2.0) / 3.0).max(8.0);
    let mini_side = cell_w.min(cell_h);

    let grid_w = mini_side * 3.0 + gap * 2.0;
    let grid_h = mini_side * 3.0 + gap * 2.0;
    let start_x = card_rect.x + (card_rect.width - grid_w) * 0.5;
    let start_y = card_rect.y + pad + (inner_h - grid_h) * 0.5;

    let ordered = store.ordered_items_for_group(group.group_id, None);
    for (idx, item) in ordered.into_iter().take(9).enumerate() {
        let col = (idx % 3) as f32;
        let row = (idx / 3) as f32;
        let mini_rect = RectF32 {
            x: start_x + col * (mini_side + gap),
            y: start_y + row * (mini_side + gap),
            width: mini_side,
            height: mini_side,
        };
        scene
            .icons
            .push(icon_draw_for_item(item, mini_rect, mini_side * 0.24));
    }

    if group.show_label {
        append_group_title_label(scene, group, card_rect, dpi_scale, label_color);
    }

    scene.hit_entries.push(SceneHitEntry {
        rect: card_rect,
        target: SceneHitTarget::GroupOpenModal {
            group_id: group.group_id,
        },
    });

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn append_app_library_tile(
    scene: &mut BuiltDesktopScene,
    store: &WorkspaceStateStore,
    group: &AppGroup,
    card_rect: RectF32,
    theme: &GlassThemeConfig,
    dpi_scale: f32,
    viewport: [f32; 2],
    luminance_grid: Option<&LuminanceGrid>,
) -> Result<(), DomainError> {
    let mut card = GlassCardDraw::from_theme(card_rect, theme, dpi_scale)?;
    let label_color =
        solve_card_adaptive(&mut card, theme, card_rect, viewport, luminance_grid, scene);
    scene.cards.push(card);
    scene.interactive_bounds.push(rect_f32_to_i32(card_rect));

    let pad = 14.0 * dpi_scale;
    let gap = 10.0 * dpi_scale;
    let label_reserve = if group.show_label {
        22.0 * dpi_scale
    } else {
        0.0
    };

    let inner_w = (card_rect.width - pad * 2.0).max(24.0);
    let inner_h = (card_rect.height - pad * 2.0 - label_reserve).max(24.0);
    let quad_side = (((inner_w - gap) * 0.5).min((inner_h - gap) * 0.5)).max(16.0);

    let total_w = quad_side * 2.0 + gap;
    let total_h = quad_side * 2.0 + gap;
    let origin_x = card_rect.x + (card_rect.width - total_w) * 0.5;
    let origin_y = card_rect.y + pad + (inner_h - total_h) * 0.5;

    let quadrant_rect = |col: usize, row: usize| -> RectF32 {
        RectF32 {
            x: origin_x + (col as f32) * (quad_side + gap),
            y: origin_y + (row as f32) * (quad_side + gap),
            width: quad_side,
            height: quad_side,
        }
    };

    let quick_slots = [
        quadrant_rect(0, 0),
        quadrant_rect(1, 0),
        quadrant_rect(0, 1),
    ];
    let overflow_rect = quadrant_rect(1, 1);

    if let Some(preview) = store.app_library_tile_preview(group.group_id) {
        // Top-3 large quick-launch icons (single-click launch).
        for (idx, item_id) in preview.quick_launch_items.into_iter().take(3).enumerate() {
            if let Some(item) = store.items.get(&item_id) {
                let rect = quick_slots[idx];
                scene
                    .icons
                    .push(icon_draw_for_item(item, rect, quad_side * 0.24));
                scene.hit_entries.push(SceneHitEntry {
                    rect,
                    target: SceneHitTarget::LibraryQuickLaunch {
                        group_id: group.group_id,
                        item_id,
                    },
                });
            }
        }

        // Bottom-right 2x2 miniature overflow quadrant (click opens expanded modal).
        let mut overflow_pill = GlassCardDraw::from_theme(overflow_rect, theme, dpi_scale)?;
        overflow_pill.corner_radius_px = quad_side * 0.24;
        overflow_pill.opacity = (theme.opacity * 0.85).clamp(0.12, 0.75);
        scene.cards.push(overflow_pill);

        let mini_pad = 4.0 * dpi_scale;
        let mini_gap = 3.0 * dpi_scale;
        let mini_side = ((quad_side - mini_pad * 2.0 - mini_gap) * 0.5).max(6.0);

        for (idx, item_id) in preview
            .overflow_preview_items
            .into_iter()
            .take(4)
            .enumerate()
        {
            if let Some(item) = store.items.get(&item_id) {
                let c = (idx % 2) as f32;
                let r = (idx / 2) as f32;
                let mrect = RectF32 {
                    x: overflow_rect.x + mini_pad + c * (mini_side + mini_gap),
                    y: overflow_rect.y + mini_pad + r * (mini_side + mini_gap),
                    width: mini_side,
                    height: mini_side,
                };
                scene
                    .icons
                    .push(icon_draw_for_item(item, mrect, mini_side * 0.25));
            }
        }
    }

    if group.show_label {
        append_group_title_label(scene, group, card_rect, dpi_scale, label_color);
    }

    // Overflow quadrant + card fallback opens the expanded folder modal.
    scene.hit_entries.push(SceneHitEntry {
        rect: overflow_rect,
        target: SceneHitTarget::GroupOpenModal {
            group_id: group.group_id,
        },
    });
    scene.hit_entries.push(SceneHitEntry {
        rect: card_rect,
        target: SceneHitTarget::GroupOpenModal {
            group_id: group.group_id,
        },
    });

    Ok(())
}

fn append_group_title_label(
    scene: &mut BuiltDesktopScene,
    group: &AppGroup,
    card_rect: RectF32,
    dpi_scale: f32,
    color_rgba: [u8; 4],
) {
    let label_h = 20.0 * dpi_scale;
    scene.labels.push(TextLabelSpec {
        text: group.title.clone(),
        bounds: RectF32 {
            x: card_rect.x + 10.0 * dpi_scale,
            y: card_rect.y + card_rect.height - label_h - 4.0 * dpi_scale,
            width: (card_rect.width - 20.0 * dpi_scale).max(16.0),
            height: label_h,
        },
        font_size_px: 12.5 * dpi_scale,
        line_height_px: 17.0 * dpi_scale,
        color_rgba,
        bold: true,
    });
}

pub(crate) fn icon_draw_for_item(
    item: &AppItem,
    rect: RectF32,
    corner_radius: f32,
) -> SceneIconDraw {
    // Always prioritize user custom_icon_path over auto-extracted icon_cache_path.
    let icon_path = item
        .custom_icon_path
        .as_deref()
        .or(item.icon_cache_path.as_deref())
        .map(PathBuf::from);
    let icon_key = icon_path
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| format!("item:{}", item.item_id));

    SceneIconDraw {
        rect,
        icon_key,
        icon_path,
        fallback_kind: IconFallbackKind::from_target_type(item.target_type),
        corner_radius,
        opacity: 1.0,
    }
}

fn rect_f32_to_i32(r: RectF32) -> RectI32 {
    RectI32 {
        left: r.x.floor() as i32,
        top: r.y.floor() as i32,
        right: (r.x + r.width).ceil() as i32,
        bottom: (r.y + r.height).ceil() as i32,
    }
}
