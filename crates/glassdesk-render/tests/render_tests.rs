//! Headless `naga` WGSL validation, pure render math unit tests, magic-byte image decoding,
//! and headless DX12 Dual-Kawase blur integration tests for `glassdesk-render`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use glassdesk_core::models::{
    AppGroup, AppItem, AppTargetType, GlassThemeConfig, GroupDisplayStyle, ItemsPerPage,
    MonitorLayout,
};
use glassdesk_core::{Database, GridMetrics, PointF32, RectF32, RectI32, WorkspaceStateStore};
use glassdesk_render::{
    AdaptiveSurfaceTone, BACKDROP_BLIT_WGSL, BackdropTexture, DualKawaseBlurPipeline,
    GlassCardDraw, ICON_ATLAS_SIZE_PX, ICON_ATLAS_WGSL, ICON_SLOT_SIZE_PX, IconDraw,
    IconFallbackKind, IconRenderPipeline, KAWASE_DOWNSAMPLE_WGSL, KAWASE_UPSAMPLE_WGSL,
    KawaseBlurParams, KawaseLevel, LIQUID_GLASS_WGSL, LUMINANCE_GRID_HEIGHT, LUMINANCE_GRID_WIDTH,
    LUMINANCE_SAMPLE_WGSL, LiquidGlassPipeline, LuminanceGrid, LuminanceSamplerPipeline,
    MAX_ICON_SLOTS, ModalHitTarget, ModalTextInputMode, ModalTextOverlay, RegionLuminance,
    RenderContext, SceneHitTarget, ShapeRenderPipeline, SpringConfig, SpringRect, SpringValue,
    TEXT_GLYPH_WGSL, TextLabelSpec, TextRenderEngine, VECTOR_SHAPE_WGSL, VectorShapeDraw,
    WCAG_AA_NORMAL_TEXT_RATIO, WallpaperFitMode, WallpaperSource, build_desktop_scene,
    build_expanded_group_modal_scene, candidate_windows_ui_font_paths, compute_expanded_modal_rect,
    compute_pyramid_levels, compute_wallpaper_uv_transform, hit_test_modal_scene, hit_test_scene,
    parse_hex_rgba, solve_adaptive_card_palette, wcag_contrast_ratio,
};
use naga::valid::{Capabilities, ValidationFlags, Validator};
use uuid::Uuid;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn validate_wgsl_shader(name: &str, source: &str) {
    let module = naga::front::wgsl::parse_str(source).unwrap_or_else(|err| {
        panic!(
            "WGSL parse failed for {name}: {}",
            err.emit_to_string(source)
        )
    });
    let mut validator = Validator::new(ValidationFlags::all(), Capabilities::all());
    validator
        .validate(&module)
        .unwrap_or_else(|err| panic!("WGSL validation failed for {name}: {err:?}"));
}

#[test]
fn all_wgsl_shaders_pass_headless_naga_validation() {
    validate_wgsl_shader("backdrop_blit.wgsl", BACKDROP_BLIT_WGSL);
    validate_wgsl_shader("kawase_downsample.wgsl", KAWASE_DOWNSAMPLE_WGSL);
    validate_wgsl_shader("kawase_upsample.wgsl", KAWASE_UPSAMPLE_WGSL);
    validate_wgsl_shader("liquid_glass.wgsl", LIQUID_GLASS_WGSL);
    validate_wgsl_shader("text_glyph.wgsl", TEXT_GLYPH_WGSL);
    validate_wgsl_shader("icon_atlas.wgsl", ICON_ATLAS_WGSL);
    validate_wgsl_shader("vector_shape.wgsl", VECTOR_SHAPE_WGSL);
    validate_wgsl_shader("luminance_sample.wgsl", LUMINANCE_SAMPLE_WGSL);
}

