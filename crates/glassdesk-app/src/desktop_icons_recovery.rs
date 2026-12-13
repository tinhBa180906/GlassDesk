//! 3-layer crash-safe recovery for native Windows desktop icons (`SysListView32`, `WP-5.2`).
//!
//! 100% Safe Rust. Implements:
//! 1. Layer 1: RAII `Drop` restoration inside [`DesktopIconsSessionManager`].
//! 2. Layer 2: Global `AtomicBool`-guarded panic hook ([`install_desktop_icons_panic_hook`]).
//! 3. Layer 3: Persistent marker file (`native_icons_hidden.marker`) + startup stale-marker
//!    reconciliation + `--restore-desktop-icons` CLI recovery.

use std::fs;
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, Once, OnceLock};

use glassdesk_core::DomainError;
use glassdesk_win32::{
    DesktopIconsRestoreReport, NativeDesktopIconsGuard, restore_native_desktop_icons,
};

/// Persistent marker file written while GlassDesk is hiding native Windows desktop icons.
pub const NATIVE_ICONS_MARKER_FILENAME: &str = "native_icons_hidden.marker";

static PANIC_RESTORE_ARMED: AtomicBool = AtomicBool::new(false);
static PANIC_MARKER_PATH: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
static PANIC_HOOK_ONCE: Once = Once::new();

/// Returns the full path to `native_icons_hidden.marker` inside `app_data_dir`.
#[must_use]
pub fn native_icons_marker_path(app_data_dir: &Path) -> PathBuf {
    app_data_dir.join(NATIVE_ICONS_MARKER_FILENAME)
}

/// Writes `native_icons_hidden.marker` containing the owning `pid`.
///
/// # Errors
/// Returns [`DomainError::Io`] if creating the parent directory or writing the marker fails.
pub fn write_native_icons_hidden_marker(marker_path: &Path, pid: u32) -> Result<(), DomainError> {
    if let Some(parent) = marker_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let body = format!("pid={pid}\nhidden_by=glassdesk\n");
    fs::write(marker_path, body)?;
    Ok(())
}

/// Removes `native_icons_hidden.marker` if present, returning `Ok(true)` when removed.
///
/// # Errors
/// Returns [`DomainError::Io`] if deletion fails for a reason other than `NotFound`.
pub fn clear_native_icons_hidden_marker(marker_path: &Path) -> Result<bool, DomainError> {
    match fs::remove_file(marker_path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(DomainError::Io(err)),
    }
}

/// Returns `true` if `native_icons_hidden.marker` currently exists on disk.
#[must_use]
pub fn has_stale_native_icons_marker(marker_path: &Path) -> bool {
    marker_path.is_file()
}

/// Installs the Layer-2 panic hook that restores `SysListView32` and clears `marker_path`
/// if a panic occurs while `PANIC_RESTORE_ARMED` is `true`.
pub fn install_desktop_icons_panic_hook(marker_path: PathBuf) {
    let slot = PANIC_MARKER_PATH.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = slot.lock() {
        *guard = Some(marker_path);
    }

    PANIC_HOOK_ONCE.call_once(|| {
        let prev_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info: &PanicHookInfo<'_>| {
            if PANIC_RESTORE_ARMED.swap(false, Ordering::SeqCst) {
                let _ = restore_native_desktop_icons();
                if let Some(cell) = PANIC_MARKER_PATH.get()
                    && let Ok(guard) = cell.lock()
                    && let Some(ref path) = *guard
                {
                    let _ = clear_native_icons_hidden_marker(path);
                }
            }
            prev_hook(info);
        }));
    });
}

/// Abstraction over Win32 `SysListView32` hide/restore for deterministic offline unit testing.
pub trait DesktopIconsBackend {
    /// Hides native desktop icons ONLY if currently visible, returning `true` if hidden.
    ///
    /// # Errors
    /// Returns [`DomainError`] if Win32 inspection fails.
    fn hide_if_currently_visible(&mut self) -> Result<bool, DomainError>;

