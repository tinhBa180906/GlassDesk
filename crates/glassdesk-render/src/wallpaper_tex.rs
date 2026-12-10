//! Static desktop wallpaper decoding (magic-byte resilient), fit-mode UV mapping,
//! and GPU backdrop texture upload with immediate CPU buffer release.

use std::path::PathBuf;

use bytemuck::{Pod, Zeroable};
use glam::Vec2;
use glassdesk_core::DomainError;
use image::ImageReader;
use wgpu::util::DeviceExt;

use crate::context::RenderContext;

/// Embedded WGSL source for the wallpaper backdrop blit shader.
pub const BACKDROP_BLIT_WGSL: &str = include_str!("../../../assets/shaders/backdrop_blit.wgsl");

/// Canonical texture format used for GlassDesk's internal backdrop and Dual-Kawase blur textures.
pub const BACKDROP_TEXTURE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// OS-neutral wallpaper fit mode matching Windows `IDesktopWallpaper` positioning modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WallpaperFitMode {
    /// Scale proportionally and crop to fill the monitor (`DWPOS_FILL`).
    Fill,
    /// Scale proportionally to fit inside the monitor with solid letterboxing (`DWPOS_FIT`).
    Fit,
    /// Stretch non-proportionally to fill the monitor (`DWPOS_STRETCH`).
    Stretch,
    /// Tile at native 1:1 pixel resolution (`DWPOS_TILE`).
    Tile,
    /// Center at native 1:1 pixel resolution with solid-color border (`DWPOS_CENTER`).
    Center,
    /// Span across multiple monitors (rendered with proportional cover per monitor).
    Span,
}

/// Source description for loading a monitor's static [`BackdropTexture`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WallpaperSource {
    /// Static image file on disk (decoded by magic bytes regardless of file extension).
    ImageFile {
        /// Path to the wallpaper image file.
        path: PathBuf,
        /// Positioning / aspect fit mode.
        fit: WallpaperFitMode,
        /// Solid fallback RGBA color for `Fit` / `Center` letterboxing.
        background_rgba: [u8; 4],
    },
    /// Solid-color desktop background (no image file).
    SolidColor {
        /// Solid RGBA color (`0..=255`).
        rgba: [u8; 4],
    },
}

/// 16-byte aligned uniform payload consumed by `assets/shaders/backdrop_blit.wgsl`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct WallpaperUvTransform {
    /// UV scale multiplier applied to screen UV `[0..1]`.
    pub uv_scale: [f32; 2],
    /// UV translation offset applied after scaling.
    pub uv_offset: [f32; 2],
    /// Normalized `[0.0..=1.0]` fallback RGBA color for out-of-bounds letterboxing.
    pub fallback_rgba: [f32; 4],
    /// `1` to wrap UVs via `fract()` (`Tile`), `0` to clamp/letterbox.
    pub tile_mode: u32,
    /// Explicit 16-byte struct alignment padding.
    pub _pad0: u32,
    /// Explicit 16-byte struct alignment padding.
    pub _pad1: u32,
    /// Explicit 16-byte struct alignment padding.
    pub _pad2: u32,
}

