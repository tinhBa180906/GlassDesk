//! Integration tests for GlassDesk `rcWork` grid geometry, DPI scaling, Snap-to-Grid,
//! collision detection, and deterministic layout reflow.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use uuid::Uuid;

use glassdesk_core::{
    DomainError, GridEntityId, GridMetrics, GridPlacement, GridPos, GridRect, GridSolver, GridSpan,
    PointF32, RectI32,
};

#[test]
fn grid_metrics_respects_rc_work_across_dpi_scales_without_taskbar_overflow() {
    // 3840x2160 monitor with a 96px bottom Taskbar excluded from rcWork.
    let rc_work = RectI32 {
        left: 0,
        top: 0,
        right: 3840,
        bottom: 2064,
    };

    for dpi in [96u32, 120, 144, 192] {
        let metrics =
            GridMetrics::from_work_area(rc_work, dpi, 96, 16, 12).expect("valid work area");
        assert!(metrics.grid_cols >= 4);
        assert!(metrics.grid_rows >= 4);

        let top_left = metrics.grid_to_pixel(GridRect {
            pos: GridPos { col: 0, row: 0 },
            span: GridSpan { cols: 1, rows: 1 },
        });
        let bottom_right = metrics.grid_to_pixel(GridRect {
            pos: GridPos {
                col: metrics.grid_cols - 1,
                row: metrics.grid_rows - 1,
            },
            span: GridSpan { cols: 1, rows: 1 },
        });

        assert!(top_left.x >= rc_work.left as f32);
        assert!(top_left.y >= rc_work.top as f32);
        assert!(bottom_right.x + bottom_right.width <= rc_work.right as f32 + 0.01);
        assert!(bottom_right.y + bottom_right.height <= rc_work.bottom as f32 + 0.01);
    }

    // Secondary monitor with negative virtual coordinates and top Taskbar offset.
    let secondary_rc_work = RectI32 {
        left: -1920,
        top: 48,
        right: 0,
        bottom: 1080,
    };
    let sec = GridMetrics::from_work_area(secondary_rc_work, 96, 96, 16, 12).unwrap();
    let first_cell = sec.grid_to_pixel(GridRect {
        pos: GridPos { col: 0, row: 0 },
        span: GridSpan { cols: 1, rows: 1 },
    });
    assert!(first_cell.x >= secondary_rc_work.left as f32);
    assert!(first_cell.y >= secondary_rc_work.top as f32);
}

#[test]
fn grid_metrics_rejects_invalid_work_area_and_dpi() {
    let invalid_rect = RectI32 {
        left: 100,
        top: 100,
        right: 100,
        bottom: 500,
    };
    assert!(matches!(
        GridMetrics::from_work_area(invalid_rect, 96, 96, 16, 12),
        Err(DomainError::Validation(_))
    ));

    let valid_rect = RectI32 {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1032,
    };
    assert!(matches!(
        GridMetrics::from_work_area(valid_rect, 72, 96, 16, 12),
        Err(DomainError::Validation(_))
    ));

    let tiny_rect = RectI32 {
        left: 0,
        top: 0,
        right: 300,
        bottom: 300,
    };
    assert!(matches!(
        GridMetrics::from_work_area(tiny_rect, 96, 96, 16, 12),
        Err(DomainError::Validation(_))
    ));
}

#[test]
fn pixel_to_grid_clamps_spans_and_merge_zone_detects_center_only() {
    let rc_work = RectI32 {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1032,
    };
    let metrics = GridMetrics::from_work_area(rc_work, 96, 96, 16, 12).unwrap();

    // Extreme negative point clamps to (0, 0).
    let clamped_min = metrics.pixel_to_grid(
        PointF32 {
            x: -500.0,
            y: -500.0,
        },
        GridSpan { cols: 2, rows: 2 },
    );
    assert_eq!(clamped_min, GridPos { col: 0, row: 0 });

    // Extreme positive point clamps strictly so a 4x2 widget never overflows grid bounds.
    let clamped_max = metrics.pixel_to_grid(
        PointF32 {
            x: 9999.0,
            y: 9999.0,
        },
        GridSpan { cols: 4, rows: 2 },
    );
    assert_eq!(
        clamped_max,
        GridPos {
            col: metrics.grid_cols - 4,
            row: metrics.grid_rows - 2,
        }
    );

    // Merge zone test (inner 60% of cell (2, 1)).
    let target_cell = GridPos { col: 2, row: 1 };
    let cell_px = metrics.grid_to_pixel(GridRect {
        pos: target_cell,
        span: GridSpan { cols: 1, rows: 1 },
    });
    assert!(metrics.is_within_merge_zone(cell_px.center(), target_cell, 0.6));

    // Edge corner of the cell is outside the 60% inner merge zone.
    let edge_pt = PointF32 {
        x: cell_px.x + 2.0,
        y: cell_px.y + 2.0,
    };
    assert!(!metrics.is_within_merge_zone(edge_pt, target_cell, 0.6));
}

