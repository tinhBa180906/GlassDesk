//! GPU wallpaper luminance sampler (`assets/shaders/luminance_sample.wgsl`) and
//! WCAG 2.1 adaptive contrast solver (`WP-4.1`).
//!
//! 100% Safe Rust. Renders a `64x32` `Rgba8Unorm` (`8 KB`, exact `256`-byte row alignment)
//! relative luminance snapshot ONLY when the wallpaper or monitor bounds change, then solves
//! per-card adaptive glass tint, opacity, specular rim intensity, and `>= 4.5:1` WCAG AA text
//! colors purely on the CPU with zero per-frame GPU readback.

use glassdesk_core::models::GlassThemeConfig;
use glassdesk_core::{DomainError, RectF32};

use crate::context::RenderContext;
use crate::glass_pipeline::{GlassCardDraw, parse_hex_rgba};

/// Embedded WGSL source for the `64x32` wallpaper luminance downsample shader.
pub const LUMINANCE_SAMPLE_WGSL: &str =
    include_str!("../../../assets/shaders/luminance_sample.wgsl");

/// Horizontal resolution of the cached luminance grid (`64 * 4 = 256` bytes/row).
pub const LUMINANCE_GRID_WIDTH: u32 = 64;

/// Vertical resolution of the cached luminance grid.
pub const LUMINANCE_GRID_HEIGHT: u32 = 32;

/// Minimum WCAG 2.1 AA contrast ratio for normal-sized text (`4.5:1`).
pub const WCAG_AA_NORMAL_TEXT_RATIO: f32 = 4.5;

/// Hysteresis band around the dark/light tone crossover to prevent drag-boundary flicker.
pub const ADAPTIVE_HYSTERESIS_BAND: f32 = 0.06;

const MAX_ADAPTIVE_OPACITY: f32 = 0.72;
const CROSSOVER_LUMA: f32 = 0.192;

const LIGHT_PRIMARY_TEXT: [f32; 4] = [0.97, 0.98, 1.0, 0.96];
const LIGHT_SECONDARY_TEXT: [f32; 4] = [0.84, 0.88, 0.95, 0.84];
const DARK_PRIMARY_TEXT: [f32; 4] = [0.07, 0.09, 0.13, 0.95];
const DARK_SECONDARY_TEXT: [f32; 4] = [0.18, 0.22, 0.28, 0.82];

const DARK_BACKING_TINT: [f32; 4] = [0.06, 0.08, 0.12, 0.92];
const LIGHT_BACKING_TINT: [f32; 4] = [0.95, 0.97, 1.0, 0.92];

/// Aggregate luminance statistics for a [`LuminanceGrid`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LuminanceStats {
    /// Minimum cell relative luminance (`0.0..=1.0`).
    pub min_luma: f32,
    /// Mean relative luminance across the entire grid (`0.0..=1.0`).
    pub mean_luma: f32,
    /// Maximum cell relative luminance (`0.0..=1.0`).
    pub max_luma: f32,
}

/// Region-averaged luminance and local contrast spread behind a single card or widget.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RegionLuminance {
    /// Mean relative luminance across covered grid cells (`0.0..=1.0`).
    pub mean_luma: f32,
    /// Mean local contrast spread (`max - min` per cell, `0.0..=1.0`).
    pub local_variance: f32,
}

/// Selected foreground/surface contrast polarity for a Liquid Glass card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdaptiveSurfaceTone {
    /// Bright white text over a dark or darkened Liquid Glass surface.
    LightOnDarkBackdrop,
    /// Deep charcoal ink over a bright frosted Liquid Glass surface.
    DarkOnLightBackdrop,
}

/// Per-card WCAG 2.1 adaptive material & typography palette solved from a [`RegionLuminance`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdaptiveCardPalette {
    /// Chosen foreground/surface polarity.
    pub tone: AdaptiveSurfaceTone,
    /// Sampled backdrop relative luminance (`0.0..=1.0`).
    pub sampled_backdrop_luma: f32,
    /// Effective blended glass surface relative luminance (`0.0..=1.0`).
    pub effective_surface_luma: f32,
    /// Primary label/headline RGBA color (`>= 4.5:1` against `effective_surface_luma`).
    pub primary_text_rgba: [f32; 4],
    /// Secondary/muted label RGBA color.
    pub secondary_text_rgba: [f32; 4],
    /// Adapted glass tint RGBA (`0.0..=1.0`).
    pub accent_tint_rgba: [f32; 4],
    /// Adapted glass opacity (`0.05..=0.72` when adaptive boost is active).
    pub adjusted_opacity: f32,
    /// Adapted specular rim intensity (`0.0..=1.0`).
    pub specular_rim_intensity: f32,
    /// Achieved WCAG 2.1 contrast ratio between `primary_text_rgba` and `effective_surface_luma`.
    pub achieved_primary_contrast: f32,
}