/// Pure function computing the GPU UV transform mapping a wallpaper image (`img_w x img_h`)
/// onto a target monitor viewport (`target_w x target_h`) under `fit`.
#[must_use]
pub fn compute_wallpaper_uv_transform(
    img_w: u32,
    img_h: u32,
    target_w: u32,
    target_h: u32,
    fit: WallpaperFitMode,
    background_rgba: [u8; 4],
) -> WallpaperUvTransform {
    let iw = img_w.max(1) as f32;
    let ih = img_h.max(1) as f32;
    let tw = target_w.max(1) as f32;
    let th = target_h.max(1) as f32;

    let img_aspect = iw / ih;
    let target_aspect = tw / th;

    let (uv_scale, uv_offset, tile_mode) = match fit {
        WallpaperFitMode::Stretch => (Vec2::ONE, Vec2::ZERO, 0),
        WallpaperFitMode::Fill | WallpaperFitMode::Span => {
            if img_aspect > target_aspect {
                // Image is wider than target: crop horizontally.
                let sx = target_aspect / img_aspect;
                (Vec2::new(sx, 1.0), Vec2::new((1.0 - sx) * 0.5, 0.0), 0)
            } else {
                // Image is taller than target: crop vertically.
                let sy = img_aspect / target_aspect;
                (Vec2::new(1.0, sy), Vec2::new(0.0, (1.0 - sy) * 0.5), 0)
            }
        }
        WallpaperFitMode::Fit => {
            if img_aspect > target_aspect {
                // Letterbox top & bottom.
                let sy = img_aspect / target_aspect;
                (Vec2::new(1.0, sy), Vec2::new(0.0, (1.0 - sy) * 0.5), 0)
            } else {
                // Pillarbox left & right.
                let sx = target_aspect / img_aspect;
                (Vec2::new(sx, 1.0), Vec2::new((1.0 - sx) * 0.5, 0.0), 0)
            }
        }
        WallpaperFitMode::Center => {
            let scale = Vec2::new(tw / iw, th / ih);
            (scale, (Vec2::ONE - scale) * 0.5, 0)
        }
        WallpaperFitMode::Tile => (Vec2::new(tw / iw, th / ih), Vec2::ZERO, 1),
    };

    WallpaperUvTransform {
        uv_scale: uv_scale.to_array(),
        uv_offset: uv_offset.to_array(),
        fallback_rgba: [
            f32::from(background_rgba[0]) / 255.0,
            f32::from(background_rgba[1]) / 255.0,
            f32::from(background_rgba[2]) / 255.0,
            f32::from(background_rgba[3]) / 255.0,
        ],
        tile_mode,
        _pad0: 0,
        _pad1: 0,
        _pad2: 0,
    }
}

/// Monitor-sized GPU texture holding the fitted static desktop wallpaper backdrop.
#[derive(Debug)]
pub struct BackdropTexture {
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
    width: u32,
    height: u32,
    source_summary: String,
}

