//! 4-widget desktop scene builder (`Clock`, `Calendar`, `Notes`, `Weather`) & hit-testing (`WP-3.5`).
//!
//! 100% Safe Rust. Bridges `glassdesk_widgets::WidgetViewModel` to `glassdesk_render`
//! primitives (`GlassCardDraw`, `VectorShapeDraw`, `TextLabelSpec`) inside `glassdesk-app`
//! without introducing any dependency between `glassdesk-render` and `glassdesk-widgets`.

use std::collections::HashMap;

use glassdesk_core::models::{
    ClockStyle, GlassThemeConfig, WidgetInstance, WidgetSettings, WidgetSizePreset,
};
use glassdesk_core::{
    DomainError, GridMetrics, GridPos, GridRect, GridSpan, PointF32, RectF32, RectI32,
    WorkspaceStateStore,
};
use glassdesk_render::{
    AdaptiveCardPalette, AdaptiveSurfaceTone, GlassCardDraw, LuminanceGrid, TextLabelSpec,
    VectorShapeDraw, apply_palette_to_glass_card, parse_hex_rgba, solve_adaptive_card_palette,
};
use glassdesk_widgets::{
    CalendarWidgetView, ClockWidgetView, MarkdownBlock, MarkdownSpan, NextWakeHint,
    NotesWidgetView, WeatherConditionIcon, WeatherWidgetView, WidgetContext, WidgetEvaluation,
    WidgetViewModel, compute_next_desktop_wake, evaluate_widget,
};
use uuid::Uuid;

/// Interactive target resolved by [`hit_test_widgets_scene`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WidgetHitTarget {
    /// Interactive Markdown checklist checkbox/row (`ToggleChecklistLine`).
    NotesToggleChecklist {
        /// Owning Notes widget identifier.
        widget_id: Uuid,
        /// Active note identifier.
        note_id: Uuid,
        /// Zero-based line index inside `NoteEntry::markdown_body`.
        line_index: usize,
    },
    /// Clickable note switcher tab inside a Notes widget.
    NotesSelectTab {
        /// Owning Notes widget identifier.
        widget_id: Uuid,
        /// Target note identifier to activate.
        note_id: Uuid,
    },
    /// Clickable refresh badge inside a Weather widget.
    WeatherRefreshNow {
        /// Owning Weather widget identifier.
        widget_id: Uuid,
    },
    /// Bottom-right corner drag-to-resize grip (`28x28` logical px).
    WidgetResizeCorner {
        /// Owning widget identifier.
        widget_id: Uuid,
    },
    /// Top-left corner drag-to-move grip (`28x28` logical px).
    WidgetMoveHandle {
        /// Owning widget identifier.
        widget_id: Uuid,
    },
    /// Fallback hit target covering the entire widget Liquid Glass card.
    WidgetCard {
        /// Widget identifier.
        widget_id: Uuid,
    },
}

/// Associates a surface-local rectangle with a [`WidgetHitTarget`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WidgetHitEntry {
    /// Surface-local bounding rectangle in physical pixels.
    pub rect: RectF32,
    /// Interactive target inside `rect`.
    pub target: WidgetHitTarget,
}

/// Background Open-Meteo refresh request emitted when a Weather widget's cache is missing or due.
#[derive(Debug, Clone, PartialEq)]
pub struct WeatherRefreshRequest {
    /// Target Weather widget identifier.
    pub widget_id: Uuid,
    /// Configured city/location label.
    pub location_name: String,
    /// Configured latitude.
    pub latitude: f64,
    /// Configured longitude.
    pub longitude: f64,
}

/// Complete, pure render scene built for all desktop widgets on a single monitor layout.
#[derive(Debug, Clone)]
pub struct BuiltWidgetsScene {
    /// Liquid Glass base cards for all widgets.
    pub cards: Vec<GlassCardDraw>,
    /// 2D SDF vector shapes (clock hands, calendar dots, checkboxes, progress bars, weather badges).
    pub shapes: Vec<VectorShapeDraw>,
    /// Text labels rendered on top of cards and vector shapes.
    pub labels: Vec<TextLabelSpec>,
    /// Interactive hit-test entries (specific sub-targets checked before `WidgetCard`).
    pub hit_entries: Vec<WidgetHitEntry>,
    /// Surface-local `RectI32` bounds of all widget cards for `SetWindowRgn`.
    pub interactive_bounds: Vec<RectI32>,
    /// Aggregate wakeup hint across all evaluated widgets.
    pub next_wake: NextWakeHint,
    /// Weather widgets requiring background refresh.
    pub due_weather_widgets: Vec<WeatherRefreshRequest>,
    /// Per-widget WCAG 2.1 adaptive palettes when a `LuminanceGrid` was supplied.
    pub adaptive_palettes: Vec<(Uuid, AdaptiveCardPalette)>,
}

impl Default for BuiltWidgetsScene {
    fn default() -> Self {
        Self {
            cards: Vec::new(),
            shapes: Vec::new(),
            labels: Vec::new(),
            hit_entries: Vec::new(),
            interactive_bounds: Vec::new(),
            next_wake: NextWakeHint::Idle,
            due_weather_widgets: Vec::new(),
            adaptive_palettes: Vec::new(),
        }
    }
}

