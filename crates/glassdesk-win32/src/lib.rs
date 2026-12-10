//! Windows Desktop Shell, COM, and OS integration boundary for GlassDesk.
//!
//! All `unsafe` Win32/COM calls live exclusively inside this crate and must carry
//! `// SAFETY:` documentation explaining invariants.

use glassdesk_core::DomainError;

/// Placeholder recovery entry point for restoring native desktop icons (`SysListView32`).
///
/// The full Win32 `Progman`/`WorkerW`/`SysListView32` implementation will be added in M1/M4.
///
/// # Errors
/// Returns [`DomainError::Platform`] if Windows shell recovery fails in future milestones.
pub fn restore_native_desktop_icons_stub() -> Result<(), DomainError> {
    // Reference windows::Win32::Foundation::S_OK to confirm Windows crate linkage in WP-0.1.
    let status = windows::Win32::Foundation::S_OK;
    if status.is_ok() {
        tracing::info!("restore_native_desktop_icons_stub invoked (no-op in WP-0.1)");
        Ok(())
    } else {
        Err(DomainError::Platform(
            "unexpected non-OK status in desktop icon restore stub".into(),
        ))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn restore_stub_succeeds() {
        restore_native_desktop_icons_stub().expect("stub should return Ok");
    }
}