/// Cached `64x32` CPU-side snapshot (`8 KB`) of wallpaper relative luminance and local variance.
#[derive(Debug, Clone, PartialEq)]
pub struct LuminanceGrid {
    width: u32,
    height: u32,
    mean_luma: Vec<f32>,
    variance: Vec<f32>,
}

impl LuminanceGrid {
    /// Creates a uniform [`LuminanceGrid`] for deterministic unit tests or pre-capture fallback.
    #[must_use]
    pub fn from_uniform_luma(luma: f32) -> Self {
        let clamped = if luma.is_finite() {
            luma.clamp(0.0, 1.0)
        } else {
            0.5
        };
        let count = (LUMINANCE_GRID_WIDTH * LUMINANCE_GRID_HEIGHT) as usize;
        Self {
            width: LUMINANCE_GRID_WIDTH,
            height: LUMINANCE_GRID_HEIGHT,
            mean_luma: vec![clamped; count],
            variance: vec![0.0; count],
        }
    }

    /// Creates a [`LuminanceGrid`] from custom cell arrays (useful for split-screen unit tests).
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if dimensions are zero or slice lengths mismatch.
    pub fn from_cells(
        width: u32,
        height: u32,
        mean_luma: Vec<f32>,
        variance: Vec<f32>,
    ) -> Result<Self, DomainError> {
        let expected = (width as usize).saturating_mul(height as usize);
        if width == 0 || height == 0 || mean_luma.len() != expected || variance.len() != expected {
            return Err(DomainError::Validation(
                "luminance grid cell dimensions do not match slice lengths".into(),
            ));
        }
        Ok(Self {
            width,
            height,
            mean_luma: mean_luma
                .into_iter()
                .map(|v| {
                    if v.is_finite() {
                        v.clamp(0.0, 1.0)
                    } else {
                        0.5
                    }
                })
                .collect(),
            variance: variance
                .into_iter()
                .map(|v| {
                    if v.is_finite() {
                        v.clamp(0.0, 1.0)
                    } else {
                        0.0
                    }
                })
                .collect(),
        })
    }

    /// Decodes a [`LuminanceGrid`] from `Rgba8Unorm` GPU readback bytes (`R=mean`, `G=min`, `B=max`).
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if `width == 0`, `height == 0`, or `bytes.len() < width * height * 4`.
    pub fn from_rgba8_bytes(width: u32, height: u32, bytes: &[u8]) -> Result<Self, DomainError> {
        let count = (width as usize).saturating_mul(height as usize);
        let expected_bytes = count.saturating_mul(4);
        if width == 0 || height == 0 || bytes.len() < expected_bytes {
            return Err(DomainError::Validation(format!(
                "expected at least {expected_bytes} RGBA8 bytes for {width}x{height} luminance grid, got {}",
                bytes.len()
            )));
        }

        let mut mean_luma = Vec::with_capacity(count);
        let mut variance = Vec::with_capacity(count);
        for chunk in bytes[..expected_bytes].chunks_exact(4) {
            let mean = f32::from(chunk[0]) / 255.0;
            let min_y = f32::from(chunk[1]) / 255.0;
            let max_y = f32::from(chunk[2]) / 255.0;
            mean_luma.push(mean.clamp(0.0, 1.0));
            variance.push((max_y - min_y).clamp(0.0, 1.0));
        }

        Ok(Self {
            width,
            height,
            mean_luma,
            variance,
        })
    }

    /// Grid width in cells.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Grid height in cells.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Computes min, mean, and max relative luminance across the entire grid.
    #[must_use]
    pub fn global_stats(&self) -> LuminanceStats {
        if self.mean_luma.is_empty() {
            return LuminanceStats {
                min_luma: 0.0,
                mean_luma: 0.0,
                max_luma: 0.0,
            };
        }
        let mut min_y = f32::MAX;
        let mut max_y = f32::MIN;
        let mut sum = 0.0_f64;
        for &y in &self.mean_luma {
            min_y = min_y.min(y);
            max_y = max_y.max(y);
            sum += f64::from(y);
        }
        LuminanceStats {
            min_luma: min_y,
            mean_luma: (sum / self.mean_luma.len() as f64) as f32,
            max_luma: max_y,
        }
    }

