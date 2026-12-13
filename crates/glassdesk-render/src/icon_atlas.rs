//! GPU Icon Texture Atlas and instanced rounded-square icon renderer (`assets/shaders/icon_atlas.wgsl`).
//!
//! 100% Safe Rust. Packs cached 256px PNG application icons (downscaled to `64x64` slots) into
//! a compact `512x512` `Rgba8UnormSrgb` GPU atlas (64 slots, 1 MB VRAM) with procedural
//! fallback badges for `Url` or missing icons (`TD-03`).

use std::collections::HashMap;
use std::path::Path;

use bytemuck::{Pod, Zeroable};
use glassdesk_core::models::AppTargetType;
use glassdesk_core::{DomainError, RectF32};
use image::ImageReader;
use image::imageops::FilterType;
use wgpu::util::DeviceExt;

use crate::context::RenderContext;

/// Embedded WGSL source for the rounded-square icon atlas shader.
pub const ICON_ATLAS_WGSL: &str = include_str!("../../../assets/shaders/icon_atlas.wgsl");

/// Total square GPU atlas dimension in pixels (`512x512` RGBA8 = 1 MB VRAM).
pub const ICON_ATLAS_SIZE_PX: u32 = 512;

/// Individual icon slot dimension in pixels (`64x64`).
pub const ICON_SLOT_SIZE_PX: u32 = 64;

/// Stride per icon slot in pixels (`64px`, packing an `8x8` grid inside `512x512`).
const ICON_SLOT_STRIDE_PX: u32 = 64;

/// Grid columns/rows of slots inside the `512x512` atlas (`8 x 8 = 64` total slots).
const ICON_SLOTS_PER_ROW: u32 = ICON_ATLAS_SIZE_PX / ICON_SLOT_STRIDE_PX;

/// Maximum number of unique icon slots stored in the bounded atlas (`64`).
pub const MAX_ICON_SLOTS: usize = (ICON_SLOTS_PER_ROW * ICON_SLOTS_PER_ROW) as usize;

/// Built-in procedural fallback badge kind when an icon PNG is absent or fails to decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IconFallbackKind {
    /// Generic executable/application badge.
    App,
    /// Directory/folder badge.
    Folder,
    /// Web/URL globe badge.
    Url,
}

impl IconFallbackKind {
    /// Maps an [`AppTargetType`] to its corresponding procedural fallback badge.
    #[must_use]
    pub const fn from_target_type(target_type: AppTargetType) -> Self {
        match target_type {
            AppTargetType::Folder => Self::Folder,
            AppTargetType::Url => Self::Url,
            AppTargetType::Exe | AppTargetType::Lnk | AppTargetType::StoreAppAumid => Self::App,
        }
    }

    const fn cache_key(self) -> &'static str {
        match self {
            Self::App => "__fallback_app",
            Self::Folder => "__fallback_folder",
            Self::Url => "__fallback_url",
        }
    }
}

/// UV coordinates of a single `96x96` icon slot inside the GPU icon atlas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IconAtlasSlot {
    /// Normalized `[u0, v0, u1, v1]` UV bounds inside the `1024x1024` atlas.
    pub uv_rect: [f32; 4],
}

