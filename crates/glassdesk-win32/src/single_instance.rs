//! Single-instance named Win32 mutex guard (`CreateMutexW`, `ADR-002`).

use glassdesk_core::DomainError;
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::PCWSTR;

use crate::shell::to_wide_z;

/// Default per-user named mutex used to prevent duplicate GlassDesk instances.
pub const DEFAULT_INSTANCE_MUTEX_NAME: &str = r"Local\GlassDesk.SingleInstance.v1";

/// Maximum permitted length in characters for a Win32 mutex name.
pub const MAX_MUTEX_NAME_LEN: usize = 200;

/// RAII handle owning a created Win32 named mutex (`CloseHandle` on `Drop`).
#[derive(Debug)]
pub struct SingleInstanceGuard {
    handle: HANDLE,
    mutex_name: String,
}

impl SingleInstanceGuard {
    /// Returns the Win32 mutex name held by this guard.
    #[must_use]
    pub fn mutex_name(&self) -> &str {
        &self.mutex_name
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            // SAFETY: `self.handle` was returned by `CreateMutexW` and is closed exactly once on drop.
            let _ = unsafe { CloseHandle(self.handle) };
            self.handle = HANDLE::default();
        }
    }
}

/// Outcome of attempting to acquire GlassDesk's single-instance named mutex.
#[derive(Debug)]
pub enum SingleInstanceAcquireResult {
    /// This process is the sole active instance and owns the mutex guard.
    Acquired(SingleInstanceGuard),
    /// Another GlassDesk instance already holds the named mutex.
    AlreadyRunning,
}

/// Validates a Win32 named mutex string (`non-empty`, no NUL bytes, `<= 200` chars).
///
/// # Errors
/// Returns [`DomainError::Validation`] if `name` is empty, contains `\0`, or exceeds 200 characters.
pub fn validate_mutex_name(name: &str) -> Result<(), DomainError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(DomainError::Validation(
            "single-instance mutex name must not be empty".into(),
        ));
    }
    if name.contains('\0') {
        return Err(DomainError::Validation(
            "single-instance mutex name must not contain NUL bytes".into(),
        ));
    }
    if name.chars().count() > MAX_MUTEX_NAME_LEN {
        return Err(DomainError::Validation(format!(
            "single-instance mutex name must be <= {MAX_MUTEX_NAME_LEN} characters"
        )));
    }
    Ok(())
}

/// Attempts to acquire a named Win32 mutex via `CreateMutexW`.
///
/// If `GetLastError()` reports `ERROR_ALREADY_EXISTS`, the duplicated handle is immediately
/// closed and [`SingleInstanceAcquireResult::AlreadyRunning`] is returned.
///
/// # Errors
/// Returns [`DomainError::Validation`] for invalid `mutex_name` or [`DomainError::Platform`] if
/// `CreateMutexW` fails.
pub fn acquire_single_instance(
    mutex_name: &str,
) -> Result<SingleInstanceAcquireResult, DomainError> {
    validate_mutex_name(mutex_name)?;
    let wide = to_wide_z(mutex_name);

    // SAFETY: `wide` is NUL-terminated UTF-16 for the duration of `CreateMutexW`.
    let handle = unsafe { CreateMutexW(None, false, PCWSTR(wide.as_ptr())) }
        .map_err(|err| DomainError::Platform(format!("CreateMutexW failed: {err}")))?;

    // SAFETY: `GetLastError` reads the calling thread's last-error code immediately after `CreateMutexW`.
    let last_err = unsafe { GetLastError() };
    if last_err == ERROR_ALREADY_EXISTS {
        // SAFETY: `CreateMutexW` opened a handle to the existing mutex; close it before returning.
        let _ = unsafe { CloseHandle(handle) };
        return Ok(SingleInstanceAcquireResult::AlreadyRunning);
    }

    Ok(SingleInstanceAcquireResult::Acquired(SingleInstanceGuard {
        handle,
        mutex_name: mutex_name.to_string(),
    }))
}

/// Acquires [`DEFAULT_INSTANCE_MUTEX_NAME`] for normal GlassDesk startup.
///
/// # Errors
/// Returns [`DomainError`] if `CreateMutexW` fails.
pub fn acquire_default_single_instance() -> Result<SingleInstanceAcquireResult, DomainError> {
    acquire_single_instance(DEFAULT_INSTANCE_MUTEX_NAME)
}
