//! Pure, deterministic expanded-group modal scene builder.
//!
//! Builds the Liquid Glass modal layout when a `ClassicFolder` or `AppLibraryTile` expands:
//! a centered glass card with a title header, `3x3` (9) or `4x4` (16) paginated icon grid,
//! clickable page indicator dots, left/right page gutters, and `ModalHitTarget` hit-testing.
//!
//! 100% Safe Rust; zero `unsafe`, zero GPU/Win32 access.

use glassdesk_core::models::{GlassThemeConfig, ItemsPerPage};
use glassdesk_core::{DomainError, PointF32, RectF32, WorkspaceStateStore};
use uuid::Uuid;

use crate::glass_pipeline::GlassCardDraw;
use crate::luminance::{
    AdaptiveCardPalette, LuminanceGrid, apply_palette_to_glass_card, solve_adaptive_card_palette,
};
use crate::scene::{SceneIconDraw, icon_draw_for_item};
use crate::text::TextLabelSpec;

const CELL_W: f32 = 96.0;
const CELL_H: f32 = 108.0;
const ICON_SIDE: f32 = 64.0;
const GAP_X: f32 = 16.0;
const GAP_Y: f32 = 12.0;
const PAD: f32 = 28.0;
const HEADER_H: f32 = 52.0;
const FILTER_H: f32 = 34.0;
const FILTER_GAP: f32 = 10.0;
const FOOTER_H: f32 = 44.0;
const BOTTOM_PAD: f32 = 14.0;
const DOT_SIZE: f32 = 8.0;
const ACTIVE_DOT_W: f32 = 22.0;
const DOT_HIT: f32 = 24.0;
const MAX_VIEWPORT_FRACTION: f32 = 0.92;
const MODAL_CORNER_RADIUS: f32 = 28.0;

/// Active text-editing mode inside the expanded group modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ModalTextInputMode {
    /// Normal browsing mode (typing starts Quick Filter automatically).
    #[default]
    None,
    /// Inline editing of the group title in the header pill.
    RenameGroup,
    /// Live filtering of items via the Quick Filter search bar.
    QuickFilter,
}

/// Borrowed text-input overlay state rendered inside [`build_expanded_group_modal_scene`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ModalTextOverlay<'a> {
    /// Active input mode (`None`, `RenameGroup`, or `QuickFilter`).
    pub mode: ModalTextInputMode,
    /// Committed UTF-8 text in the active input buffer.
    pub committed: &'a str,
    /// Active IME preedit composition string (empty if not composing).
    pub preedit: &'a str,
}

impl<'a> ModalTextOverlay<'a> {
    /// Empty inactive text overlay.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            mode: ModalTextInputMode::None,
            committed: "",
            preedit: "",
        }
    }

    fn formatted_with_caret(&self) -> String {
        if self.preedit.is_empty() {
            format!("{}|", self.committed)
        } else {
            format!("{}[{}]|", self.committed, self.preedit)
        }
    }
}

/// Interactive target resolved by [`hit_test_modal_scene`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalHitTarget {
    /// Application icon cell inside the modal grid.
    AppItem {
        /// Item identifier.
        item_id: Uuid,
    },
    /// Clickable page indicator dot at the bottom of the modal.
    PageDot {
        /// Zero-based target page index.
        page_index: usize,
    },
    /// Left page-flip gutter inside the modal.
    PrevPage,
    /// Right page-flip gutter inside the modal.
    NextPage,
    /// Group title header strip (click begins inline rename).
    TitleHeader {
        /// Group identifier.
        group_id: Uuid,
    },
    /// Quick Filter search bar below the title header.
    FilterBar,
    /// Empty space inside the modal card (does NOT dismiss the modal).
    ModalSurface,
    /// Outside the modal card (dismisses the modal).
    OutsideBackdrop,
}

/// Associates an overlay-local bounding rectangle with a [`ModalHitTarget`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModalHitEntry {
    /// Overlay-local bounding rectangle in physical pixels.
    pub rect: RectF32,
    /// Interactive target inside `rect`.
    pub target: ModalHitTarget,
}