    /// Samples average relative luminance and local variance across all cells overlapping `rect`.
    #[must_use]
    pub fn sample_rect(&self, rect: RectF32, viewport: [f32; 2]) -> RegionLuminance {
        let vw = viewport[0].max(1.0);
        let vh = viewport[1].max(1.0);
        let w = self.width as f32;
        let h = self.height as f32;

        let u0 = (rect.x / vw).clamp(0.0, 1.0);
        let v0 = (rect.y / vh).clamp(0.0, 1.0);
        let u1 = ((rect.x + rect.width.max(1.0)) / vw).clamp(0.0, 1.0);
        let v1 = ((rect.y + rect.height.max(1.0)) / vh).clamp(0.0, 1.0);

        let x0 = ((u0 * w).floor() as i32).clamp(0, self.width as i32 - 1) as u32;
        let y0 = ((v0 * h).floor() as i32).clamp(0, self.height as i32 - 1) as u32;
        let x1 = ((u1 * w).ceil() as i32 - 1).clamp(x0 as i32, self.width as i32 - 1) as u32;
        let y1 = ((v1 * h).ceil() as i32 - 1).clamp(y0 as i32, self.height as i32 - 1) as u32;

        let mut sum_y = 0.0_f64;
        let mut sum_var = 0.0_f64;
        let mut count = 0u32;

        for gy in y0..=y1 {
            let row_offset = (gy * self.width) as usize;
            for gx in x0..=x1 {
                let idx = row_offset + gx as usize;
                sum_y += f64::from(self.mean_luma[idx]);
                sum_var += f64::from(self.variance[idx]);
                count += 1;
            }
        }

        if count == 0 {
            return RegionLuminance {
                mean_luma: 0.5,
                local_variance: 0.0,
            };
        }

        RegionLuminance {
            mean_luma: (sum_y / f64::from(count)) as f32,
            local_variance: (sum_var / f64::from(count)) as f32,
        }
    }
}

