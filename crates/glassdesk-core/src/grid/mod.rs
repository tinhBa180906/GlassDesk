//! Unified desktop grid geometry (`ADR-002`) and collision/reflow solver strictly inside `rcWork`.

pub mod geometry;
pub mod solver;

pub use geometry::{
    GridEntityId, GridPlacement, GridPos, GridRect, GridSpan, PointF32, RectF32, RectI32,
};
pub use solver::{GridMetrics, GridSolver};