/// Complete, pure render scene for an expanded group modal.
#[derive(Debug, Clone)]
pub struct BuiltModalScene {
    /// Liquid Glass card draw commands (modal card first, followed by page indicator pills).
    pub cards: Vec<GlassCardDraw>,
    /// Unresolved icon draw commands for the active page.
    pub icons: Vec<SceneIconDraw>,
    /// Group title and item labels.
    pub labels: Vec<TextLabelSpec>,
    /// Interactive hit-test entries.
    pub hit_entries: Vec<ModalHitEntry>,
    /// Current (possibly spring-animated) modal card rectangle.
    pub modal_rect: RectF32,
    /// Clamped zero-based active page index.
    pub current_page: usize,
    /// Total number of pages for the active group and filter.
    pub total_pages: usize,
    /// Solved WCAG 2.1 adaptive palette for the modal card when a `LuminanceGrid` was supplied.
    pub adaptive_palette: Option<AdaptiveCardPalette>,
}

/// Returns `(cols, rows)` for the modal grid corresponding to `items_per_page`.
#[must_use]
pub const fn modal_grid_dims(items_per_page: ItemsPerPage) -> (usize, usize) {
    match items_per_page {
        ItemsPerPage::Nine => (3, 3),
        ItemsPerPage::Sixteen => (4, 4),
    }
}

fn natural_modal_size(cols: usize, rows: usize) -> (f32, f32) {
    let c = cols as f32;
    let r = rows as f32;
    let w = PAD * 2.0 + c * CELL_W + (c - 1.0) * GAP_X;
    let h =
        HEADER_H + FILTER_H + FILTER_GAP + r * CELL_H + (r - 1.0) * GAP_Y + FOOTER_H + BOTTOM_PAD;
    (w, h)
}

/// Computes the centered final modal rectangle inside `viewport` for `items_per_page` at `dpi_scale`.
#[must_use]
pub fn compute_expanded_modal_rect(
    viewport: RectF32,
    items_per_page: ItemsPerPage,
    dpi_scale: f32,
) -> RectF32 {
    let (cols, rows) = modal_grid_dims(items_per_page);
    let (nat_w, nat_h) = natural_modal_size(cols, rows);
    let dpi = dpi_scale.max(0.5);

    let mut width = nat_w * dpi;
    let mut height = nat_h * dpi;
    let fit = (viewport.width * MAX_VIEWPORT_FRACTION / width)
        .min(viewport.height * MAX_VIEWPORT_FRACTION / height)
        .clamp(0.05, 1.0);
    width *= fit;
    height *= fit;

    RectF32 {
        x: viewport.x + (viewport.width - width) * 0.5,
        y: viewport.y + (viewport.height - height) * 0.5,
        width,
        height,
    }
}

/// Purely builds a [`BuiltModalScene`] for `group_id` at `current_page` mapped into `animated_modal_rect`.
///
/// # Errors
/// Returns [`DomainError::NotFound`] if `group_id` does not exist in `store`, or
/// [`DomainError::Validation`] if the referenced theme has an invalid `#RRGGBBAA` tint.
#[allow(clippy::too_many_arguments)]
pub fn build_expanded_group_modal_scene(
    store: &WorkspaceStateStore,
    group_id: Uuid,
    current_page: usize,
    animated_modal_rect: RectF32,
    viewport: RectF32,
    dpi_scale: f32,
    filter: Option<&str>,
    text_overlay: ModalTextOverlay<'_>,
) -> Result<BuiltModalScene, DomainError> {
    build_expanded_group_modal_scene_with_luminance(
        store,
        group_id,
        current_page,
        animated_modal_rect,
        viewport,
        dpi_scale,
        filter,
        text_overlay,
        None,
    )
}

