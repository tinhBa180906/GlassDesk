//! Application directory resolution for Standard and Portable modes.

use std::fs;
use std::path::{Path, PathBuf};

use crate::DomainError;

/// Marker file placed adjacent to `glassdesk.exe` to activate Portable Mode.
pub const PORTABLE_FLAG_FILE: &str = "portable.flag";

/// Directory name used under `%APPDATA%` and `%LOCALAPPDATA%` in Standard Mode.
const APP_DIR_NAME: &str = "GlassDesk";

/// Database filename used in both Standard and Portable modes.
const DB_FILE_NAME: &str = "glassdesk.db";

/// Runtime storage mode for GlassDesk user data and caches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppMode {
    /// Stores config/database under `%APPDATA%\GlassDesk` and caches/logs under `%LOCALAPPDATA%\GlassDesk`.
    Standard,
    /// Stores all data, icons, caches, and logs under `<exe_dir>\data`.
    Portable,
}

impl AppMode {
    /// Returns a lowercase static label for structured logging.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Portable => "portable",
        }
    }
}

/// Resolved filesystem paths for GlassDesk configuration, database, caches, and logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    /// Active storage mode (`Standard` or `Portable`).
    pub mode: AppMode,
    /// Root directory for configuration files and user data.
    pub config_dir: PathBuf,
    /// Directory storing user-selected custom icon overrides.
    pub custom_icons_dir: PathBuf,
    /// Full path to the SQLite database file (`glassdesk.db`).
    pub db_path: PathBuf,
    /// Root directory for regenerable cache artifacts.
    pub cache_dir: PathBuf,
    /// Directory storing auto-extracted 256px application icon PNGs.
    pub icon_cache_dir: PathBuf,
    /// Directory storing rolling daily log files.
    pub logs_dir: PathBuf,
}

impl AppPaths {
    /// Resolves application paths from the current executable location and Windows environment variables.
    ///
    /// # Errors
    /// Returns [`DomainError::Io`] if the executable path cannot be queried, or
    /// [`DomainError::InvalidPath`] if required environment directories are missing in Standard Mode.
    pub fn resolve(force_portable: bool) -> Result<Self, DomainError> {
        let exe_path = std::env::current_exe()?;
        let exe_dir = exe_path.parent().ok_or_else(|| {
            DomainError::InvalidPath("could not determine parent directory of executable".into())
        })?;

        let appdata = std::env::var_os("APPDATA").map(PathBuf::from);
        let local_appdata = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);