/// Purely evaluates and lays out all widgets on `layout_id` into render-ready primitives.
///
/// # Errors
/// Returns [`DomainError`] if widget evaluation or theme `#RRGGBBAA` parsing fails.
pub fn build_widgets_scene(
    store: &WorkspaceStateStore,
    layout_id: Uuid,
    metrics: &GridMetrics,
    dpi_scale: f32,
    ctx: &WidgetContext<'_>,
    luminance_grid: Option<&LuminanceGrid>,
    previous_tones: Option<&HashMap<Uuid, AdaptiveSurfaceTone>>,
) -> Result<BuiltWidgetsScene, DomainError> {
    let mut scene = BuiltWidgetsScene::default();
    let default_theme = store
        .themes
        .get(&store.profile.default_theme_id)
        .cloned()
        .unwrap_or_else(GlassThemeConfig::default_liquid_glass);

    let origin_x = metrics.rc_work.left as f32;
    let origin_y = metrics.rc_work.top as f32;
    let ds = dpi_scale.max(0.5);
    let viewport = [
        metrics.rc_work.width().max(1) as f32,
        metrics.rc_work.height().max(1) as f32,
    ];

    let mut evaluations: Vec<WidgetEvaluation> = Vec::new();

    for widget in store.widgets.values().filter(|w| w.layout_id == layout_id) {
        let eval = evaluate_widget(widget, ctx)?;
        let theme = widget
            .theme_override_id
            .and_then(|tid| store.themes.get(&tid))
            .unwrap_or(&default_theme);

        let screen_rect = metrics.grid_to_pixel(GridRect {
            pos: GridPos {
                col: widget.grid_col,
                row: widget.grid_row,
            },
            span: GridSpan {
                cols: widget.col_span,
                rows: widget.row_span,
            },
        });
        let card_rect = RectF32 {
            x: screen_rect.x - origin_x,
            y: screen_rect.y - origin_y,
            width: screen_rect.width,
            height: screen_rect.height,
        };

        let mut card = GlassCardDraw::from_theme(card_rect, theme, ds)?;
        let solved_palette = luminance_grid.map(|grid| {
            let region = grid.sample_rect(card_rect, viewport);
            let prev = previous_tones.and_then(|map| map.get(&widget.widget_id).copied());
            let palette = solve_adaptive_card_palette(theme, region, prev);
            apply_palette_to_glass_card(&mut card, &palette);
            palette
        });
        scene.cards.push(card);
        scene.interactive_bounds.push(rect_f32_to_i32(card_rect));

        let label_start = scene.labels.len();
        let shape_start = scene.shapes.len();

        let resize_side = (28.0 * ds)
            .min(card_rect.width * 0.4)
            .min(card_rect.height * 0.4);
        scene.hit_entries.push(WidgetHitEntry {
            rect: RectF32 {
                x: card_rect.x + card_rect.width - resize_side,
                y: card_rect.y + card_rect.height - resize_side,
                width: resize_side,
                height: resize_side,
            },
            target: WidgetHitTarget::WidgetResizeCorner {
                widget_id: widget.widget_id,
            },
        });

        match &eval.view {
            WidgetViewModel::Clock(clock_view) => {
                append_clock_widget(&mut scene, widget.size_preset, card_rect, clock_view, ds);
            }
            WidgetViewModel::Calendar(cal_view) => {
                append_calendar_widget(&mut scene, widget.size_preset, card_rect, cal_view, ds);
            }
            WidgetViewModel::Notes(notes_view) => {
                append_notes_widget(
                    &mut scene,
                    widget.widget_id,
                    widget.size_preset,
                    card_rect,
                    notes_view,
                    ds,
                );
            }
            WidgetViewModel::Weather(weather_view) => {
                append_weather_widget(&mut scene, widget, card_rect, weather_view, ds);
            }
        }

        if let Some(palette) = solved_palette {
            apply_widget_palette_to_primitives(
                &palette,
                &mut scene.labels[label_start..],
                &mut scene.shapes[shape_start..],
            );
            scene.adaptive_palettes.push((widget.widget_id, palette));
        }

        append_widget_corner_grips(&mut scene, card_rect, ds);

        let move_side = (28.0 * ds)
            .min(card_rect.width * 0.4)
            .min(card_rect.height * 0.4);
        scene.hit_entries.push(WidgetHitEntry {
            rect: RectF32 {
                x: card_rect.x,
                y: card_rect.y,
                width: move_side,
                height: move_side,
            },
            target: WidgetHitTarget::WidgetMoveHandle {
                widget_id: widget.widget_id,
            },
        });

        scene.hit_entries.push(WidgetHitEntry {
            rect: card_rect,
            target: WidgetHitTarget::WidgetCard {
                widget_id: widget.widget_id,
            },
        });
        evaluations.push(eval);
    }

    scene.next_wake = compute_next_desktop_wake(&evaluations);
    Ok(scene)
}

fn apply_widget_palette_to_primitives(
    palette: &AdaptiveCardPalette,
    labels: &mut [TextLabelSpec],
    shapes: &mut [VectorShapeDraw],
) {
    let to_u8 = |c: f32| -> u8 { (c.clamp(0.0, 1.0) * 255.0).round() as u8 };
    let primary_rgb = [
        to_u8(palette.primary_text_rgba[0]),
        to_u8(palette.primary_text_rgba[1]),
        to_u8(palette.primary_text_rgba[2]),
    ];
    let secondary_rgb = [
        to_u8(palette.secondary_text_rgba[0]),
        to_u8(palette.secondary_text_rgba[1]),
        to_u8(palette.secondary_text_rgba[2]),
    ];

    for label in labels {
        let [r, g, b, a] = label.color_rgba;
        let is_neutral_light = r >= 180 && g >= 180 && b >= 180;
        if is_neutral_light {
            let rgb = if a >= 220 { primary_rgb } else { secondary_rgb };
            label.color_rgba = [rgb[0], rgb[1], rgb[2], a];
        }
    }

    if palette.tone == AdaptiveSurfaceTone::DarkOnLightBackdrop {
        let dark = palette.primary_text_rgba;
        for shape in shapes {
            let fill = shape.instance.fill_rgba;
            if fill[0] >= 0.80 && fill[1] >= 0.80 && fill[2] >= 0.80 {
                shape.instance.fill_rgba = [dark[0], dark[1], dark[2], fill[3]];
            }
            let stroke = shape.instance.stroke_rgba;
            if stroke[0] >= 0.80 && stroke[1] >= 0.80 && stroke[2] >= 0.80 {
                shape.instance.stroke_rgba = [dark[0], dark[1], dark[2], stroke[3]];
            }
        }
    }
}