/// High-level icon draw command submitted to [`IconRenderPipeline::render_icons`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IconDraw {
    /// Bounding rectangle in surface-local physical pixels.
    pub rect: RectF32,
    /// Resolved GPU atlas UV slot.
    pub slot: IconAtlasSlot,
    /// Rounded-square clip radius in physical pixels.
    pub corner_radius: f32,
    /// Icon opacity (`0.0..=1.0`).
    pub opacity: f32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct IconFrameUniform {
    viewport_size: [f32; 2],
    _pad: [f32; 2],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct IconQuadInstance {
    rect: [f32; 4],
    uv_rect: [f32; 4],
    params: [f32; 4],
}

/// Bounded `1024x1024` GPU icon atlas and instanced `wgpu` DX12 renderer.
#[derive(Debug)]
pub struct IconRenderPipeline {
    texture: wgpu::Texture,
    _view: wgpu::TextureView,
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    slots: HashMap<String, IconAtlasSlot>,
    next_slot_idx: u32,
    fallback_app: IconAtlasSlot,
    fallback_folder: IconAtlasSlot,
    fallback_url: IconAtlasSlot,
}

impl IconRenderPipeline {
    /// Creates a new [`IconRenderPipeline`] targeting `surface_format` and pre-populates
    /// the 3 procedural fallback icons (`App`, `Folder`, `Url`).
    #[must_use]
    pub fn new(ctx: &RenderContext, surface_format: wgpu::TextureFormat) -> Self {
        let device = ctx.device();
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("glassdesk-icon-atlas"),
            size: wgpu::Extent3d {
                width: ICON_ATLAS_SIZE_PX,
                height: ICON_ATLAS_SIZE_PX,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8UnormSrgb,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("glassdesk-icon-atlas-shader"),
            source: wgpu::ShaderSource::Wgsl(ICON_ATLAS_WGSL.into()),
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("glassdesk-icon-atlas-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("glassdesk-icon-atlas-bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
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
            label: Some("glassdesk-icon-atlas-pl"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });

        let instance_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<IconQuadInstance>() as wgpu::BufferAddress,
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
            label: Some("glassdesk-icon-atlas-pipeline"),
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

        let mut this = Self {
            texture,
            _view: view,
            pipeline,
            bind_group_layout,
            sampler,
            slots: HashMap::new(),
            next_slot_idx: 0,
            fallback_app: IconAtlasSlot { uv_rect: [0.0; 4] },
            fallback_folder: IconAtlasSlot { uv_rect: [0.0; 4] },
            fallback_url: IconAtlasSlot { uv_rect: [0.0; 4] },
        };

        // Pre-populate the 3 procedural fallback badges in slots 0, 1, 2.
        let app_px = generate_procedural_badge([56, 130, 246], [99, 102, 241]);
        let folder_px = generate_procedural_badge([245, 179, 52], [217, 119, 6]);
        let url_px = generate_procedural_badge([16, 185, 129], [14, 165, 233]);

        this.fallback_app = this
            .upload_slot(ctx, IconFallbackKind::App.cache_key(), &app_px)
            .unwrap_or(IconAtlasSlot { uv_rect: [0.0; 4] });
        this.fallback_folder = this
            .upload_slot(ctx, IconFallbackKind::Folder.cache_key(), &folder_px)
            .unwrap_or(IconAtlasSlot { uv_rect: [0.0; 4] });
        this.fallback_url = this
            .upload_slot(ctx, IconFallbackKind::Url.cache_key(), &url_px)
            .unwrap_or(IconAtlasSlot { uv_rect: [0.0; 4] });

        this
    }

    /// Returns the number of icon slots currently occupied in the GPU atlas (including 3 fallbacks).
    #[must_use]
    pub fn slots_used(&self) -> usize {
        self.slots.len()
    }

    /// Returns the GPU VRAM footprint in bytes of the `512x512` `Rgba8UnormSrgb` icon atlas (`1_048_576`).
    #[must_use]
    pub const fn atlas_vram_bytes(&self) -> usize {
        (ICON_ATLAS_SIZE_PX as usize) * (ICON_ATLAS_SIZE_PX as usize) * 4
    }

    /// Returns the pre-populated procedural fallback [`IconAtlasSlot`] for `kind`.
    #[must_use]
    pub const fn fallback_slot(&self, kind: IconFallbackKind) -> IconAtlasSlot {
        match kind {
            IconFallbackKind::App => self.fallback_app,
            IconFallbackKind::Folder => self.fallback_folder,
            IconFallbackKind::Url => self.fallback_url,
        }
    }

    /// Ensures the icon for `key` is resident in the GPU atlas, loading and downscaling `png_path`
    /// to `96x96` on first use (immediately dropping CPU buffers) or falling back cleanly to a
    /// procedural badge if `png_path` is absent, unreadable, or the atlas is full.
    pub fn ensure_icon_loaded(
        &mut self,
        ctx: &RenderContext,
        key: &str,
        png_path: Option<&Path>,
        fallback_kind: IconFallbackKind,
    ) -> IconAtlasSlot {
        if let Some(&slot) = self.slots.get(key) {
            return slot;
        }

        let Some(path) = png_path else {
            return self.fallback_slot(fallback_kind);
        };

        let decoded = ImageReader::open(path)
            .ok()
            .and_then(|r| r.with_guessed_format().ok())
            .and_then(|r| r.decode().ok());

        let Some(img) = decoded else {
            tracing::debug!(path = %path.display(), "falling back to procedural badge for icon");
            return self.fallback_slot(fallback_kind);
        };

        let resized = img
            .resize_exact(ICON_SLOT_SIZE_PX, ICON_SLOT_SIZE_PX, FilterType::Triangle)
            .to_rgba8();
        let slot = self
            .upload_slot(ctx, key, resized.as_raw())
            .unwrap_or_else(|| self.fallback_slot(fallback_kind));
        drop(resized);
        drop(img);
        slot
    }

    /// Renders all `draws` on top of `target_view` (`LoadOp::Load`, Pre-Multiplied Alpha).
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if `viewport_size` has non-positive dimensions.
    pub fn render_icons(
        &self,
        ctx: &RenderContext,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
        viewport_size: [f32; 2],
        draws: &[IconDraw],
    ) -> Result<(), DomainError> {
        if viewport_size[0] <= 0.0 || viewport_size[1] <= 0.0 {
            return Err(DomainError::Validation(
                "IconRenderPipeline viewport_size must be strictly positive".into(),
            ));
        }
        if draws.is_empty() {
            return Ok(());
        }

        let device = ctx.device();
        let frame_uniform = IconFrameUniform {
            viewport_size,
            _pad: [0.0, 0.0],
        };
        let uniform_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("glassdesk-icon-frame-uniform"),
            contents: bytemuck::bytes_of(&frame_uniform),
            usage: wgpu::BufferUsages::UNIFORM,
        });

        let instances: Vec<IconQuadInstance> = draws
            .iter()
            .map(|d| IconQuadInstance {
                rect: [d.rect.x, d.rect.y, d.rect.width, d.rect.height],
                uv_rect: d.slot.uv_rect,
                params: [d.corner_radius, d.opacity, 0.0, 0.0],
            })
            .collect();

        let instance_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("glassdesk-icon-instances"),
            contents: bytemuck::cast_slice(&instances),
            usage: wgpu::BufferUsages::VERTEX,
        });

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("glassdesk-icon-atlas-bg"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&self._view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });

        let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("glassdesk-icon-render-pass"),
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
        rpass.set_pipeline(&self.pipeline);
        rpass.set_bind_group(0, &bind_group, &[]);
        rpass.set_vertex_buffer(0, instance_buf.slice(..));
        rpass.draw(0..6, 0..instances.len() as u32);

        Ok(())
    }

    fn upload_slot(
        &mut self,
        ctx: &RenderContext,
        key: &str,
        rgba96: &[u8],
    ) -> Option<IconAtlasSlot> {
        if (self.next_slot_idx as usize) >= MAX_ICON_SLOTS {
            return None;
        }
        let expected_bytes = (ICON_SLOT_SIZE_PX * ICON_SLOT_SIZE_PX * 4) as usize;
        if rgba96.len() != expected_bytes {
            return None;
        }

        let idx = self.next_slot_idx;
        self.next_slot_idx += 1;

        let col = idx % ICON_SLOTS_PER_ROW;
        let row = idx / ICON_SLOTS_PER_ROW;
        let x = col * ICON_SLOT_STRIDE_PX + 2;
        let y = row * ICON_SLOT_STRIDE_PX + 2;

        ctx.queue().write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            rgba96,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(ICON_SLOT_SIZE_PX * 4),
                rows_per_image: Some(ICON_SLOT_SIZE_PX),
            },
            wgpu::Extent3d {
                width: ICON_SLOT_SIZE_PX,
                height: ICON_SLOT_SIZE_PX,
                depth_or_array_layers: 1,
            },
        );

        let inv = 1.0 / ICON_ATLAS_SIZE_PX as f32;
        let slot = IconAtlasSlot {
            uv_rect: [
                x as f32 * inv,
                y as f32 * inv,
                (x + ICON_SLOT_SIZE_PX) as f32 * inv,
                (y + ICON_SLOT_SIZE_PX) as f32 * inv,
            ],
        };
        self.slots.insert(key.to_string(), slot);
        Some(slot)
    }
}

fn generate_procedural_badge(top_rgb: [u8; 3], bottom_rgb: [u8; 3]) -> Vec<u8> {
    let size = ICON_SLOT_SIZE_PX as usize;
    let mut buf = Vec::with_capacity(size * size * 4);
    for y in 0..size {
        let t = y as f32 / (size.saturating_sub(1)) as f32;
        let r = (f32::from(top_rgb[0]) * (1.0 - t) + f32::from(bottom_rgb[0]) * t) as u8;
        let g = (f32::from(top_rgb[1]) * (1.0 - t) + f32::from(bottom_rgb[1]) * t) as u8;
        let b = (f32::from(top_rgb[2]) * (1.0 - t) + f32::from(bottom_rgb[2]) * t) as u8;
        for x in 0..size {
            // Subtle inner white ring highlight for crisp visual identity.
            let dx = x as f32 - size as f32 * 0.5;
            let dy = y as f32 - size as f32 * 0.5;
            let dist = (dx * dx + dy * dy).sqrt();
            if (dist - size as f32 * 0.24).abs() < 3.0 {
                buf.extend_from_slice(&[255, 255, 255, 240]);
            } else {
                buf.extend_from_slice(&[r, g, b, 255]);
            }
        }
    }
    buf
}
