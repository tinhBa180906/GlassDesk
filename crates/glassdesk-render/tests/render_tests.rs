//! Headless `naga` WGSL validation, pure render math unit tests, magic-byte image decoding,
//! and headless DX12 Dual-Kawase blur integration tests for `glassdesk-render`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use glassdesk_render::{
    BACKDROP_BLIT_WGSL, BackdropTexture, DualKawaseBlurPipeline, KAWASE_DOWNSAMPLE_WGSL,
    KAWASE_UPSAMPLE_WGSL, KawaseBlurParams, KawaseLevel, RenderContext, WallpaperFitMode,
    WallpaperSource, compute_pyramid_levels, compute_wallpaper_uv_transform,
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
}
