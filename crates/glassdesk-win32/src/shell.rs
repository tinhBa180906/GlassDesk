//! Windows Shell target resolution (`.exe`, `.lnk`, `.url`, Folders, Store `AUMID`)
//! and safe `ShellExecuteExW` launching.

use std::ffi::OsStr;
use std::fs;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use glassdesk_core::models::AppTargetType;
use glassdesk_core::{AppTarget, DomainError, DroppedAppDescriptor};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile, STGM_READ,
};
use windows::Win32::UI::Shell::{
    IShellLinkW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW,
    ShellLink,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{Interface, PCWSTR};

use crate::com::ComApartmentGuard;
use crate::monitor::decode_utf16_z;

/// Maximum UTF-16 buffer length for shortcut arguments read from `IShellLinkW::GetArguments`.
const MAX_LNK_ARGS_LEN: usize = 2048;

/// Parses the `URL=` value under `[InternetShortcut]` from a `.url` file's text content.
///
/// Strictly permits only `http://` and `https://` URLs and rejects unsafe schemes
/// (`javascript:`, `file:`, etc.) or control characters.
///
/// # Errors
/// Returns [`DomainError::Validation`] if no valid `http://` or `https://` URL is found.
pub fn parse_url_shortcut_content(content: &str) -> Result<String, DomainError> {
    let mut in_internet_shortcut = false;
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_internet_shortcut = line.eq_ignore_ascii_case("[InternetShortcut]");
            continue;
        }
        if in_internet_shortcut
            && let Some((key, val)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("URL")
        {
            let url = val.trim();
            validate_web_url(url)?;
            return Ok(url.to_string());
        }
    }

    Err(DomainError::Validation(
        "missing URL= entry under [InternetShortcut] in .url file".into(),
    ))
}

/// Validates that `url` uses strictly `http://` or `https://` and contains no control characters.
///
/// # Errors
/// Returns [`DomainError::Validation`] if the scheme is disallowed or the URL is malformed.
pub fn validate_web_url(url: &str) -> Result<(), DomainError> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(DomainError::Validation("URL must not be empty".into()));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(DomainError::Validation(
            "URL must not contain control characters".into(),
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err(DomainError::Validation(
            "URL must use http:// or https:// scheme".into(),
        ));
    }
    let after_scheme = trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or_default();
    if after_scheme.is_empty() {
        return Err(DomainError::Validation("URL is missing host".into()));
    }
    Ok(())
}

/// Validates a Windows Store / UWP / MSIX Application User Model ID (`PackageFamilyName!AppId`).
///
/// # Errors
/// Returns [`DomainError::Validation`] if the AUMID lacks `!`, is empty, or contains invalid characters.
pub fn validate_store_aumid(aumid: &str) -> Result<(), DomainError> {
    let trimmed = aumid.trim();
    if trimmed.is_empty() {
        return Err(DomainError::Validation(
            "Store App AUMID must not be empty".into(),
        ));
    }
    if trimmed.chars().any(char::is_control)
        || trimmed.contains("..")
        || trimmed.contains('\\')
        || trimmed.contains('/')
    {
        return Err(DomainError::Validation(
            "Store App AUMID contains invalid path or control characters".into(),
        ));
    }
    let Some((family, app_id)) = trimmed.split_once('!') else {
        return Err(DomainError::Validation(
            "Store App AUMID must contain '!' separating package family and app ID".into(),
        ));
    };
    if family.trim().is_empty() || app_id.trim().is_empty() {
        return Err(DomainError::Validation(
            "Store App AUMID package family and app ID must both be non-empty".into(),
        ));
    }
    Ok(())
}

/// Constructs a validated [`DroppedAppDescriptor`] for a Microsoft Store / UWP / MSIX app AUMID.
///
/// # Errors
/// Returns [`DomainError::Validation`] if `label` is empty or `aumid` is malformed.
pub fn descriptor_for_store_aumid(
    label: impl Into<String>,
    aumid: impl Into<String>,
) -> Result<DroppedAppDescriptor, DomainError> {
    let label = label.into();
    let aumid = aumid.into();
    if label.trim().is_empty() {
        return Err(DomainError::Validation(
            "Store App label must not be empty".into(),
        ));
    }
    validate_store_aumid(&aumid)?;

    Ok(DroppedAppDescriptor {
        label: label.trim().to_string(),
        target_type: AppTargetType::StoreAppAumid,
        target_path_or_aumid: aumid.trim().to_string(),
        launch_arguments: None,
    })
}

