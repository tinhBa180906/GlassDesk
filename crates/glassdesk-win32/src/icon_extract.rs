//! High-DPI 256x256px Shell icon extraction (`IShellItemImageFactory`) and atomic PNG caching.

use std::fs;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use glassdesk_core::models::AppTargetType;
use glassdesk_core::{AppTarget, DomainError};
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
    DeleteObject, GetDIBits, GetObjectW, HBITMAP, HDC,
};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
};
use windows::core::PCWSTR;

use crate::com::ComApartmentGuard;
use crate::shell::to_wide_z;

static TEMP_PNG_SEQ: AtomicU64 = AtomicU64::new(0);

/// Result metadata returned by [`extract_and_cache_icon`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconExtractResult {
    /// Path to the cached PNG icon inside `AppPaths::icon_cache_dir`.
    pub cache_path: PathBuf,
    /// Extracted PNG width in pixels.
    pub width: u32,
    /// Extracted PNG height in pixels.
    pub height: u32,
    /// `true` if an existing cached PNG was reused without invoking COM/GDI.
    pub reused_cache: bool,
}

/// Computes a deterministic `<16-hex>.png` cache filename for `target` using 64-bit FNV-1a.
#[must_use]
pub fn icon_cache_filename(target: &AppTarget) -> String {
    const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;

    let mut hash = FNV_OFFSET_BASIS;
    let feed = |h: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *h ^= u64::from(b);
            *h = h.wrapping_mul(FNV_PRIME);
        }
    };

    feed(&mut hash, target.target_type.as_db_str().as_bytes());
    feed(&mut hash, b":");
    let normalized = target.path_or_aumid.trim().to_ascii_lowercase();
    feed(&mut hash, normalized.as_bytes());

    format!("{hash:016x}.png")
}

/// Converts a 32-bit BGRA pixel buffer to RGBA in place, promoting all-zero alpha buffers
/// (legacy opaque icons) to `255`.
pub fn bgra_to_rgba_in_place(pixels: &mut [u8]) {
    let mut any_nonzero_alpha = false;
    for px in pixels.chunks_exact_mut(4) {
        px.swap(0, 2);
        if px[3] != 0 {
            any_nonzero_alpha = true;
        }
    }
    if !any_nonzero_alpha {
        for px in pixels.chunks_exact_mut(4) {
            px[3] = 255;
        }
    }
}

/// Extracts a high-DPI (default `256x256`) PNG icon for `target` via `IShellItemImageFactory`
/// and writes it atomically into `cache_dir`.
///
/// Reuses an existing non-empty cached PNG immediately without calling COM/GDI.
/// Never reads or overwrites user custom icons (`custom_icons_dir` / `custom_icon_path`).
///
/// # Errors
/// Returns [`DomainError::Validation`] for unsupported targets (e.g., remote `Url`),
/// [`DomainError::Io`] on filesystem errors, or [`DomainError::Platform`] if COM/GDI extraction fails.
pub fn extract_and_cache_icon(
    target: &AppTarget,
    cache_dir: &Path,
    size_px: u32,
) -> Result<IconExtractResult, DomainError> {
    let clamped_size = size_px.clamp(32, 256);
    fs::create_dir_all(cache_dir)?;

    let cache_path = cache_dir.join(icon_cache_filename(target));
    if let Ok(meta) = fs::metadata(&cache_path)
        && meta.is_file()
        && meta.len() > 0
        && let Ok((width, height)) = image::image_dimensions(&cache_path)
    {
        return Ok(IconExtractResult {
            cache_path,
            width,
            height,
            reused_cache: true,
        });
    }

    let parsing_name = match target.target_type {
        AppTargetType::Exe | AppTargetType::Lnk | AppTargetType::Folder => {
            target.path_or_aumid.trim().to_string()
        }
        AppTargetType::StoreAppAumid => {
            format!("shell:AppsFolder\\{}", target.path_or_aumid.trim())
        }
        AppTargetType::Url => {
            return Err(DomainError::Validation(
                "remote Url targets do not have a local Shell item for icon extraction".into(),
            ));
        }
    };

    let _com = ComApartmentGuard::initialize_sta()?;

    let wide_name = to_wide_z(&parsing_name);
    // SAFETY: COM STA is initialized and `wide_name` is a valid NUL-terminated UTF-16 parsing name.
    let factory: IShellItemImageFactory =
        unsafe { SHCreateItemFromParsingName(PCWSTR(wide_name.as_ptr()), None) }.map_err(
            |err| {
                DomainError::Platform(format!(
                    "SHCreateItemFromParsingName failed for '{parsing_name}': {err}"
                ))
            },
        )?;

    let req_size = SIZE {
        cx: clamped_size as i32,
        cy: clamped_size as i32,
    };

    // SAFETY: `factory` is a valid COM interface on this STA thread; returned `HBITMAP` is
    // immediately wrapped in `OwnedHbitmap` so `DeleteObject` always runs on Drop.
    let raw_hbitmap = unsafe { factory.GetImage(req_size, SIIGBF_BIGGERSIZEOK | SIIGBF_ICONONLY) }
        .or_else(|_| {
            // SAFETY: Fallback request without `SIIGBF_ICONONLY` if Shell prefers thumbnail/icon.
            unsafe { factory.GetImage(req_size, SIIGBF_BIGGERSIZEOK) }
        })
        .map_err(|err| {
            DomainError::Platform(format!(
                "IShellItemImageFactory::GetImage failed for '{parsing_name}': {err}"
            ))
        })?;

    let hbitmap = OwnedHbitmap(raw_hbitmap);
    let (width, height, mut pixels) = read_hbitmap_bgra_pixels(hbitmap.0)?;
    bgra_to_rgba_in_place(&mut pixels);

    let rgba_img = image::RgbaImage::from_raw(width, height, pixels).ok_or_else(|| {
        DomainError::Platform("extracted icon buffer dimensions did not match RGBA8 layout".into())
    })?;

    write_png_atomically(&cache_path, &rgba_img)?;

    Ok(IconExtractResult {
        cache_path,
        width,
        height,
        reused_cache: false,
    })
}

