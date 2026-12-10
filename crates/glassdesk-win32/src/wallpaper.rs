//! Safe COM wrapper for Windows `IDesktopWallpaper` static wallpaper inspection.

use std::path::PathBuf;

use glassdesk_core::{DomainError, RectI32};
use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::Win32::UI::Shell::{
    DESKTOP_WALLPAPER_POSITION, DWPOS_CENTER, DWPOS_FILL, DWPOS_FIT, DWPOS_SPAN, DWPOS_STRETCH,
    DWPOS_TILE, DesktopWallpaper, IDesktopWallpaper,
};
use windows::core::{PCWSTR, PWSTR};

use crate::monitor::rect_from_raw;

/// Desktop wallpaper display positioning mode reported by `IDesktopWallpaper::GetPosition`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WallpaperPosition {
    /// Centered without scaling (`DWPOS_CENTER`).
    Center,
    /// Tiled across the display (`DWPOS_TILE`).
    Tile,
    /// Stretched to fill display without preserving aspect ratio (`DWPOS_STRETCH`).
    Stretch,
    /// Scaled proportionally to fit within the display (`DWPOS_FIT`).
    Fit,
    /// Scaled proportionally and cropped to fill the display (`DWPOS_FILL`).
    Fill,
    /// Spanned across multiple monitors (`DWPOS_SPAN`).
    Span,
    /// Unrecognized position enum value.
    Unknown(i32),
}

impl WallpaperPosition {
    /// Converts a raw Win32 `DESKTOP_WALLPAPER_POSITION` integer into [`WallpaperPosition`].
    #[must_use]
    pub const fn from_raw(raw: i32) -> Self {
        match DESKTOP_WALLPAPER_POSITION(raw) {
            DWPOS_CENTER => Self::Center,
            DWPOS_TILE => Self::Tile,
            DWPOS_STRETCH => Self::Stretch,
            DWPOS_FIT => Self::Fit,
            DWPOS_FILL => Self::Fill,
            DWPOS_SPAN => Self::Span,
            _ => Self::Unknown(raw),
        }
    }
}

/// OS-neutral 8-bit sRGBA color value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RgbaColor {
    /// Red channel (`0..=255`).
    pub r: u8,
    /// Green channel (`0..=255`).
    pub g: u8,
    /// Blue channel (`0..=255`).
    pub b: u8,
    /// Alpha channel (`0..=255`).
    pub a: u8,
}

impl RgbaColor {
    /// Formats this color as `#RRGGBBAA` uppercase hexadecimal.
    #[must_use]
    pub fn to_hex_rgba(self) -> String {
        format!("#{:02X}{:02X}{:02X}{:02X}", self.r, self.g, self.b, self.a)
    }
}

/// Converts a Win32 `COLORREF` (`0x00BBGGRR`) into an opaque [`RgbaColor`].
#[must_use]
pub const fn rgba_from_colorref(colorref: u32) -> RgbaColor {
    RgbaColor {
        r: (colorref & 0xFF) as u8,
        g: ((colorref >> 8) & 0xFF) as u8,
        b: ((colorref >> 16) & 0xFF) as u8,
        a: 255,
    }
}

/// Static wallpaper metadata for a single active monitor reported by `IDesktopWallpaper`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorWallpaperInfo {
    /// Windows device path identifier returned by `GetMonitorDevicePathAt`.
    pub monitor_device_path: String,
    /// Display monitor bounding rectangle reported by `GetMonitorRECT`.
    pub monitor_rect: RectI32,
    /// Path to the static wallpaper image file, or `None` when a solid background color is active.
    pub wallpaper_path: Option<PathBuf>,
}

/// Snapshot of the current Windows desktop wallpaper configuration across all monitors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopWallpaperSnapshot {
    /// Global wallpaper display positioning mode.
    pub position: WallpaperPosition,
    /// Fallback solid desktop background color.
    pub background_color: RgbaColor,
    /// Per-monitor wallpaper entries.
    pub monitors: Vec<MonitorWallpaperInfo>,
}

/// RAII guard for single-threaded COM apartment initialization (`COINIT_APARTMENTTHREADED`).
struct ComApartmentGuard {
    should_uninitialize: bool,
}

impl ComApartmentGuard {
    fn initialize_sta() -> Result<Self, DomainError> {
        // SAFETY: `CoInitializeEx` initializes COM on the current thread with STA concurrency.
        // We track `should_uninitialize` strictly per MSDN: call `CoUninitialize` only on `S_OK`
        // or `S_FALSE`, never on `RPC_E_CHANGED_MODE`.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self {
                should_uninitialize: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                should_uninitialize: false,
            })
        } else {
            Err(DomainError::Platform(format!(
                "CoInitializeEx(COINIT_APARTMENTTHREADED) failed with HRESULT 0x{:08X}",
                hr.0 as u32
            )))
        }
    }
}

impl Drop for ComApartmentGuard {
    fn drop(&mut self) {
        if self.should_uninitialize {
            // SAFETY: Matches the successful `CoInitializeEx` call on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// RAII wrapper ensuring `CoTaskMemFree` is always invoked for COM-allocated `PWSTR` buffers.
struct CoTaskMemPwstr(PWSTR);

impl CoTaskMemPwstr {
    fn as_pcwstr(&self) -> PCWSTR {
        PCWSTR(self.0.0)
    }

    fn to_string_lossy(&self) -> String {
        if self.0.is_null() {
            return String::new();
        }
        // SAFETY: `self.0` is a valid NUL-terminated UTF-16 string allocated by COM `IDesktopWallpaper`
        // and remains valid until `Drop` calls `CoTaskMemFree`.
        unsafe { self.0.to_string() }.unwrap_or_default()
    }
}

impl Drop for CoTaskMemPwstr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by COM task allocator (`IDesktopWallpaper`) and is freed once.
            unsafe { CoTaskMemFree(Some(self.0.0.cast())) };
        }
    }
}