/// Hit-tests a surface-local physical pixel coordinate against `scene`.
///
/// Checks interactive sub-targets (`NotesToggleChecklist`, `NotesSelectTab`, `WeatherRefreshNow`)
/// before falling back to [`WidgetHitTarget::WidgetCard`].
#[must_use]
pub fn hit_test_widgets_scene(
    scene: &BuiltWidgetsScene,
    point: PointF32,
) -> Option<WidgetHitTarget> {
    for entry in &scene.hit_entries {
        if !matches!(entry.target, WidgetHitTarget::WidgetCard { .. }) && entry.rect.contains(point)
        {
            return Some(entry.target);
        }
    }
    for entry in &scene.hit_entries {
        if entry.rect.contains(point) {
            return Some(entry.target);
        }
    }
    None
}

/// Computes the snapped [`WidgetSizePreset`] from a bottom-right corner drag gesture.
#[must_use]
pub fn compute_snapped_widget_size_from_drag(
    origin_rect: RectF32,
    cursor: PointF32,
    cell_pitch_x: f32,
    cell_pitch_y: f32,
) -> WidgetSizePreset {
    let pitch_x = cell_pitch_x.max(16.0);
    let pitch_y = cell_pitch_y.max(16.0);
    let dragged_w = (cursor.x - origin_rect.x).max(0.0);
    let dragged_h = (cursor.y - origin_rect.y).max(0.0);
    let cols = dragged_w / pitch_x;
    let rows = dragged_h / pitch_y;

    if rows > 3.0 {
        WidgetSizePreset::Large4x4
    } else if cols > 3.0 {
        WidgetSizePreset::Medium4x2
    } else {
        WidgetSizePreset::Small2x2
    }
}

fn append_widget_corner_grips(scene: &mut BuiltWidgetsScene, card: RectF32, ds: f32) {
    let x1 = card.x;
    let y1 = card.y;
    let x2 = card.x + card.width;
    let y2 = card.y + card.height;
    let stroke_rgba = [1.0, 1.0, 1.0, 0.34];

    // Bottom-right diagonal resize grip (two crisp Liquid Glass strokes).
    scene.shapes.push(VectorShapeDraw::line(
        PointF32 {
            x: x2 - 14.0 * ds,
            y: y2 - 5.0 * ds,
        },
        PointF32 {
            x: x2 - 5.0 * ds,
            y: y2 - 14.0 * ds,
        },
        1.4 * ds,
        stroke_rgba,
    ));
    scene.shapes.push(VectorShapeDraw::line(
        PointF32 {
            x: x2 - 9.0 * ds,
            y: y2 - 5.0 * ds,
        },
        PointF32 {
            x: x2 - 5.0 * ds,
            y: y2 - 9.0 * ds,
        },
        1.4 * ds,
        stroke_rgba,
    ));

    // Top-left subtle 2x2 move grip dots.
    let dot_rgba = [1.0, 1.0, 1.0, 0.24];
    for row in 0..2 {
        for col in 0..2 {
            scene.shapes.push(VectorShapeDraw::circle(
                PointF32 {
                    x: x1 + (7.0 + col as f32 * 4.0) * ds,
                    y: y1 + (7.0 + row as f32 * 4.0) * ds,
                },
                1.1 * ds,
                dot_rgba,
                [0.0; 4],
                0.0,
            ));
        }
    }
}