/// Resolves a local filesystem path (`.exe`, `.lnk`, `.url`, or directory) into a [`DroppedAppDescriptor`].
///
/// # Errors
/// Returns [`DomainError::Validation`] if the path does not exist, has an unsupported extension,
/// or contains an invalid `.url` target; returns [`DomainError::Platform`] if `.lnk` COM loading fails.
pub fn resolve_dropped_path(path: &Path) -> Result<DroppedAppDescriptor, DomainError> {
    if !path.exists() {
        return Err(DomainError::Validation(format!(
            "target path does not exist: '{}'",
            path.display()
        )));
    }

    if path.is_dir() {
        let label = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        return Ok(DroppedAppDescriptor {
            label,
            target_type: AppTargetType::Folder,
            target_path_or_aumid: path.to_string_lossy().into_owned(),
            launch_arguments: None,
        });
    }

    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();

    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            DomainError::Validation(format!(
                "could not derive label from file path '{}'",
                path.display()
            ))
        })?;

    match ext.as_str() {
        "exe" => Ok(DroppedAppDescriptor {
            label: stem,
            target_type: AppTargetType::Exe,
            target_path_or_aumid: path.to_string_lossy().into_owned(),
            launch_arguments: None,
        }),
        "lnk" => {
            let launch_arguments = resolve_lnk_arguments(path)?;
            Ok(DroppedAppDescriptor {
                label: stem,
                target_type: AppTargetType::Lnk,
                target_path_or_aumid: path.to_string_lossy().into_owned(),
                launch_arguments,
            })
        }
        "url" => {
            let content = fs::read_to_string(path)?;
            let url = parse_url_shortcut_content(&content)?;
            Ok(DroppedAppDescriptor {
                label: stem,
                target_type: AppTargetType::Url,
                target_path_or_aumid: url,
                launch_arguments: None,
            })
        }
        other => Err(DomainError::Validation(format!(
            "unsupported dropped file extension '.{other}' (expected .exe, .lnk, .url, or folder)"
        ))),
    }
}

/// Validates an [`AppTarget`] before invoking Windows Shell execution.
///
/// # Errors
/// Returns [`DomainError::Validation`] if the target is empty, missing on disk, or uses an invalid scheme/AUMID.
pub fn validate_launch_target(target: &AppTarget) -> Result<(), DomainError> {
    let raw = target.path_or_aumid.trim();
    if raw.is_empty() || raw.contains('\0') {
        return Err(DomainError::Validation(
            "launch target path_or_aumid must be non-empty and contain no NUL bytes".into(),
        ));
    }
    if let Some(ref args) = target.arguments
        && args.contains('\0')
    {
        return Err(DomainError::Validation(
            "launch arguments must not contain NUL bytes".into(),
        ));
    }

    match target.target_type {
        AppTargetType::Exe | AppTargetType::Lnk => {
            let p = Path::new(raw);
            if !p.is_file() {
                return Err(DomainError::Validation(format!(
                    "target file does not exist: '{raw}'"
                )));
            }
            Ok(())
        }
        AppTargetType::Folder => {
            let p = Path::new(raw);
            if !p.is_dir() {
                return Err(DomainError::Validation(format!(
                    "target folder does not exist: '{raw}'"
                )));
            }
            Ok(())
        }
        AppTargetType::Url => validate_web_url(raw),
        AppTargetType::StoreAppAumid => validate_store_aumid(raw),
    }
}

