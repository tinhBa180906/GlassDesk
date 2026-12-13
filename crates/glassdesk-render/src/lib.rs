//! Liquid Glass `wgpu` DirectX 12 + DirectComposition renderer for GlassDesk.
//!
//! Strictly compiled with `wgpu` `dx12` and `wgsl` features only (no Vulkan, OpenGL, or Metal).
//! Per `ADR-002` and the 5-crate DAG, this crate depends ONLY on `glassdesk-core` within the
//! workspace and isolates its sole `unsafe` surface bridge inside [`context`].

pub mod context;
pub mod glass_pipeline;
pub mod icon_atlas;
pub mod kawase;
pub mod modal_scene;
pub mod scene;
pub mod shape_pipeline;
pub mod spring;
pub mod text;
pub mod wallpaper_tex;

use glassdesk_core::DomainError;

pub use context::{CompositionSurface, RenderAdapterInfo, RenderContext};
pub use glass_pipeline::{
    GlassCardDraw, GlassCardInstance, GlassFrameUniform, LIQUID_GLASS_WGSL, LiquidGlassPipeline,
    parse_hex_rgba,
};
pub use icon_atlas::{
    ICON_ATLAS_SIZE_PX, ICON_ATLAS_WGSL, ICON_SLOT_SIZE_PX, IconAtlasSlot, IconDraw,
    IconFallbackKind, IconRenderPipeline, MAX_ICON_SLOTS,
};
pub use kawase::{
    DualKawaseBlurPipeline, KAWASE_DOWNSAMPLE_WGSL, KAWASE_UPSAMPLE_WGSL, KawaseBlurParams,
    KawaseLevel, KawaseUniform, MAX_KAWASE_PASSES, compute_pyramid_levels,
};
pub use modal_scene::{
    BuiltModalScene, ModalHitEntry, ModalHitTarget, ModalTextInputMode, ModalTextOverlay,
    build_expanded_group_modal_scene, compute_expanded_modal_rect, hit_test_modal_scene,
    modal_grid_dims,
};
pub use scene::{
    BuiltDesktopScene, SceneHitEntry, SceneHitTarget, SceneIconDraw, build_desktop_scene,
    hit_test_scene,
};
pub use shape_pipeline::{
    ShapeFrameUniform, ShapeRenderPipeline, VECTOR_SHAPE_WGSL, VectorShapeDraw, VectorShapeInstance,
};
pub use spring::{SpringConfig, SpringRect, SpringValue};
pub use text::{TEXT_GLYPH_WGSL, TextLabelSpec, TextRenderEngine};
pub use wallpaper_tex::{
    BACKDROP_BLIT_WGSL, BACKDROP_TEXTURE_FORMAT, BackdropTexture, WallpaperFitMode,
    WallpaperSource, WallpaperUvTransform, compute_wallpaper_uv_transform,
};

/// Returns a static summary of the active `wgpu` rendering backend configuration.
#[must_use]
pub const fn backend_summary() -> &'static str {
    "wgpu DX12 + WGSL (Vulkan/GLES/Metal disabled)"
}

/// Validates that the DirectX 12 backend bitflag is available in `wgpu`.
///
/// # Errors
/// Returns [`DomainError::Platform`] if the DX12 backend mask is unexpectedly empty.
pub fn verify_dx12_backend_mask() -> Result<wgpu::Backends, DomainError> {
    let backends = wgpu::Backends::DX12;
    if backends.is_empty() {
        return Err(DomainError::Platform(
            "wgpu DX12 backend mask is empty".into(),
        ));
    }
    Ok(backends)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn dx12_backend_mask_is_configured() {
        let mask = verify_dx12_backend_mask().expect("DX12 backend mask should be non-empty");
        assert!(mask.contains(wgpu::Backends::DX12));
        assert!(backend_summary().contains("DX12"));
    }
}