/// Queries the current Windows static desktop wallpaper configuration via `IDesktopWallpaper`.
///
/// Stale or disconnected monitor paths reported by Windows are skipped gracefully.
///
/// # Errors
/// Returns [`DomainError::Platform`] if COM initialization, `IDesktopWallpaper` creation,
/// or global position/background queries fail.
pub fn query_desktop_wallpaper() -> Result<DesktopWallpaperSnapshot, DomainError> {
    let _com_guard = ComApartmentGuard::initialize_sta()?;

    // SAFETY: COM is initialized on this thread; `DesktopWallpaper` is the documented CLSID
    // implementing `IDesktopWallpaper`.
    let wallpaper: IDesktopWallpaper =
        unsafe { CoCreateInstance(&DesktopWallpaper, None, CLSCTX_ALL) }.map_err(|err| {
            DomainError::Platform(format!("CoCreateInstance(IDesktopWallpaper) failed: {err}"))
        })?;

    // SAFETY: `wallpaper` is a valid COM interface pointer on the current apartment thread.
    let raw_pos = unsafe { wallpaper.GetPosition() }.map_err(|err| {
        DomainError::Platform(format!("IDesktopWallpaper::GetPosition failed: {err}"))
    })?;
    let position = WallpaperPosition::from_raw(raw_pos.0);

    // SAFETY: `wallpaper` is a valid COM interface pointer.
    let raw_bg = unsafe { wallpaper.GetBackgroundColor() }.map_err(|err| {
        DomainError::Platform(format!(
            "IDesktopWallpaper::GetBackgroundColor failed: {err}"
        ))
    })?;
    let background_color = rgba_from_colorref(raw_bg.0);

    // SAFETY: `wallpaper` is a valid COM interface pointer.
    let count = unsafe { wallpaper.GetMonitorDevicePathCount() }.map_err(|err| {
        DomainError::Platform(format!(
            "IDesktopWallpaper::GetMonitorDevicePathCount failed: {err}"
        ))
    })?;

    let mut monitors = Vec::with_capacity(count as usize);
    for idx in 0..count {
        // SAFETY: `idx < count` and returned `PWSTR` is immediately wrapped in `CoTaskMemPwstr`.
        let Ok(raw_id) = (unsafe { wallpaper.GetMonitorDevicePathAt(idx) }) else {
            tracing::debug!(index = idx, "skipping unreadable monitor device path");
            continue;
        };
        let id_guard = CoTaskMemPwstr(raw_id);
        let device_path = id_guard.to_string_lossy();

        // SAFETY: `id_guard.as_pcwstr()` is a valid NUL-terminated monitor ID for this call.
        let Ok(raw_rect) = (unsafe { wallpaper.GetMonitorRECT(id_guard.as_pcwstr()) }) else {
            tracing::debug!(
                monitor_device_path = %device_path,
                "skipping disconnected or stale monitor entry in IDesktopWallpaper"
            );
            continue;
        };
        let monitor_rect =
            rect_from_raw(raw_rect.left, raw_rect.top, raw_rect.right, raw_rect.bottom);
        if !monitor_rect.is_valid() {
            tracing::debug!(
                monitor_device_path = %device_path,
                "skipping degenerate monitor rect in IDesktopWallpaper"
            );
            continue;
        }

        // SAFETY: `id_guard.as_pcwstr()` is valid; returned `PWSTR` is immediately wrapped in `CoTaskMemPwstr`.
        let wallpaper_path = match unsafe { wallpaper.GetWallpaper(id_guard.as_pcwstr()) } {
            Ok(raw_wp) => {
                let wp_guard = CoTaskMemPwstr(raw_wp);
                let path_str = wp_guard.to_string_lossy();
                if path_str.trim().is_empty() {
                    None
                } else {
                    Some(PathBuf::from(path_str))
                }
            }
            Err(err) => {
                tracing::debug!(
                    monitor_device_path = %device_path,
                    error = %err,
                    "GetWallpaper returned error for monitor; treating as solid background"
                );
                None
            }
        };

        monitors.push(MonitorWallpaperInfo {
            monitor_device_path: device_path,
            monitor_rect,
            wallpaper_path,
        });
    }

    Ok(DesktopWallpaperSnapshot {
        position,
        background_color,
        monitors,
    })
}

/// Matches a [`MonitorWallpaperInfo`] entry in `snapshot` for `monitor_rect`.
///
/// Matches by exact `monitor_rect` first, falling back to the sole monitor entry when
/// `snapshot.monitors` contains exactly one monitor.
#[must_use]
pub fn match_wallpaper_for_monitor(
    snapshot: &DesktopWallpaperSnapshot,
    monitor_rect: RectI32,
) -> Option<&MonitorWallpaperInfo> {
    snapshot
        .monitors
        .iter()
        .find(|info| info.monitor_rect == monitor_rect)
        .or_else(|| {
            if snapshot.monitors.len() == 1 {
                snapshot.monitors.first()
            } else {
                None
            }
        })
}
