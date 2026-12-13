//! Liquid Glass Settings Panel scene builder & hit-testing (`WP-4.3`).
//!
//! 100% Safe Rust. Renders a 3-tab Vietnamese Settings dialog (`Giao diện & Kính`,
//! `Hồ sơ & Bố cục`, `Sao lưu & Hệ thống`) using existing `glassdesk-render` primitives
//! (`GlassCardDraw`, `VectorShapeDraw`, `TextLabelSpec`, `LuminanceGrid`).

use glassdesk_core::models::{GlassThemeConfig, WorkspaceProfile};
use glassdesk_core::{BACKUP_SCHEMA_VERSION, DomainError, PointF32, RectF32, WorkspaceStateStore};
use glassdesk_render::{
    AdaptiveSurfaceTone, GlassCardDraw, LuminanceGrid, TextLabelSpec, VectorShapeDraw,
    apply_palette_to_glass_card, solve_adaptive_card_palette,
};
use uuid::Uuid;

use crate::runtime::SystemTrayState;

const PANEL_LOGICAL_W: f32 = 660.0;
const PANEL_LOGICAL_H: f32 = 540.0;
const MAX_VIEWPORT_FRACTION: f32 = 0.92;

/// Active tab inside the Liquid Glass Settings Panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    /// Theme presets, blur radius, opacity, corner radius, specular rim, and WCAG adaptive contrast.
    #[default]
    GlassTheme,
    /// Profile switcher, layout lock, drop-edit mode, and HKCU Windows autostart.
    ProfilesLayout,
    /// Atomic JSON backup export/import, wallpaper/contrast reload, and schema/version info.
    BackupSystem,
}

/// Adjustable numeric field in the `Giao diện & Kính` tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsNumericField {
    /// Dual-Kawase blur radius (`0.0..=40.0` px).
    BlurRadius,
    /// Glass base opacity (`0.05..=0.95`).
    GlassOpacity,
    /// Corner squircle radius (`0..=64` px).
    CornerRadius,
    /// Specular rim highlight intensity (`0.0..=1.0`).
    SpecularIntensity,
}

/// Interactive hit target resolved by [`hit_test_settings_scene`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SettingsHitTarget {
    /// Switch active Settings tab.
    SelectTab(SettingsTab),
    /// Switch active profile default theme preset.
    SelectThemePreset {
        /// Selected theme preset identifier.
        theme_id: Uuid,
    },
    /// Step a numeric theme parameter by `delta`.
    AdjustNumeric {
        /// Target field.
        field: SettingsNumericField,
        /// Signed adjustment delta.
        delta: f32,
    },
    /// Click directly on a slider track (`ratio_01` in `0.0..=1.0`).
    SetNumericRatio {
        /// Target field.
        field: SettingsNumericField,
        /// Normalized horizontal click position along the slider track.
        ratio_01: f32,
    },
    /// Toggle `GlassThemeConfig::adaptive_contrast`.
    ToggleAdaptiveContrast,
    /// Switch active workspace profile.
    SelectProfile {
        /// Target profile identifier.
        profile_id: Uuid,
    },
    /// Toggle `WorkspaceProfile::is_layout_locked`.
    ToggleLayoutLock,
    /// Toggle external Drop-to-Empty-Slot edit mode.
    ToggleDropEditMode,
    /// Toggle per-user HKCU Windows autostart.
    ToggleAutostart,
    /// Toggle opt-in hiding of native Windows desktop icons (`SysListView32`).
    ToggleHideNativeDesktopIcons,
    /// Create a new empty `ClassicFolder` group (`WP-6.1`).
    CreateNewGroup,
    /// Export atomic JSON workspace backup now.
    ExportBackupNow,
    /// Import & restore atomic JSON workspace backup now.
    ImportBackupNow,
    /// Reload desktop wallpaper & recompute luminance grid.
    ReloadWallpaperAndContrast,
    /// Close button (`✕`) in the panel header.
    CloseButton,
    /// Empty interior of the settings panel (stays open).
    PanelSurface,
    /// Outside the settings panel bounds (dismisses settings cleanly).
    OutsideBackdrop,
}

/// Associates an overlay-local bounding rectangle with a [`SettingsHitTarget`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SettingsHitEntry {
    /// Overlay-local bounding rectangle in physical pixels.
    pub rect: RectF32,
    /// Interactive target inside `rect`.
    pub target: SettingsHitTarget,
}