#[test]
fn classic_folder_and_app_library_tile_scene_layout_and_hit_testing() {
    let db = Database::open_in_memory().unwrap();
    let mut store = WorkspaceStateStore::load_active_from_db(&db).unwrap();
    let layout_id = Uuid::new_v4();
    store.layouts.insert(
        layout_id,
        MonitorLayout {
            layout_id,
            profile_id: store.profile.profile_id,
            monitor_device_id: r"\\.\DISPLAY1".into(),
            grid_cols: 12,
            grid_rows: 8,
            cell_size_px: 96,
            hide_native_desktop_icons: false,
        },
    );

    let classic_gid = Uuid::new_v4();
    let library_gid = Uuid::new_v4();
    store.groups.insert(
        classic_gid,
        AppGroup {
            group_id: classic_gid,
            layout_id,
            theme_override_id: None,
            title: "Classic".into(),
            display_style: GroupDisplayStyle::ClassicFolder,
            grid_col: 0,
            grid_row: 0,
            col_span: 2,
            row_span: 2,
            items_per_page: ItemsPerPage::Nine,
            show_label: true,
            auto_collapse_on_launch: true,
            auto_sort_by_usage: false,
        },
    );
    store.groups.insert(
        library_gid,
        AppGroup {
            group_id: library_gid,
            layout_id,
            theme_override_id: None,
            title: "Library".into(),
            display_style: GroupDisplayStyle::AppLibraryTile,
            grid_col: 3,
            grid_row: 0,
            col_span: 2,
            row_span: 2,
            items_per_page: ItemsPerPage::Nine,
            show_label: true,
            auto_collapse_on_launch: true,
            auto_sort_by_usage: false,
        },
    );

    for idx in 0..10u32 {
        let id = Uuid::new_v4();
        store.items.insert(
            id,
            AppItem {
                item_id: id,
                layout_id,
                group_id: Some(classic_gid),
                label: format!("C{idx}"),
                target_type: AppTargetType::Exe,
                target_path_or_aumid: format!(r"C:\c{idx}.exe"),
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

    let mut lib_ids = Vec::new();
    for idx in 0..7u32 {
        let id = Uuid::new_v4();
        lib_ids.push(id);
        store.items.insert(
            id,
            AppItem {
                item_id: id,
                layout_id,
                group_id: Some(library_gid),
                label: format!("L{idx}"),
                target_type: AppTargetType::Exe,
                target_path_or_aumid: format!(r"C:\l{idx}.exe"),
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

    let metrics = GridMetrics::from_work_area(
        RectI32 {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1200,
        },
        96,
        96,
        16,
        12,
    )
    .unwrap();

    let scene = build_desktop_scene(&store, layout_id, &metrics, None).unwrap();
    assert_eq!(scene.icons.len(), 16);

    let quick_entries: Vec<_> = scene
        .hit_entries
        .iter()
        .filter(|e| matches!(e.target, SceneHitTarget::LibraryQuickLaunch { .. }))
        .collect();
    assert_eq!(quick_entries.len(), 3);

    assert_eq!(
        hit_test_scene(&scene, quick_entries[0].rect.center()),
        Some(SceneHitTarget::LibraryQuickLaunch {
            group_id: library_gid,
            item_id: lib_ids[0],
        })
    );

    let classic_entry = scene
        .hit_entries
        .iter()
        .find(|e| {
            e.target
                == SceneHitTarget::GroupOpenModal {
                    group_id: classic_gid,
                }
        })
        .expect("classic folder hit entry");
    assert_eq!(
        hit_test_scene(&scene, classic_entry.rect.center()),
        Some(SceneHitTarget::GroupOpenModal {
            group_id: classic_gid,
        })
    );

    let lib_overflow_entry = scene
        .hit_entries
        .iter()
        .find(|e| {
            e.target
                == SceneHitTarget::GroupOpenModal {
                    group_id: library_gid,
                }
        })
        .expect("library overflow hit entry");
    assert_eq!(
        hit_test_scene(&scene, lib_overflow_entry.rect.center()),
        Some(SceneHitTarget::GroupOpenModal {
            group_id: library_gid,
        })
    );
}

#[test]
fn hex_rgba_parsing_and_spring_physics_convergence() {
    let parsed = parse_hex_rgba("#FF800080").expect("valid #RRGGBBAA");
    assert!((parsed[0] - 1.0).abs() < 0.01);
    assert!((parsed[1] - 128.0 / 255.0).abs() < 0.01);
    assert_eq!(parsed[2], 0.0);
    assert!((parsed[3] - 128.0 / 255.0).abs() < 0.01);
    assert!(parse_hex_rgba("#123").is_err());

    let theme = GlassThemeConfig::default_liquid_glass();
    let card = GlassCardDraw::from_theme(
        RectF32 {
            x: 10.0,
            y: 20.0,
            width: 300.0,
            height: 200.0,
        },
        &theme,
        1.5,
    )
    .expect("valid theme card");
    assert_eq!(card.corner_radius_px, 30.0);

    // 1D SpringValue converges smoothly and clamps huge dt_secs without NaN/divergence.
    let mut spring = SpringValue::new_at(0.0, SpringConfig::interactive_card());
    assert!(!spring.is_animating());
    spring.set_target(100.0);
    assert!(spring.is_animating());
    assert!(spring.step(5.0)); // Huge dt clamped to 0.05s safely
    assert!(spring.value().is_finite());

    let mut steps = 0;
    while spring.step(1.0 / 60.0) && steps < 300 {
        steps += 1;
    }
    assert!(!spring.is_animating());
    assert_eq!(spring.value(), 100.0);
    assert_eq!(spring.velocity(), 0.0);

    // SpringRect converges cleanly.
    let mut srect = SpringRect::new_at(
        RectF32 {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 100.0,
        },
        16.0,
        SpringConfig::folder_morph(),
    );
    let target_rect = RectF32 {
        x: 50.0,
        y: 60.0,
        width: 400.0,
        height: 300.0,
    };
    srect.set_target(target_rect, 28.0);
    let mut rect_steps = 0;
    while srect.step(1.0 / 60.0) && rect_steps < 300 {
        rect_steps += 1;
    }
    assert!(!srect.step(1.0 / 60.0));
    assert_eq!(srect.rect(), target_rect);
    assert_eq!(srect.corner_radius(), 28.0);
}

#[test]
fn kawase_blur_params_and_pyramid_levels_math() {
    let zero = KawaseBlurParams::from_blur_radius(0.0);
    assert_eq!(zero.passes, 0);
    assert_eq!(zero.offset, 0.0);

    let p1 = KawaseBlurParams::from_blur_radius(4.0);
    let p2 = KawaseBlurParams::from_blur_radius(12.0);
    let p3 = KawaseBlurParams::from_blur_radius(20.0);
    let p4 = KawaseBlurParams::from_blur_radius(36.0);
    assert_eq!((p1.passes, p2.passes, p3.passes, p4.passes), (1, 2, 3, 4));
    assert!(p1.offset > 0.0 && p2.offset > 0.0 && p3.offset > 0.0 && p4.offset > 0.0);

    let levels = compute_pyramid_levels(1920, 1200, 4);
    assert_eq!(
        levels,
        vec![
            KawaseLevel {
                width: 960,
                height: 600
            },
            KawaseLevel {
                width: 480,
                height: 300
            },
            KawaseLevel {
                width: 240,
                height: 150
            },
            KawaseLevel {
                width: 120,
                height: 75
            },
        ]
    );

    // Small viewport clamps cleanly to >= 1x1.
    let tiny = compute_pyramid_levels(3, 2, 4);
    assert_eq!(tiny.len(), 4);
    assert!(tiny.iter().all(|l| l.width >= 1 && l.height >= 1));
}

#[test]
fn wallpaper_uv_transform_covers_all_fit_modes() {
    let bg = [10, 20, 30, 255];

    let stretch =
        compute_wallpaper_uv_transform(1920, 1080, 1920, 1200, WallpaperFitMode::Stretch, bg);
    assert_eq!(stretch.uv_scale, [1.0, 1.0]);
    assert_eq!(stretch.uv_offset, [0.0, 0.0]);
    assert_eq!(stretch.tile_mode, 0);

    // 16:9 image on 16:10 monitor under Fill crops horizontally (uv_scale.x < 1.0).
    let fill = compute_wallpaper_uv_transform(1920, 1080, 1920, 1200, WallpaperFitMode::Fill, bg);
    assert!(fill.uv_scale[0] < 1.0);
    assert_eq!(fill.uv_scale[1], 1.0);
    assert!(fill.uv_offset[0] > 0.0);

    // 16:9 image on 16:10 monitor under Fit letterboxes vertically (uv_scale.y > 1.0).
    let fit = compute_wallpaper_uv_transform(1920, 1080, 1920, 1200, WallpaperFitMode::Fit, bg);
    assert_eq!(fit.uv_scale[0], 1.0);
    assert!(fit.uv_scale[1] > 1.0);

    let tile = compute_wallpaper_uv_transform(256, 256, 1920, 1200, WallpaperFitMode::Tile, bg);
    assert_eq!(tile.tile_mode, 1);
    assert!((tile.uv_scale[0] - 1920.0 / 256.0).abs() < 0.01);

    let center = compute_wallpaper_uv_transform(640, 480, 1920, 1200, WallpaperFitMode::Center, bg);
    assert_eq!(center.tile_mode, 0);
    assert!((center.uv_scale[0] - 3.0).abs() < 0.01);

    let span = compute_wallpaper_uv_transform(3840, 1080, 1920, 1200, WallpaperFitMode::Span, bg);
    assert_eq!(span.tile_mode, 0);
}

#[test]
fn dx12_backdrop_magic_byte_decode_and_kawase_blur_pass() {
    let ctx = RenderContext::new_dx12().expect("DX12 context should initialize");
    assert_eq!(ctx.adapter_info().backend, "Dx12");

    // 1. Write a valid 4x4 PNG to a temp file with NO file extension (like Windows Spotlight cache).
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp_path: PathBuf = std::env::temp_dir().join(format!(
        "glassdesk_wp13_noext_{}_{}",
        std::process::id(),
        seq
    ));
    let mut png_bytes = Vec::new();
    let img = image::RgbaImage::from_fn(4, 4, |x, y| {
        image::Rgba([(x * 60) as u8, (y * 60) as u8, 200, 255])
    });
    img.write_to(
        &mut std::io::Cursor::new(&mut png_bytes),
        image::ImageFormat::Png,
    )
    .expect("encode test png");
    fs::write(&temp_path, &png_bytes).expect("write extensionless temp file");

    let source = WallpaperSource::ImageFile {
        path: temp_path.clone(),
        fit: WallpaperFitMode::Fill,
        background_rgba: [0, 0, 0, 255],
    };
    let fitted = BackdropTexture::load_from_source(&ctx, &source, 64, 64)
        .expect("extensionless PNG should decode via magic bytes");
    let _ = fs::remove_file(&temp_path);
    assert_eq!((fitted.width(), fitted.height()), (64, 64));

    // 2. Direct RGBA8 pixel upload + Dual-Kawase 0.5x blur pass on DX12.
    let pixels = vec![128u8; 64 * 64 * 4];
    let raw_backdrop = BackdropTexture::from_rgba8_pixels(&ctx, 64, 64, &pixels)
        .expect("from_rgba8_pixels should succeed");

    let kawase = DualKawaseBlurPipeline::new(&ctx, 64, 64).expect("kawase pipeline init");
    let mut encoder = ctx
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("test-kawase-encoder"),
        });
    let blurred_view = kawase.encode_blur(&ctx, &mut encoder, raw_backdrop.view(), 20.0);
    ctx.queue().submit(std::iter::once(encoder.finish()));

    // Verify zero-blur passthrough returns the original view without encoding passes.
    let mut noop_encoder = ctx
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("test-kawase-noop"),
        });
    let passthrough = kawase.encode_blur(&ctx, &mut noop_encoder, raw_backdrop.view(), 0.0);
    assert!(std::ptr::eq(passthrough, raw_backdrop.view()));
    assert!(!std::ptr::eq(blurred_view, raw_backdrop.view()));

    // 3. Full offscreen DX12 Liquid Glass card + Vietnamese text pass on Bgra8UnormSrgb target.
    let offscreen_format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let offscreen_tex = ctx.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("test-liquid-glass-offscreen"),
        size: wgpu::Extent3d {
            width: 256,
            height: 256,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: offscreen_format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let offscreen_view = offscreen_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let glass_pipeline = LiquidGlassPipeline::new(&ctx, offscreen_format);
    let mut icon_pipeline = IconRenderPipeline::new(&ctx, offscreen_format);
    let mut text_engine = TextRenderEngine::new(&ctx, offscreen_format);
    let theme = GlassThemeConfig::default_liquid_glass();
    let card = GlassCardDraw::from_theme(
        RectF32 {
            x: 16.0,
            y: 16.0,
            width: 224.0,
            height: 224.0,
        },
        &theme,
        1.0,
    )
    .unwrap();
    let icon_slot =
        icon_pipeline.ensure_icon_loaded(&ctx, "missing_url", None, IconFallbackKind::Url);
    let icon_draw = IconDraw {
        rect: RectF32 {
            x: 32.0,
            y: 72.0,
            width: 64.0,
            height: 64.0,
        },
        slot: icon_slot,
        corner_radius: 14.0,
        opacity: 1.0,
    };
    let label = TextLabelSpec {
        text: "Công việc • Thiết kế ✨".to_string(),
        bounds: RectF32 {
            x: 24.0,
            y: 24.0,
            width: 200.0,
            height: 40.0,
        },
        font_size_px: 18.0,
        line_height_px: 24.0,
        color_rgba: [255, 255, 255, 255],
        bold: true,
    };

    let mut composite_enc = ctx
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("test-liquid-glass-composite"),
        });
    glass_pipeline
        .render_cards(
            &ctx,
            &mut composite_enc,
            &offscreen_view,
            blurred_view,
            [256.0, 256.0],
            [128.0, 128.0],
            1.0,
            &[card],
        )
        .expect("render_cards should succeed");
    icon_pipeline
        .render_icons(
            &ctx,
            &mut composite_enc,
            &offscreen_view,
            [256.0, 256.0],
            &[icon_draw],
        )
        .expect("render_icons should succeed");
    text_engine
        .prepare_and_render(
            &ctx,
            &mut composite_enc,
            &offscreen_view,
            256,
            256,
            &[label],
        )
        .expect("Vietnamese text render should succeed");
    assert!(icon_pipeline.slots_used() >= 3);
    ctx.queue().submit(std::iter::once(composite_enc.finish()));
    assert!(
        text_engine.last_rendered_glyphs() > 0,
        "Vietnamese text must rasterize non-zero glyphs"
    );
}

fn modal_test_store(item_count: u32, per_page: ItemsPerPage) -> (WorkspaceStateStore, Uuid) {
    let db = Database::open_in_memory().unwrap();
    let mut store = WorkspaceStateStore::load_active_from_db(&db).unwrap();
    let layout_id = Uuid::new_v4();
    store.layouts.insert(
        layout_id,
        MonitorLayout {
            layout_id,
            profile_id: store.profile.profile_id,
            monitor_device_id: r"\\.\DISPLAY1".into(),
            grid_cols: 12,
            grid_rows: 8,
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
            items_per_page: per_page,
            show_label: true,
            auto_collapse_on_launch: true,
            auto_sort_by_usage: false,
        },
    );
    for idx in 0..item_count {
        let id = Uuid::new_v4();
        store.items.insert(
            id,
            AppItem {
                item_id: id,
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
    (store, group_id)
}

#[test]
fn modal_scene_3x3_paginates_12_items_and_hit_tests() {
    let (store, gid) = modal_test_store(12, ItemsPerPage::Nine);
    let vp = RectF32 {
        x: 0.0,
        y: 0.0,
        width: 1920.0,
        height: 1200.0,
    };
    let rect = compute_expanded_modal_rect(vp, ItemsPerPage::Nine, 1.5);

    let page0 = build_expanded_group_modal_scene(
        &store,
        gid,
        0,
        rect,
        vp,
        1.5,
        None,
        ModalTextOverlay::none(),
    )
    .unwrap();
    assert_eq!(page0.total_pages, 2);
    assert_eq!(page0.current_page, 0);
    assert_eq!(page0.icons.len(), 9);
    let dots: Vec<_> = page0
        .hit_entries
        .iter()
        .filter(|e| matches!(e.target, ModalHitTarget::PageDot { .. }))
        .collect();
    assert_eq!(dots.len(), 2);
    // Modal card + quick filter pill + 2 page dot pills.
    assert_eq!(page0.cards.len(), 4);
    assert!(page0.cards[2].opacity > page0.cards[3].opacity);
    // Title + filter placeholder + 9 item labels.
    assert_eq!(page0.labels.len(), 11);

    let page1 = build_expanded_group_modal_scene(
        &store,
        gid,
        1,
        rect,
        vp,
        1.5,
        None,
        ModalTextOverlay::none(),
    )
    .unwrap();
    assert_eq!(page1.current_page, 1);
    assert_eq!(page1.icons.len(), 3);

    let first_item = page0
        .hit_entries
        .iter()
        .find(|e| matches!(e.target, ModalHitTarget::AppItem { .. }))
        .unwrap();
    assert_eq!(
        hit_test_modal_scene(&page0, first_item.rect.center()),
        first_item.target
    );

    let dot1 = dots
        .iter()
        .find(|e| e.target == ModalHitTarget::PageDot { page_index: 1 })
        .unwrap();
    assert_eq!(
        hit_test_modal_scene(&page0, dot1.rect.center()),
        ModalHitTarget::PageDot { page_index: 1 }
    );

    let gap_point = PointF32 {
        x: first_item.rect.x + first_item.rect.width + 2.0,
        y: first_item.rect.center().y,
    };
    assert_eq!(
        hit_test_modal_scene(&page0, gap_point),
        ModalHitTarget::ModalSurface
    );

    assert_eq!(
        hit_test_modal_scene(&page0, PointF32 { x: 2.0, y: 2.0 }),
        ModalHitTarget::OutsideBackdrop
    );
}

#[test]
fn modal_scene_4x4_single_page_and_morph_scaling() {
    let (store, gid) = modal_test_store(16, ItemsPerPage::Sixteen);
    let vp = RectF32 {
        x: 0.0,
        y: 0.0,
        width: 1920.0,
        height: 1200.0,
    };
    let rect = compute_expanded_modal_rect(vp, ItemsPerPage::Sixteen, 1.0);
    let scene = build_expanded_group_modal_scene(
        &store,
        gid,
        0,
        rect,
        vp,
        1.0,
        None,
        ModalTextOverlay::none(),
    )
    .unwrap();
    assert_eq!(scene.total_pages, 1);
    assert_eq!(scene.icons.len(), 16);
    assert!(
        !scene
            .hit_entries
            .iter()
            .any(|e| matches!(e.target, ModalHitTarget::PageDot { .. }))
    );

    let tile = RectF32 {
        x: 100.0,
        y: 100.0,
        width: 220.0,
        height: 220.0,
    };
    let morphed = build_expanded_group_modal_scene(
        &store,
        gid,
        0,
        tile,
        vp,
        1.0,
        None,
        ModalTextOverlay::none(),
    )
    .unwrap();
    assert_eq!(morphed.modal_rect, tile);
    assert!(morphed.icons.iter().all(|i| i.opacity < 1.0));
}

#[test]
fn dx12_offscreen_expanded_modal_renders_through_all_pipelines() {
    let ctx = RenderContext::new_dx12().expect("DX12 context should initialize");
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;
    let (width, height) = (1024u32, 768u32);
    let make_tex = |label: &'static str| {
        ctx.device().create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
    };
    let target_tex = make_tex("test-modal-target");
    let target_view = target_tex.create_view(&wgpu::TextureViewDescriptor::default());
    let backdrop_tex = make_tex("test-modal-backdrop");
    let backdrop_view = backdrop_tex.create_view(&wgpu::TextureViewDescriptor::default());

    let glass = LiquidGlassPipeline::new(&ctx, format);
    let mut icons = IconRenderPipeline::new(&ctx, format);
    let shapes = ShapeRenderPipeline::new(&ctx, format).expect("shape pipeline");
    let mut text = TextRenderEngine::new(&ctx, format);

    let (store, gid) = modal_test_store(12, ItemsPerPage::Nine);
    let vp = RectF32 {
        x: 0.0,
        y: 0.0,
        width: width as f32,
        height: height as f32,
    };
    let rect = compute_expanded_modal_rect(vp, ItemsPerPage::Nine, 1.0);
    let scene = build_expanded_group_modal_scene(
        &store,
        gid,
        0,
        rect,
        vp,
        1.0,
        None,
        ModalTextOverlay::none(),
    )
    .unwrap();

    let icon_draws: Vec<IconDraw> = scene
        .icons
        .iter()
        .map(|entry| IconDraw {
            rect: entry.rect,
            slot: icons.ensure_icon_loaded(
                &ctx,
                &entry.icon_key,
                entry.icon_path.as_deref(),
                entry.fallback_kind,
            ),
            corner_radius: entry.corner_radius,
            opacity: entry.opacity,
        })
        .collect();

    let mut enc = ctx
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("test-modal-encoder"),
        });
    glass
        .render_cards(
            &ctx,
            &mut enc,
            &target_view,
            &backdrop_view,
            [width as f32, height as f32],
            [512.0, 384.0],
            1.0,
            &scene.cards,
        )
        .expect("modal cards should render");
    icons
        .render_icons(
            &ctx,
            &mut enc,
            &target_view,
            [width as f32, height as f32],
            &icon_draws,
        )
        .expect("modal icons should render");
    shapes
        .render_shapes(
            &ctx,
            &mut enc,
            &target_view,
            [width as f32, height as f32],
            &[
                VectorShapeDraw::rounded_rect(
                    RectF32 {
                        x: 24.0,
                        y: 24.0,
                        width: 120.0,
                        height: 28.0,
                    },
                    14.0,
                    [0.2, 0.6, 1.0, 0.85],
                    [1.0, 1.0, 1.0, 0.4],
                    1.0,
                ),
                VectorShapeDraw::circle(
                    PointF32 { x: 200.0, y: 200.0 },
                    40.0,
                    [1.0, 0.9, 0.3, 0.9],
                    [1.0, 1.0, 1.0, 0.5],
                    1.5,
                ),
                VectorShapeDraw::line(
                    PointF32 { x: 200.0, y: 200.0 },
                    PointF32 { x: 230.0, y: 185.0 },
                    3.0,
                    [1.0, 1.0, 1.0, 1.0],
                ),
            ],
        )
        .expect("vector shapes should render");
    text.prepare_and_render(&ctx, &mut enc, &target_view, width, height, &scene.labels)
        .expect("modal labels should render");
    ctx.queue().submit(std::iter::once(enc.finish()));

    assert_eq!(icon_draws.len(), 9);
    assert!(text.last_rendered_glyphs() > 0);
}

#[test]
fn modal_scene_inline_rename_quick_filter_and_empty_vietnamese_state() {
    let (store, gid) = modal_test_store(6, ItemsPerPage::Nine);
    let vp = RectF32 {
        x: 0.0,
        y: 0.0,
        width: 1920.0,
        height: 1200.0,
    };
    let rect = compute_expanded_modal_rect(vp, ItemsPerPage::Nine, 1.5);

    // 1. Inline Rename header overlay with IME preedit.
    let rename_overlay = ModalTextOverlay {
        mode: ModalTextInputMode::RenameGroup,
        committed: "Công ",
        preedit: "việ",
    };
    let rename_scene =
        build_expanded_group_modal_scene(&store, gid, 0, rect, vp, 1.5, None, rename_overlay)
            .unwrap();
    assert_eq!(rename_scene.labels[0].text, "Công [việ]|");
    assert_eq!(rename_scene.labels[1].text, "Lọc nhanh...");

    let filter_entry = rename_scene
        .hit_entries
        .iter()
        .find(|e| e.target == ModalHitTarget::FilterBar)
        .expect("FilterBar hit entry");
    assert_eq!(
        hit_test_modal_scene(&rename_scene, filter_entry.rect.center()),
        ModalHitTarget::FilterBar
    );

    // 2. Quick Filter with empty-match Vietnamese status label.
    let filter_overlay = ModalTextOverlay {
        mode: ModalTextInputMode::QuickFilter,
        committed: "không khớp",
        preedit: "",
    };
    let empty_scene = build_expanded_group_modal_scene(
        &store,
        gid,
        0,
        rect,
        vp,
        1.5,
        Some("không khớp"),
        filter_overlay,
    )
    .unwrap();
    assert!(empty_scene.icons.is_empty());
    assert_eq!(empty_scene.labels[1].text, "không khớp|");
    assert!(
        empty_scene
            .labels
            .iter()
            .any(|l| l.text == "Không tìm thấy ứng dụng phù hợp")
    );
}

#[test]
fn wcag_adaptive_contrast_solver_guarantees_aa_and_hysteresis() {
    assert!((wcag_contrast_ratio(1.0, 0.0) - 21.0).abs() < 0.01);
    assert!((wcag_contrast_ratio(0.42, 0.42) - 1.0).abs() < 0.001);

    let theme = GlassThemeConfig::default_liquid_glass();

    for luma in [0.05_f32, 0.45, 0.95] {
        let pal = solve_adaptive_card_palette(
            &theme,
            RegionLuminance {
                mean_luma: luma,
                local_variance: 0.1,
            },
            None,
        );
        assert!(
            pal.achieved_primary_contrast >= WCAG_AA_NORMAL_TEXT_RATIO,
            "expected >= 4.5:1 for luma={luma}, got {}",
            pal.achieved_primary_contrast
        );
    }

    // Hysteresis keeps previous tone inside the boundary band (crossover ~0.192 +/- 0.06).
    let kept_light = solve_adaptive_card_palette(
        &theme,
        RegionLuminance {
            mean_luma: 0.22,
            local_variance: 0.0,
        },
        Some(AdaptiveSurfaceTone::LightOnDarkBackdrop),
    );
    assert_eq!(kept_light.tone, AdaptiveSurfaceTone::LightOnDarkBackdrop);
    assert!(kept_light.achieved_primary_contrast >= WCAG_AA_NORMAL_TEXT_RATIO);

    let kept_dark = solve_adaptive_card_palette(
        &theme,
        RegionLuminance {
            mean_luma: 0.16,
            local_variance: 0.0,
        },
        Some(AdaptiveSurfaceTone::DarkOnLightBackdrop),
    );
    assert_eq!(kept_dark.tone, AdaptiveSurfaceTone::DarkOnLightBackdrop);
    assert!(kept_dark.achieved_primary_contrast >= WCAG_AA_NORMAL_TEXT_RATIO);

    // Split-screen synthetic grid: left half dark (0.05), right half bright (0.95).
    let count = (LUMINANCE_GRID_WIDTH * LUMINANCE_GRID_HEIGHT) as usize;
    let mut luma_cells = vec![0.05_f32; count];
    for y in 0..LUMINANCE_GRID_HEIGHT {
        for x in (LUMINANCE_GRID_WIDTH / 2)..LUMINANCE_GRID_WIDTH {
            luma_cells[(y * LUMINANCE_GRID_WIDTH + x) as usize] = 0.95;
        }
    }
    let split_grid = LuminanceGrid::from_cells(
        LUMINANCE_GRID_WIDTH,
        LUMINANCE_GRID_HEIGHT,
        luma_cells,
        vec![0.0; count],
    )
    .unwrap();
    let vp = [1920.0, 1200.0];
    let left_region = split_grid.sample_rect(
        RectF32 {
            x: 80.0,
            y: 100.0,
            width: 300.0,
            height: 200.0,
        },
        vp,
    );
    let right_region = split_grid.sample_rect(
        RectF32 {
            x: 1300.0,
            y: 100.0,
            width: 300.0,
            height: 200.0,
        },
        vp,
    );
    assert_eq!(
        solve_adaptive_card_palette(&theme, left_region, None).tone,
        AdaptiveSurfaceTone::LightOnDarkBackdrop
    );
    assert_eq!(
        solve_adaptive_card_palette(&theme, right_region, None).tone,
        AdaptiveSurfaceTone::DarkOnLightBackdrop
    );
}

#[test]
fn dx12_luminance_sampler_reads_back_split_dark_bright_backdrop() {
    let ctx = RenderContext::new_dx12().expect("DX12 context");
    let sampler = LuminanceSamplerPipeline::new(&ctx);

    let width = 128u32;
    let height = 64u32;
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    for y in 0..height {
        for x in 0..width {
            let offset = ((y * width + x) * 4) as usize;
            let val = if x < width / 2 { 15u8 } else { 245u8 };
            pixels[offset] = val;
            pixels[offset + 1] = val;
            pixels[offset + 2] = val;
            pixels[offset + 3] = 255;
        }
    }

    let tex = ctx.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("test-split-luma-src"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    ctx.queue().write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        &pixels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());

    let grid = sampler
        .sample_backdrop(&ctx, &view)
        .expect("GPU luminance sample");
    let left = grid.sample_rect(
        RectF32 {
            x: 10.0,
            y: 10.0,
            width: 300.0,
            height: 200.0,
        },
        [1920.0, 1200.0],
    );
    let right = grid.sample_rect(
        RectF32 {
            x: 1400.0,
            y: 10.0,
            width: 300.0,
            height: 200.0,
        },
        [1920.0, 1200.0],
    );
    assert!(left.mean_luma < 0.15, "left luma={}", left.mean_luma);
    assert!(right.mean_luma > 0.85, "right luma={}", right.mean_luma);
}

#[test]
fn td03_targeted_font_loading_vietnamese_shaping_and_compact_512_icon_atlas() {
    let paths = candidate_windows_ui_font_paths(std::path::Path::new(r"C:\Windows\Fonts"));
    assert_eq!(paths.len(), 5);
    assert!(paths[0].ends_with("SegUIVar.ttf"));
    assert!(paths[1].ends_with("segoeui.ttf"));

    let ctx = RenderContext::new_dx12().expect("DX12 context");
    let format = wgpu::TextureFormat::Bgra8UnormSrgb;

    let icon_pipeline = IconRenderPipeline::new(&ctx, format);
    assert_eq!(ICON_ATLAS_SIZE_PX, 512);
    assert_eq!(ICON_SLOT_SIZE_PX, 64);
    assert_eq!(MAX_ICON_SLOTS, 64);
    assert_eq!(icon_pipeline.atlas_vram_bytes(), 1_048_576);

    let mut text_engine = TextRenderEngine::new(&ctx, format);
    assert!(text_engine.uses_targeted_font_db());
    assert!(
        text_engine.loaded_font_face_count() <= 32,
        "expected <= 32 targeted font faces, got {}",
        text_engine.loaded_font_face_count()
    );

    let target = ctx.device().create_texture(&wgpu::TextureDescriptor {
        label: Some("td03-text-target"),
        size: wgpu::Extent3d {
            width: 640,
            height: 240,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = target.create_view(&wgpu::TextureViewDescriptor::default());
    let mut enc = ctx
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("td03-text-enc"),
        });
    text_engine
        .prepare_and_render(
            &ctx,
            &mut enc,
            &view,
            640,
            240,
            &[TextLabelSpec {
                text: "Công việc • Thiết kế — Hà Nội 23°C".to_string(),
                bounds: RectF32 {
                    x: 16.0,
                    y: 16.0,
                    width: 600.0,
                    height: 48.0,
                },
                font_size_px: 20.0,
                line_height_px: 28.0,
                color_rgba: [255, 255, 255, 255],
                bold: true,
            }],
        )
        .expect("Vietnamese shaping should succeed");
    assert!(text_engine.last_rendered_glyphs() > 0);
    text_engine.trim_atlas();
    ctx.queue().submit(std::iter::once(enc.finish()));
}