    /// Restores native desktop icons idempotently (`ShowWindow(SW_SHOW)`).
    ///
    /// # Errors
    /// Returns [`DomainError`] if Win32 inspection fails.
    fn restore_native_desktop_icons(&mut self) -> Result<DesktopIconsRestoreReport, DomainError>;
}

/// Production Win32 `SysListView32` backend backed by [`NativeDesktopIconsGuard`].
#[derive(Debug, Default)]
pub struct Win32DesktopIconsBackend {
    guard: NativeDesktopIconsGuard,
}

impl DesktopIconsBackend for Win32DesktopIconsBackend {
    fn hide_if_currently_visible(&mut self) -> Result<bool, DomainError> {
        self.guard.hide_if_currently_visible()
    }

    fn restore_native_desktop_icons(&mut self) -> Result<DesktopIconsRestoreReport, DomainError> {
        let _ = self.guard.restore_if_hidden_by_guard()?;
        restore_native_desktop_icons()
    }
}

/// Coordinates 3-layer crash-safe native desktop icon hiding & restoration across a session.
#[derive(Debug)]
pub struct DesktopIconsSessionManager<B: DesktopIconsBackend> {
    backend: B,
    marker_path: PathBuf,
    hidden_by_glassdesk: bool,
    arm_global_panic_hook: bool,
}

impl<B: DesktopIconsBackend> DesktopIconsSessionManager<B> {
    /// Creates a new [`DesktopIconsSessionManager`].
    #[must_use]
    pub const fn new(backend: B, marker_path: PathBuf, arm_global_panic_hook: bool) -> Self {
        Self {
            backend,
            marker_path,
            hidden_by_glassdesk: false,
            arm_global_panic_hook,
        }
    }

    /// Checks for a stale `native_icons_hidden.marker` left by a crashed/killed session;
    /// if present, immediately restores `SysListView32` and deletes the stale marker.
    ///
    /// # Errors
    /// Returns [`DomainError`] if restoration or marker cleanup fails.
    pub fn reconcile_stale_marker_on_startup(&mut self) -> Result<bool, DomainError> {
        if !has_stale_native_icons_marker(&self.marker_path) {
            return Ok(false);
        }
        let _ = self.backend.restore_native_desktop_icons()?;
        let _ = clear_native_icons_hidden_marker(&self.marker_path)?;
        Ok(true)
    }

    /// Synchronizes live `SysListView32` visibility with `should_hide`.
    ///
    /// Respects pre-existing user-hidden desktop icons (never marks or forces visible on exit
    /// if icons were already hidden before GlassDesk hid them).
    ///
    /// # Errors
    /// Returns [`DomainError`] if Win32 hide/restore or marker I/O fails.
    pub fn set_hidden_requested(&mut self, should_hide: bool) -> Result<bool, DomainError> {
        if should_hide {
            if self.hidden_by_glassdesk {
                return Ok(true);
            }
            if self.backend.hide_if_currently_visible()? {
                write_native_icons_hidden_marker(&self.marker_path, std::process::id())?;
                self.hidden_by_glassdesk = true;
                if self.arm_global_panic_hook {
                    PANIC_RESTORE_ARMED.store(true, Ordering::SeqCst);
                }
                return Ok(true);
            }
            Ok(false)
        } else {
            if !self.hidden_by_glassdesk {
                return Ok(false);
            }
            let _ = self.backend.restore_native_desktop_icons()?;
            self.hidden_by_glassdesk = false;
            if self.arm_global_panic_hook {
                PANIC_RESTORE_ARMED.store(false, Ordering::SeqCst);
            }
            let _ = clear_native_icons_hidden_marker(&self.marker_path)?;
            Ok(true)
        }
    }

    /// Returns `true` if GlassDesk is currently hiding native desktop icons.
    #[cfg(test)]
    #[must_use]
    pub const fn is_hidden_by_glassdesk(&self) -> bool {
        self.hidden_by_glassdesk
    }
}

