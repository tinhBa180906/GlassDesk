//! Liquid Glass theme configuration domain model (`GLASS_THEME_CONFIG`).

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::DomainError;

/// Maximum allowed character length for a theme name.
pub const MAX_THEME_NAME_LEN: usize = 64;

/// Liquid Glass visual material configuration (`GLASS_THEME_CONFIG`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GlassThemeConfig {
    /// Unique identifier for this theme preset.
    pub theme_id: Uuid,
    /// User-visible theme name (1..=64 characters).
    pub theme_name: String,
    /// Dual-Kawase blur radius in pixels (`0.0..=40.0`).
    pub blur_radius: f32,
    /// Glass surface base opacity (`0.05..=0.95`).
    pub opacity: f32,
    /// Edge refraction distortion strength (`0.0..=1.0`).
    pub refraction_strength: f32,
    /// Specular rim highlight intensity (`0.0..=1.0`).
    pub specular_intensity: f32,
    /// Corner squircle radius in pixels (`0..=64`).
    pub corner_radius_px: u16,
    /// Tint color encoded as `#RRGGBBAA`.
    pub tint_rgba: String,
    /// Whether WCAG AA adaptive contrast adjustment is enabled.
    pub adaptive_contrast: bool,
}

impl GlassThemeConfig {
    /// Constructs a new Liquid Glass default preset with realistic visual parameters.
    #[must_use]
    pub fn default_liquid_glass() -> Self {
        Self {
            theme_id: Uuid::new_v4(),
            theme_name: "Liquid Glass".to_string(),
            blur_radius: 20.0,
            opacity: 0.25,
            refraction_strength: 0.35,
            specular_intensity: 0.65,
            corner_radius_px: 20,
            tint_rgba: "#FFFFFF28".to_string(),
            adaptive_contrast: true,
        }
    }

    /// Validates all ERD v2.1 domain invariants for this theme configuration.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if any field falls outside its permitted range or format.
    pub fn validate(&self) -> Result<(), DomainError> {
        let trimmed = self.theme_name.trim();
        if trimmed.is_empty() || trimmed.chars().count() > MAX_THEME_NAME_LEN {
            return Err(DomainError::Validation(format!(
                "theme_name must be non-empty and at most {MAX_THEME_NAME_LEN} characters"
            )));
        }

        if !self.blur_radius.is_finite() || !(0.0..=40.0).contains(&self.blur_radius) {
            return Err(DomainError::Validation(
                "blur_radius must be finite and within 0.0..=40.0".into(),
            ));
        }

        if !self.opacity.is_finite() || !(0.05..=0.95).contains(&self.opacity) {
            return Err(DomainError::Validation(
                "opacity must be finite and within 0.05..=0.95".into(),
            ));
        }

        if !self.refraction_strength.is_finite() || !(0.0..=1.0).contains(&self.refraction_strength)
        {
            return Err(DomainError::Validation(
                "refraction_strength must be finite and within 0.0..=1.0".into(),
            ));
        }

        if !self.specular_intensity.is_finite() || !(0.0..=1.0).contains(&self.specular_intensity) {
            return Err(DomainError::Validation(
                "specular_intensity must be finite and within 0.0..=1.0".into(),
            ));
        }

        if self.corner_radius_px > 64 {
            return Err(DomainError::Validation(
                "corner_radius_px must be within 0..=64".into(),
            ));
        }

        if !is_valid_hex_rgba(&self.tint_rgba) {
            return Err(DomainError::Validation(
                "tint_rgba must match #RRGGBBAA hex format".into(),
            ));
        }

        Ok(())
    }
}

/// Validates that a string is strictly `#RRGGBBAA` (9 ASCII bytes: `#` + 8 hex digits).
#[must_use]
pub(crate) fn is_valid_hex_rgba(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 9 && bytes[0] == b'#' && bytes[1..].iter().all(u8::is_ascii_hexdigit)
}

/// Validates that a string is either `#RRGGBB` or `#RRGGBBAA`.
#[must_use]
pub(crate) fn is_valid_hex_color(value: &str) -> bool {
    let bytes = value.as_bytes();
    (bytes.len() == 7 || bytes.len() == 9)
        && bytes[0] == b'#'
        && bytes[1..].iter().all(u8::is_ascii_hexdigit)
}
