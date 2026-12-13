//! Win32 On-Demand message-queue sleep helper (`MsgWaitForMultipleObjectsEx`, `ADR-002`).
//!
//! Sleeps the UI thread at `~0.0%` CPU until either a Win32 input/window/tray/hotkey message
//! arrives or the next widget/animation deadline expires.

use glassdesk_core::DomainError;
use windows::Win32::Foundation::{WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::UI::WindowsAndMessaging::{
    MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, QS_ALLINPUT,
};

/// Reason [`wait_for_messages_or_timeout`] returned control to the UI thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitWakeReason {
    /// One or more Win32 messages are queued for the calling thread.
    MessagesAvailable,
    /// `timeout_ms` elapsed with no new Win32 messages.
    Timeout,
}

/// Pure helper clamping an optional millisecond delay to `max_wait_ms` (`u32`).
#[must_use]
pub fn clamp_wait_timeout_ms(delay_ms: Option<u64>, max_wait_ms: u32) -> u32 {
    match delay_ms {
        None => max_wait_ms,
        Some(ms) => ms.min(u64::from(max_wait_ms)) as u32,
    }
}

/// Suspends the calling UI thread until Win32 messages arrive (`QS_ALLINPUT`) or `timeout_ms`
/// elapses, using `MsgWaitForMultipleObjectsEx` with `MWMO_INPUTAVAILABLE`.
///
/// # Errors
/// Returns [`DomainError::Platform`] if `MsgWaitForMultipleObjectsEx` returns `WAIT_FAILED`.
pub fn wait_for_messages_or_timeout(timeout_ms: u32) -> Result<WaitWakeReason, DomainError> {
    // SAFETY: `pHandles = None` (`nCount = 0`) waits solely on the calling thread's message queue
    // (`QS_ALLINPUT`) with `MWMO_INPUTAVAILABLE` so already-queued messages wake immediately.
    let wait_res =
        unsafe { MsgWaitForMultipleObjectsEx(None, timeout_ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
    if wait_res == WAIT_OBJECT_0 {
        Ok(WaitWakeReason::MessagesAvailable)
    } else if wait_res == WAIT_TIMEOUT {
        Ok(WaitWakeReason::Timeout)
    } else if wait_res == WAIT_FAILED {
        Err(DomainError::Platform(
            "MsgWaitForMultipleObjectsEx returned WAIT_FAILED".into(),
        ))
    } else {
        Ok(WaitWakeReason::MessagesAvailable)
    }
}