impl<B: DesktopIconsBackend> Drop for DesktopIconsSessionManager<B> {
    fn drop(&mut self) {
        let _ = self.set_hidden_requested(false);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use glassdesk_win32::DesktopIconsTopology;
    use uuid::Uuid;

    #[derive(Debug)]
    struct MockIconsBackend {
        visible: bool,
        hide_calls: u32,
        restore_calls: u32,
    }

    impl DesktopIconsBackend for MockIconsBackend {
        fn hide_if_currently_visible(&mut self) -> Result<bool, DomainError> {
            self.hide_calls += 1;
            if !self.visible {
                return Ok(false);
            }
            self.visible = false;
            Ok(true)
        }

        fn restore_native_desktop_icons(
            &mut self,
        ) -> Result<DesktopIconsRestoreReport, DomainError> {
            self.restore_calls += 1;
            let was = self.visible;
            self.visible = true;
            Ok(DesktopIconsRestoreReport {
                list_view_found: true,
                topology: Some(DesktopIconsTopology::ProgmanDirect),
                was_visible_before: was,
                visible_after: true,
            })
        }
    }

    #[test]
    fn normal_hide_creates_marker_and_drop_restores_icons_and_removes_marker() {
        let dir = std::env::temp_dir().join(format!("glassdesk_wp52_norm_{}", Uuid::new_v4()));
        let marker = native_icons_marker_path(&dir);
        let backend = MockIconsBackend {
            visible: true,
            hide_calls: 0,
            restore_calls: 0,
        };

        {
            let mut mgr = DesktopIconsSessionManager::new(backend, marker.clone(), false);
            assert!(mgr.set_hidden_requested(true).unwrap());
            assert!(mgr.is_hidden_by_glassdesk());
            assert!(has_stale_native_icons_marker(&marker));
        }

        assert!(!has_stale_native_icons_marker(&marker));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn respects_pre_existing_user_hidden_icons_without_forcing_visible_on_exit() {
        let dir = std::env::temp_dir().join(format!("glassdesk_wp52_user_{}", Uuid::new_v4()));
        let marker = native_icons_marker_path(&dir);
        let backend = MockIconsBackend {
            visible: false,
            hide_calls: 0,
            restore_calls: 0,
        };

        let mut mgr = DesktopIconsSessionManager::new(backend, marker.clone(), false);
        assert!(!mgr.set_hidden_requested(true).unwrap());
        assert!(!mgr.is_hidden_by_glassdesk());
        assert!(!has_stale_native_icons_marker(&marker));
        assert!(!mgr.set_hidden_requested(false).unwrap());
        assert_eq!(mgr.backend.restore_calls, 0);
        drop(mgr);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_crash_marker_reconciles_on_startup_and_overlay_hide_restores_temporarily() {
        let dir = std::env::temp_dir().join(format!("glassdesk_wp52_crash_{}", Uuid::new_v4()));
        let marker = native_icons_marker_path(&dir);
        write_native_icons_hidden_marker(&marker, 99999).unwrap();

        let backend = MockIconsBackend {
            visible: false,
            hide_calls: 0,
            restore_calls: 0,
        };
        let mut mgr = DesktopIconsSessionManager::new(backend, marker.clone(), false);
        assert!(mgr.reconcile_stale_marker_on_startup().unwrap());
        assert!(!has_stale_native_icons_marker(&marker));
        assert!(mgr.backend.visible);
        assert_eq!(mgr.backend.restore_calls, 1);

        // Hiding GlassDesk overlay temporarily restores native icons cleanly.
        assert!(mgr.set_hidden_requested(true).unwrap());
        assert!(!mgr.backend.visible);
        assert!(has_stale_native_icons_marker(&marker));

        let overlay_visible = false;
        let hide_pref = true;
        assert!(
            mgr.set_hidden_requested(overlay_visible && hide_pref)
                .unwrap()
        );
        assert!(mgr.backend.visible);
        assert!(!has_stale_native_icons_marker(&marker));

        drop(mgr);
        let _ = fs::remove_dir_all(&dir);
    }
}
