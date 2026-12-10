//! Headless `naga` WGSL validation, pure render math unit tests, magic-byte image decoding,
//! and headless DX12 Dual-Kawase blur integration tests for `glassdesk-render`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use glassdesk_core::RectF32;
use glassdesk_core::models::GlassThemeConfig;
use glassdesk_render::{
    BACKDROP_BLIT_WGSL, BackdropTexture, DualKawaseBlurPipeline, GlassCardDraw,
    KAWASE_DOWNSAMPLE_WGSL, KAWASE_UPSAMPLE_WGSL, KawaseBlurParams, KawaseLevel, LIQUID_GLASS_WGSL,
    LiquidGlassPipeline, RenderContext, SpringConfig, SpringRect, SpringValue, TEXT_GLYPH_WGSL,
    TextLabelSpec, TextRenderEngine, WallpaperFitMode, WallpaperSource, compute_pyramid_levels,
    compute_wallpaper_uv_transform, parse_hex_rgba,
};
use naga::valid::{Capabilities, ValidationFlags, Validator};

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
    ctx.queue().submit(std::iter::once(composite_enc.finish()));
    assert!(
        text_engine.last_rendered_glyphs() > 0,
        "Vietnamese text must rasterize non-zero glyphs"
    );
}