/// Persistent UI state of the transient Liquid Glass Settings Panel.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SettingsPanelState {
    /// Whether the Settings Panel is currently open on `FocusOverlayHost`.
    pub open: bool,
    /// Active tab (`GlassTheme`, `ProfilesLayout`, or `BackupSystem`).
    pub active_tab: SettingsTab,
    /// Optional short Vietnamese feedback message shown at the bottom of the panel.
    pub status_message: Option<String>,
}

/// Complete, pure render scene for the Liquid Glass Settings Panel.
#[derive(Debug, Clone)]
pub struct BuiltSettingsScene {
    /// Liquid Glass cards (main panel + tab pills + buttons).
    pub cards: Vec<GlassCardDraw>,
    /// 2D SDF vector shapes (slider tracks, thumbs, toggle switches, dividers).
    pub shapes: Vec<VectorShapeDraw>,
    /// Vietnamese headings, slider labels, and button captions.
    pub labels: Vec<TextLabelSpec>,
    /// Interactive hit-test entries.
    pub hit_entries: Vec<SettingsHitEntry>,
    /// Centered panel bounding rectangle in physical pixels.
    pub panel_rect: RectF32,
}

/// Computes the centered Settings Panel rectangle inside `viewport` scaled by `dpi_scale`.
#[must_use]
pub fn compute_settings_panel_rect(viewport: RectF32, dpi_scale: f32) -> RectF32 {
    let dpi = dpi_scale.max(0.5);
    let mut w = PANEL_LOGICAL_W * dpi;
    let mut h = PANEL_LOGICAL_H * dpi;
    let fit = (viewport.width * MAX_VIEWPORT_FRACTION / w)
        .min(viewport.height * MAX_VIEWPORT_FRACTION / h)
        .clamp(0.1, 1.0);
    w *= fit;
    h *= fit;

    RectF32 {
        x: viewport.x + (viewport.width - w) * 0.5,
        y: viewport.y + (viewport.height - h) * 0.5,
        width: w,
        height: h,
    }
}