fn append_clock_widget(
    scene: &mut BuiltWidgetsScene,
    size_preset: WidgetSizePreset,
    card: RectF32,
    view: &ClockWidgetView,
    ds: f32,
) {
    let pad = 14.0 * ds;
    let inner_x = card.x + pad;
    let inner_y = card.y + pad;
    let inner_w = (card.width - pad * 2.0).max(32.0);
    let inner_h = (card.height - pad * 2.0).max(32.0);

    let dial_area_w =
        if view.style == ClockStyle::Analog && size_preset != WidgetSizePreset::Small2x2 {
            (inner_w * 0.44).min(inner_h)
        } else if view.style == ClockStyle::Analog {
            inner_w.min(
                inner_h
                    - if view.date_label.is_some() {
                        20.0 * ds
                    } else {
                        0.0
                    },
            )
        } else {
            0.0
        };

    if let Some(hands) = view.analog_hands {
        let cx = if size_preset == WidgetSizePreset::Small2x2 {
            card.x + card.width * 0.5
        } else {
            inner_x + dial_area_w * 0.5
        };
        let cy = if size_preset == WidgetSizePreset::Small2x2 {
            inner_y + dial_area_w * 0.5
        } else {
            card.y + card.height * 0.5
        };
        let radius = (dial_area_w * 0.46).max(16.0);

        scene.shapes.push(VectorShapeDraw::circle(
            PointF32 { x: cx, y: cy },
            radius,
            [1.0, 1.0, 1.0, 0.08],
            [1.0, 1.0, 1.0, 0.42],
            1.5 * ds,
        ));

        for tick in 0..12u32 {
            let angle = (tick as f32 * 30.0).to_radians();
            let (sin_a, cos_a) = (angle.sin(), -angle.cos());
            let r_outer = radius * 0.90;
            let r_inner = radius * if tick % 3 == 0 { 0.74 } else { 0.82 };
            scene.shapes.push(VectorShapeDraw::line(
                PointF32 {
                    x: cx + sin_a * r_inner,
                    y: cy + cos_a * r_inner,
                },
                PointF32 {
                    x: cx + sin_a * r_outer,
                    y: cy + cos_a * r_outer,
                },
                if tick % 3 == 0 { 2.0 * ds } else { 1.2 * ds },
                [1.0, 1.0, 1.0, 0.65],
            ));
        }

        let draw_hand =
            |deg: f32, len_frac: f32, thickness: f32, rgba: [f32; 4]| -> VectorShapeDraw {
                let rad = deg.to_radians();
                VectorShapeDraw::line(
                    PointF32 { x: cx, y: cy },
                    PointF32 {
                        x: cx + rad.sin() * (radius * len_frac),
                        y: cy - rad.cos() * (radius * len_frac),
                    },
                    thickness,
                    rgba,
                )
            };

        scene.shapes.push(draw_hand(
            hands.hour_angle_deg,
            0.52,
            3.2 * ds,
            [1.0, 1.0, 1.0, 0.95],
        ));
        scene.shapes.push(draw_hand(
            hands.minute_angle_deg,
            0.74,
            2.2 * ds,
            [1.0, 1.0, 1.0, 0.90],
        ));
        if let Some(sec_deg) = hands.second_angle_deg {
            scene
                .shapes
                .push(draw_hand(sec_deg, 0.82, 1.3 * ds, [0.98, 0.55, 0.25, 0.95]));
        }
        scene.shapes.push(VectorShapeDraw::circle(
            PointF32 { x: cx, y: cy },
            3.0 * ds,
            [0.98, 0.55, 0.25, 1.0],
            [0.0; 4],
            0.0,
        ));

        if size_preset == WidgetSizePreset::Small2x2
            && let Some(ref date_text) = view.compact_date_label
        {
            scene.labels.push(make_label(
                date_text,
                RectF32 {
                    x: inner_x,
                    y: card.y + card.height - pad - 18.0 * ds,
                    width: inner_w,
                    height: 18.0 * ds,
                },
                12.0 * ds,
                [255, 255, 255, 225],
                false,
            ));
        }
    }

    if view.style == ClockStyle::Digital || size_preset != WidgetSizePreset::Small2x2 {
        let text_x = if view.style == ClockStyle::Analog {
            inner_x + dial_area_w + 12.0 * ds
        } else {
            inner_x
        };
        let text_w = (card.x + card.width - pad - text_x).max(40.0);

        let time_text = match &view.meridiem {
            Some(m) => format!("{} {m}", view.primary_time),
            None => view.primary_time.clone(),
        };
        let time_font = match size_preset {
            WidgetSizePreset::Small2x2 => 28.0 * ds,
            WidgetSizePreset::Medium4x2 | WidgetSizePreset::Large4x4 => 32.0 * ds,
        };
        scene.labels.push(make_label(
            &time_text,
            RectF32 {
                x: text_x,
                y: inner_y,
                width: text_w,
                height: time_font + 8.0 * ds,
            },
            time_font,
            [255, 255, 255, 250],
            true,
        ));

        let mut cursor_y = inner_y + time_font + 10.0 * ds;
        let date_opt = if size_preset == WidgetSizePreset::Small2x2 {
            view.compact_date_label.as_deref()
        } else {
            view.date_label.as_deref()
        };
        if let Some(date_str) = date_opt {
            scene.labels.push(make_label(
                date_str,
                RectF32 {
                    x: text_x,
                    y: cursor_y,
                    width: text_w,
                    height: 20.0 * ds,
                },
                12.5 * ds,
                [235, 240, 255, 215],
                false,
            ));
            cursor_y += 24.0 * ds;
        }

        for wc in &view.world_clocks {
            if cursor_y + 20.0 * ds > card.y + card.height - pad {
                break;
            }
            let row = if wc.is_valid_tz {
                format!(
                    "{}: {} ({}, {})",
                    wc.label, wc.formatted_time, wc.offset_label, wc.relative_day_label
                )
            } else {
                format!("{}: {}", wc.label, wc.formatted_time)
            };
            scene.labels.push(make_label(
                &row,
                RectF32 {
                    x: text_x,
                    y: cursor_y,
                    width: text_w,
                    height: 18.0 * ds,
                },
                11.5 * ds,
                [225, 235, 255, 210],
                false,
            ));
            cursor_y += 20.0 * ds;
        }
    }
}

