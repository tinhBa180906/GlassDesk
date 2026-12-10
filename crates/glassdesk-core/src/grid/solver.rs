//! DPI-aware `rcWork` grid metrics, Snap-to-Grid conversions, collision detection,
//! nearest-free-slot search, and deterministic layout reflow.

use crate::DomainError;
use crate::grid::geometry::{
    GridEntityId, GridPlacement, GridPos, GridRect, GridSpan, PointF32, RectF32, RectI32,
};

/// Computed DPI-aware desktop grid geometry centered strictly inside a monitor's `rcWork` area.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridMetrics {
    /// Monitor work area excluding the Windows Taskbar (`rcWork`).
    pub rc_work: RectI32,
    /// Monitor effective DPI (`>= 96`).
    pub dpi: u32,
    /// Scaling factor relative to 96 DPI (`dpi / 96.0`).
    pub dpi_scale: f32,
    /// Scaled square cell size in physical pixels.
    pub cell_size_px: f32,
    /// Scaled outer margin in physical pixels.
    pub outer_margin_px: f32,
    /// Scaled inter-cell gap in physical pixels.
    pub cell_gap_px: f32,
    /// Maximum number of fitting columns (`>= 4`).
    pub grid_cols: u16,
    /// Maximum number of fitting rows (`>= 4`).
    pub grid_rows: u16,
    /// Centered grid left origin in virtual desktop pixels.
    pub origin_x: f32,
    /// Centered grid top origin in virtual desktop pixels.
    pub origin_y: f32,
}

impl GridMetrics {
    /// Computes DPI-scaled grid dimensions and centered pixel origin strictly inside `rc_work`.
    ///
    /// Guarantees that every cell rect produced by [`Self::grid_to_pixel`] stays strictly
    /// within `rc_work` and never overlaps the Windows Taskbar area.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if `rc_work` is invalid, `dpi < 96`,
    /// `base_cell_size_px` is outside `48..=256`, or the work area cannot fit at least a 4x4 grid.
    pub fn from_work_area(
        rc_work: RectI32,
        dpi: u32,
        base_cell_size_px: u16,
        outer_margin_px: u16,
        cell_gap_px: u16,
    ) -> Result<Self, DomainError> {
        if !rc_work.is_valid() {
            return Err(DomainError::Validation(
                "rc_work must have strictly positive width and height".into(),
            ));
        }

        if dpi < 96 {
            return Err(DomainError::Validation("dpi must be at least 96".into()));
        }

        if !(48..=256).contains(&base_cell_size_px) {
            return Err(DomainError::Validation(
                "base_cell_size_px must be within 48..=256".into(),
            ));
        }

        let dpi_scale = dpi as f32 / 96.0;
        let scaled_cell = f32::from(base_cell_size_px) * dpi_scale;
        let scaled_margin = f32::from(outer_margin_px) * dpi_scale;
        let scaled_gap = f32::from(cell_gap_px) * dpi_scale;

        let work_w = rc_work.width() as f32;
        let work_h = rc_work.height() as f32;
        let usable_w = work_w - 2.0 * scaled_margin;
        let usable_h = work_h - 2.0 * scaled_margin;

        if usable_w <= 0.0 || usable_h <= 0.0 {
            return Err(DomainError::Validation(
                "rc_work usable area after margins must be positive".into(),
            ));
        }

        let step = scaled_cell + scaled_gap;
        let cols_f = ((usable_w + scaled_gap) / step).floor();
        let rows_f = ((usable_h + scaled_gap) / step).floor();

        if cols_f < 4.0 || rows_f < 4.0 {
            return Err(DomainError::Validation(
                "rc_work is too small to fit a minimum 4x4 grid".into(),
            ));
        }

        let grid_cols = (cols_f as u32).min(u32::from(u16::MAX)) as u16;
        let grid_rows = (rows_f as u32).min(u32::from(u16::MAX)) as u16;

        let total_w = f32::from(grid_cols) * scaled_cell
            + f32::from(grid_cols.saturating_sub(1)) * scaled_gap;
        let total_h = f32::from(grid_rows) * scaled_cell
            + f32::from(grid_rows.saturating_sub(1)) * scaled_gap;

        let origin_x = (rc_work.left as f32) + (work_w - total_w) * 0.5;
        let origin_y = (rc_work.top as f32) + (work_h - total_h) * 0.5;

        Ok(Self {
            rc_work,
            dpi,
            dpi_scale,
            cell_size_px: scaled_cell,
            outer_margin_px: scaled_margin,
            cell_gap_px: scaled_gap,
            grid_cols,
            grid_rows,
            origin_x,
            origin_y,
        })
    }