impl BackdropTexture {
    /// Loads a [`BackdropTexture`] from a [`WallpaperSource`], decoding images by magic bytes,
    /// rendering them into a monitor-sized GPU texture with the requested fit mode, and
    /// immediately releasing the temporary CPU image buffer.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if target dimensions are zero, or [`DomainError::Io`] /
    /// [`DomainError::Config`] if the wallpaper file cannot be read or decoded.
    pub fn load_from_source(
        ctx: &RenderContext,
        source: &WallpaperSource,
        target_width: u32,
        target_height: u32,
    ) -> Result<Self, DomainError> {
        if target_width == 0 || target_height == 0 {
            return Err(DomainError::Validation(
                "BackdropTexture target dimensions must be at least 1".into(),
            ));
        }

        match source {
            WallpaperSource::SolidColor { rgba } => {
                Self::from_solid_rgba(ctx, *rgba, "solid-color".to_string())
            }
            WallpaperSource::ImageFile {
                path,
                fit,
                background_rgba,
            } => {
                // Decode by magic bytes so extensionless Windows Spotlight files always succeed.
                let decoded = ImageReader::open(path)?
                    .with_guessed_format()?
                    .decode()
                    .map_err(|err| {
                        DomainError::Config(format!(
                            "failed to decode wallpaper image '{}': {err}",
                            path.display()
                        ))
                    })?;

                let rgba_img = decoded.to_rgba8();
                let (img_w, img_h) = rgba_img.dimensions();

                let raw_tex = upload_rgba8_texture(
                    ctx,
                    img_w,
                    img_h,
                    rgba_img.as_raw(),
                    "glassdesk-wallpaper-upload-tmp",
                );
                // Immediately drop CPU pixel buffers once queued for GPU upload.
                drop(rgba_img);
                drop(decoded);

                let uv_transform = compute_wallpaper_uv_transform(
                    img_w,
                    img_h,
                    target_width,
                    target_height,
                    *fit,
                    *background_rgba,
                );

                let target_tex = ctx.device().create_texture(&wgpu::TextureDescriptor {
                    label: Some("glassdesk-backdrop-fitted"),
                    size: wgpu::Extent3d {
                        width: target_width,
                        height: target_height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: BACKDROP_TEXTURE_FORMAT,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                });
                let target_view = target_tex.create_view(&wgpu::TextureViewDescriptor::default());
                let raw_view = raw_tex.create_view(&wgpu::TextureViewDescriptor::default());

                blit_texture_with_transform(
                    ctx,
                    &raw_view,
                    &target_view,
                    BACKDROP_TEXTURE_FORMAT,
                    &uv_transform,
                );

                // Drop temporary full-resolution upload texture after GPU blit is submitted.
                drop(raw_view);
                drop(raw_tex);

                Ok(Self {
                    _texture: target_tex,
                    view: target_view,
                    width: target_width,
                    height: target_height,
                    source_summary: format!(
                        "image '{}' ({img_w}x{img_h} -> {target_width}x{target_height}, fit={fit:?})",
                        path.display()
                    ),
                })
            }
        }
    }

    /// Creates a [`BackdropTexture`] directly from raw `RGBA8` pixels (useful for deterministic GPU tests).
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if dimensions are zero or `rgba.len() != width * height * 4`.
    pub fn from_rgba8_pixels(
        ctx: &RenderContext,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<Self, DomainError> {
        if width == 0 || height == 0 {
            return Err(DomainError::Validation(
                "BackdropTexture dimensions must be at least 1".into(),
            ));
        }
        let expected_len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| DomainError::Validation("BackdropTexture byte size overflow".into()))?;
        if rgba.len() != expected_len {
            return Err(DomainError::Validation(format!(
                "expected {expected_len} RGBA8 bytes for {width}x{height}, got {}",
                rgba.len()
            )));
        }

        let texture = upload_rgba8_texture(ctx, width, height, rgba, "glassdesk-backdrop-rgba8");
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Ok(Self {
            _texture: texture,
            view,
            width,
            height,
            source_summary: format!("rgba8-pixels ({width}x{height})"),
        })
    }

    fn from_solid_rgba(
        ctx: &RenderContext,
        rgba: [u8; 4],
        source_summary: String,
    ) -> Result<Self, DomainError> {
        let texture = upload_rgba8_texture(ctx, 1, 1, &rgba, "glassdesk-backdrop-solid");
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Ok(Self {
            _texture: texture,
            view,
            width: 1,
            height: 1,
            source_summary,
        })
    }

    /// Returns the GPU [`wgpu::TextureView`] of this fitted backdrop.
    #[must_use]
    pub fn view(&self) -> &wgpu::TextureView {
        &self.view
    }

    /// Returns the texture width in pixels.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// Returns the texture height in pixels.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }

    /// Returns a concise diagnostic summary of the loaded backdrop source.
    #[must_use]
    pub fn source_summary(&self) -> &str {
        &self.source_summary
    }
}

fn upload_rgba8_texture(
    ctx: &RenderContext,
    width: u32,
    height: u32,
    rgba: &[u8],
    label: &str,
) -> wgpu::Texture {
    let size = wgpu::Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let texture = ctx.device().create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: BACKDROP_TEXTURE_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });

    ctx.queue().write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(width * 4),
            rows_per_image: Some(height),
        },
        size,
    );

    texture
}

pub(crate) fn blit_texture_with_transform(
    ctx: &RenderContext,
    src_view: &wgpu::TextureView,
    dst_view: &wgpu::TextureView,
    dst_format: wgpu::TextureFormat,
    transform: &WallpaperUvTransform,
) {
    let device = ctx.device();
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("glassdesk-backdrop-blit-shader"),
        source: wgpu::ShaderSource::Wgsl(BACKDROP_BLIT_WGSL.into()),
    });

    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("glassdesk-backdrop-linear-sampler"),
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });

    let uniform_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("glassdesk-backdrop-blit-uniform"),
        contents: bytemuck::bytes_of(transform),
        usage: wgpu::BufferUsages::UNIFORM,
    });

    let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("glassdesk-backdrop-blit-bgl"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    });

    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("glassdesk-backdrop-blit-bg"),
        layout: &bind_group_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(src_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(&sampler),
            },
        ],
    });

    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("glassdesk-backdrop-blit-pl"),
        bind_group_layouts: &[&bind_group_layout],
        push_constant_ranges: &[],
    });

    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("glassdesk-backdrop-blit-pipeline"),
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
                format: dst_format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            cull_mode: None,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview: None,
        cache: None,
    });

    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("glassdesk-backdrop-blit-encoder"),
    });
    {
        let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("glassdesk-backdrop-blit-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: dst_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        rpass.set_pipeline(&pipeline);
        rpass.set_bind_group(0, &bind_group, &[]);
        rpass.draw(0..3, 0..1);
    }
    ctx.queue().submit(std::iter::once(encoder.finish()));
}
