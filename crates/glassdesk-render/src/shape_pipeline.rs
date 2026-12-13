//! Instanced 2D SDF vector shape rendering pipeline (`assets/shaders/vector_shape.wgsl`).
//!
//! 100% Safe Rust. Renders domain-neutral rounded rects, circles/rings, and capsule lines
//! (for analog clock hands, calendar dots, checklist boxes, and progress bars) using
//! Pre-Multiplied Alpha blending, with zero dependency on `glassdesk-widgets`.

use bytemuck::{Pod, Zeroable};
use glassdesk_core::{DomainError, PointF32, RectF32};
use wgpu::util::DeviceExt;

use crate::context::RenderContext;

/// Embedded WGSL source for the 2D SDF vector shape shader.
pub const VECTOR_SHAPE_WGSL: &str = include_str!("../../../assets/shaders/vector_shape.wgsl");

/// 16-byte aligned global frame uniform passed to `vector_shape.wgsl`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct ShapeFrameUniform {
    /// Target surface dimensions `[width, height]` in physical pixels.
    pub viewport_size: [f32; 2],
    /// Explicit 16-byte alignment padding.
    pub _pad: [f32; 2],
}

/// 16-byte aligned per-shape GPU instance payload (`64` bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct VectorShapeInstance {
    /// Geometry bounds `[x, y, w, h]` for rect/circle or `[x0, y0, x1, y1]` for line.
    pub p0_p1: [f32; 4],
    /// Straight RGBA fill color (`0.0..=1.0`).
    pub fill_rgba: [f32; 4],
    /// Straight RGBA stroke color (`0.0..=1.0`).
    pub stroke_rgba: [f32; 4],
    /// `[kind (0/1/2), corner_radius_or_half_width, stroke_width, opacity]`.
    pub params: [f32; 4],
}

/// High-level OS-neutral 2D vector shape draw command.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VectorShapeDraw {
    /// Underlying GPU instance payload.
    pub instance: VectorShapeInstance,
}

impl VectorShapeDraw {
    /// Creates a rounded-rectangle draw command (`fill_rgba` + optional `stroke_rgba`).
    #[must_use]
    pub const fn rounded_rect(
        rect: RectF32,
        corner_radius: f32,
        fill_rgba: [f32; 4],
        stroke_rgba: [f32; 4],
        stroke_width: f32,
    ) -> Self {
        Self {
            instance: VectorShapeInstance {
                p0_p1: [rect.x, rect.y, rect.width, rect.height],
                fill_rgba,
                stroke_rgba,
                params: [0.0, corner_radius, stroke_width, 1.0],
            },
        }
    }

    /// Creates a circle or ring draw command centered at `center` with `radius`.
    #[must_use]
    pub const fn circle(
        center: PointF32,
        radius: f32,
        fill_rgba: [f32; 4],
        stroke_rgba: [f32; 4],
        stroke_width: f32,
    ) -> Self {
        let r = radius.max(0.5);
        Self {
            instance: VectorShapeInstance {
                p0_p1: [center.x - r, center.y - r, r * 2.0, r * 2.0],
                fill_rgba,
                stroke_rgba,
                params: [1.0, r, stroke_width, 1.0],
            },
        }
    }

    /// Creates an anti-aliased capsule line segment from `start` to `end` with `thickness`.
    #[must_use]
    pub const fn line(
        start: PointF32,
        end: PointF32,
        thickness: f32,
        color_rgba: [f32; 4],
    ) -> Self {
        let half_w = (thickness * 0.5).max(0.5);
        Self {
            instance: VectorShapeInstance {
                p0_p1: [start.x, start.y, end.x, end.y],
                fill_rgba: color_rgba,
                stroke_rgba: [0.0, 0.0, 0.0, 0.0],
                params: [2.0, half_w, 0.0, 1.0],
            },
        }
    }
}

/// Instanced `wgpu` DX12 pipeline rendering 2D SDF vector shapes with Pre-Multiplied Alpha.
#[derive(Debug)]
pub struct ShapeRenderPipeline {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
}

impl ShapeRenderPipeline {
    /// Compiles `assets/shaders/vector_shape.wgsl` and creates the instanced render pipeline
    /// targeting `surface_format` with `BlendState::PREMULTIPLIED_ALPHA_BLENDING`.
    ///
    /// # Errors
    /// Returns [`DomainError`] if pipeline initialization fails.
    pub fn new(
        ctx: &RenderContext,
        surface_format: wgpu::TextureFormat,
    ) -> Result<Self, DomainError> {
        let device = ctx.device();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("glassdesk-vector-shape-shader"),
            source: wgpu::ShaderSource::Wgsl(VECTOR_SHAPE_WGSL.into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("glassdesk-vector-shape-bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("glassdesk-vector-shape-layout"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });

        let instance_attrs = [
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
            wgpu::VertexAttribute {
                offset: 48,
                shader_location: 3,
                format: wgpu::VertexFormat::Float32x4,
            },
        ];

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("glassdesk-vector-shape-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: size_of::<VectorShapeInstance>() as wgpu::BufferAddress,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &instance_attrs,
                }],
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
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview: None,
            cache: None,
        });

        Ok(Self {
            pipeline,
            bind_group_layout,
        })
    }

    /// Renders `shapes` onto `target_view` using `LoadOp::Load` and Pre-Multiplied Alpha blending.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if `viewport_size` is non-positive.
    pub fn render_shapes(
        &self,
        ctx: &RenderContext,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
        viewport_size: [f32; 2],
        shapes: &[VectorShapeDraw],
    ) -> Result<(), DomainError> {
        if viewport_size[0] <= 0.0 || viewport_size[1] <= 0.0 {
            return Err(DomainError::Validation(
                "ShapeRenderPipeline viewport_size must be positive".into(),
            ));
        }
        if shapes.is_empty() {
            return Ok(());
        }

        let device = ctx.device();
        let uniform = ShapeFrameUniform {
            viewport_size,
            _pad: [0.0; 2],
        };
        let uniform_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("glassdesk-shape-frame-uniform"),
            contents: bytemuck::bytes_of(&uniform),
            usage: wgpu::BufferUsages::UNIFORM,
        });

        let instances: Vec<VectorShapeInstance> = shapes.iter().map(|s| s.instance).collect();
        let instance_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("glassdesk-shape-instances"),
            contents: bytemuck::cast_slice(&instances),
            usage: wgpu::BufferUsages::VERTEX,
        });

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("glassdesk-shape-bg"),
            layout: &self.bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buf.as_entire_binding(),
            }],
        });

        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("glassdesk-vector-shape-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });

        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &bind_group, &[]);
        pass.set_vertex_buffer(0, instance_buf.slice(..));
        pass.draw(0..6, 0..instances.len() as u32);
        Ok(())
    }
}