fn append_calendar_widget(
    scene: &mut BuiltWidgetsScene,
    size_preset: WidgetSizePreset,
    card: RectF32,
    view: &CalendarWidgetView,
    ds: f32,
) {
    let pad = 14.0 * ds;
    let inner_x = card.x + pad;
    let inner_y = card.y + pad;
    let inner_w = (card.width - pad * 2.0).max(40.0);
    let inner_h = (card.height - pad * 2.0).max(40.0);

    scene.labels.push(make_label(
        &view.month_title,
        RectF32 {
            x: inner_x,
            y: inner_y,
            width: inner_w,
            height: 22.0 * ds,
        },
        14.0 * ds,
        [255, 255, 255, 245],
        true,
    ));

    let grid_w = if size_preset == WidgetSizePreset::Medium4x2 {
        inner_w * 0.56
    } else {
        inner_w
    };
    let header_y = inner_y + 24.0 * ds;
    let col_w = grid_w / 7.0;

    for (idx, hdr) in view.weekday_headers.iter().take(7).enumerate() {
        scene.labels.push(make_label(
            hdr,
            RectF32 {
                x: inner_x + idx as f32 * col_w,
                y: header_y,
                width: col_w,
                height: 16.0 * ds,
            },
            10.5 * ds,
            [210, 222, 245, 190],
            true,
        ));
    }

    let cells_top = header_y + 18.0 * ds;
    let rows = view.cells.len().div_ceil(7).max(1) as f32;
    let grid_h = if size_preset == WidgetSizePreset::Large4x4 {
        inner_h * 0.54
    } else {
        (card.y + card.height - pad - cells_top).max(24.0)
    };
    let row_h = (grid_h / rows).max(14.0);

    for (idx, cell) in view.cells.iter().enumerate() {
        let col = (idx % 7) as f32;
        let row = (idx / 7) as f32;
        let cx = inner_x + col * col_w + col_w * 0.5;
        let cy = cells_top + row * row_h + row_h * 0.45;

        if cell.is_today {
            let r = (col_w.min(row_h) * 0.42).max(7.0);
            scene.shapes.push(VectorShapeDraw::circle(
                PointF32 { x: cx, y: cy },
                r,
                [0.29, 0.64, 1.0, 0.85],
                [1.0, 1.0, 1.0, 0.7],
                1.0 * ds,
            ));
        }

        let color = if cell.is_today {
            [255, 255, 255, 255]
        } else if !cell.in_current_month {
            [180, 190, 210, 120]
        } else if cell.is_weekend {
            [255, 210, 210, 220]
        } else {
            [245, 248, 255, 235]
        };

        scene.labels.push(make_label(
            &cell.day_number.to_string(),
            RectF32 {
                x: inner_x + col * col_w + 2.0 * ds,
                y: cells_top + row * row_h,
                width: (col_w - 4.0 * ds).max(8.0),
                height: (row_h - 4.0 * ds).max(10.0),
            },
            10.5 * ds,
            color,
            cell.is_today,
        ));

        let dot_count = cell.indicator_colors.len().min(3);
        if dot_count > 0 {
            let dot_r = 2.0 * ds;
            let spacing = 5.0 * ds;
            let start_x = cx - ((dot_count as f32 - 1.0) * spacing) * 0.5;
            let dot_y = cells_top + row * row_h + row_h - 3.5 * ds;
            for (d_idx, hex) in cell.indicator_colors.iter().take(3).enumerate() {
                let rgba = parse_hex_rgba(hex).unwrap_or([0.30, 0.64, 1.0, 1.0]);
                scene.shapes.push(VectorShapeDraw::circle(
                    PointF32 {
                        x: start_x + d_idx as f32 * spacing,
                        y: dot_y,
                    },
                    dot_r,
                    rgba,
                    [0.0; 4],
                    0.0,
                ));
            }
        }
    }

    if size_preset != WidgetSizePreset::Small2x2 {
        let (ag_x, mut ag_y, ag_w) = if size_preset == WidgetSizePreset::Medium4x2 {
            (
                inner_x + grid_w + 12.0 * ds,
                header_y,
                (inner_w - grid_w - 12.0 * ds).max(40.0),
            )
        } else {
            (inner_x, cells_top + rows * row_h + 10.0 * ds, inner_w)
        };

        for item in &view.agenda_items {
            if ag_y + 18.0 * ds > card.y + card.height - pad {
                break;
            }
            let rgba = parse_hex_rgba(&item.color_hex).unwrap_or([0.30, 0.64, 1.0, 1.0]);
            scene.shapes.push(VectorShapeDraw::circle(
                PointF32 {
                    x: ag_x + 4.0 * ds,
                    y: ag_y + 8.0 * ds,
                },
                3.0 * ds,
                rgba,
                [0.0; 4],
                0.0,
            ));
            let time_part = item.start_time_label.as_deref().unwrap_or("Cả ngày");
            let text = format!("{time_part} • {}", item.title);
            scene.labels.push(make_label(
                &text,
                RectF32 {
                    x: ag_x + 12.0 * ds,
                    y: ag_y,
                    width: (ag_w - 12.0 * ds).max(24.0),
                    height: 17.0 * ds,
                },
                11.0 * ds,
                [245, 248, 255, 230],
                false,
            ));
            ag_y += 19.0 * ds;
        }

        if let Some(warn) = view.source_warnings.first()
            && ag_y + 16.0 * ds <= card.y + card.height - pad
        {
            scene.labels.push(make_label(
                warn,
                RectF32 {
                    x: ag_x,
                    y: ag_y,
                    width: ag_w,
                    height: 15.0 * ds,
                },
                10.0 * ds,
                [255, 210, 140, 210],
                false,
            ));
        }
    }
}

