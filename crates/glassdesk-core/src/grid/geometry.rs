//! OS-neutral geometry and grid placement primitives (`ADR-002`).
//!
//! These types decouple `glassdesk-core` from Win32 (`windows`) and `wgpu` coordinate types.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Axis-aligned integer rectangle in virtual desktop screen coordinates (e.g., Win32 `rcWork`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RectI32 {
    /// Inclusive left edge in pixels.
    pub left: i32,
    /// Inclusive top edge in pixels.
    pub top: i32,
    /// Exclusive right edge in pixels.
    pub right: i32,
    /// Exclusive bottom edge in pixels.
    pub bottom: i32,
}

impl RectI32 {
    /// Returns the horizontal width (`right - left`), saturating on overflow.
    #[must_use]
    pub const fn width(self) -> i32 {
        self.right.saturating_sub(self.left)
    }

    /// Returns the vertical height (`bottom - top`), saturating on overflow.
    #[must_use]
    pub const fn height(self) -> i32 {
        self.bottom.saturating_sub(self.top)
    }

    /// Returns `true` if the rectangle has strictly positive width and height.
    #[must_use]
    pub const fn is_valid(self) -> bool {
        self.right > self.left && self.bottom > self.top
    }

    /// Returns `true` if `(x, y)` lies within `[left, right) x [top, bottom)`.
    #[must_use]
    pub const fn contains_point(self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
}

/// 2D floating-point coordinate in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PointF32 {
    /// Horizontal pixel coordinate.
    pub x: f32,
    /// Vertical pixel coordinate.
    pub y: f32,
}

/// Axis-aligned floating-point rectangle in pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RectF32 {
    /// Left origin in pixels.
    pub x: f32,
    /// Top origin in pixels.
    pub y: f32,
    /// Width in pixels.
    pub width: f32,
    /// Height in pixels.
    pub height: f32,
}

impl RectF32 {
    /// Returns `true` if `point` lies inside or on the boundary of this rectangle.
    #[must_use]
    pub fn contains(self, point: PointF32) -> bool {
        point.x >= self.x
            && point.x <= self.x + self.width
            && point.y >= self.y
            && point.y <= self.y + self.height
    }

    /// Returns the geometric center point of this rectangle.
    #[must_use]
    pub fn center(self) -> PointF32 {
        PointF32 {
            x: self.x + self.width * 0.5,
            y: self.y + self.height * 0.5,
        }
    }
}

/// Zero-based cell coordinate on a monitor's unified desktop grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct GridPos {
    /// Zero-based column index.
    pub col: u16,
    /// Zero-based row index.
    pub row: u16,
}

/// Grid footprint dimensions in cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct GridSpan {
    /// Number of columns spanned (`>= 1`).
    pub cols: u16,
    /// Number of rows spanned (`>= 1`).
    pub rows: u16,
}

/// Occupied rectangular region on a monitor's unified desktop grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct GridRect {
    /// Top-left cell origin.
    pub pos: GridPos,
    /// Width and height in grid cells.
    pub span: GridSpan,
}

impl GridRect {
    /// Returns `true` if `self` and `other` share at least one grid cell.
    #[must_use]
    pub const fn intersects(&self, other: &Self) -> bool {
        if self.span.cols == 0
            || self.span.rows == 0
            || other.span.cols == 0
            || other.span.rows == 0
        {
            return false;
        }

        let a_left = self.pos.col as u32;
        let a_right = a_left + self.span.cols as u32;
        let a_top = self.pos.row as u32;
        let a_bottom = a_top + self.span.rows as u32;

        let b_left = other.pos.col as u32;
        let b_right = b_left + other.span.cols as u32;
        let b_top = other.pos.row as u32;
        let b_bottom = b_top + other.span.rows as u32;

        a_left < b_right && b_left < a_right && a_top < b_bottom && b_top < a_bottom
    }

    /// Returns `true` if this grid rectangle has non-zero span and fits strictly within `cols x rows`.
    #[must_use]
    pub const fn is_within(&self, cols: u16, rows: u16) -> bool {
        if self.span.cols == 0 || self.span.rows == 0 {
            return false;
        }

        let right = self.pos.col as u32 + self.span.cols as u32;
        let bottom = self.pos.row as u32 + self.span.rows as u32;
        right <= cols as u32 && bottom <= rows as u32
    }
}

/// Identifies a desktop entity occupying cells on a monitor's unified grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum GridEntityId {
    /// Standalone application shortcut (`APP_ITEM` with `group_id = None`).
    StandaloneItem(Uuid),
    /// Application group container (`APP_GROUP`).
    AppGroup(Uuid),
    /// Desktop widget instance (`WIDGET_INSTANCE`).
    Widget(Uuid),
}

/// Associates a [`GridEntityId`] with its occupied [`GridRect`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GridPlacement {
    /// Placed desktop entity identifier.
    pub entity: GridEntityId,
    /// Grid origin and cell span occupied by `entity`.
    pub rect: GridRect,
}