/// Safely launches an [`AppTarget`] via Win32 `ShellExecuteExW` (never via a command shell).
///
/// When `run_as_admin` is `true`, uses the `"runas"` verb (permitted only for `Exe` and `Lnk` targets).
///
/// # Errors
/// Returns [`DomainError::Validation`] if pre-launch validation fails, or [`DomainError::Platform`]
/// if `ShellExecuteExW` reports an execution error.
pub fn launch_app_target(target: &AppTarget, run_as_admin: bool) -> Result<(), DomainError> {
    validate_launch_target(target)?;

    if run_as_admin && !matches!(target.target_type, AppTargetType::Exe | AppTargetType::Lnk) {
        return Err(DomainError::Validation(
            "run_as_admin is only supported for Exe and Lnk targets".into(),
        ));
    }

    let _com = ComApartmentGuard::initialize_sta()?;

    let verb = if run_as_admin { "runas" } else { "open" };
    let file_string = match target.target_type {
        AppTargetType::StoreAppAumid => {
            format!("shell:AppsFolder\\{}", target.path_or_aumid.trim())
        }
        _ => target.path_or_aumid.trim().to_string(),
    };

    let verb_w = to_wide_z(verb);
    let file_w = to_wide_z(&file_string);
    let params_w = target.arguments.as_deref().map(to_wide_z);

    let mut sei = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
        lpVerb: PCWSTR(verb_w.as_ptr()),
        lpFile: PCWSTR(file_w.as_ptr()),
        lpParameters: params_w
            .as_ref()
            .map_or(PCWSTR::null(), |p| PCWSTR(p.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };

    // SAFETY: `sei` is properly sized with valid NUL-terminated UTF-16 pointers (`verb_w`,
    // `file_w`, and optional `params_w`) that outlive the synchronous `ShellExecuteExW` call.
    unsafe { ShellExecuteExW(&mut sei) }.map_err(|err| {
        DomainError::Platform(format!(
            "ShellExecuteExW failed for '{}': {err}",
            file_string
        ))
    })
}

/// Opens Windows File Explorer highlighting the local file or folder for `target`.
///
/// # Errors
/// Returns [`DomainError::Validation`] for non-filesystem targets (`Url`, `StoreAppAumid`) or missing paths,
/// or [`DomainError::Platform`] if `ShellExecuteExW` fails.
pub fn open_target_location(target: &AppTarget) -> Result<(), DomainError> {
    match target.target_type {
        AppTargetType::Exe | AppTargetType::Lnk | AppTargetType::Folder => {
            validate_launch_target(target)?;
        }
        AppTargetType::Url | AppTargetType::StoreAppAumid => {
            return Err(DomainError::Validation(
                "target has no local filesystem location to open".into(),
            ));
        }
    }

    let _com = ComApartmentGuard::initialize_sta()?;

    let verb_w = to_wide_z("open");
    let file_w = to_wide_z("explorer.exe");
    let select_arg = format!("/select,\"{}\"", target.path_or_aumid.trim());
    let params_w = to_wide_z(&select_arg);

    let mut sei = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
        lpVerb: PCWSTR(verb_w.as_ptr()),
        lpFile: PCWSTR(file_w.as_ptr()),
        lpParameters: PCWSTR(params_w.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };

    // SAFETY: All NUL-terminated UTF-16 buffers outlive the synchronous `ShellExecuteExW` call.
    unsafe { ShellExecuteExW(&mut sei) }.map_err(|err| {
        DomainError::Platform(format!(
            "ShellExecuteExW(explorer.exe /select) failed: {err}"
        ))
    })
}

fn resolve_lnk_arguments(path: &Path) -> Result<Option<String>, DomainError> {
    let _com = ComApartmentGuard::initialize_sta()?;

    // SAFETY: COM STA is initialized; `ShellLink` is the documented CLSID for `IShellLinkW`.
    let link: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
        .map_err(|err| {
            DomainError::Platform(format!("CoCreateInstance(ShellLink) failed: {err}"))
        })?;

    let persist: IPersistFile = link.cast().map_err(|err| {
        DomainError::Platform(format!("QueryInterface(IPersistFile) failed: {err}"))
    })?;

    let path_w = to_wide_z(&path.to_string_lossy());
    // SAFETY: `path_w` is a valid NUL-terminated UTF-16 path and `STGM_READ` opens read-only.
    unsafe { persist.Load(PCWSTR(path_w.as_ptr()), STGM_READ) }.map_err(|err| {
        DomainError::Platform(format!(
            "IPersistFile::Load failed for '{}': {err}",
            path.display()
        ))
    })?;

    let mut args_buf = vec![0u16; MAX_LNK_ARGS_LEN];
    // SAFETY: `args_buf` is a writable UTF-16 slice passed to `IShellLinkW::GetArguments`.
    if unsafe { link.GetArguments(&mut args_buf) }.is_ok() {
        let args = decode_utf16_z(&args_buf);
        let trimmed = args.trim();
        if !trimmed.is_empty() {
            return Ok(Some(trimmed.to_string()));
        }
    }

    Ok(None)
}

pub(crate) fn to_wide_z(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}