fn append_notes_widget(
    scene: &mut BuiltWidgetsScene,
    widget_id: Uuid,
    size_preset: WidgetSizePreset,
    card: RectF32,
    view: &NotesWidgetView,
    ds: f32,
) {
    let pad = 14.0 * ds;
    let inner_x = card.x + pad;
    let mut cursor_y = card.y + pad;
    let inner_w = (card.width - pad * 2.0).max(40.0);

    if view.active_is_pinned {
        scene.shapes.push(VectorShapeDraw::circle(
            PointF32 {
                x: inner_x + 4.0 * ds,
                y: cursor_y + 10.0 * ds,
            },
            3.5 * ds,
            [0.98, 0.75, 0.25, 0.95],
            [0.0; 4],
            0.0,
        ));
    }

    let title_x = if view.active_is_pinned {
        inner_x + 12.0 * ds
    } else {
        inner_x
    };
    scene.labels.push(make_label(
        &view.active_title,
        RectF32 {
            x: title_x,
            y: cursor_y,
            width: (card.x + card.width - pad - title_x).max(32.0),
            height: 22.0 * ds,
        },
        14.0 * ds,
        [255, 255, 255, 245],
        true,
    ));
    cursor_y += 24.0 * ds;

    if view.note_tabs.len() > 1 {
        let tab_h = 20.0 * ds;
        let tab_gap = 6.0 * ds;
        let tab_w = ((inner_w - tab_gap * (view.note_tabs.len() as f32 - 1.0))
            / view.note_tabs.len() as f32)
            .clamp(36.0 * ds, 110.0 * ds);
        for (idx, tab) in view.note_tabs.iter().enumerate() {
            let tx = inner_x + idx as f32 * (tab_w + tab_gap);
            if tx + tab_w > card.x + card.width - pad + 1.0 {
                break;
            }
            let tab_rect = RectF32 {
                x: tx,
                y: cursor_y,
                width: tab_w,
                height: tab_h,
            };
            let fill = if tab.is_active {
                [1.0, 1.0, 1.0, 0.26]
            } else {
                [1.0, 1.0, 1.0, 0.08]
            };
            scene.shapes.push(VectorShapeDraw::rounded_rect(
                tab_rect,
                6.0 * ds,
                fill,
                [1.0, 1.0, 1.0, if tab.is_active { 0.45 } else { 0.16 }],
                1.0 * ds,
            ));
            scene.labels.push(make_label(
                &tab.title,
                RectF32 {
                    x: tx + 5.0 * ds,
                    y: cursor_y + 2.0 * ds,
                    width: (tab_w - 10.0 * ds).max(12.0),
                    height: tab_h - 4.0 * ds,
                },
                10.5 * ds,
                [255, 255, 255, if tab.is_active { 245 } else { 190 }],
                tab.is_active,
            ));
            scene.hit_entries.push(WidgetHitEntry {
                rect: tab_rect,
                target: WidgetHitTarget::NotesSelectTab {
                    widget_id,
                    note_id: tab.note_id,
                },
            });
        }
        cursor_y += tab_h + 6.0 * ds;
    }

    if let Some(progress) = view.checklist_progress {
        let bar_h = 5.0 * ds;
        let track = RectF32 {
            x: inner_x,
            y: cursor_y + 2.0 * ds,
            width: inner_w,
            height: bar_h,
        };
        scene.shapes.push(VectorShapeDraw::rounded_rect(
            track,
            bar_h * 0.5,
            [1.0, 1.0, 1.0, 0.14],
            [0.0; 4],
            0.0,
        ));
        if progress.ratio > 0.0 {
            let fill_rect = RectF32 {
                x: track.x,
                y: track.y,
                width: (track.width * progress.ratio).max(bar_h),
                height: bar_h,
            };
            scene.shapes.push(VectorShapeDraw::rounded_rect(
                fill_rect,
                bar_h * 0.5,
                [0.24, 0.85, 0.58, 0.92],
                [0.0; 4],
                0.0,
            ));
        }
        cursor_y += 12.0 * ds;
    }

    let body_font = if size_preset == WidgetSizePreset::Small2x2 {
        (view.font_size_px * 0.66 * ds).clamp(9.8 * ds, 12.2 * ds)
    } else {
        (view.font_size_px * 0.72 * ds).clamp(10.5 * ds, 15.0 * ds)
    };
    let row_step = if size_preset == WidgetSizePreset::Large4x4 {
        22.0 * ds
    } else {
        20.0 * ds
    };

    for block in &view.visible_blocks {
        if cursor_y + row_step > card.y + card.height - pad {
            break;
        }
        match block {
            MarkdownBlock::Heading { spans, .. } => {
                let text = join_spans(spans);
                scene.labels.push(make_label(
                    &text,
                    RectF32 {
                        x: inner_x,
                        y: cursor_y,
                        width: inner_w,
                        height: row_step,
                    },
                    body_font + 1.5 * ds,
                    [255, 255, 255, 250],
                    true,
                ));
            }
            MarkdownBlock::ChecklistItem {
                checked,
                indent_level,
                spans,
                source_line_index,
            } => {
                let indent = f32::from(*indent_level) * 12.0 * ds;
                let box_side = 13.0 * ds;
                let bx = inner_x + indent;
                let by = cursor_y + 2.0 * ds;
                let box_rect = RectF32 {
                    x: bx,
                    y: by,
                    width: box_side,
                    height: box_side,
                };
                if *checked {
                    scene.shapes.push(VectorShapeDraw::rounded_rect(
                        box_rect,
                        3.5 * ds,
                        [0.24, 0.85, 0.58, 0.92],
                        [0.24, 0.85, 0.58, 1.0],
                        1.0 * ds,
                    ));
                    scene.shapes.push(VectorShapeDraw::line(
                        PointF32 {
                            x: bx + box_side * 0.24,
                            y: by + box_side * 0.54,
                        },
                        PointF32 {
                            x: bx + box_side * 0.44,
                            y: by + box_side * 0.74,
                        },
                        1.6 * ds,
                        [1.0, 1.0, 1.0, 1.0],
                    ));
                    scene.shapes.push(VectorShapeDraw::line(
                        PointF32 {
                            x: bx + box_side * 0.44,
                            y: by + box_side * 0.74,
                        },
                        PointF32 {
                            x: bx + box_side * 0.78,
                            y: by + box_side * 0.30,
                        },
                        1.6 * ds,
                        [1.0, 1.0, 1.0, 1.0],
                    ));
                } else {
                    scene.shapes.push(VectorShapeDraw::rounded_rect(
                        box_rect,
                        3.5 * ds,
                        [1.0, 1.0, 1.0, 0.06],
                        [1.0, 1.0, 1.0, 0.55],
                        1.2 * ds,
                    ));
                }

                let text = join_spans(spans);
                let text_x = bx + box_side + 7.0 * ds;
                scene.labels.push(make_label(
                    &text,
                    RectF32 {
                        x: text_x,
                        y: cursor_y,
                        width: (card.x + card.width - pad - text_x).max(20.0),
                        height: row_step,
                    },
                    body_font,
                    if *checked {
                        [200, 210, 225, 165]
                    } else {
                        [245, 248, 255, 240]
                    },
                    false,
                ));

                if let Some(note_id) = view.active_note_id {
                    scene.hit_entries.push(WidgetHitEntry {
                        rect: RectF32 {
                            x: inner_x,
                            y: cursor_y,
                            width: inner_w,
                            height: row_step,
                        },
                        target: WidgetHitTarget::NotesToggleChecklist {
                            widget_id,
                            note_id,
                            line_index: *source_line_index,
                        },
                    });
                }
            }
            MarkdownBlock::BulletItem {
                indent_level,
                spans,
                ..
            } => {
                let indent = f32::from(*indent_level) * 12.0 * ds;
                let text = format!("• {}", join_spans(spans));
                scene.labels.push(make_label(
                    &text,
                    RectF32 {
                        x: inner_x + indent,
                        y: cursor_y,
                        width: (inner_w - indent).max(20.0),
                        height: row_step,
                    },
                    body_font,
                    [240, 244, 255, 230],
                    false,
                ));
            }
            MarkdownBlock::OrderedItem {
                number,
                indent_level,
                spans,
                ..
            } => {
                let indent = f32::from(*indent_level) * 12.0 * ds;
                let text = format!("{number}. {}", join_spans(spans));
                scene.labels.push(make_label(
                    &text,
                    RectF32 {
                        x: inner_x + indent,
                        y: cursor_y,
                        width: (inner_w - indent).max(20.0),
                        height: row_step,
                    },
                    body_font,
                    [240, 244, 255, 230],
                    false,
                ));
            }
            MarkdownBlock::Blockquote { spans, .. } => {
                scene.shapes.push(VectorShapeDraw::line(
                    PointF32 {
                        x: inner_x + 2.0 * ds,
                        y: cursor_y + 2.0 * ds,
                    },
                    PointF32 {
                        x: inner_x + 2.0 * ds,
                        y: cursor_y + row_step - 4.0 * ds,
                    },
                    2.5 * ds,
                    [0.45, 0.72, 1.0, 0.85],
                ));
                scene.labels.push(make_label(
                    &join_spans(spans),
                    RectF32 {
                        x: inner_x + 10.0 * ds,
                        y: cursor_y,
                        width: (inner_w - 10.0 * ds).max(20.0),
                        height: row_step,
                    },
                    body_font,
                    [215, 228, 248, 215],
                    false,
                ));
            }
            MarkdownBlock::Divider { .. } => {
                let y = cursor_y + row_step * 0.45;
                scene.shapes.push(VectorShapeDraw::line(
                    PointF32 { x: inner_x, y },
                    PointF32 {
                        x: inner_x + inner_w,
                        y,
                    },
                    1.0 * ds,
                    [1.0, 1.0, 1.0, 0.25],
                ));
            }
            MarkdownBlock::Paragraph { spans, .. } => {
                scene.labels.push(make_label(
                    &join_spans(spans),
                    RectF32 {
                        x: inner_x,
                        y: cursor_y,
                        width: inner_w,
                        height: row_step,
                    },
                    body_font,
                    [240, 244, 255, 230],
                    false,
                ));
            }
        }
        cursor_y += row_step;
    }
}

