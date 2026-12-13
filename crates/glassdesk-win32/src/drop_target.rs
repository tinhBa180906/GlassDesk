//! Safe OLE `IDropTarget` (`CF_HDROP`) COM implementation for `DesktopSurfaceWindow`.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::{E_FAIL, POINT, POINTL};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, IDataObject, TYMED_HGLOBAL};
use windows::Win32::System::Ole::{
    DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DROPEFFECT_NONE, IDropTarget,
    IDropTarget_Impl, ReleaseStgMedium,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
use windows_core::{Error as WinError, Ref, Result as WinResult, implement};

use crate::dcomp_host::DesktopSurfaceEvent;
use crate::handle::NativeHwnd;

/// Win32 clipboard format identifier for `CF_HDROP` (`15`).
const CF_HDROP_FORMAT: u16 = 15;

/// COM `IDropTarget` implementation bridging OLE `CF_HDROP` drags into OS-neutral [`DesktopSurfaceEvent`]s.
#[implement(IDropTarget)]
pub(crate) struct DesktopDropTarget {
    hwnd: NativeHwnd,
    events: Arc<Mutex<Vec<DesktopSurfaceEvent>>>,
    accepts_hdrop: AtomicBool,
}

impl DesktopDropTarget {
    /// Creates a new `IDropTarget` COM object bound to `hwnd` and the shared `events` queue.
    pub(crate) fn create_com_target(
        hwnd: NativeHwnd,
        events: Arc<Mutex<Vec<DesktopSurfaceEvent>>>,
    ) -> IDropTarget {
        Self {
            hwnd,
            events,
            accepts_hdrop: AtomicBool::new(false),
        }
        .into()
    }

    fn screen_to_client(&self, pt: &POINTL) -> (i32, i32) {
        let mut p = POINT { x: pt.x, y: pt.y };
        // SAFETY: `self.hwnd` is a valid HWND owned by `DesktopSurfaceWindow` while this drop
        // target is registered (`RevokeDragDrop` runs before `DestroyWindow`).
        let _ = unsafe { ScreenToClient(self.hwnd.to_win32(), &mut p) };
        (p.x, p.y)
    }

    fn push_event(&self, ev: DesktopSurfaceEvent) {
        if let Ok(mut queue) = self.events.lock() {
            queue.push(ev);
        }
    }
}

fn hdrop_formatetc() -> FORMATETC {
    FORMATETC {
        cfFormat: CF_HDROP_FORMAT,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

fn choose_drop_effect(pdweffect: *mut DROPEFFECT) -> DROPEFFECT {
    if pdweffect.is_null() {
        return DROPEFFECT_COPY;
    }
    // SAFETY: Windows OLE supplies a readable/writable `*mut DROPEFFECT` containing allowed effects.
    let allowed = unsafe { *pdweffect };
    if (allowed.0 & DROPEFFECT_COPY.0) != 0 {
        DROPEFFECT_COPY
    } else if (allowed.0 & DROPEFFECT_LINK.0) != 0 {
        DROPEFFECT_LINK
    } else if (allowed.0 & DROPEFFECT_MOVE.0) != 0 {
        DROPEFFECT_MOVE
    } else {
        DROPEFFECT_COPY
    }
}

fn set_drop_effect(pdweffect: *mut DROPEFFECT, effect: DROPEFFECT) {
    if !pdweffect.is_null() {
        // SAFETY: Windows OLE passes a valid writable `*mut DROPEFFECT` out-pointer to `IDropTarget` methods.
        unsafe { *pdweffect = effect };
    }
}

fn extract_hdrop_paths(data_obj: &IDataObject) -> Vec<PathBuf> {
    let fmt = hdrop_formatetc();
    // SAFETY: `data_obj` is a valid COM `IDataObject` reference provided by OLE during `Drop`.
    let Ok(mut medium) = (unsafe { data_obj.GetData(&fmt) }) else {
        return Vec::new();
    };

    let mut paths = Vec::new();

    if medium.tymed == TYMED_HGLOBAL.0 as u32 {
        // SAFETY: Checked `medium.tymed == TYMED_HGLOBAL`; reading `u.hGlobal` is valid per STGMEDIUM union layout.
        let hglobal = unsafe { medium.u.hGlobal };
        if !hglobal.is_invalid() {
            let hdrop = HDROP(hglobal.0);
            // SAFETY: `hdrop` is a valid `CF_HDROP` handle owned by `medium`; passing `0xFFFF_FFFF`
            // queries the total number of dropped file paths without writing to a buffer.
            let count = unsafe { DragQueryFileW(hdrop, 0xFFFF_FFFF, None) };
            paths.reserve(count as usize);

            for idx in 0..count {
                // SAFETY: `idx < count`; passing `None` queries required UTF-16 char count excluding NUL.
                let chars_needed = unsafe { DragQueryFileW(hdrop, idx, None) };
                if chars_needed == 0 {
                    continue;
                }
                let mut buf = vec![0u16; (chars_needed as usize) + 1];
                // SAFETY: `buf` is sized to `chars_needed + 1` UTF-16 code units for `DragQueryFileW`.
                let written = unsafe { DragQueryFileW(hdrop, idx, Some(&mut buf)) };
                if written > 0 {
                    let s = String::from_utf16_lossy(&buf[..written as usize]);
                    if !s.is_empty() {
                        paths.push(PathBuf::from(s));
                    }
                }
            }
        }
    }

    // SAFETY: `medium` was returned by `IDataObject::GetData` and MUST always be freed via `ReleaseStgMedium`.
    unsafe { ReleaseStgMedium(&mut medium) };
    paths
}

impl IDropTarget_Impl for DesktopDropTarget_Impl {
    fn DragEnter(
        &self,
        pdataobj: Ref<'_, IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        let res = catch_unwind(AssertUnwindSafe(|| {
            let fmt = hdrop_formatetc();
            let supported = pdataobj.as_ref().is_some_and(|obj| {
                // SAFETY: `obj` is a valid COM `IDataObject` pointer supplied by Windows OLE.
                unsafe { obj.QueryGetData(&fmt) }.is_ok()
            });

            self.accepts_hdrop.store(supported, Ordering::Relaxed);
            if supported {
                let (client_x, client_y) = self.screen_to_client(pt);
                self.push_event(DesktopSurfaceEvent::ExternalDragOver { client_x, client_y });
                let effect = choose_drop_effect(pdweffect);
                set_drop_effect(pdweffect, effect);
            } else {
                set_drop_effect(pdweffect, DROPEFFECT_NONE);
            }
        }));

        res.map_err(|_| WinError::from(E_FAIL))
    }

    fn DragOver(
        &self,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        let res = catch_unwind(AssertUnwindSafe(|| {
            if self.accepts_hdrop.load(Ordering::Relaxed) {
                let (client_x, client_y) = self.screen_to_client(pt);
                self.push_event(DesktopSurfaceEvent::ExternalDragOver { client_x, client_y });
                let effect = choose_drop_effect(pdweffect);
                set_drop_effect(pdweffect, effect);
            } else {
                set_drop_effect(pdweffect, DROPEFFECT_NONE);
            }
        }));

        res.map_err(|_| WinError::from(E_FAIL))
    }

    fn DragLeave(&self) -> WinResult<()> {
        let res = catch_unwind(AssertUnwindSafe(|| {
            self.accepts_hdrop.store(false, Ordering::Relaxed);
            self.push_event(DesktopSurfaceEvent::ExternalDragLeave);
        }));

        res.map_err(|_| WinError::from(E_FAIL))
    }

    fn Drop(
        &self,
        pdataobj: Ref<'_, IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        let res = catch_unwind(AssertUnwindSafe(|| {
            self.accepts_hdrop.store(false, Ordering::Relaxed);

            let Some(data_obj) = pdataobj.as_ref() else {
                set_drop_effect(pdweffect, DROPEFFECT_NONE);
                return;
            };

            let paths = extract_hdrop_paths(data_obj);
            if paths.is_empty() {
                set_drop_effect(pdweffect, DROPEFFECT_NONE);
                return;
            }

            let (client_x, client_y) = self.screen_to_client(pt);
            self.push_event(DesktopSurfaceEvent::ExternalFilesDropped {
                client_x,
                client_y,
                paths,
            });
            let effect = choose_drop_effect(pdweffect);
            set_drop_effect(pdweffect, effect);
        }));

        res.map_err(|_| WinError::from(E_FAIL))
    }
}
