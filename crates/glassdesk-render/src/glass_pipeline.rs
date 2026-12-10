//! Instanced Liquid Glass card rendering pipeline (`assets/shaders/liquid_glass.wgsl`).
//!
//! 100% Safe Rust. Renders SDF rounded-rect/squircle cards with `0.5x` backdrop edge refraction,
//! configurable tint/opacity, pointer-reactive specular rim, and strict Pre-Multiplied Alpha.

use bytemuck::{Pod, Zeroable};
use glassdesk_core::models::GlassThemeConfig;
use glassdesk_core::{DomainError, RectF32};
use wgpu::util::DeviceExt;

use crate::context::RenderContext;

/// Embedded WGSL source for the Liquid Glass card shader.
pub const LIQUID_GLASS_WGSL: &str = include_str!("../../../assets/shaders/liquid_glass.wgsl");

/// 16-byte aligned global frame uniform passed to `liquid_glass.wgsl`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct GlassFrameUniform {
    /// Target surface dimensions `[width, height]` in physical pixels.
    pub viewport_size: [f32; 2],
    /// Current pointer coordinates `[x, y]` in surface-local physical pixels.
    pub pointer_pos: [f32; 2],
    /// Effective DPI scale factor (`dpi / 96.0`).
    pub dpi_scale: f32,
    /// Explicit 16-byte alignment padding.
    pub _pad0: f32,
    /// Explicit 16-byte alignment padding.
    pub _pad1: f32,
    /// Explicit 16-byte alignment padding.
    pub _pad2: f32,
}

/// 16-byte aligned per-card GPU instance payload (`48` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct GlassCardInstance {
    /// Card bounds `[x, y, width, height]` in physical pixels.
    pub rect: [f32; 4],
    /// Normalized tint color `[r, g, b, a]` in `0.0..=1.0`.
    pub tint_rgba: [f32; 4],
    /// Packed material parameters `[corner_radius_px, opacity, refraction_strength, specular_intensity]`.
    pub params: [f32; 4],
}

/// High-level draw command for a single Liquid Glass card.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlassCardDraw {
    /// Bounding rectangle in physical pixels.
    pub rect: RectF32,
    /// Normalized `[r, g, b, a]` tint color (`0.0..=1.0`).
    pub tint_rgba: [f32; 4],
    /// Corner radius in physical pixels.
    pub corner_radius_px: f32,
    /// Glass base opacity (`0.05..=0.95`).
    pub opacity: f32,
    /// Edge refraction distortion strength (`0.0..=1.0`).
    pub refraction_strength: f32,
    /// Pointer-reactive specular rim intensity (`0.0..=1.0`).
    pub specular_intensity: f32,
}

impl GlassCardDraw {
    /// Builds a [`GlassCardDraw`] from a [`GlassThemeConfig`] scaled by `dpi_scale`.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if `theme.tint_rgba` is not a valid `#RRGGBBAA` hex color.
    pub fn from_theme(
        rect: RectF32,
        theme: &GlassThemeConfig,
        dpi_scale: f32,
    ) -> Result<Self, DomainError> {
        let tint_rgba = parse_hex_rgba(&theme.tint_rgba)?;
        Ok(Self {
            rect,
            tint_rgba,
            corner_radius_px: f32::from(theme.corner_radius_px) * dpi_scale.max(0.5),
            opacity: theme.opacity,
            refraction_strength: theme.refraction_strength,
            specular_intensity: theme.specular_intensity,
        })
    }

    /// Converts this draw command into a 16-byte aligned [`GlassCardInstance`].
    #[must_use]
    pub const fn to_instance(self) -> GlassCardInstance {
        GlassCardInstance {
            rect: [self.rect.x, self.rect.y, self.rect.width, self.rect.height],
            tint_rgba: self.tint_rgba,
            params: [
                self.corner_radius_px,
                self.opacity,
                self.refraction_strength,
                self.specular_intensity,
            ],
        }
    }
}

/// Parses a `#RRGGBBAA` hexadecimal color string into normalized `[r, g, b, a]` floats (`0.0..=1.0`).
///
/// # Errors
/// Returns [`DomainError::Validation`] if `hex` is not strictly `#RRGGBBAA`.
pub fn parse_hex_rgba(hex: &str) -> Result<[f32; 4], DomainError> {
    let bytes = hex.as_bytes();
    if bytes.len() != 9 || bytes[0] != b'#' {
        return Err(DomainError::Validation(format!(
            "expected #RRGGBBAA hex color, got '{hex}'"
        )));
    }

    let parse_byte = |offset: usize| -> Result<f32, DomainError> {
        let slice = &hex[offset..offset + 2];
        let val = u8::from_str_radix(slice, 16)
            .map_err(|_| DomainError::Validation(format!("invalid hex byte in '{hex}'")))?;
        Ok(f32::from(val) / 255.0)
    };

    Ok([
        parse_byte(1)?,
        parse_byte(3)?,
        parse_byte(5)?,
        parse_byte(7)?,
    ])
}