#[test]
fn collision_nearest_slot_and_deterministic_reflow() {
    let e1 = GridEntityId::Widget(Uuid::new_v4());
    let e2 = GridEntityId::AppGroup(Uuid::new_v4());
    let e3 = GridEntityId::StandaloneItem(Uuid::new_v4());

    let placements = vec![
        GridPlacement {
            entity: e1,
            rect: GridRect {
                pos: GridPos { col: 0, row: 0 },
                span: GridSpan { cols: 2, rows: 2 },
            },
        },
        GridPlacement {
            entity: e2,
            rect: GridRect {
                pos: GridPos { col: 6, row: 4 },
                span: GridSpan { cols: 2, rows: 2 },
            },
        },
        GridPlacement {
            entity: e3,
            rect: GridRect {
                pos: GridPos { col: 1, row: 0 },
                span: GridSpan { cols: 1, rows: 1 },
            },
        },
    ];

    // Collision check detects e1 and e3 at (0,0) 2x2.
    let collisions = GridSolver::colliding_entities(
        &placements,
        GridRect {
            pos: GridPos { col: 0, row: 0 },
            span: GridSpan { cols: 2, rows: 2 },
        },
        None,
    );
    assert_eq!(collisions.len(), 2);
    assert!(collisions.contains(&e1));
    assert!(collisions.contains(&e3));

    // Nearest free 1x1 slot from (0, 0) ignoring nothing should be (2, 0) or (0, 2) -> tie-break row 0 < row 2 -> (2, 0).
    let nearest = GridSolver::find_nearest_free_slot(
        8,
        6,
        &placements[..1],
        GridPos { col: 0, row: 0 },
        GridSpan { cols: 1, rows: 1 },
        None,
    )
    .unwrap();
    assert_eq!(nearest, GridPos { col: 2, row: 0 });

    // Reflow into a smaller 5x4 grid: e1 stays at (0,0), e2 (was at 6,4 out-of-bounds) relocates
    // cleanly inside 5x4 without overlapping e1, and e3 (colliding with e1) also relocates.
    let reflowed = GridSolver::reflow_placements(5, 4, &placements);
    assert_eq!(reflowed.len(), 3);

    let pos_of = |target: GridEntityId| -> GridPos {
        reflowed
            .iter()
            .find(|(id, _)| *id == target)
            .map(|(_, pos)| *pos)
            .unwrap()
    };

    assert_eq!(pos_of(e1), GridPos { col: 0, row: 0 });
    let e2_new = GridRect {
        pos: pos_of(e2),
        span: GridSpan { cols: 2, rows: 2 },
    };
    let e3_new = GridRect {
        pos: pos_of(e3),
        span: GridSpan { cols: 1, rows: 1 },
    };
    assert!(e2_new.is_within(5, 4));
    assert!(e3_new.is_within(5, 4));
    assert!(!e2_new.intersects(&placements[0].rect));
    assert!(!e3_new.intersects(&placements[0].rect));
    assert!(!e2_new.intersects(&e3_new));
}

#[test]
fn multi_monitor_mixed_dpi_negative_coordinates_and_full_grid_reflow() {
    // Left monitor: 1920x1080 @ 100% DPI (96), negative X origin (-1920, 0).
    let left_rc = RectI32 {
        left: -1920,
        top: 0,
        right: 0,
        bottom: 1032,
    };
    // Center primary: 1920x1200 @ 150% DPI (144), origin (0, 0), 48px taskbar.
    let center_rc = RectI32 {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1152,
    };
    // Right 4K: 3840x2160 @ 200% DPI (192), negative Y origin (1920, -240).
    let right_rc = RectI32 {
        left: 1920,
        top: -240,
        right: 5760,
        bottom: 1920,
    };

    let left_m = GridMetrics::from_work_area(left_rc, 96, 96, 16, 12).unwrap();
    let center_m = GridMetrics::from_work_area(center_rc, 144, 96, 16, 12).unwrap();
    let right_m = GridMetrics::from_work_area(right_rc, 192, 96, 16, 12).unwrap();

    for (rc, m) in [
        (left_rc, &left_m),
        (center_rc, &center_m),
        (right_rc, &right_m),
    ] {
        // Every cell center maps back to the exact same GridPos via pixel_to_grid.
        for row in 0..m.grid_rows {
            for col in 0..m.grid_cols {
                let pos = GridPos { col, row };
                let px = m.grid_to_pixel(GridRect {
                    pos,
                    span: GridSpan { cols: 1, rows: 1 },
                });
                assert!(px.x >= rc.left as f32 - 0.01);
                assert!(px.y >= rc.top as f32 - 0.01);
                assert!(px.x + px.width <= rc.right as f32 + 0.01);
                assert!(px.y + px.height <= rc.bottom as f32 + 0.01);
                assert_eq!(
                    m.pixel_to_grid(px.center(), GridSpan { cols: 1, rows: 1 }),
                    pos
                );
            }
        }
    }

    // Negative coordinate clamping: point far left/above (-5000, -5000) clamps to (0, 0).
    assert_eq!(
        right_m.pixel_to_grid(
            PointF32 {
                x: -5000.0,
                y: -5000.0
            },
            GridSpan { cols: 2, rows: 2 }
        ),
        GridPos { col: 0, row: 0 }
    );

    // Full grid exhaustion: a 2x2 grid completely filled has no free 1x1 slot.
    let full_placements: Vec<GridPlacement> = (0..2)
        .flat_map(|row| {
            (0..2).map(move |col| GridPlacement {
                entity: GridEntityId::StandaloneItem(Uuid::new_v4()),
                rect: GridRect {
                    pos: GridPos { col, row },
                    span: GridSpan { cols: 1, rows: 1 },
                },
            })
        })
        .collect();
    assert!(
        GridSolver::find_nearest_free_slot(
            2,
            2,
            &full_placements,
            GridPos { col: 0, row: 0 },
            GridSpan { cols: 1, rows: 1 },
            None,
        )
        .is_none()
    );
    // Span exceeding grid dimensions returns None cleanly.
    assert!(
        GridSolver::find_nearest_free_slot(
            2,
            2,
            &[],
            GridPos { col: 0, row: 0 },
            GridSpan { cols: 4, rows: 2 },
            None,
        )
        .is_none()
    );
}