    /// Converts a grid cell rectangle into its exact pixel bounding rectangle, including spanned gaps.
    #[must_use]
    pub fn grid_to_pixel(&self, rect: GridRect) -> RectF32 {
        let step = self.cell_size_px + self.cell_gap_px;
        let x = self.origin_x + f32::from(rect.pos.col) * step;
        let y = self.origin_y + f32::from(rect.pos.row) * step;

        let width = if rect.span.cols == 0 {
            0.0
        } else {
            f32::from(rect.span.cols) * self.cell_size_px
                + f32::from(rect.span.cols - 1) * self.cell_gap_px
        };

        let height = if rect.span.rows == 0 {
            0.0
        } else {
            f32::from(rect.span.rows) * self.cell_size_px
                + f32::from(rect.span.rows - 1) * self.cell_gap_px
        };

        RectF32 {
            x,
            y,
            width,
            height,
        }
    }

    /// Snaps a pixel cursor position to a valid [`GridPos`] clamped strictly inside
    /// `[0..=grid_cols - span.cols]` and `[0..=grid_rows - span.rows]`.
    #[must_use]
    pub fn pixel_to_grid(&self, point: PointF32, span: GridSpan) -> GridPos {
        let step = self.cell_size_px + self.cell_gap_px;
        let span_cols = span.cols.max(1);
        let span_rows = span.rows.max(1);
        let max_col = self.grid_cols.saturating_sub(span_cols);
        let max_row = self.grid_rows.saturating_sub(span_rows);

        let raw_col = ((point.x - self.origin_x) / step).floor();
        let raw_row = ((point.y - self.origin_y) / step).floor();

        let col = if raw_col <= 0.0 || !raw_col.is_finite() {
            0
        } else {
            (raw_col as u32).min(u32::from(max_col)) as u16
        };

        let row = if raw_row <= 0.0 || !raw_row.is_finite() {
            0
        } else {
            (raw_row as u32).min(u32::from(max_row)) as u16
        };

        GridPos { col, row }
    }

    /// Returns `true` if `point` falls inside the inner center fraction (`inner_ratio`, e.g., `0.6`)
    /// of the 1x1 `target_cell` to trigger the 300ms Drag-to-Merge gesture.
    #[must_use]
    pub fn is_within_merge_zone(
        &self,
        point: PointF32,
        target_cell: GridPos,
        inner_ratio: f32,
    ) -> bool {
        if !inner_ratio.is_finite() || inner_ratio <= 0.0 {
            return false;
        }
        let ratio = inner_ratio.clamp(0.0, 1.0);
        let cell_rect = self.grid_to_pixel(GridRect {
            pos: target_cell,
            span: GridSpan { cols: 1, rows: 1 },
        });
        let inset_x = cell_rect.width * (1.0 - ratio) * 0.5;
        let inset_y = cell_rect.height * (1.0 - ratio) * 0.5;
        let merge_rect = RectF32 {
            x: cell_rect.x + inset_x,
            y: cell_rect.y + inset_y,
            width: cell_rect.width * ratio,
            height: cell_rect.height * ratio,
        };
        merge_rect.contains(point)
    }
}

/// Pure, stateless collision detection, nearest-slot search, and layout reflow solver.
#[derive(Debug, Clone, Copy, Default)]
pub struct GridSolver;

impl GridSolver {
    /// Returns `true` if `candidate` lies within `cols x rows` and does not collide with
    /// any placement other than `ignore_entity`.
    #[must_use]
    pub fn is_rect_free(
        cols: u16,
        rows: u16,
        placements: &[GridPlacement],
        candidate: GridRect,
        ignore_entity: Option<GridEntityId>,
    ) -> bool {
        if !candidate.is_within(cols, rows) {
            return false;
        }

        !placements
            .iter()
            .any(|p| Some(p.entity) != ignore_entity && p.rect.intersects(&candidate))
    }