/// Purely builds a [`BuiltSettingsScene`] for the active tab and domain state.
///
/// # Errors
/// Returns [`DomainError::Validation`] if the active theme has an invalid `#RRGGBBAA` tint.
pub fn build_settings_panel_scene(
    store: &WorkspaceStateStore,
    available_profiles: &[WorkspaceProfile],
    panel_state: &SettingsPanelState,
    tray_state: &SystemTrayState,
    viewport: RectF32,
    dpi_scale: f32,
    luminance_grid: Option<&LuminanceGrid>,
) -> Result<BuiltSettingsScene, DomainError> {
    let panel_rect = compute_settings_panel_rect(viewport, dpi_scale);
    let ds = panel_rect.width / PANEL_LOGICAL_W;

    let active_theme = store
        .themes
        .get(&store.profile.default_theme_id)
        .cloned()
        .unwrap_or_else(GlassThemeConfig::default_liquid_glass);

    let adaptive_palette = luminance_grid.map(|grid| {
        let region = grid.sample_rect(panel_rect, [viewport.width, viewport.height]);
        solve_adaptive_card_palette(&active_theme, region, None)
    });

    let (primary_u8, secondary_u8, primary_f32, track_bg, accent_rgba) =
        if let Some(ref pal) = adaptive_palette {
            let to_u8 = |rgba: [f32; 4]| -> [u8; 4] {
                [
                    (rgba[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                    (rgba[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                    (rgba[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                    (rgba[3].clamp(0.0, 1.0) * 255.0).round() as u8,
                ]
            };
            let track = match pal.tone {
                AdaptiveSurfaceTone::LightOnDarkBackdrop => [1.0, 1.0, 1.0, 0.22],
                AdaptiveSurfaceTone::DarkOnLightBackdrop => [0.08, 0.12, 0.18, 0.20],
            };
            (
                to_u8(pal.primary_text_rgba),
                to_u8(pal.secondary_text_rgba),
                pal.primary_text_rgba,
                track,
                [0.29, 0.64, 1.0, 0.92],
            )
        } else {
            (
                [248, 250, 255, 245],
                [214, 224, 242, 215],
                [0.97, 0.98, 1.0, 0.96],
                [1.0, 1.0, 1.0, 0.22],
                [0.29, 0.64, 1.0, 0.92],
            )
        };

    let mut scene = BuiltSettingsScene {
        cards: Vec::new(),
        shapes: Vec::new(),
        labels: Vec::new(),
        hit_entries: Vec::new(),
        panel_rect,
    };

    let map = |dx: f32, dy: f32, dw: f32, dh: f32| -> RectF32 {
        RectF32 {
            x: panel_rect.x + dx * ds,
            y: panel_rect.y + dy * ds,
            width: dw * ds,
            height: dh * ds,
        }
    };

    // 1. Main Liquid Glass panel card.
    let mut main_card = GlassCardDraw::from_theme(panel_rect, &active_theme, ds)?;
    main_card.corner_radius_px = 24.0 * ds;
    main_card.opacity = (active_theme.opacity + 0.16).clamp(0.18, 0.80);
    if let Some(ref pal) = adaptive_palette {
        apply_palette_to_glass_card(&mut main_card, pal);
        main_card.opacity = pal
            .adjusted_opacity
            .max((active_theme.opacity + 0.16).clamp(0.18, 0.76));
    }
    scene.cards.push(main_card);

    // 2. Header + Close button.
    scene.labels.push(TextLabelSpec {
        text: "Cài đặt GlassDesk".to_string(),
        bounds: map(24.0, 18.0, 420.0, 32.0),
        font_size_px: 20.0 * ds,
        line_height_px: 26.0 * ds,
        color_rgba: primary_u8,
        bold: true,
    });

    let close_rect = map(PANEL_LOGICAL_W - 56.0, 16.0, 34.0, 34.0);
    scene.shapes.push(VectorShapeDraw::rounded_rect(
        close_rect,
        10.0 * ds,
        track_bg,
        [0.0; 4],
        0.0,
    ));
    scene.labels.push(TextLabelSpec {
        text: "✕".to_string(),
        bounds: RectF32 {
            x: close_rect.x + 10.0 * ds,
            y: close_rect.y + 6.0 * ds,
            width: 20.0 * ds,
            height: 22.0 * ds,
        },
        font_size_px: 15.0 * ds,
        line_height_px: 20.0 * ds,
        color_rgba: primary_u8,
        bold: true,
    });
    scene.hit_entries.push(SettingsHitEntry {
        rect: close_rect,
        target: SettingsHitTarget::CloseButton,
    });

    // 3. Three Vietnamese navigation tabs.
    let tabs = [
        (SettingsTab::GlassTheme, "Giao diện & Kính"),
        (SettingsTab::ProfilesLayout, "Hồ sơ & Bố cục"),
        (SettingsTab::BackupSystem, "Sao lưu & Hệ thống"),
    ];
    let tab_w = (PANEL_LOGICAL_W - 48.0 - 16.0) / 3.0;
    for (idx, (tab, title)) in tabs.into_iter().enumerate() {
        let tx = 24.0 + (idx as f32) * (tab_w + 8.0);
        let tab_rect = map(tx, 62.0, tab_w, 34.0);
        let active = panel_state.active_tab == tab;
        scene.shapes.push(VectorShapeDraw::rounded_rect(
            tab_rect,
            10.0 * ds,
            if active { accent_rgba } else { track_bg },
            [0.0; 4],
            0.0,
        ));
        scene.labels.push(TextLabelSpec {
            text: title.to_string(),
            bounds: RectF32 {
                x: tab_rect.x + 12.0 * ds,
                y: tab_rect.y + 7.0 * ds,
                width: tab_rect.width - 24.0 * ds,
                height: 20.0 * ds,
            },
            font_size_px: 13.0 * ds,
            line_height_px: 18.0 * ds,
            color_rgba: if active {
                [255, 255, 255, 250]
            } else {
                primary_u8
            },
            bold: active,
        });
        scene.hit_entries.push(SettingsHitEntry {
            rect: tab_rect,
            target: SettingsHitTarget::SelectTab(tab),
        });
    }

    // 4. Tab content.
    let content_top = 114.0;
    match panel_state.active_tab {
        SettingsTab::GlassTheme => {
            // Theme presets row.
            scene.labels.push(TextLabelSpec {
                text: "Mẫu giao diện Liquid Glass".to_string(),
                bounds: map(24.0, content_top, 360.0, 22.0),
                font_size_px: 13.5 * ds,
                line_height_px: 18.0 * ds,
                color_rgba: secondary_u8,
                bold: true,
            });
            let mut preset_x = 24.0;
            for theme in store.themes.values().take(4) {
                let pill_rect = map(preset_x, content_top + 26.0, 145.0, 30.0);
                let selected = theme.theme_id == active_theme.theme_id;
                scene.shapes.push(VectorShapeDraw::rounded_rect(
                    pill_rect,
                    8.0 * ds,
                    if selected { accent_rgba } else { track_bg },
                    [0.0; 4],
                    0.0,
                ));
                scene.labels.push(TextLabelSpec {
                    text: theme.theme_name.clone(),
                    bounds: RectF32 {
                        x: pill_rect.x + 10.0 * ds,
                        y: pill_rect.y + 6.0 * ds,
                        width: pill_rect.width - 20.0 * ds,
                        height: 18.0 * ds,
                    },
                    font_size_px: 12.0 * ds,
                    line_height_px: 16.0 * ds,
                    color_rgba: if selected {
                        [255, 255, 255, 250]
                    } else {
                        primary_u8
                    },
                    bold: selected,
                });
                scene.hit_entries.push(SettingsHitEntry {
                    rect: pill_rect,
                    target: SettingsHitTarget::SelectThemePreset {
                        theme_id: theme.theme_id,
                    },
                });
                preset_x += 155.0;
            }

            // 4 numeric sliders with '-' / '+' steppers.
            let sliders = [
                (
                    SettingsNumericField::BlurRadius,
                    format!("Độ mờ kính: {:.1} px", active_theme.blur_radius),
                    (active_theme.blur_radius / 40.0).clamp(0.0, 1.0),
                    2.0_f32,
                ),
                (
                    SettingsNumericField::GlassOpacity,
                    format!("Độ trong suốt: {:.0}%", active_theme.opacity * 100.0),
                    ((active_theme.opacity - 0.05) / 0.90).clamp(0.0, 1.0),
                    0.05_f32,
                ),
                (
                    SettingsNumericField::CornerRadius,
                    format!("Bo góc: {} px", active_theme.corner_radius_px),
                    (f32::from(active_theme.corner_radius_px) / 64.0).clamp(0.0, 1.0),
                    4.0_f32,
                ),
                (
                    SettingsNumericField::SpecularIntensity,
                    format!("Viền sáng: {:.0}%", active_theme.specular_intensity * 100.0),
                    active_theme.specular_intensity.clamp(0.0, 1.0),
                    0.05_f32,
                ),
            ];

            for (idx, (field, label, ratio, step)) in sliders.into_iter().enumerate() {
                let row_y = content_top + 74.0 + (idx as f32) * 58.0;
                scene.labels.push(TextLabelSpec {
                    text: label,
                    bounds: map(24.0, row_y, 320.0, 20.0),
                    font_size_px: 13.0 * ds,
                    line_height_px: 18.0 * ds,
                    color_rgba: primary_u8,
                    bold: false,
                });

                let minus_rect = map(PANEL_LOGICAL_W - 104.0, row_y + 18.0, 34.0, 26.0);
                let plus_rect = map(PANEL_LOGICAL_W - 60.0, row_y + 18.0, 34.0, 26.0);
                for (btn_rect, sym, delta) in [(minus_rect, "−", -step), (plus_rect, "+", step)] {
                    scene.shapes.push(VectorShapeDraw::rounded_rect(
                        btn_rect,
                        7.0 * ds,
                        track_bg,
                        [0.0; 4],
                        0.0,
                    ));
                    scene.labels.push(TextLabelSpec {
                        text: sym.to_string(),
                        bounds: RectF32 {
                            x: btn_rect.x + 11.0 * ds,
                            y: btn_rect.y + 4.0 * ds,
                            width: 16.0 * ds,
                            height: 18.0 * ds,
                        },
                        font_size_px: 14.0 * ds,
                        line_height_px: 18.0 * ds,
                        color_rgba: primary_u8,
                        bold: true,
                    });
                    scene.hit_entries.push(SettingsHitEntry {
                        rect: btn_rect,
                        target: SettingsHitTarget::AdjustNumeric { field, delta },
                    });
                }

                let track_rect = map(24.0, row_y + 26.0, PANEL_LOGICAL_W - 144.0, 10.0);
                scene.shapes.push(VectorShapeDraw::rounded_rect(
                    track_rect,
                    5.0 * ds,
                    track_bg,
                    [0.0; 4],
                    0.0,
                ));
                let fill_w = (track_rect.width * ratio).max(8.0 * ds);
                scene.shapes.push(VectorShapeDraw::rounded_rect(
                    RectF32 {
                        x: track_rect.x,
                        y: track_rect.y,
                        width: fill_w,
                        height: track_rect.height,
                    },
                    5.0 * ds,
                    accent_rgba,
                    [0.0; 4],
                    0.0,
                ));
                scene.shapes.push(VectorShapeDraw::circle(
                    PointF32 {
                        x: track_rect.x + track_rect.width * ratio,
                        y: track_rect.y + track_rect.height * 0.5,
                    },
                    8.0 * ds,
                    primary_f32,
                    accent_rgba,
                    1.5 * ds,
                ));
                scene.hit_entries.push(SettingsHitEntry {
                    rect: RectF32 {
                        x: track_rect.x,
                        y: track_rect.y - 8.0 * ds,
                        width: track_rect.width,
                        height: track_rect.height + 16.0 * ds,
                    },
                    target: SettingsHitTarget::SetNumericRatio {
                        field,
                        ratio_01: ratio,
                    },
                });
            }

            append_toggle_row(
                &mut scene,
                map(24.0, content_top + 314.0, PANEL_LOGICAL_W - 48.0, 40.0),
                "Tương phản tự động (WCAG AA >= 4.5:1)",
                active_theme.adaptive_contrast,
                SettingsHitTarget::ToggleAdaptiveContrast,
                ds,
                primary_u8,
                track_bg,
                accent_rgba,
                primary_f32,
            );
        }
        SettingsTab::ProfilesLayout => {
            scene.labels.push(TextLabelSpec {
                text: "Chuyển đổi hồ sơ không gian làm việc".to_string(),
                bounds: map(24.0, content_top, 420.0, 22.0),
                font_size_px: 13.5 * ds,
                line_height_px: 18.0 * ds,
                color_rgba: secondary_u8,
                bold: true,
            });

            let profiles_list: Vec<&WorkspaceProfile> = if available_profiles.is_empty() {
                vec![&store.profile]
            } else {
                available_profiles.iter().collect()
            };
            let mut px = 24.0;
            for prof in profiles_list.into_iter().take(4) {
                let p_rect = map(px, content_top + 28.0, 145.0, 32.0);
                let active = prof.profile_id == store.profile.profile_id;
                scene.shapes.push(VectorShapeDraw::rounded_rect(
                    p_rect,
                    9.0 * ds,
                    if active { accent_rgba } else { track_bg },
                    [0.0; 4],
                    0.0,
                ));
                scene.labels.push(TextLabelSpec {
                    text: prof.name.clone(),
                    bounds: RectF32 {
                        x: p_rect.x + 10.0 * ds,
                        y: p_rect.y + 7.0 * ds,
                        width: p_rect.width - 20.0 * ds,
                        height: 18.0 * ds,
                    },
                    font_size_px: 12.5 * ds,
                    line_height_px: 17.0 * ds,
                    color_rgba: if active {
                        [255, 255, 255, 250]
                    } else {
                        primary_u8
                    },
                    bold: active,
                });
                scene.hit_entries.push(SettingsHitEntry {
                    rect: p_rect,
                    target: SettingsHitTarget::SelectProfile {
                        profile_id: prof.profile_id,
                    },
                });
                px += 155.0;
            }

            let layout_summary = store
                .layouts
                .values()
                .next()
                .map(|l| {
                    format!(
                        "Bố cục màn hình chính: {} ({}×{} ô, {} px/ô)",
                        l.monitor_device_id, l.grid_cols, l.grid_rows, l.cell_size_px
                    )
                })
                .unwrap_or_else(|| "Chưa có bố cục màn hình".to_string());
            scene.labels.push(TextLabelSpec {
                text: layout_summary,
                bounds: map(24.0, content_top + 76.0, PANEL_LOGICAL_W - 48.0, 22.0),
                font_size_px: 13.0 * ds,
                line_height_px: 18.0 * ds,
                color_rgba: secondary_u8,
                bold: false,
            });

            append_toggle_row(
                &mut scene,
                map(24.0, content_top + 110.0, PANEL_LOGICAL_W - 48.0, 40.0),
                "Khóa bố cục (ngăn kéo/thay đổi vị trí)",
                store.profile.is_layout_locked,
                SettingsHitTarget::ToggleLayoutLock,
                ds,
                primary_u8,
                track_bg,
                accent_rgba,
                primary_f32,
            );
            append_toggle_row(
                &mut scene,
                map(24.0, content_top + 158.0, PANEL_LOGICAL_W - 48.0, 40.0),
                "Chế độ thả ứng dụng vào vùng trống",
                tray_state.drop_edit_mode,
                SettingsHitTarget::ToggleDropEditMode,
                ds,
                primary_u8,
                track_bg,
                accent_rgba,
                primary_f32,
            );
            append_toggle_row(
                &mut scene,
                map(24.0, content_top + 206.0, PANEL_LOGICAL_W - 48.0, 40.0),
                "Ẩn biểu tượng desktop gốc",
                tray_state.hide_native_desktop_icons,
                SettingsHitTarget::ToggleHideNativeDesktopIcons,
                ds,
                primary_u8,
                track_bg,
                accent_rgba,
                primary_f32,
            );
            append_toggle_row(
                &mut scene,
                map(24.0, content_top + 254.0, PANEL_LOGICAL_W - 48.0, 40.0),
                "Khởi động cùng Windows (HKCU, không cần UAC)",
                tray_state.autostart_enabled,
                SettingsHitTarget::ToggleAutostart,
                ds,
                primary_u8,
                track_bg,
                accent_rgba,
                primary_f32,
            );
            let create_btn = map(24.0, content_top + 302.0, 180.0, 34.0);
            scene.shapes.push(VectorShapeDraw::rounded_rect(
                create_btn,
                10.0 * ds,
                accent_rgba,
                [1.0, 1.0, 1.0, 0.25],
                1.0 * ds,
            ));
            scene.labels.push(TextLabelSpec {
                text: "+ Tạo nhóm mới".to_string(),
                bounds: RectF32 {
                    x: create_btn.x + 12.0 * ds,
                    y: create_btn.y + 7.0 * ds,
                    width: create_btn.width - 24.0 * ds,
                    height: 20.0 * ds,
                },
                font_size_px: 12.5 * ds,
                line_height_px: 18.0 * ds,
                color_rgba: [255, 255, 255, 250],
                bold: true,
            });
            scene.hit_entries.push(SettingsHitEntry {
                rect: create_btn,
                target: SettingsHitTarget::CreateNewGroup,
            });
        }
        SettingsTab::BackupSystem => {
            scene.labels.push(TextLabelSpec {
                text: "Sao lưu & Khôi phục JSON nguyên tử (tối đa 16 MB)".to_string(),
                bounds: map(24.0, content_top, 560.0, 22.0),
                font_size_px: 13.5 * ds,
                line_height_px: 18.0 * ds,
                color_rgba: secondary_u8,
                bold: true,
            });

            let actions = [
                (
                    "Xuất sao lưu JSON ngay",
                    SettingsHitTarget::ExportBackupNow,
                    accent_rgba,
                    [255, 255, 255, 250],
                ),
                (
                    "Khôi phục từ bản sao lưu",
                    SettingsHitTarget::ImportBackupNow,
                    track_bg,
                    primary_u8,
                ),
                (
                    "Tải lại hình nền & tương phản",
                    SettingsHitTarget::ReloadWallpaperAndContrast,
                    track_bg,
                    primary_u8,
                ),
            ];
            for (idx, (caption, target, bg, fg)) in actions.into_iter().enumerate() {
                let btn_rect = map(
                    24.0,
                    content_top + 36.0 + (idx as f32) * 52.0,
                    PANEL_LOGICAL_W - 48.0,
                    40.0,
                );
                scene.shapes.push(VectorShapeDraw::rounded_rect(
                    btn_rect,
                    11.0 * ds,
                    bg,
                    [0.0; 4],
                    0.0,
                ));
                scene.labels.push(TextLabelSpec {
                    text: caption.to_string(),
                    bounds: RectF32 {
                        x: btn_rect.x + 16.0 * ds,
                        y: btn_rect.y + 10.0 * ds,
                        width: btn_rect.width - 32.0 * ds,
                        height: 20.0 * ds,
                    },
                    font_size_px: 14.0 * ds,
                    line_height_px: 19.0 * ds,
                    color_rgba: fg,
                    bold: true,
                });
                scene.hit_entries.push(SettingsHitEntry {
                    rect: btn_rect,
                    target,
                });
            }

            scene.labels.push(TextLabelSpec {
                text: format!(
                    "GlassDesk v{} • Schema sao lưu v{} • Nhóm: {} • Tiện ích: {}",
                    env!("CARGO_PKG_VERSION"),
                    BACKUP_SCHEMA_VERSION,
                    store.groups.len(),
                    store.widgets.len()
                ),
                bounds: map(24.0, content_top + 214.0, PANEL_LOGICAL_W - 48.0, 22.0),
                font_size_px: 12.5 * ds,
                line_height_px: 17.0 * ds,
                color_rgba: secondary_u8,
                bold: false,
            });
        }
    }

    // 5. Optional status footer message.
    if let Some(ref msg) = panel_state.status_message {
        scene.labels.push(TextLabelSpec {
            text: msg.clone(),
            bounds: map(24.0, PANEL_LOGICAL_H - 36.0, PANEL_LOGICAL_W - 48.0, 22.0),
            font_size_px: 12.5 * ds,
            line_height_px: 17.0 * ds,
            color_rgba: secondary_u8,
            bold: false,
        });
    }

    // 6. Panel surface fallback so clicking empty panel space does NOT dismiss Settings.
    scene.hit_entries.push(SettingsHitEntry {
        rect: panel_rect,
        target: SettingsHitTarget::PanelSurface,
    });

    Ok(scene)
}

#[allow(clippy::too_many_arguments)]
fn append_toggle_row(
    scene: &mut BuiltSettingsScene,
    row_rect: RectF32,
    label: &str,
    enabled: bool,
    target: SettingsHitTarget,
    ds: f32,
    primary_u8: [u8; 4],
    track_bg: [f32; 4],
    accent_rgba: [f32; 4],
    knob_rgba: [f32; 4],
) {
    scene.shapes.push(VectorShapeDraw::rounded_rect(
        row_rect,
        11.0 * ds,
        track_bg,
        [0.0; 4],
        0.0,
    ));
    scene.labels.push(TextLabelSpec {
        text: label.to_string(),
        bounds: RectF32 {
            x: row_rect.x + 14.0 * ds,
            y: row_rect.y + (row_rect.height - 18.0 * ds) * 0.5,
            width: row_rect.width - 84.0 * ds,
            height: 20.0 * ds,
        },
        font_size_px: 13.5 * ds,
        line_height_px: 18.0 * ds,
        color_rgba: primary_u8,
        bold: false,
    });

    let switch_w = 42.0 * ds;
    let switch_h = 22.0 * ds;
    let switch_rect = RectF32 {
        x: row_rect.x + row_rect.width - switch_w - 14.0 * ds,
        y: row_rect.y + (row_rect.height - switch_h) * 0.5,
        width: switch_w,
        height: switch_h,
    };
    scene.shapes.push(VectorShapeDraw::rounded_rect(
        switch_rect,
        switch_h * 0.5,
        if enabled { accent_rgba } else { track_bg },
        [0.0; 4],
        0.0,
    ));
    let knob_x = if enabled {
        switch_rect.x + switch_rect.width - switch_h * 0.5
    } else {
        switch_rect.x + switch_h * 0.5
    };
    scene.shapes.push(VectorShapeDraw::circle(
        PointF32 {
            x: knob_x,
            y: switch_rect.y + switch_h * 0.5,
        },
        switch_h * 0.36,
        knob_rgba,
        [0.0; 4],
        0.0,
    ));

    scene.hit_entries.push(SettingsHitEntry {
        rect: row_rect,
        target,
    });
}

/// Hit-tests an overlay-local physical pixel `point` against `scene`.
#[must_use]
pub fn hit_test_settings_scene(scene: &BuiltSettingsScene, point: PointF32) -> SettingsHitTarget {
    if !scene.panel_rect.contains(point) {
        return SettingsHitTarget::OutsideBackdrop;
    }
    for entry in &scene.hit_entries {
        if !matches!(
            entry.target,
            SettingsHitTarget::PanelSurface | SettingsHitTarget::OutsideBackdrop
        ) && entry.rect.contains(point)
        {
            if let SettingsHitTarget::SetNumericRatio { field, .. } = entry.target {
                let ratio_01 = if entry.rect.width > 0.0 {
                    ((point.x - entry.rect.x) / entry.rect.width).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                return SettingsHitTarget::SetNumericRatio { field, ratio_01 };
            }
            return entry.target;
        }
    }
    SettingsHitTarget::PanelSurface
}