fn append_weather_widget(
    scene: &mut BuiltWidgetsScene,
    widget: &WidgetInstance,
    card: RectF32,
    view: &WeatherWidgetView,
    ds: f32,
) {
    let pad = 14.0 * ds;
    let inner_x = card.x + pad;
    let inner_y = card.y + pad;
    let inner_w = (card.width - pad * 2.0).max(40.0);

    // Location header + clickable refresh badge.
    let refresh_w = 24.0 * ds;
    let refresh_rect = RectF32 {
        x: card.x + card.width - pad - refresh_w,
        y: inner_y,
        width: refresh_w,
        height: 20.0 * ds,
    };
    scene.shapes.push(VectorShapeDraw::circle(
        refresh_rect.center(),
        8.0 * ds,
        [1.0, 1.0, 1.0, 0.14],
        [1.0, 1.0, 1.0, 0.40],
        1.0 * ds,
    ));
    scene.labels.push(make_label(
        "↻",
        refresh_rect,
        12.0 * ds,
        [255, 255, 255, 235],
        true,
    ));
    scene.hit_entries.push(WidgetHitEntry {
        rect: refresh_rect,
        target: WidgetHitTarget::WeatherRefreshNow {
            widget_id: widget.widget_id,
        },
    });

    scene.labels.push(make_label(
        &view.location_name,
        RectF32 {
            x: inner_x,
            y: inner_y,
            width: (inner_w - refresh_w - 6.0 * ds).max(32.0),
            height: 20.0 * ds,
        },
        13.5 * ds,
        [255, 255, 255, 245],
        true,
    ));

    // Semantic condition badge + temperature.
    let badge_center = PointF32 {
        x: inner_x + 14.0 * ds,
        y: inner_y + 42.0 * ds,
    };
    scene.shapes.push(VectorShapeDraw::circle(
        badge_center,
        13.0 * ds,
        weather_icon_rgba(view.condition_icon),
        [1.0, 1.0, 1.0, 0.45],
        1.2 * ds,
    ));

    scene.labels.push(make_label(
        &view.current_temp_label,
        RectF32 {
            x: inner_x + 34.0 * ds,
            y: inner_y + 24.0 * ds,
            width: (inner_w - 34.0 * ds).max(40.0),
            height: 36.0 * ds,
        },
        28.0 * ds,
        [255, 255, 255, 250],
        true,
    ));

    let mut cursor_y = inner_y + 64.0 * ds;
    scene.labels.push(make_label(
        &view.condition_label,
        RectF32 {
            x: inner_x,
            y: cursor_y,
            width: inner_w,
            height: 18.0 * ds,
        },
        12.0 * ds,
        [240, 245, 255, 235],
        false,
    ));
    cursor_y += 20.0 * ds;

    let freshness_rgba = if view.is_stale {
        [255, 200, 110, 235]
    } else {
        [205, 220, 245, 200]
    };
    scene.labels.push(make_label(
        &view.freshness_label,
        RectF32 {
            x: inner_x,
            y: cursor_y,
            width: inner_w,
            height: 16.0 * ds,
        },
        10.5 * ds,
        freshness_rgba,
        false,
    ));
    cursor_y += 20.0 * ds;

    if widget.size_preset != WidgetSizePreset::Small2x2 {
        let mut details = Vec::new();
        if let Some(ref hl) = view.today_high_low_label {
            details.push(hl.clone());
        }
        if let Some(ref hum) = view.humidity_label {
            details.push(format!("Ẩm {hum}"));
        }
        if let Some(ref wind) = view.wind_speed_label {
            details.push(wind.clone());
        }
        if !details.is_empty() && cursor_y + 18.0 * ds <= card.y + card.height - pad {
            scene.labels.push(make_label(
                &details.join(" • "),
                RectF32 {
                    x: inner_x,
                    y: cursor_y,
                    width: inner_w,
                    height: 17.0 * ds,
                },
                11.0 * ds,
                [225, 235, 255, 215],
                false,
            ));
            cursor_y += 22.0 * ds;
        }

        if !view.hourly.is_empty() && cursor_y + 42.0 * ds <= card.y + card.height - pad {
            let col_w = inner_w / view.hourly.len() as f32;
            for (idx, h) in view.hourly.iter().enumerate() {
                let hx = inner_x + idx as f32 * col_w;
                scene.labels.push(make_label(
                    &h.hour_label,
                    RectF32 {
                        x: hx,
                        y: cursor_y,
                        width: col_w,
                        height: 14.0 * ds,
                    },
                    10.0 * ds,
                    [200, 215, 240, 200],
                    false,
                ));
                scene.shapes.push(VectorShapeDraw::circle(
                    PointF32 {
                        x: hx + 8.0 * ds,
                        y: cursor_y + 21.0 * ds,
                    },
                    4.5 * ds,
                    weather_icon_rgba(h.icon),
                    [0.0; 4],
                    0.0,
                ));
                scene.labels.push(make_label(
                    &h.temp_label,
                    RectF32 {
                        x: hx,
                        y: cursor_y + 28.0 * ds,
                        width: col_w,
                        height: 15.0 * ds,
                    },
                    11.0 * ds,
                    [255, 255, 255, 240],
                    true,
                ));
            }
            cursor_y += 48.0 * ds;
        }
    }

    if widget.size_preset == WidgetSizePreset::Large4x4 {
        for d in &view.daily {
            if cursor_y + 18.0 * ds > card.y + card.height - pad {
                break;
            }
            scene.shapes.push(VectorShapeDraw::circle(
                PointF32 {
                    x: inner_x + 6.0 * ds,
                    y: cursor_y + 8.0 * ds,
                },
                4.0 * ds,
                weather_icon_rgba(d.icon),
                [0.0; 4],
                0.0,
            ));
            let line = format!(
                "{} • {}  {} / {}",
                d.day_label, d.condition_label, d.min_temp_label, d.max_temp_label
            );
            scene.labels.push(make_label(
                &line,
                RectF32 {
                    x: inner_x + 16.0 * ds,
                    y: cursor_y,
                    width: (inner_w - 16.0 * ds).max(24.0),
                    height: 17.0 * ds,
                },
                11.0 * ds,
                [240, 245, 255, 230],
                false,
            ));
            cursor_y += 19.0 * ds;
        }
    }

    if view.needs_refresh
        && let WidgetSettings::Weather(ref cfg) = widget.settings
    {
        scene.due_weather_widgets.push(WeatherRefreshRequest {
            widget_id: widget.widget_id,
            location_name: cfg.city_name.clone(),
            latitude: cfg.latitude,
            longitude: cfg.longitude,
        });
    }
}