/// Instanced `wgpu` DX12 pipeline rendering Liquid Glass cards with Pre-Multiplied Alpha.
#[derive(Debug)]
pub struct LiquidGlassPipeline {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

impl LiquidGlassPipeline {
    /// Compiles `assets/shaders/liquid_glass.wgsl` and creates the instanced render pipeline
    /// targeting `surface_format` with `BlendState::PREMULTIPLIED_ALPHA_BLENDING`.
    #[must_use]
    pub fn new(ctx: &RenderContext, surface_format: wgpu::TextureFormat) -> Self {
        let device = ctx.device();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("glassdesk-liquid-glass-shader"),
            source: wgpu::ShaderSource::Wgsl(LIQUID_GLASS_WGSL.into()),
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("glassdesk-liquid-glass-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("glassdesk-liquid-glass-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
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
            label: Some("glassdesk-liquid-glass-pl"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });

        let instance_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<GlassCardInstance>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &[
                wgpu::VertexAttribute {
                    offset: 0,
                    shader_location: 0,
                    format: wgpu::VertexFormat::Float32x4,
                },
                wgpu::VertexAttribute {
                    offset: 16,
                    shader_location: 1,
                    format: wgpu::VertexFormat::Float32x4,
                },
                wgpu::VertexAttribute {
                    offset: 32,
                    shader_location: 2,
                    format: wgpu::VertexFormat::Float32x4,
                },
            ],
        };

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("glassdesk-liquid-glass-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[instance_layout],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: surface_format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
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

        Self {
            pipeline,
            bind_group_layout,
            sampler,
        }
    }

    /// Clears `target_view` to transparent (`0, 0, 0, 0`) and draws all `cards` in a single instanced pass.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if `viewport_size` contains non-positive dimensions.
    #[allow(clippy::too_many_arguments)]
    pub fn render_cards(
        &self,
        ctx: &RenderContext,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
        blurred_backdrop_view: &wgpu::TextureView,
        viewport_size: [f32; 2],
        pointer_pos: [f32; 2],
        dpi_scale: f32,
        cards: &[GlassCardDraw],
    ) -> Result<(), DomainError> {
        if viewport_size[0] <= 0.0 || viewport_size[1] <= 0.0 {
            return Err(DomainError::Validation(
                "LiquidGlassPipeline viewport_size must be strictly positive".into(),
            ));
        }

        let device = ctx.device();
        let frame_uniform = GlassFrameUniform {
            viewport_size,
            pointer_pos,
            dpi_scale: dpi_scale.max(0.5),
            _pad0: 0.0,
            _pad1: 0.0,
            _pad2: 0.0,
        };

        let uniform_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("glassdesk-liquid-glass-frame-uniform"),
            contents: bytemuck::bytes_of(&frame_uniform),
            usage: wgpu::BufferUsages::UNIFORM,
        });

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("glassdesk-liquid-glass-bg"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(blurred_backdrop_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });

        let instances: Vec<GlassCardInstance> = cards
            .iter()
            .copied()
            .map(GlassCardDraw::to_instance)
            .collect();
        let instance_buf = if instances.is_empty() {
            None
        } else {
            Some(
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("glassdesk-liquid-glass-instances"),
                    contents: bytemuck::cast_slice(&instances),
                    usage: wgpu::BufferUsages::VERTEX,
                }),
            )
        };

        let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("glassdesk-liquid-glass-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target_view,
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

        if let Some(ref buf) = instance_buf {
            rpass.set_pipeline(&self.pipeline);
            rpass.set_bind_group(0, &bind_group, &[]);
            rpass.set_vertex_buffer(0, buf.slice(..));
            rpass.draw(0..6, 0..instances.len() as u32);
        }

        Ok(())
    }

    /// Executes the full end-to-end DX12 Liquid Glass frame onto `surface`:
    /// `Backdrop -> 0.5x Dual-Kawase Blur -> Liquid Glass Cards -> Text Labels -> Present`.
    ///
    /// # Errors
    /// Returns [`DomainError::Platform`] or [`DomainError::Validation`] if swapchain acquisition
    /// or render pass encoding fails.
    #[allow(clippy::too_many_arguments)]
    pub fn render_composite_frame(
        &self,
        ctx: &RenderContext,
        surface: &crate::CompositionSurface,
        kawase: &crate::DualKawaseBlurPipeline,
        text_engine: &mut crate::TextRenderEngine,
        backdrop: &crate::BackdropTexture,
        blur_radius: f32,
        pointer_pos: [f32; 2],
        dpi_scale: f32,
        cards: &[GlassCardDraw],
        labels: &[crate::TextLabelSpec],
    ) -> Result<(), DomainError> {
        let frame = surface.acquire_frame(ctx)?;
        let frame_view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let width = surface.width();
        let height = surface.height();

        let mut encoder = ctx
            .device()
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("glassdesk-composite-frame-encoder"),
            });

        let blurred_view = kawase.encode_blur(ctx, &mut encoder, backdrop.view(), blur_radius);

        self.render_cards(
            ctx,
            &mut encoder,
            &frame_view,
            blurred_view,
            [width as f32, height as f32],
            pointer_pos,
            dpi_scale,
            cards,
        )?;

        text_engine.prepare_and_render(ctx, &mut encoder, &frame_view, width, height, labels)?;

        ctx.queue().submit(std::iter::once(encoder.finish()));
        frame.present();
        Ok(())
    }
}