/// RAII wrapper guaranteeing `DeleteObject` is called on a GDI `HBITMAP`.
struct OwnedHbitmap(HBITMAP);

impl Drop for OwnedHbitmap {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an owned GDI `HBITMAP` returned by `IShellItemImageFactory::GetImage`.
            let _ = unsafe { DeleteObject(self.0.into()) };
        }
    }
}

/// RAII wrapper guaranteeing `DeleteDC` is called on a memory `HDC`.
struct OwnedMemDc(HDC);

impl Drop for OwnedMemDc {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` was created by `CreateCompatibleDC` and is freed once.
            let _ = unsafe { DeleteDC(self.0) };
        }
    }
}

fn read_hbitmap_bgra_pixels(hbitmap: HBITMAP) -> Result<(u32, u32, Vec<u8>), DomainError> {
    let mut bmp = BITMAP::default();
    // SAFETY: `hbitmap` is a valid GDI bitmap and `bmp` is sized to `size_of::<BITMAP>()`.
    let got = unsafe {
        GetObjectW(
            hbitmap.into(),
            size_of::<BITMAP>() as i32,
            Some((&raw mut bmp).cast()),
        )
    };
    if got == 0 || bmp.bmWidth <= 0 || bmp.bmHeight <= 0 {
        return Err(DomainError::Platform(
            "GetObjectW failed to query extracted HBITMAP dimensions".into(),
        ));
    }

    let width = bmp.bmWidth as u32;
    let height = bmp.bmHeight as u32;
    let byte_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| DomainError::Platform("icon pixel buffer size overflow".into()))?;

    // SAFETY: `CreateCompatibleDC(None)` creates a memory DC compatible with the screen; wrapped in RAII.
    let dc = OwnedMemDc(unsafe { CreateCompatibleDC(None) });
    if dc.0.is_invalid() {
        return Err(DomainError::Platform(
            "CreateCompatibleDC failed while reading icon pixels".into(),
        ));
    }

    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: bmp.bmWidth,
            // Negative height requests top-down scanline order matching PNG/RGBAImage.
            biHeight: -bmp.bmHeight,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut pixels = vec![0u8; byte_len];
    // SAFETY: `dc.0` and `hbitmap` are valid GDI handles; `pixels` has exact capacity `width * height * 4`
    // matching the 32-bit `BITMAPINFOHEADER`.
    let scanlines = unsafe {
        GetDIBits(
            dc.0,
            hbitmap,
            0,
            height,
            Some(pixels.as_mut_ptr().cast()),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    if scanlines == 0 {
        return Err(DomainError::Platform(
            "GetDIBits failed to copy 32-bit BGRA icon pixels".into(),
        ));
    }

    Ok((width, height, pixels))
}

fn write_png_atomically(dest: &Path, img: &image::RgbaImage) -> Result<(), DomainError> {
    let seq = TEMP_PNG_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let file_name = dest
        .file_name()
        .ok_or_else(|| DomainError::InvalidPath("icon cache path has no file name".into()))?;
    let tmp_path = dest.with_file_name(format!("{}.tmp.{pid}.{seq}", file_name.to_string_lossy()));

    let write_res = (|| -> Result<(), DomainError> {
        img.save_with_format(&tmp_path, image::ImageFormat::Png)
            .map_err(|err| {
                DomainError::Config(format!("failed to encode PNG icon cache: {err}"))
            })?;
        fs::rename(&tmp_path, dest)?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}