    /// Returns all [`GridEntityId`]s whose occupied rectangle intersects `candidate`,
    /// excluding `ignore_entity`.
    #[must_use]
    pub fn colliding_entities(
        placements: &[GridPlacement],
        candidate: GridRect,
        ignore_entity: Option<GridEntityId>,
    ) -> Vec<GridEntityId> {
        placements
            .iter()
            .filter(|p| Some(p.entity) != ignore_entity && p.rect.intersects(&candidate))
            .map(|p| p.entity)
            .collect()
    }

    /// Finds the closest unoccupied [`GridPos`] fitting `span` inside `cols x rows`.
    ///
    /// Search order is strictly deterministic: minimum squared Euclidean distance to `preferred`,
    /// breaking ties by ascending `row`, then ascending `col`.
    #[must_use]
    pub fn find_nearest_free_slot(
        cols: u16,
        rows: u16,
        placements: &[GridPlacement],
        preferred: GridPos,
        span: GridSpan,
        ignore_entity: Option<GridEntityId>,
    ) -> Option<GridPos> {
        if span.cols == 0 || span.rows == 0 || span.cols > cols || span.rows > rows {
            return None;
        }

        let max_col = cols - span.cols;
        let max_row = rows - span.rows;
        let pref_col = i64::from(preferred.col);
        let pref_row = i64::from(preferred.row);

        let mut best: Option<(i64, u16, u16)> = None;

        for row in 0..=max_row {
            for col in 0..=max_col {
                let candidate = GridRect {
                    pos: GridPos { col, row },
                    span,
                };
                if Self::is_rect_free(cols, rows, placements, candidate, ignore_entity) {
                    let dc = i64::from(col) - pref_col;
                    let dr = i64::from(row) - pref_row;
                    let dist_sq = dc * dc + dr * dr;
                    let key = (dist_sq, row, col);
                    if best.is_none_or(|current| key < current) {
                        best = Some(key);
                    }
                }
            }
        }

        best.map(|(_, row, col)| GridPos { col, row })
    }

    /// Deterministically reflows placements into a resized `new_cols x new_rows` grid.
    ///
    /// Already-valid, non-colliding entities remain at their existing coordinates. Out-of-bounds
    /// or colliding entities are relocated to their nearest free slot without deleting any entity.
    #[must_use]
    pub fn reflow_placements(
        new_cols: u16,
        new_rows: u16,
        placements: &[GridPlacement],
    ) -> Vec<(GridEntityId, GridPos)> {
        let mut accepted: Vec<GridPlacement> = Vec::with_capacity(placements.len());
        let mut needs_relocation: Vec<GridPlacement> = Vec::new();

        // Pass 1: Keep valid, non-colliding entities in place.
        for &placement in placements {
            if Self::is_rect_free(new_cols, new_rows, &accepted, placement.rect, None) {
                accepted.push(placement);
            } else {
                needs_relocation.push(placement);
            }
        }

        // Pass 2: Deterministically relocate out-of-bounds or colliding entities.
        for placement in needs_relocation {
            let new_pos = Self::find_nearest_free_slot(
                new_cols,
                new_rows,
                &accepted,
                placement.rect.pos,
                placement.rect.span,
                None,
            )
            .unwrap_or_else(|| {
                // Fallback if the grid is completely saturated: clamp within bounds so no entity is lost.
                let max_col = new_cols.saturating_sub(placement.rect.span.cols.max(1));
                let max_row = new_rows.saturating_sub(placement.rect.span.rows.max(1));
                GridPos {
                    col: placement.rect.pos.col.min(max_col),
                    row: placement.rect.pos.row.min(max_row),
                }
            });

            accepted.push(GridPlacement {
                entity: placement.entity,
                rect: GridRect {
                    pos: new_pos,
                    span: placement.rect.span,
                },
            });
        }

        accepted
            .into_iter()
            .map(|p| (p.entity, p.rect.pos))
            .collect()
    }
}