        Self::resolve_from(
            exe_dir,
            appdata.as_deref(),
            local_appdata.as_deref(),
            force_portable,
        )
    }

    /// Deterministically resolves application paths from explicit directory inputs.
    ///
    /// Activates [`AppMode::Portable`] when `force_portable` is `true` or when
    /// `exe_dir.join("portable.flag")` exists as a file.
    ///
    /// # Errors
    /// Returns [`DomainError::InvalidPath`] if Standard Mode is selected and either
    /// `appdata` or `local_appdata` is missing or empty.
    pub fn resolve_from(
        exe_dir: &Path,
        appdata: Option<&Path>,
        local_appdata: Option<&Path>,
        force_portable: bool,
    ) -> Result<Self, DomainError> {
        let portable_flag_present = exe_dir.join(PORTABLE_FLAG_FILE).is_file();

        if force_portable || portable_flag_present {
            let data_dir = exe_dir.join("data");
            let cache_dir = data_dir.join("cache");
            return Ok(Self {
                mode: AppMode::Portable,
                config_dir: data_dir.clone(),
                custom_icons_dir: data_dir.join("icons"),
                db_path: data_dir.join(DB_FILE_NAME),
                icon_cache_dir: cache_dir.join("icons"),
                cache_dir,
                logs_dir: data_dir.join("logs"),
            });
        }

        let appdata_dir = appdata
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| {
                DomainError::InvalidPath("APPDATA environment variable is missing or empty".into())
            })?;
        let local_appdata_dir = local_appdata
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| {
                DomainError::InvalidPath(
                    "LOCALAPPDATA environment variable is missing or empty".into(),
                )
            })?;

        let roaming = appdata_dir.join(APP_DIR_NAME);
        let local = local_appdata_dir.join(APP_DIR_NAME);
        let cache_dir = local.join("Cache");

        Ok(Self {
            mode: AppMode::Standard,
            config_dir: roaming.clone(),
            custom_icons_dir: roaming.join("Icons"),
            db_path: roaming.join(DB_FILE_NAME),
            icon_cache_dir: cache_dir.join("icons"),
            cache_dir,
            logs_dir: local.join("Logs"),
        })
    }

    /// Creates all required GlassDesk data, cache, and log directories if they do not exist.
    ///
    /// # Errors
    /// Returns [`DomainError::Io`] if any directory cannot be created.
    pub fn ensure_dirs_exist(&self) -> Result<(), DomainError> {
        for dir in [
            &self.config_dir,
            &self.custom_icons_dir,
            &self.cache_dir,
            &self.icon_cache_dir,
            &self.logs_dir,
        ] {
            fs::create_dir_all(dir)?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(label: &str) -> Self {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let path = std::env::temp_dir().join(format!("glassdesk_test_{label}_{pid}_{id}"));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp test dir");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[test]
    fn resolve_standard_mode_uses_appdata_and_local_appdata() {
        let exe_dir = TempDirGuard::new("standard");
        let appdata = Path::new(r"C:\Users\Alice\AppData\Roaming");
        let local_appdata = Path::new(r"C:\Users\Alice\AppData\Local");

        let paths =
            AppPaths::resolve_from(exe_dir.path(), Some(appdata), Some(local_appdata), false)
                .expect("standard mode paths should resolve");

        assert_eq!(paths.mode, AppMode::Standard);
        assert_eq!(paths.config_dir, appdata.join("GlassDesk"));
        assert_eq!(
            paths.custom_icons_dir,
            appdata.join("GlassDesk").join("Icons")
        );
        assert_eq!(
            paths.db_path,
            appdata.join("GlassDesk").join("glassdesk.db")
        );
        assert_eq!(
            paths.cache_dir,
            local_appdata.join("GlassDesk").join("Cache")
        );
        assert_eq!(
            paths.icon_cache_dir,
            local_appdata.join("GlassDesk").join("Cache").join("icons")
        );
        assert_eq!(paths.logs_dir, local_appdata.join("GlassDesk").join("Logs"));
    }

    #[test]
    fn resolve_standard_mode_fails_without_appdata() {
        let exe_dir = TempDirGuard::new("missing_appdata");
        let local = Path::new(r"C:\Users\Alice\AppData\Local");

        let err = AppPaths::resolve_from(exe_dir.path(), None, Some(local), false)
            .expect_err("missing APPDATA must fail in standard mode");

        assert!(matches!(err, DomainError::InvalidPath(_)));
    }

    #[test]
    fn resolve_portable_mode_via_cli_flag() {
        let exe_dir = TempDirGuard::new("portable_cli");

        let paths = AppPaths::resolve_from(exe_dir.path(), None, None, true)
            .expect("portable mode should not require APPDATA");

        let expected_data = exe_dir.path().join("data");
        assert_eq!(paths.mode, AppMode::Portable);
        assert_eq!(paths.config_dir, expected_data);
        assert_eq!(paths.custom_icons_dir, expected_data.join("icons"));
        assert_eq!(paths.db_path, expected_data.join("glassdesk.db"));
        assert_eq!(paths.cache_dir, expected_data.join("cache"));
        assert_eq!(
            paths.icon_cache_dir,
            expected_data.join("cache").join("icons")
        );
        assert_eq!(paths.logs_dir, expected_data.join("logs"));
    }

    #[test]
    fn resolve_portable_mode_via_flag_file() {
        let exe_dir = TempDirGuard::new("portable_flag");
        fs::write(exe_dir.path().join(PORTABLE_FLAG_FILE), b"").expect("create portable.flag");

        let paths = AppPaths::resolve_from(
            exe_dir.path(),
            Some(Path::new(r"C:\Users\Alice\AppData\Roaming")),
            Some(Path::new(r"C:\Users\Alice\AppData\Local")),
            false,
        )
        .expect("portable.flag should activate portable mode");

        assert_eq!(paths.mode, AppMode::Portable);
        assert_eq!(
            paths.db_path,
            exe_dir.path().join("data").join("glassdesk.db")
        );
    }

    #[test]
    fn ensure_dirs_exist_creates_all_expected_directories() {
        let exe_dir = TempDirGuard::new("ensure_dirs");
        let paths = AppPaths::resolve_from(exe_dir.path(), None, None, true)
            .expect("portable paths should resolve");

        paths
            .ensure_dirs_exist()
            .expect("ensure_dirs_exist should succeed");

        assert!(paths.config_dir.is_dir());
        assert!(paths.custom_icons_dir.is_dir());
        assert!(paths.cache_dir.is_dir());
        assert!(paths.icon_cache_dir.is_dir());
        assert!(paths.logs_dir.is_dir());
    }
}
