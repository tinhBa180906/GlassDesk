//! `0.5x`-resolution Dual-Kawase blur pipeline (downsample + upsample pyramid).

use bytemuck::{Pod, Zeroable};
use glassdesk_core::DomainError;
use wgpu::util::DeviceExt;

use crate::context::RenderContext;
use crate::wallpaper_tex::{
    BACKDROP_TEXTURE_FORMAT, WallpaperFitMode, WallpaperUvTransform, blit_texture_with_transform,
    compute_wallpaper_uv_transform,
};

/// Embedded WGSL source for the Dual-Kawase downsample shader.
pub const KAWASE_DOWNSAMPLE_WGSL: &str =
    include_str!("../../../assets/shaders/kawase_downsample.wgsl");

/// Embedded WGSL source for the Dual-Kawase upsample shader.
pub const KAWASE_UPSAMPLE_WGSL: &str = include_str!("../../../assets/shaders/kawase_upsample.wgsl");

/// Maximum number of Dual-Kawase pyramid levels supported (`0.5x`, `0.25x`, `0.125x`, `0.0625x`).
pub const MAX_KAWASE_PASSES: usize = 4;

/// 16-byte aligned uniform payload for Dual-Kawase downsample and upsample shaders.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct KawaseUniform {
    /// Reciprocal dimensions `[1.0 / width, 1.0 / height]` of the source texture.
    pub texel_size: [f32; 2],
    /// Tuned Dual-Kawase sample offset.
    pub offset: f32,
    /// Explicit 16-byte alignment padding.
    pub _padding: f32,
}

/// Tuned Dual-Kawase pass count and sample offset derived from a user-facing `blur_radius`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KawaseBlurParams {
    /// Number of downsample/upsample pyramid levels (`0` for passthrough, `1..=4` when active).
    pub passes: usize,
    /// Smoothly interpolated sample offset.
    pub offset: f32,
}

impl KawaseBlurParams {
    /// Maps a user-facing `blur_radius` (`0.0..=40.0`) smoothly to Dual-Kawase `passes` and `offset`.
    ///
    /// Values `<= 0.01` return `passes = 0` (zero GPU work passthrough).
    #[must_use]
    pub fn from_blur_radius(blur_radius: f32) -> Self {
        if !blur_radius.is_finite() || blur_radius <= 0.01 {
            return Self {
                passes: 0,
                offset: 0.0,
            };
        }

        let r = blur_radius.clamp(0.0, 40.0);
        if r <= 6.0 {
            Self {
                passes: 1,
                offset: 0.25 + (r / 6.0) * 1.25,
            }
        } else if r <= 15.0 {
            Self {
                passes: 2,
                offset: 0.5 + ((r - 6.0) / 9.0) * 1.5,
            }
        } else if r <= 26.0 {
            Self {
                passes: 3,
                offset: 0.75 + ((r - 15.0) / 11.0) * 1.75,
            }
        } else {
            Self {
                passes: 4,
                offset: 1.0 + ((r - 26.0) / 14.0) * 2.0,
            }
        }
    }
}

/// Resolution descriptor for a single level in the `0.5x` Dual-Kawase mip pyramid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KawaseLevel {
    /// Level width in pixels (`>= 1`).
    pub width: u32,
    /// Level height in pixels (`>= 1`).
    pub height: u32,
}

/// Pure function computing `max_passes` Dual-Kawase pyramid dimensions starting at `0.5x` viewport resolution.
#[must_use]
pub fn compute_pyramid_levels(
    viewport_w: u32,
    viewport_h: u32,
    max_passes: usize,
) -> Vec<KawaseLevel> {
    let count = max_passes.min(MAX_KAWASE_PASSES);
    let mut levels = Vec::with_capacity(count);
    let mut w = viewport_w.max(1);
    let mut h = viewport_h.max(1);

    for _ in 0..count {
        w = (w / 2).max(1);
        h = (h / 2).max(1);
        levels.push(KawaseLevel {
            width: w,
            height: h,
        });
    }

    levels
}

#[derive(Debug)]
struct LevelTarget {
    level: KawaseLevel,
    _texture: wgpu::Texture,
    view: wgpu::TextureView,
}

/// Reusable `0.5x`-resolution Dual-Kawase blur pipeline (`kawase_downsample.wgsl` + `kawase_upsample.wgsl`).
#[derive(Debug)]
pub struct DualKawaseBlurPipeline {
    downsample_pipeline: wgpu::RenderPipeline,
    upsample_pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    viewport_w: u32,
    viewport_h: u32,
    // Downsample pyramid targets L0 (0.5x) .. L3 (0.0625x).
    down_targets: Vec<LevelTarget>,
    // Separate upsample output targets for L0 .. L2 so read/write never alias the same texture.
    up_targets: Vec<LevelTarget>,
}