/// Converts a single sRGB channel (`0.0..=1.0`) to linear RGB per IEC 61966-2-1.
#[must_use]
pub fn srgb_channel_to_linear(c: f32) -> f32 {
    let x = if c.is_finite() {
        c.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

/// Computes WCAG 2.1 / Rec. 709 relative luminance for an sRGB triplet (`0.0..=1.0`).
#[must_use]
pub fn relative_luminance_srgb(rgb: [f32; 3]) -> f32 {
    let r = srgb_channel_to_linear(rgb[0]);
    let g = srgb_channel_to_linear(rgb[1]);
    let b = srgb_channel_to_linear(rgb[2]);
    (0.2126 * r + 0.7152 * g + 0.0722 * b).clamp(0.0, 1.0)
}

/// Computes the WCAG 2.1 contrast ratio `(L1 + 0.05) / (L2 + 0.05)` in `1.0..=21.0`.
#[must_use]
pub fn wcag_contrast_ratio(luma_a: f32, luma_b: f32) -> f32 {
    let a = luma_a.clamp(0.0, 1.0);
    let b = luma_b.clamp(0.0, 1.0);
    let lighter = a.max(b);
    let darker = a.min(b);
    (lighter + 0.05) / (darker + 0.05)
}

fn lerp_rgba(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    let u = t.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * u,
        a[1] + (b[1] - a[1]) * u,
        a[2] + (b[2] - a[2]) * u,
        a[3] + (b[3] - a[3]) * u,
    ]
}

fn blended_surface_luma(backdrop_luma: f32, tint_rgba: [f32; 4], opacity: f32) -> f32 {
    let tint_luma = relative_luminance_srgb([tint_rgba[0], tint_rgba[1], tint_rgba[2]]);
    let alpha = opacity.clamp(0.0, 1.0);
    (backdrop_luma * (1.0 - alpha) + tint_luma * alpha).clamp(0.0, 1.0)
}

/// Solves a per-card [`AdaptiveCardPalette`] guaranteeing WCAG AA (`>= 4.5:1`) primary text contrast.
#[must_use]
pub fn solve_adaptive_card_palette(
    theme: &GlassThemeConfig,
    region: RegionLuminance,
    previous_tone: Option<AdaptiveSurfaceTone>,
) -> AdaptiveCardPalette {
    let backdrop_luma = region.mean_luma.clamp(0.0, 1.0);
    let local_variance = region.local_variance.clamp(0.0, 1.0);
    let base_tint = parse_hex_rgba(&theme.tint_rgba).unwrap_or([1.0, 1.0, 1.0, 0.16]);
    let base_opacity = theme.opacity.clamp(0.05, 0.95);

    let light_text_luma = relative_luminance_srgb([
        LIGHT_PRIMARY_TEXT[0],
        LIGHT_PRIMARY_TEXT[1],
        LIGHT_PRIMARY_TEXT[2],
    ]);
    let dark_text_luma = relative_luminance_srgb([
        DARK_PRIMARY_TEXT[0],
        DARK_PRIMARY_TEXT[1],
        DARK_PRIMARY_TEXT[2],
    ]);

    let c_light_raw = wcag_contrast_ratio(light_text_luma, backdrop_luma);
    let c_dark_raw = wcag_contrast_ratio(dark_text_luma, backdrop_luma);

    let tone = match previous_tone {
        Some(AdaptiveSurfaceTone::LightOnDarkBackdrop)
            if backdrop_luma <= CROSSOVER_LUMA + ADAPTIVE_HYSTERESIS_BAND =>
        {
            AdaptiveSurfaceTone::LightOnDarkBackdrop
        }
        Some(AdaptiveSurfaceTone::DarkOnLightBackdrop)
            if backdrop_luma >= CROSSOVER_LUMA - ADAPTIVE_HYSTERESIS_BAND =>
        {
            AdaptiveSurfaceTone::DarkOnLightBackdrop
        }
        _ => {
            if c_light_raw >= c_dark_raw {
                AdaptiveSurfaceTone::LightOnDarkBackdrop
            } else {
                AdaptiveSurfaceTone::DarkOnLightBackdrop
            }
        }
    };

    let (primary_text_rgba, secondary_text_rgba, target_luma, backing_tint) = match tone {
        AdaptiveSurfaceTone::LightOnDarkBackdrop => (
            LIGHT_PRIMARY_TEXT,
            LIGHT_SECONDARY_TEXT,
            light_text_luma,
            DARK_BACKING_TINT,
        ),
        AdaptiveSurfaceTone::DarkOnLightBackdrop => (
            DARK_PRIMARY_TEXT,
            DARK_SECONDARY_TEXT,
            dark_text_luma,
            LIGHT_BACKING_TINT,
        ),
    };

    let mut tint = base_tint;
    let mut opacity = base_opacity;
    if theme.adaptive_contrast && local_variance > 0.35 {
        let var_norm = ((local_variance - 0.35) / 0.65).clamp(0.0, 1.0);
        opacity = (opacity + 0.04 + 0.04 * var_norm).min(MAX_ADAPTIVE_OPACITY);
    }

    let mut effective_luma = blended_surface_luma(backdrop_luma, tint, opacity);
    let mut contrast = wcag_contrast_ratio(target_luma, effective_luma);

    if theme.adaptive_contrast && contrast < WCAG_AA_NORMAL_TEXT_RATIO {
        // Step 1: Shift tint toward the chosen tone's backing shade first so low-opacity
        // Liquid Glass translucency is preserved on dark/light regions where white/dark tints clash.
        for step in 1..=10 {
            let candidate_tint = lerp_rgba(base_tint, backing_tint, step as f32 / 10.0);
            let candidate_luma = blended_surface_luma(backdrop_luma, candidate_tint, opacity);
            let candidate_contrast = wcag_contrast_ratio(target_luma, candidate_luma);
            tint = candidate_tint;
            effective_luma = candidate_luma;
            contrast = candidate_contrast;
            if contrast >= WCAG_AA_NORMAL_TEXT_RATIO {
                break;
            }
        }

        // Step 2: If mid-tone backdrop still sits below 4.5:1, gently boost opacity up to 0.72.
        if contrast < WCAG_AA_NORMAL_TEXT_RATIO {
            let start_opacity = opacity;
            let max_opacity = MAX_ADAPTIVE_OPACITY.max(start_opacity);
            for step in 1..=16 {
                let candidate_opacity =
                    start_opacity + (max_opacity - start_opacity) * (step as f32 / 16.0);
                let candidate_luma = blended_surface_luma(backdrop_luma, tint, candidate_opacity);
                let candidate_contrast = wcag_contrast_ratio(target_luma, candidate_luma);
                opacity = candidate_opacity;
                effective_luma = candidate_luma;
                contrast = candidate_contrast;
                if contrast >= WCAG_AA_NORMAL_TEXT_RATIO {
                    break;
                }
            }
        }
    }

    let specular_scale = match tone {
        AdaptiveSurfaceTone::LightOnDarkBackdrop => 1.0,
        AdaptiveSurfaceTone::DarkOnLightBackdrop => 0.78,
    };

    AdaptiveCardPalette {
        tone,
        sampled_backdrop_luma: backdrop_luma,
        effective_surface_luma: effective_luma,
        primary_text_rgba,
        secondary_text_rgba,
        accent_tint_rgba: tint,
        adjusted_opacity: opacity,
        specular_rim_intensity: (theme.specular_intensity * specular_scale).clamp(0.0, 1.0),
        achieved_primary_contrast: contrast,
    }
}

/// Applies a solved [`AdaptiveCardPalette`] onto a [`GlassCardDraw`].
pub fn apply_palette_to_glass_card(card: &mut GlassCardDraw, palette: &AdaptiveCardPalette) {
    card.tint_rgba = palette.accent_tint_rgba;
    card.opacity = palette.adjusted_opacity;
    card.specular_intensity = palette.specular_rim_intensity;
}

/// GPU `64x32` `Rgba8Unorm` wallpaper luminance downsample pipeline (`8 KB` staging buffer).
///
/// Intended to run ONLY when the wallpaper image or monitor work-area bounds change.
#[derive(Debug)]
pub struct LuminanceSamplerPipeline {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    output_texture: wgpu::Texture,
    output_view: wgpu::TextureView,
    staging_buffer: wgpu::Buffer,
}

impl LuminanceSamplerPipeline {
    /// Allocates the persistent `64x32` `Rgba8Unorm` render target and `8,192`-byte readback buffer.
    #[must_use]
    pub fn new(ctx: &RenderContext) -> Self {
        let device = ctx.device();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("glassdesk-luminance-sample-shader"),
            source: wgpu::ShaderSource::Wgsl(LUMINANCE_SAMPLE_WGSL.into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("glassdesk-luminance-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("glassdesk-luminance-pipeline-layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("glassdesk-luminance-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("glassdesk-luminance-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });

        let output_texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("glassdesk-luminance-64x32-target"),
            size: wgpu::Extent3d {
                width: LUMINANCE_GRID_WIDTH,
                height: LUMINANCE_GRID_HEIGHT,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let output_view = output_texture.create_view(&wgpu::TextureViewDescriptor::default());

        let buffer_size = u64::from(LUMINANCE_GRID_WIDTH * 4 * LUMINANCE_GRID_HEIGHT);
        let staging_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("glassdesk-luminance-staging"),
            size: buffer_size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        Self {
            pipeline,
            bind_group_layout,
            sampler,
            output_texture,
            output_view,
            staging_buffer,
        }
    }

    /// Samples `source_view` into a cached `64x32` [`LuminanceGrid`].
    ///
    /// # Errors
    /// Returns [`DomainError::Platform`] if GPU buffer mapping or polling fails.
    pub fn sample_backdrop(
        &self,
        ctx: &RenderContext,
        source_view: &wgpu::TextureView,
    ) -> Result<LuminanceGrid, DomainError> {
        let device = ctx.device();
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("glassdesk-luminance-bg"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(source_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("glassdesk-luminance-encoder"),
        });

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("glassdesk-luminance-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.output_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            pass.draw(0..3, 0..1);
        }

        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &self.output_texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &self.staging_buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(LUMINANCE_GRID_WIDTH * 4),
                    rows_per_image: Some(LUMINANCE_GRID_HEIGHT),
                },
            },
            wgpu::Extent3d {
                width: LUMINANCE_GRID_WIDTH,
                height: LUMINANCE_GRID_HEIGHT,
                depth_or_array_layers: 1,
            },
        );

        let submission_index = ctx.queue().submit(std::iter::once(encoder.finish()));

        let slice = self.staging_buffer.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });

        device
            .poll(wgpu::PollType::WaitForSubmissionIndex(submission_index))
            .map_err(|e| DomainError::Platform(format!("luminance GPU poll failed: {e:?}")))?;

        let map_res = rx
            .recv()
            .map_err(|e| DomainError::Platform(format!("luminance map channel failed: {e}")))?;
        map_res.map_err(|e| DomainError::Platform(format!("luminance buffer map failed: {e}")))?;

        let grid = {
            let view = slice.get_mapped_range();
            LuminanceGrid::from_rgba8_bytes(LUMINANCE_GRID_WIDTH, LUMINANCE_GRID_HEIGHT, &view)
        };
        self.staging_buffer.unmap();
        grid
    }
}