/// Purely builds a [`BuiltModalScene`] for `group_id` with optional [`LuminanceGrid`] adaptive contrast.
///
/// # Errors
/// Returns [`DomainError::NotFound`] if `group_id` does not exist in `store`, or
/// [`DomainError::Validation`] if the referenced theme has an invalid `#RRGGBBAA` tint.
#[allow(clippy::too_many_arguments)]
pub fn build_expanded_group_modal_scene_with_luminance(
    store: &WorkspaceStateStore,
    group_id: Uuid,
    current_page: usize,
    animated_modal_rect: RectF32,
    viewport: RectF32,
    dpi_scale: f32,
    filter: Option<&str>,
    text_overlay: ModalTextOverlay<'_>,
    luminance_grid: Option<&LuminanceGrid>,
) -> Result<BuiltModalScene, DomainError> {
    let group = store
        .groups
        .get(&group_id)
        .ok_or_else(|| DomainError::NotFound(format!("app group {group_id} not found")))?;

    let theme = group
        .theme_override_id
        .and_then(|id| store.themes.get(&id))
        .or_else(|| store.themes.get(&store.profile.default_theme_id))
        .cloned()
        .unwrap_or_else(GlassThemeConfig::default_liquid_glass);

    let (page_items, total_pages) = store.page_items_for_group(group_id, current_page, filter);
    let current_page = current_page.min(total_pages.saturating_sub(1));

    let (cols, rows) = modal_grid_dims(group.items_per_page);
    let (nat_w, nat_h) = natural_modal_size(cols, rows);
    let final_rect = compute_expanded_modal_rect(viewport, group.items_per_page, dpi_scale);
    let ls = final_rect.width / nat_w;

    let sx = if final_rect.width > 0.0 {
        animated_modal_rect.width / final_rect.width
    } else {
        1.0
    };
    let sy = if final_rect.height > 0.0 {
        animated_modal_rect.height / final_rect.height
    } else {
        1.0
    };
    let progress = sx.min(sy).clamp(0.0, 1.0);
    let content_alpha = progress * progress;

    let map = |dx: f32, dy: f32, dw: f32, dh: f32| -> RectF32 {
        RectF32 {
            x: animated_modal_rect.x + dx * ls * sx,
            y: animated_modal_rect.y + dy * ls * sy,
            width: dw * ls * sx,
            height: dh * ls * sy,
        }
    };

    let adaptive_palette = luminance_grid.map(|grid| {
        let region = grid.sample_rect(animated_modal_rect, [viewport.width, viewport.height]);
        solve_adaptive_card_palette(&theme, region, None)
    });

    let mut scene = BuiltModalScene {
        cards: Vec::new(),
        icons: Vec::new(),
        labels: Vec::new(),
        hit_entries: Vec::new(),
        modal_rect: animated_modal_rect,
        current_page,
        total_pages,
        adaptive_palette,
    };

    // 1. Main Liquid Glass modal card.
    let mut modal_card = GlassCardDraw::from_theme(animated_modal_rect, &theme, dpi_scale)?;
    modal_card.corner_radius_px =
        (MODAL_CORNER_RADIUS * ls * sx.min(sy)).max(modal_card.corner_radius_px * progress);
    modal_card.opacity = (theme.opacity + 0.12).clamp(0.05, 0.95);
    if let Some(ref palette) = adaptive_palette {
        apply_palette_to_glass_card(&mut modal_card, palette);
        modal_card.opacity = palette
            .adjusted_opacity
            .max((theme.opacity + 0.12).clamp(0.05, 0.72));
    }
    scene.cards.push(modal_card);

    let text_alpha =
        |a: u8| -> u8 { (f32::from(a) * content_alpha).round().clamp(0.0, 255.0) as u8 };
    let primary_rgb: [u8; 3] = adaptive_palette.map_or([255, 255, 255], |p| {
        [
            (p.primary_text_rgba[0].clamp(0.0, 1.0) * 255.0).round() as u8,
            (p.primary_text_rgba[1].clamp(0.0, 1.0) * 255.0).round() as u8,
            (p.primary_text_rgba[2].clamp(0.0, 1.0) * 255.0).round() as u8,
        ]
    });
    let secondary_rgb: [u8; 3] = adaptive_palette.map_or([255, 255, 255], |p| {
        [
            (p.secondary_text_rgba[0].clamp(0.0, 1.0) * 255.0).round() as u8,
            (p.secondary_text_rgba[1].clamp(0.0, 1.0) * 255.0).round() as u8,
            (p.secondary_text_rgba[2].clamp(0.0, 1.0) * 255.0).round() as u8,
        ]
    });

    // 2. Title header (static title or highlighted Inline Rename input pill).
    let header_rect = map(0.0, 0.0, nat_w, HEADER_H);
    let title_bounds = map(PAD, 12.0, nat_w - PAD * 2.0, HEADER_H - 18.0);
    let title_text = if text_overlay.mode == ModalTextInputMode::RenameGroup {
        let mut pill = GlassCardDraw::from_theme(
            map(PAD - 8.0, 8.0, nat_w - (PAD - 8.0) * 2.0, HEADER_H - 14.0),
            &theme,
            dpi_scale,
        )?;
        pill.corner_radius_px = 10.0 * ls * sx.min(sy);
        pill.opacity = 0.36 * content_alpha.max(0.05);
        pill.specular_intensity = 0.95;
        pill.refraction_strength = 0.0;
        scene.cards.push(pill);
        text_overlay.formatted_with_caret()
    } else {
        group.title.clone()
    };
    scene.labels.push(TextLabelSpec {
        text: title_text,
        bounds: title_bounds,
        font_size_px: 20.0 * ls * sy,
        line_height_px: 26.0 * ls * sy,
        color_rgba: [
            primary_rgb[0],
            primary_rgb[1],
            primary_rgb[2],
            text_alpha(250),
        ],
        bold: true,
    });
    scene.hit_entries.push(ModalHitEntry {
        rect: header_rect,
        target: ModalHitTarget::TitleHeader { group_id },
    });

    // 2b. Quick Filter search bar below the title header.
    let filter_rect = map(PAD, HEADER_H, nat_w - PAD * 2.0, FILTER_H);
    let mut filter_pill = GlassCardDraw::from_theme(filter_rect, &theme, dpi_scale)?;
    filter_pill.corner_radius_px = (FILTER_H * 0.5) * ls * sx.min(sy);
    let filter_focused = text_overlay.mode == ModalTextInputMode::QuickFilter;
    filter_pill.opacity = if filter_focused { 0.30 } else { 0.16 } * content_alpha.max(0.05);
    filter_pill.specular_intensity = if filter_focused { 0.90 } else { 0.35 };
    filter_pill.refraction_strength = 0.0;
    scene.cards.push(filter_pill);

    let (filter_display, filter_alpha) = if filter_focused {
        (text_overlay.formatted_with_caret(), text_alpha(245))
    } else if let Some(q) = filter.filter(|q| !q.trim().is_empty()) {
        (q.to_string(), text_alpha(230))
    } else {
        ("Lọc nhanh...".to_string(), text_alpha(150))
    };
    scene.labels.push(TextLabelSpec {
        text: filter_display,
        bounds: map(
            PAD + 12.0,
            HEADER_H + 6.0,
            nat_w - PAD * 2.0 - 24.0,
            FILTER_H - 10.0,
        ),
        font_size_px: 13.0 * ls * sy,
        line_height_px: 18.0 * ls * sy,
        color_rgba: [
            secondary_rgb[0],
            secondary_rgb[1],
            secondary_rgb[2],
            filter_alpha,
        ],
        bold: false,
    });
    scene.hit_entries.push(ModalHitEntry {
        rect: filter_rect,
        target: ModalHitTarget::FilterBar,
    });

    // 3. Paginated 3x3 or 4x4 icon grid (or Vietnamese empty-filter state).
    let grid_top = HEADER_H + FILTER_H + FILTER_GAP;
    if page_items.is_empty() && filter.is_some_and(|q| !q.trim().is_empty()) {
        let grid_h = (rows as f32) * CELL_H + ((rows as f32) - 1.0) * GAP_Y;
        scene.labels.push(TextLabelSpec {
            text: "Không tìm thấy ứng dụng phù hợp".to_string(),
            bounds: map(PAD, grid_top + grid_h * 0.42, nat_w - PAD * 2.0, 32.0),
            font_size_px: 15.0 * ls * sy,
            line_height_px: 22.0 * ls * sy,
            color_rgba: [
                secondary_rgb[0],
                secondary_rgb[1],
                secondary_rgb[2],
                text_alpha(200),
            ],
            bold: false,
        });
    } else {
        for (idx, item) in page_items.iter().enumerate() {
            let col = (idx % cols) as f32;
            let row = (idx / cols) as f32;
            let cell_x = PAD + col * (CELL_W + GAP_X);
            let cell_y = grid_top + row * (CELL_H + GAP_Y);

            let icon_rect = map(
                cell_x + (CELL_W - ICON_SIDE) * 0.5,
                cell_y + 4.0,
                ICON_SIDE,
                ICON_SIDE,
            );
            let mut icon = icon_draw_for_item(item, icon_rect, ICON_SIDE * 0.22 * ls * sx.min(sy));
            icon.opacity = content_alpha;
            scene.icons.push(icon);

            scene.labels.push(TextLabelSpec {
                text: item.label.clone(),
                bounds: map(cell_x, cell_y + ICON_SIDE + 8.0, CELL_W, 32.0),
                font_size_px: 11.5 * ls * sy,
                line_height_px: 15.0 * ls * sy,
                color_rgba: [
                    primary_rgb[0],
                    primary_rgb[1],
                    primary_rgb[2],
                    text_alpha(245),
                ],
                bold: false,
            });

            scene.hit_entries.push(ModalHitEntry {
                rect: map(cell_x, cell_y, CELL_W, CELL_H),
                target: ModalHitTarget::AppItem {
                    item_id: item.item_id,
                },
            });
        }
    }

    // 4. Page indicator dots + left/right gutters when paginated.
    if total_pages > 1 {
        let footer_top = nat_h - FOOTER_H - BOTTOM_PAD;
        let n = total_pages as f32;
        let total_w = (n - 1.0) * DOT_SIZE + ACTIVE_DOT_W + (n - 1.0) * 10.0;
        let mut cursor = (nat_w - total_w) * 0.5;
        let dot_y = footer_top + (FOOTER_H - DOT_SIZE) * 0.5;

        for page_index in 0..total_pages {
            let is_active = page_index == current_page;
            let w = if is_active { ACTIVE_DOT_W } else { DOT_SIZE };
            let visible = map(cursor, dot_y, w, DOT_SIZE);

            let mut dot = GlassCardDraw::from_theme(visible, &theme, dpi_scale)?;
            dot.corner_radius_px = visible.height * 0.5;
            let base_opacity = if is_active { 0.9 } else { 0.35 };
            dot.opacity = base_opacity * content_alpha.max(0.05);
            dot.specular_intensity = if is_active { 1.0 } else { 0.2 };
            dot.refraction_strength = 0.0;
            scene.cards.push(dot);

            let hit_cx = cursor + w * 0.5;
            scene.hit_entries.push(ModalHitEntry {
                rect: map(
                    hit_cx - DOT_HIT * 0.5,
                    footer_top + (FOOTER_H - DOT_HIT) * 0.5,
                    DOT_HIT,
                    DOT_HIT,
                ),
                target: ModalHitTarget::PageDot { page_index },
            });
            cursor += w + 10.0;
        }

        let gutter_h = nat_h - grid_top - FOOTER_H - BOTTOM_PAD;
        scene.hit_entries.push(ModalHitEntry {
            rect: map(0.0, grid_top, PAD, gutter_h),
            target: ModalHitTarget::PrevPage,
        });
        scene.hit_entries.push(ModalHitEntry {
            rect: map(nat_w - PAD, grid_top, PAD, gutter_h),
            target: ModalHitTarget::NextPage,
        });
    }

    // 5. Empty modal space stays open (does NOT dismiss).
    scene.hit_entries.push(ModalHitEntry {
        rect: animated_modal_rect,
        target: ModalHitTarget::ModalSurface,
    });

    Ok(scene)
}