impl DualKawaseBlurPipeline {
    /// Creates a [`DualKawaseBlurPipeline`] pre-allocated for `viewport_w x viewport_h`.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if `viewport_w == 0 || viewport_h == 0`.
    pub fn new(ctx: &RenderContext, viewport_w: u32, viewport_h: u32) -> Result<Self, DomainError> {
        if viewport_w == 0 || viewport_h == 0 {
            return Err(DomainError::Validation(
                "DualKawaseBlurPipeline viewport dimensions must be at least 1".into(),
            ));
        }

        let device = ctx.device();
        let down_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("glassdesk-kawase-downsample-shader"),
            source: wgpu::ShaderSource::Wgsl(KAWASE_DOWNSAMPLE_WGSL.into()),
        });
        let up_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("glassdesk-kawase-upsample-shader"),
            source: wgpu::ShaderSource::Wgsl(KAWASE_UPSAMPLE_WGSL.into()),
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("glassdesk-kawase-linear-clamp"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("glassdesk-kawase-bgl"),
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

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("glassdesk-kawase-pl"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });

        let downsample_pipeline =
            create_kawase_pipeline(device, &pipeline_layout, &down_shader, "kawase-down");
        let upsample_pipeline =
            create_kawase_pipeline(device, &pipeline_layout, &up_shader, "kawase-up");

        let (down_targets, up_targets) = allocate_pyramid(device, viewport_w, viewport_h);

        Ok(Self {
            downsample_pipeline,
            upsample_pipeline,
            bind_group_layout,
            sampler,
            viewport_w,
            viewport_h,
            down_targets,
            up_targets,
        })
    }

    /// Returns the dimensions of every level in the `0.5x` pyramid.
    #[must_use]
    pub fn pyramid_levels(&self) -> Vec<KawaseLevel> {
        self.down_targets.iter().map(|t| t.level).collect()
    }

    /// Reallocates intermediate `0.5x` pyramid textures when the viewport changes size.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if `viewport_w == 0 || viewport_h == 0`.
    pub fn resize(
        &mut self,
        ctx: &RenderContext,
        viewport_w: u32,
        viewport_h: u32,
    ) -> Result<(), DomainError> {
        if viewport_w == 0 || viewport_h == 0 {
            return Err(DomainError::Validation(
                "DualKawaseBlurPipeline resize dimensions must be at least 1".into(),
            ));
        }
        if self.viewport_w == viewport_w && self.viewport_h == viewport_h {
            return Ok(());
        }
        let (down_targets, up_targets) = allocate_pyramid(ctx.device(), viewport_w, viewport_h);
        self.viewport_w = viewport_w;
        self.viewport_h = viewport_h;
        self.down_targets = down_targets;
        self.up_targets = up_targets;
        Ok(())
    }

    /// Encodes the Dual-Kawase downsample + upsample passes into `encoder` and returns a reference
    /// to the blurred `0.5x` [`wgpu::TextureView`] (or `source_view` unchanged when `blur_radius <= 0.01`).
    #[must_use]
    pub fn encode_blur<'a>(
        &'a self,
        ctx: &RenderContext,
        encoder: &mut wgpu::CommandEncoder,
        source_view: &'a wgpu::TextureView,
        blur_radius: f32,
    ) -> &'a wgpu::TextureView {
        let params = KawaseBlurParams::from_blur_radius(blur_radius);
        if params.passes == 0 || self.down_targets.is_empty() {
            return source_view;
        }

        let passes = params.passes.min(self.down_targets.len());

        // 1. Downsample chain: source -> L0 -> L1 -> ... -> L_{passes-1}
        let mut src_view = source_view;
        let mut src_w = self.viewport_w;
        let mut src_h = self.viewport_h;

        for target in &self.down_targets[..passes] {
            self.encode_single_pass(
                ctx.device(),
                encoder,
                &self.downsample_pipeline,
                src_view,
                src_w,
                src_h,
                &target.view,
                params.offset,
                "kawase-downsample",
            );
            src_view = &target.view;
            src_w = target.level.width;
            src_h = target.level.height;
        }

        if passes == 1 {
            return &self.down_targets[0].view;
        }

        // 2. Upsample chain: L_{passes-1} -> up[passes-2] -> ... -> up[0] (0.5x resolution)
        for idx in (0..passes - 1).rev() {
            let dst = &self.up_targets[idx];
            self.encode_single_pass(
                ctx.device(),
                encoder,
                &self.upsample_pipeline,
                src_view,
                src_w,
                src_h,
                &dst.view,
                params.offset,
                "kawase-upsample",
            );
            src_view = &dst.view;
            src_w = dst.level.width;
            src_h = dst.level.height;
        }

        &self.up_targets[0].view
    }

    /// Returns the cached `0.5x` blurred [`wgpu::TextureView`] for `blur_radius` after
    /// `encode_blur` has completed, allowing the full-resolution `BackdropTexture` to be dropped.
    #[must_use]
    pub fn cached_blurred_view(&self, blur_radius: f32) -> Option<&wgpu::TextureView> {
        let params = KawaseBlurParams::from_blur_radius(blur_radius);
        if params.passes == 0 || self.down_targets.is_empty() {
            return None;
        }
        if params.passes == 1 {
            Some(&self.down_targets[0].view)
        } else {
            Some(&self.up_targets[0].view)
        }
    }

    /// Blits a texture view (such as the `0.5x` blurred backdrop) onto a swapchain or offscreen target.
    pub fn present_blit(
        ctx: &RenderContext,
        src_view: &wgpu::TextureView,
        dst_view: &wgpu::TextureView,
        dst_format: wgpu::TextureFormat,
    ) {
        let identity: WallpaperUvTransform =
            compute_wallpaper_uv_transform(1, 1, 1, 1, WallpaperFitMode::Stretch, [0, 0, 0, 255]);
        blit_texture_with_transform(ctx, src_view, dst_view, dst_format, &identity);
    }

    /// Executes a complete blur + swapchain present frame onto `surface` for a [`crate::BackdropTexture`].
    ///
    /// # Errors
    /// Returns [`DomainError::Platform`] if acquiring the swapchain frame fails.
    pub fn render_blurred_backdrop_frame(
        &self,
        ctx: &RenderContext,
        surface: &crate::CompositionSurface,
        backdrop: &crate::BackdropTexture,
        blur_radius: f32,
    ) -> Result<(), DomainError> {
        let frame = surface.acquire_frame(ctx)?;
        let frame_view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let mut encoder = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("glassdesk-blur-present-encoder"),
            });
        let blurred_view = self.encode_blur(ctx, &mut encoder, backdrop.view(), blur_radius);
        ctx.queue().submit(std::iter::once(encoder.finish()));

        Self::present_blit(ctx, blurred_view, &frame_view, surface.format());
        frame.present();
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn encode_single_pass(
        &self,
        device: &wgpu::Device,
        encoder: &mut wgpu::CommandEncoder,
        pipeline: &wgpu::RenderPipeline,
        src_view: &wgpu::TextureView,
        src_w: u32,
        src_h: u32,
        dst_view: &wgpu::TextureView,
        offset: f32,
        label: &str,
    ) {
        let uniform = KawaseUniform {
            texel_size: [1.0 / src_w.max(1) as f32, 1.0 / src_h.max(1) as f32],
            offset,
            _padding: 0.0,
        };
        let uniform_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents: bytemuck::bytes_of(&uniform),
            usage: wgpu::BufferUsages::UNIFORM,
        });

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some(label),
            layout: &self.bind_group_layout,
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
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });

        let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some(label),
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
        rpass.set_pipeline(pipeline);
        rpass.set_bind_group(0, &bind_group, &[]);
        rpass.draw(0..3, 0..1);
    }
}

fn create_kawase_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    label: &str,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format: BACKDROP_TEXTURE_FORMAT,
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
    })
}

fn allocate_pyramid(
    device: &wgpu::Device,
    viewport_w: u32,
    viewport_h: u32,
) -> (Vec<LevelTarget>, Vec<LevelTarget>) {
    let levels = compute_pyramid_levels(viewport_w, viewport_h, MAX_KAWASE_PASSES);

    let make_target = |level: KawaseLevel, tag: &str| -> LevelTarget {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(tag),
            size: wgpu::Extent3d {
                width: level.width,
                height: level.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: BACKDROP_TEXTURE_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        LevelTarget {
            level,
            _texture: texture,
            view,
        }
    };

    let down_targets: Vec<LevelTarget> = levels
        .iter()
        .copied()
        .map(|lvl| make_target(lvl, "glassdesk-kawase-down-lvl"))
        .collect();

    let up_count = levels.len().saturating_sub(1);
    let up_targets: Vec<LevelTarget> = levels[..up_count]
        .iter()
        .copied()
        .map(|lvl| make_target(lvl, "glassdesk-kawase-up-lvl"))
        .collect();

    (down_targets, up_targets)
}
