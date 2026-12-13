//! Per-user Windows Autostart (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`) helper (`ADR-002`).
//!
//! Operates strictly under `HKEY_CURRENT_USER` (zero UAC/administrator privileges required).

use std::path::Path;

use glassdesk_core::DomainError;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
    REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW,
};
use windows::core::PCWSTR;

use crate::monitor::decode_utf16_z;
use crate::shell::to_wide_z;

/// Windows per-user Run registry subkey under `HKEY_CURRENT_USER`.
pub const AUTOSTART_REGISTRY_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// Default registry value name used by GlassDesk under `HKCU\...\Run`.
pub const DEFAULT_AUTOSTART_VALUE_NAME: &str = "GlassDesk";

/// RAII guard guaranteeing `RegCloseKey` is called on an opened `HKEY`.
struct OwnedHkey(HKEY);

impl Drop for OwnedHkey {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` was returned by `RegOpenKeyExW` or `RegCreateKeyExW` and is closed once.
            let _ = unsafe { RegCloseKey(self.0) };
            self.0 = HKEY::default();
        }
    }
}

fn validate_value_name(value_name: &str) -> Result<(), DomainError> {
    let trimmed = value_name.trim();
    if trimmed.is_empty() || value_name.contains('\0') || value_name.chars().any(char::is_control) {
        return Err(DomainError::Validation(
            "autostart registry value name must be non-empty and free of control characters".into(),
        ));
    }
    Ok(())
}

/// Formats and validates a safely quoted Windows `Run` command line from `exe_path` and `extra_args`.
///
/// Rejects empty paths, embedded double quotes, NUL bytes, or control characters to prevent
/// command-line injection or broken unquoted path splitting.
///
/// # Errors
/// Returns [`DomainError::Validation`] if `exe_path` or any argument contains unsafe characters.
pub fn format_autostart_command(
    exe_path: &Path,
    extra_args: &[&str],
) -> Result<String, DomainError> {
    let exe_str = exe_path
        .to_str()
        .ok_or_else(|| DomainError::Validation("executable path is not valid UTF-8".into()))?;
    let trimmed = exe_str.trim();
    if trimmed.is_empty() || trimmed.contains('"') || trimmed.chars().any(char::is_control) {
        return Err(DomainError::Validation(
            "executable path must be non-empty and free of quotes or control characters".into(),
        ));
    }

    let mut command = format!("\"{trimmed}\"");
    for arg in extra_args {
        if arg.is_empty()
            || arg.contains('"')
            || arg.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(DomainError::Validation(format!(
                "autostart argument '{arg}' contains whitespace, quotes, or control characters"
            )));
        }
        command.push(' ');
        command.push_str(arg);
    }
    Ok(command)
}

/// Queries the raw `REG_SZ` command string stored for `value_name` under `HKCU\...\Run`.
///
/// Returns `Ok(None)` if the `Run` key or `value_name` does not exist.
///
/// # Errors
/// Returns [`DomainError::Validation`] for invalid `value_name` or [`DomainError::Platform`] if
/// the registry read fails unexpectedly.
pub fn query_autostart_command(value_name: &str) -> Result<Option<String>, DomainError> {
    validate_value_name(value_name)?;

    let subkey_w = to_wide_z(AUTOSTART_REGISTRY_SUBKEY);
    let mut raw_key = HKEY::default();
    // SAFETY: `subkey_w` is NUL-terminated UTF-16 and `raw_key` receives the opened handle.
    let open_err = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            Some(0),
            KEY_QUERY_VALUE,
            &mut raw_key,
        )
    };
    if open_err == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if open_err != ERROR_SUCCESS {
        return Err(DomainError::Platform(format!(
            "RegOpenKeyExW(Run) failed with code {}",
            open_err.0
        )));
    }
    let key = OwnedHkey(raw_key);

    let value_w = to_wide_z(value_name);
    let mut reg_type = REG_VALUE_TYPE::default();
    let mut byte_len: u32 = 0;
    // SAFETY: First `RegQueryValueExW` call queries required byte size with `lpData = None`.
    let size_err = unsafe {
        RegQueryValueExW(
            key.0,
            PCWSTR(value_w.as_ptr()),
            None,
            Some(&mut reg_type),
            None,
            Some(&mut byte_len),
        )
    };
    if size_err == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if size_err != ERROR_SUCCESS && size_err != ERROR_MORE_DATA {
        return Err(DomainError::Platform(format!(
            "RegQueryValueExW(size) failed with code {}",
            size_err.0
        )));
    }
    if reg_type != REG_SZ || byte_len == 0 {
        return Ok(None);
    }

    let u16_len = (byte_len as usize).div_ceil(2);
    let mut buf = vec![0u16; u16_len];
    let mut actual_bytes = (buf.len() * 2) as u32;
    // SAFETY: `buf` is allocated to `actual_bytes` bytes and receives the UTF-16 `REG_SZ` payload.
    let read_err = unsafe {
        RegQueryValueExW(
            key.0,
            PCWSTR(value_w.as_ptr()),
            None,
            Some(&mut reg_type),
            Some(buf.as_mut_ptr().cast::<u8>()),
            Some(&mut actual_bytes),
        )
    };
    if read_err == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if read_err != ERROR_SUCCESS {
        return Err(DomainError::Platform(format!(
            "RegQueryValueExW(data) failed with code {}",
            read_err.0
        )));
    }

    let decoded = decode_utf16_z(&buf);
    if decoded.trim().is_empty() {
        Ok(None)
    } else {
        Ok(Some(decoded))
    }
}

/// Returns `true` if `value_name` has a non-empty `REG_SZ` entry under `HKCU\...\Run`.
///
/// # Errors
/// Returns [`DomainError`] if querying the registry fails.
pub fn is_autostart_enabled(value_name: &str) -> Result<bool, DomainError> {
    Ok(query_autostart_command(value_name)?.is_some())
}

/// Enables or disables per-user Windows autostart for `value_name` under `HKCU\...\Run`.
///
/// When `enabled == false`, missing keys or values are treated idempotently as `Ok(())`.
///
/// # Errors
/// Returns [`DomainError::Validation`] if `value_name`/`exe_path` are invalid or
/// [`DomainError::Platform`] if Windows Registry modification fails.
pub fn set_autostart_enabled(
    value_name: &str,
    exe_path: &Path,
    enabled: bool,
) -> Result<(), DomainError> {
    validate_value_name(value_name)?;
    let subkey_w = to_wide_z(AUTOSTART_REGISTRY_SUBKEY);
    let value_w = to_wide_z(value_name);

    if enabled {
        let command = format_autostart_command(exe_path, &[])?;
        let command_w = to_wide_z(&command);
        let mut command_bytes = Vec::with_capacity(command_w.len() * 2);
        for unit in &command_w {
            command_bytes.extend_from_slice(&unit.to_le_bytes());
        }

        let mut raw_key = HKEY::default();
        // SAFETY: `subkey_w` is NUL-terminated UTF-16 and `raw_key` receives the created/opened handle.
        let create_err = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_w.as_ptr()),
                Some(0),
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut raw_key,
                None,
            )
        };
        if create_err != ERROR_SUCCESS {
            return Err(DomainError::Platform(format!(
                "RegCreateKeyExW(Run) failed with code {}",
                create_err.0
            )));
        }
        let key = OwnedHkey(raw_key);

        // SAFETY: `key.0` is open with `KEY_SET_VALUE`, `value_w` is NUL-terminated, and
        // `command_bytes` is the exact UTF-16 NUL-terminated `REG_SZ` byte buffer.
        let set_err = unsafe {
            RegSetValueExW(
                key.0,
                PCWSTR(value_w.as_ptr()),
                Some(0),
                REG_SZ,
                Some(&command_bytes),
            )
        };
        if set_err != ERROR_SUCCESS {
            return Err(DomainError::Platform(format!(
                "RegSetValueExW(Run) failed with code {}",
                set_err.0
            )));
        }
        Ok(())
    } else {
        let mut raw_key = HKEY::default();
        // SAFETY: `subkey_w` is NUL-terminated UTF-16 and `raw_key` receives the opened handle.
        let open_err = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_w.as_ptr()),
                Some(0),
                KEY_SET_VALUE,
                &mut raw_key,
            )
        };
        if open_err == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        if open_err != ERROR_SUCCESS {
            return Err(DomainError::Platform(format!(
                "RegOpenKeyExW(Run, KEY_SET_VALUE) failed with code {}",
                open_err.0
            )));
        }
        let key = OwnedHkey(raw_key);

        // SAFETY: `key.0` is open with `KEY_SET_VALUE` and `value_w` is NUL-terminated UTF-16.
        let del_err = unsafe { RegDeleteValueW(key.0, PCWSTR(value_w.as_ptr())) };
        if del_err != ERROR_SUCCESS && del_err != ERROR_FILE_NOT_FOUND {
            return Err(DomainError::Platform(format!(
                "RegDeleteValueW(Run) failed with code {}",
                del_err.0
            )));
        }
        Ok(())
    }
}