/// Hit-tests an overlay-local physical pixel `point` against `scene`.
#[must_use]
pub fn hit_test_modal_scene(scene: &BuiltModalScene, point: PointF32) -> ModalHitTarget {
    if !scene.modal_rect.contains(point) {
        return ModalHitTarget::OutsideBackdrop;
    }

    for entry in &scene.hit_entries {
        if matches!(entry.target, ModalHitTarget::PageDot { .. }) && entry.rect.contains(point) {
            return entry.target;
        }
    }
    for entry in &scene.hit_entries {
        if !matches!(
            entry.target,
            ModalHitTarget::ModalSurface | ModalHitTarget::TitleHeader { .. }
        ) && entry.rect.contains(point)
        {
            return entry.target;
        }
    }
    for entry in &scene.hit_entries {
        if matches!(entry.target, ModalHitTarget::TitleHeader { .. }) && entry.rect.contains(point)
        {
            return entry.target;
        }
    }
    ModalHitTarget::ModalSurface
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn grid_dims_match_items_per_page() {
        assert_eq!(modal_grid_dims(ItemsPerPage::Nine), (3, 3));
        assert_eq!(modal_grid_dims(ItemsPerPage::Sixteen), (4, 4));
    }

    #[test]
    fn modal_rect_is_centered_and_fits_viewport() {
        let vp = RectF32 {
            x: 0.0,
            y: 0.0,
            width: 1920.0,
            height: 1200.0,
        };
        let r9 = compute_expanded_modal_rect(vp, ItemsPerPage::Nine, 1.5);
        let r16 = compute_expanded_modal_rect(vp, ItemsPerPage::Sixteen, 1.5);
        assert!(r16.width > r9.width && r16.height > r9.height);
        for r in [r9, r16] {
            assert!(((r.x + r.width * 0.5) - 960.0).abs() < 0.01);
            assert!(((r.y + r.height * 0.5) - 600.0).abs() < 0.01);
            assert!(r.width <= vp.width * 0.93 && r.height <= vp.height * 0.93);
        }
    }
}
