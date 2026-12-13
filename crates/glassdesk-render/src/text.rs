//! Vietnamese diacritic & Emoji text rendering engine powered by `cosmic-text` + `wgpu` DX12.
//!
//! 100% Safe Rust. Uses Windows system fonts (`Segoe UI Variable` / `Segoe UI` + automatic
//! Emoji/Unicode fallback) without bundling font files.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use bytemuck::{Pod, Zeroable};
use cosmic_text::{
    Attrs, Buffer, CacheKey, Family, FontSystem, Metrics, Shaping, SwashCache, SwashContent,
    Weight, Wrap,
};
use glassdesk_core::{DomainError, RectF32};
use wgpu::util::DeviceExt;

use crate::context::RenderContext;

/// Embedded WGSL source for the instanced glyph-atlas text shader.
pub const TEXT_GLYPH_WGSL: &str = include_str!("../../../assets/shaders/text_glyph.wgsl");

/// Square texture atlas dimension in pixels (`1024x1024` RGBA8 = 4 MB VRAM).
const ATLAS_SIZE: u32 = 1024;

/// 1-pixel border padding around each packed glyph to prevent bilinear bleeding.
const ATLAS_PAD: u32 = 1;

/// High-level label specification rendered by [`TextRenderEngine`].
#[derive(Debug, Clone, PartialEq)]
pub struct TextLabelSpec {
    /// UTF-8 text content (supports full Vietnamese diacritics and Emoji).
    pub text: String,
    /// Bounding rectangle `[x, y, width, height]` in surface-local physical pixels.
    pub bounds: RectF32,
    /// Font size in physical pixels.
    pub font_size_px: f32,
    /// Line height in physical pixels.
    pub line_height_px: f32,
    /// Foreground RGBA color (`0..=255`).
    pub color_rgba: [u8; 4],
    /// Whether to request semibold/bold font weight.
    pub bold: bool,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct TextFrameUniform {
    viewport_size: [f32; 2],
    _pad: [f32; 2],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct GlyphInstance {
    rect: [f32; 4],
    uv_rect: [f32; 4],
    color_rgba: [f32; 4],
    is_color_glyph: f32,
    _pad: [f32; 3],
}

#[derive(Debug, Clone, Copy)]
struct AtlasEntry {
    uv_rect: [f32; 4],
    width: u32,
    height: u32,
    left: i32,
    top: i32,
    is_color: bool,
}

struct ShelfAtlas {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    cursor_x: u32,
    cursor_y: u32,
    row_height: u32,
    entries: HashMap<CacheKey, AtlasEntry>,
}

impl ShelfAtlas {
    fn new(device: &wgpu::Device) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("glassdesk-text-glyph-atlas"),
            size: wgpu::Extent3d {
                width: ATLAS_SIZE,
                height: ATLAS_SIZE,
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
        Self {
            texture,
            view,
            cursor_x: ATLAS_PAD,
            cursor_y: ATLAS_PAD,
            row_height: 0,
            entries: HashMap::new(),
        }
    }

    fn reset(&mut self) {
        self.cursor_x = ATLAS_PAD;
        self.cursor_y = ATLAS_PAD;
        self.row_height = 0;
        self.entries.clear();
    }

    fn get_or_insert(
        &mut self,
        queue: &wgpu::Queue,
        font_system: &mut FontSystem,
        swash_cache: &mut SwashCache,
        cache_key: CacheKey,
    ) -> Option<AtlasEntry> {
        if let Some(&entry) = self.entries.get(&cache_key) {
            return Some(entry);
        }

        let image = swash_cache.get_image(font_system, cache_key).as_ref()?;
        let width = image.placement.width;
        let height = image.placement.height;
        if width == 0
            || height == 0
            || width + ATLAS_PAD * 2 > ATLAS_SIZE
            || height + ATLAS_PAD * 2 > ATLAS_SIZE
        {
            return None;
        }

        if self.cursor_x + width + ATLAS_PAD > ATLAS_SIZE {
            self.cursor_x = ATLAS_PAD;
            self.cursor_y += self.row_height + ATLAS_PAD;
            self.row_height = 0;
        }
        if self.cursor_y + height + ATLAS_PAD > ATLAS_SIZE {
            // Atlas full: reset shelf packing to keep glyph VRAM strictly bounded.
            self.reset();
        }

        let x = self.cursor_x;
        let y = self.cursor_y;
        self.cursor_x += width + ATLAS_PAD;
        self.row_height = self.row_height.max(height);

        let (rgba_data, is_color) = match image.content {
            SwashContent::Mask => {
                let mut buf = Vec::with_capacity((width * height * 4) as usize);
                for &alpha in &image.data {
                    buf.extend_from_slice(&[255, 255, 255, alpha]);
                }
                (buf, false)
            }
            SwashContent::Color => (image.data.clone(), true),
            SwashContent::SubpixelMask => {
                let mut buf = Vec::with_capacity((width * height * 4) as usize);
                for chunk in image.data.chunks_exact(3) {
                    let avg = ((u16::from(chunk[0]) + u16::from(chunk[1]) + u16::from(chunk[2]))
                        / 3) as u8;
                    buf.extend_from_slice(&[255, 255, 255, avg]);
                }
                (buf, false)
            }
        };

        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            &rgba_data,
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

        let inv = 1.0 / ATLAS_SIZE as f32;
        let entry = AtlasEntry {
            uv_rect: [
                x as f32 * inv,
                y as f32 * inv,
                (x + width) as f32 * inv,
                (y + height) as f32 * inv,
            ],
            width,
            height,
            left: image.placement.left,
            top: image.placement.top,
            is_color,
        };
        self.entries.insert(cache_key, entry);
        Some(entry)
    }
}

/// Returns the ordered list of targeted Windows UI font files to load (`TD-03`) instead of
/// scanning the entire system `Fonts` directory.
#[must_use]
pub fn candidate_windows_ui_font_paths(fonts_dir: &Path) -> Vec<PathBuf> {
    [
        "SegUIVar.ttf",
        "segoeui.ttf",
        "segoeuib.ttf",
        "segoeuisb.ttf",
        "seguisym.ttf",
    ]
    .into_iter()
    .map(|file_name| fonts_dir.join(file_name))
    .collect()
}

/// System-font Vietnamese & Emoji text rendering engine compositing on top of Liquid Glass cards.
pub struct TextRenderEngine {
    font_system: FontSystem,
    swash_cache: SwashCache,
    atlas: ShelfAtlas,
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    preferred_family: String,
    uses_targeted_db: bool,
    last_rendered_glyphs: usize,
}

impl TextRenderEngine {
    /// Initializes the text engine using targeted Windows UI fonts (`SegUIVar.ttf` / `segoeui.ttf`)
    /// to avoid scanning hundreds of unused system fonts (`TD-03`), falling back to
    /// `FontSystem::new()` only if no targeted font files exist.
    #[must_use]
    pub fn new(ctx: &RenderContext, surface_format: wgpu::TextureFormat) -> Self {
        let windir = std::env::var_os("WINDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let fonts_dir = windir.join("Fonts");
        let mut db = cosmic_text::fontdb::Database::new();
        for path in candidate_windows_ui_font_paths(&fonts_dir) {
            if path.is_file() {
                let _ = db.load_font_file(&path);
            }
        }
        let uses_targeted_db = db.faces().count() > 0;
        let font_system = if uses_targeted_db {
            let has_var = db.faces().any(|f| {
                f.families
                    .iter()
                    .any(|(name, _)| name == "Segoe UI Variable")
            });
            db.set_sans_serif_family(if has_var {
                "Segoe UI Variable"
            } else {
                "Segoe UI"
            });
            FontSystem::new_with_locale_and_db("vi-VN".to_string(), db)
        } else {
            FontSystem::new()
        };
        let preferred_family = detect_preferred_windows_family(&font_system);
        let swash_cache = SwashCache::new();
        let device = ctx.device();
        let atlas = ShelfAtlas::new(device);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("glassdesk-text-glyph-shader"),
            source: wgpu::ShaderSource::Wgsl(TEXT_GLYPH_WGSL.into()),
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("glassdesk-text-atlas-sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("glassdesk-text-bgl"),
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
            label: Some("glassdesk-text-pl"),
            bind_group_layouts: &[&bind_group_layout],
            push_constant_ranges: &[],
        });

        let instance_layout = wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<GlyphInstance>() as wgpu::BufferAddress,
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
                wgpu::VertexAttribute {
                    offset: 48,
                    shader_location: 3,
                    format: wgpu::VertexFormat::Float32,
                },
            ],
        };

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("glassdesk-text-pipeline"),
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
            font_system,
            swash_cache,
            atlas,
            pipeline,
            bind_group_layout,
            sampler,
            preferred_family,
            uses_targeted_db,
            last_rendered_glyphs: 0,
        }
    }

    /// Returns the resolved primary Windows system font family name.
    #[must_use]
    pub fn preferred_family(&self) -> &str {
        &self.preferred_family
    }

    /// Returns the total number of loaded font faces in `fontdb` (`<= 32` under targeted loading).
    #[must_use]
    pub fn loaded_font_face_count(&self) -> usize {
        self.font_system.db().faces().count()
    }

    /// Returns `true` when initialized from the targeted Windows UI font list (`TD-03`).
    #[must_use]
    pub const fn uses_targeted_font_db(&self) -> bool {
        self.uses_targeted_db
    }

    /// Trims cached glyph atlas entries to reclaim space after transient modals or panels close.
    pub fn trim_atlas(&mut self) {
        self.atlas.reset();
    }

    /// Returns the number of glyphs rasterized and submitted in the most recent render call.
    #[must_use]
    pub const fn last_rendered_glyphs(&self) -> usize {
        self.last_rendered_glyphs
    }

    /// Shapes, rasterizes, uploads, and composites all `labels` on top of `target_view` (`LoadOp::Load`).
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if `viewport_width == 0 || viewport_height == 0`.
    pub fn prepare_and_render(
        &mut self,
        ctx: &RenderContext,
        encoder: &mut wgpu::CommandEncoder,
        target_view: &wgpu::TextureView,
        viewport_width: u32,
        viewport_height: u32,
        labels: &[TextLabelSpec],
    ) -> Result<(), DomainError> {
        if viewport_width == 0 || viewport_height == 0 {
            return Err(DomainError::Validation(
                "TextRenderEngine viewport dimensions must be at least 1".into(),
            ));
        }

        let mut instances: Vec<GlyphInstance> = Vec::new();
        let family_name = self.preferred_family.clone();

        for label in labels {
            if label.text.is_empty() || label.font_size_px <= 0.0 || label.line_height_px <= 0.0 {
                continue;
            }

            let metrics = Metrics::new(label.font_size_px, label.line_height_px);
            let mut buffer = Buffer::new(&mut self.font_system, metrics);
            buffer.set_wrap(&mut self.font_system, Wrap::WordOrGlyph);
            buffer.set_size(
                &mut self.font_system,
                Some(label.bounds.width.max(1.0)),
                Some(label.bounds.height.max(1.0)),
            );

            let attrs = Attrs::new()
                .family(Family::Name(&family_name))
                .weight(if label.bold {
                    Weight::SEMIBOLD
                } else {
                    Weight::NORMAL
                });
            buffer.set_text(
                &mut self.font_system,
                &label.text,
                &attrs,
                Shaping::Advanced,
            );
            buffer.shape_until_scroll(&mut self.font_system, false);

            let color_norm = [
                f32::from(label.color_rgba[0]) / 255.0,
                f32::from(label.color_rgba[1]) / 255.0,
                f32::from(label.color_rgba[2]) / 255.0,
                f32::from(label.color_rgba[3]) / 255.0,
            ];

            for run in buffer.layout_runs() {
                for glyph in run.glyphs {
                    let physical = glyph.physical((label.bounds.x, label.bounds.y), 1.0);
                    if let Some(entry) = self.atlas.get_or_insert(
                        ctx.queue(),
                        &mut self.font_system,
                        &mut self.swash_cache,
                        physical.cache_key,
                    ) {
                        let gx = physical.x as f32 + entry.left as f32;
                        let gy = run.line_y + physical.y as f32 - entry.top as f32;
                        instances.push(GlyphInstance {
                            rect: [gx, gy, entry.width as f32, entry.height as f32],
                            uv_rect: entry.uv_rect,
                            color_rgba: color_norm,
                            is_color_glyph: if entry.is_color { 1.0 } else { 0.0 },
                            _pad: [0.0; 3],
                        });
                    }
                }
            }
        }

        self.last_rendered_glyphs = instances.len();
        if instances.is_empty() {
            return Ok(());
        }

        let device = ctx.device();
        let frame_uniform = TextFrameUniform {
            viewport_size: [viewport_width as f32, viewport_height as f32],
            _pad: [0.0, 0.0],
        };
        let uniform_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("glassdesk-text-frame-uniform"),
            contents: bytemuck::bytes_of(&frame_uniform),
            usage: wgpu::BufferUsages::UNIFORM,
        });
        let instance_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("glassdesk-text-glyph-instances"),
            contents: bytemuck::cast_slice(&instances),
            usage: wgpu::BufferUsages::VERTEX,
        });

        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("glassdesk-text-bg"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&self.atlas.view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });

        let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("glassdesk-text-render-pass"),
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
}

fn detect_preferred_windows_family(font_system: &FontSystem) -> String {
    let db = font_system.db();
    for candidate in ["Segoe UI Variable", "Segoe UI", "Arial"] {
        if db
            .faces()
            .any(|face| face.families.iter().any(|(name, _)| name == candidate))
        {
            return candidate.to_string();
        }
    }
    "sans-serif".to_string()
}
