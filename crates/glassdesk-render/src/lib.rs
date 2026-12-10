//! Liquid Glass `wgpu` DirectX 12 + DirectComposition renderer for GlassDesk.
//!
//! Strictly compiled with `wgpu` `dx12` and `wgsl` features only (no Vulkan, OpenGL, or Metal).

use glassdesk_core::DomainError;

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