fn weather_icon_rgba(icon: WeatherConditionIcon) -> [f32; 4] {
    match icon {
        WeatherConditionIcon::ClearDay => [1.0, 0.78, 0.22, 0.95],
        WeatherConditionIcon::ClearNight => [0.42, 0.56, 0.95, 0.95],
        WeatherConditionIcon::PartlyCloudyDay => [0.96, 0.80, 0.45, 0.92],
        WeatherConditionIcon::PartlyCloudyNight => [0.55, 0.68, 0.92, 0.92],
        WeatherConditionIcon::Cloudy => [0.72, 0.78, 0.88, 0.90],
        WeatherConditionIcon::Fog => [0.68, 0.72, 0.78, 0.85],
        WeatherConditionIcon::Drizzle | WeatherConditionIcon::Rain => [0.32, 0.68, 0.98, 0.92],
        WeatherConditionIcon::HeavyRain | WeatherConditionIcon::RainShower => {
            [0.20, 0.52, 0.95, 0.95]
        }
        WeatherConditionIcon::FreezingRain | WeatherConditionIcon::Snow => [0.78, 0.92, 1.0, 0.95],
        WeatherConditionIcon::Thunderstorm => [0.96, 0.64, 0.18, 0.96],
        WeatherConditionIcon::Unknown => [0.60, 0.64, 0.72, 0.80],
    }
}

fn join_spans(spans: &[MarkdownSpan]) -> String {
    let mut out = String::new();
    for s in spans {
        out.push_str(&s.text);
    }
    out
}

fn make_label(
    text: &str,
    bounds: RectF32,
    font_size_px: f32,
    color_rgba: [u8; 4],
    bold: bool,
) -> TextLabelSpec {
    TextLabelSpec {
        text: text.to_string(),
        bounds,
        font_size_px,
        line_height_px: font_size_px * 1.28,
        color_rgba,
        bold,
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
