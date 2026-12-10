//! OS-neutral opaque window and DirectComposition handle wrappers (`ADR-002`).
//!
//! Ensures `glassdesk-win32` never leaks concrete `windows::Win32::*` or `windows_core::*`
//! types across workspace crate boundaries.

use std::ffi::c_void;
use std::fmt;
use std::num::{NonZeroIsize, NonZeroUsize};

use windows::Win32::Foundation::HWND;

/// Opaque, non-null native window handle safe to pass across workspace crates (`ADR-002`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NativeHwnd(NonZeroIsize);

impl NativeHwnd {
    /// Constructs a [`NativeHwnd`] from a raw integer handle, returning `None` if `raw == 0`.
    #[must_use]
    pub fn from_raw(raw: isize) -> Option<Self> {
        NonZeroIsize::new(raw).map(Self)
    }

    /// Returns the raw non-zero integer representation of the underlying window handle.
    #[must_use]
    pub const fn as_raw(self) -> isize {
        self.0.get()
    }

    /// Converts this opaque handle into a Win32 `HWND` for crate-internal FFI calls.
    #[must_use]
    pub(crate) fn to_win32(self) -> HWND {
        HWND(self.0.get() as *mut c_void)
    }

    /// Wraps a Win32 `HWND` into a [`NativeHwnd`], returning `None` if the handle is null.
    #[must_use]
    pub(crate) fn from_win32(hwnd: HWND) -> Option<Self> {
        NonZeroIsize::new(hwnd.0 as isize).map(Self)
    }
}

impl fmt::Debug for NativeHwnd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "NativeHwnd(0x{:X})", self.0.get() as usize)
    }
}

impl fmt::Display for NativeHwnd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "0x{:X}", self.0.get() as usize)
    }
}

/// Opaque, non-null borrowed pointer to a DirectComposition `IDCompositionVisual` (`ADR-002`).
///
/// # Lifetime & Ownership
/// The underlying COM visual is owned by the [`crate::DesktopSurfaceWindow`] that produced this
/// pointer. Callers (such as `glassdesk-render` binding a DX12 swapchain) MUST NOT outlive the
/// owning [`crate::DesktopSurfaceWindow`] and MUST NOT call `IUnknown::Release` on this pointer.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DCompVisualPtr(NonZeroUsize);

impl DCompVisualPtr {
    /// Returns the raw `IDCompositionVisual*` pointer for FFI binding (e.g., `wgpu` DX12 surface bridge).
    #[must_use]
    pub const fn as_raw_ptr(self) -> *mut c_void {
        self.0.get() as *mut c_void
    }

    /// Wraps a raw `IDCompositionVisual*` pointer, returning `None` if null.
    #[must_use]
    pub(crate) fn from_raw_ptr(ptr: *mut c_void) -> Option<Self> {
        NonZeroUsize::new(ptr as usize).map(Self)
    }
}

impl fmt::Debug for DCompVisualPtr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DCompVisualPtr(0x{:X})", self.0.get())
    }
}

impl fmt::Display for DCompVisualPtr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "0x{:X}", self.0.get())
    }
}
