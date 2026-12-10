//! Shared RAII COM apartment helper for single-threaded Win32 Shell / Desktop COM calls.

use glassdesk_core::DomainError;
use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};

/// RAII guard for single-threaded COM apartment initialization (`COINIT_APARTMENTTHREADED`).
///
/// Calls `CoUninitialize` on `Drop` strictly when `CoInitializeEx` returned `S_OK` or `S_FALSE`,
/// and never uninitializes an apartment that was previously initialized in MTA mode (`RPC_E_CHANGED_MODE`).
pub(crate) struct ComApartmentGuard {
    should_uninitialize: bool,
}

impl ComApartmentGuard {
    /// Initializes COM in STA mode on the current thread (or attaches safely if already initialized).
    pub(crate) fn initialize_sta() -> Result<Self, DomainError> {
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

/// RAII guard for OLE STA initialization (`OleInitialize` / `OleUninitialize`), required
/// on the UI thread before calling `RegisterDragDrop`.
pub(crate) struct OleApartmentGuard {
    should_uninitialize: bool,
}

impl OleApartmentGuard {
    /// Initializes OLE on the current STA thread (or attaches safely if already initialized).
    pub(crate) fn initialize() -> Result<Self, DomainError> {
        // SAFETY: `OleInitialize(None)` initializes COM STA + OLE clipboard/drag-drop subsystems
        // on the current thread. Call `OleUninitialize` on Drop only if `S_OK` or `S_FALSE`.
        let res = unsafe { OleInitialize(None) };
        match res {
            Ok(()) => Ok(Self {
                should_uninitialize: true,
            }),
            Err(err) if err.code() == S_OK || err.code() == S_FALSE => Ok(Self {
                should_uninitialize: true,
            }),
            Err(err) if err.code() == RPC_E_CHANGED_MODE => Ok(Self {
                should_uninitialize: false,
            }),
            Err(err) => Err(DomainError::Platform(format!(
                "OleInitialize failed: {err}"
            ))),
        }
    }
}

impl Drop for OleApartmentGuard {
    fn drop(&mut self) {
        if self.should_uninitialize {
            // SAFETY: Matches the successful `OleInitialize` call on the same STA thread.
            unsafe { OleUninitialize() };
        }
    }
}
