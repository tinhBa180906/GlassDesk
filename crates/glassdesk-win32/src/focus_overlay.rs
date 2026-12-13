//! Transient, focusable DirectComposition overlay window used by the expanded group modal.
//!
//! Unlike [`crate::DesktopSurfaceWindow`] (which is pinned to the desktop layer with
//! `WS_EX_NOACTIVATE`), [`FocusOverlayWindow`] is a top-most `WS_POPUP` that receives keyboard
//! focus (`Escape`, `Left`/`Right`, `Enter`) and dismisses on `WM_ACTIVATE(WA_INACTIVE)` or
//! outside clicks. It is created on demand and torn down immediately when closed (`TD-03`).
//!
//! Per `ADR-002`, no `windows::Win32::*` or `windows_core::*` types appear in the public API.

use std::mem::size_of;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, OnceLock};

use glassdesk_core::{DomainError, RectI32};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice2, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::UI::Input::Ime::{
    GCS_COMPSTR, GCS_RESULTSTR, HIMC, ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWL_EXSTYLE, GWLP_USERDATA,
    GetWindowLongPtrW, MSG, PM_REMOVE, PeekMessageW, RegisterClassExW, SW_SHOW, SendMessageW,
    SetForegroundWindow, SetWindowLongPtrW, ShowWindow, TranslateMessage, WINDOW_EX_STYLE,
    WM_ACTIVATE, WM_CHAR, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION, WM_IME_STARTCOMPOSITION,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP,
};
use windows::core::{Interface, w};

use crate::dcomp_host::{MouseButtonKind, current_module_hinstance, unpack_signed_coords};
use crate::handle::{DCompVisualPtr, NativeHwnd};
use crate::monitor::MonitorDescriptor;

const VK_BACK_CODE: u32 = 0x08;
const VK_RETURN_CODE: u32 = 0x0D;
const VK_ESCAPE_CODE: u32 = 0x1B;
const VK_LEFT_CODE: u32 = 0x25;
const VK_RIGHT_CODE: u32 = 0x27;
const WA_INACTIVE_VALUE: usize = 0;

static OVERLAY_CLASS_ATOM: OnceLock<Result<u16, String>> = OnceLock::new();

/// Configuration for creating a [`FocusOverlayWindow`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusOverlayConfig {
    /// Target bounds in virtual desktop coordinates (typically `monitor.rc_work`).
    pub bounds: RectI32,
    /// When `true`, displays and activates the window immediately upon creation.
    pub initially_visible: bool,
}

impl FocusOverlayConfig {
    /// Creates a [`FocusOverlayConfig`] covering `monitor.rc_work`.
    #[must_use]
    pub fn for_monitor(monitor: &MonitorDescriptor, initially_visible: bool) -> Self {
        Self {
            bounds: monitor.rc_work,
            initially_visible,
        }
    }
}

/// Keyboard navigation and editing keys translated by [`FocusOverlayWindow`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FocusOverlayKey {
    /// `Escape` key (cancels inline edit/filter or dismisses active modal).
    Escape,
    /// `Left Arrow` key (previous modal page).
    ArrowLeft,
    /// `Right Arrow` key (next modal page).
    ArrowRight,
    /// `Enter` key (confirms inline rename).
    Enter,
    /// `Backspace` key (deletes the last character or preedit character).
    Backspace,
}

/// OS-neutral event queued by [`FocusOverlayWindow`] and drained on the UI thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FocusOverlayEvent {
    /// Pointer moved over the focus overlay.
    PointerMoved {
        /// Client-local X coordinate in pixels.
        client_x: i32,
        /// Client-local Y coordinate in pixels.
        client_y: i32,
    },
    /// Mouse button pressed or released over the focus overlay.
    MouseButton {
        /// Which mouse button changed state.
        button: MouseButtonKind,
        /// `true` when pressed, `false` when released.
        pressed: bool,
        /// Client-local X coordinate in pixels.
        client_x: i32,
        /// Client-local Y coordinate in pixels.
        client_y: i32,
    },
    /// A navigation or editing key was pressed.
    KeyPressed(FocusOverlayKey),
    /// Committed UTF-8 text from Windows IME (`GCS_RESULTSTR`) or UniKey/EVKey/`WM_CHAR`.
    TextCommitted(String),
    /// Live IME preedit composition string (`GCS_COMPSTR`); empty string clears preedit.
    ImePreedit {
        /// Current preedit composition string.
        text: String,
    },
    /// Windows IME composition session ended (`WM_IME_ENDCOMPOSITION`).
    ImeEnded,
    /// The overlay lost activation (`WM_ACTIVATE` with `WA_INACTIVE`).
    FocusLost,
}

/// Maps a Win32 virtual-key code to a [`FocusOverlayKey`].
#[must_use]
pub const fn translate_virtual_key(vk: u32) -> Option<FocusOverlayKey> {
    match vk {
        VK_BACK_CODE => Some(FocusOverlayKey::Backspace),
        VK_ESCAPE_CODE => Some(FocusOverlayKey::Escape),
        VK_LEFT_CODE => Some(FocusOverlayKey::ArrowLeft),
        VK_RIGHT_CODE => Some(FocusOverlayKey::ArrowRight),
        VK_RETURN_CODE => Some(FocusOverlayKey::Enter),
        _ => None,
    }
}

/// Decodes a UTF-16 `WM_CHAR` code unit (handling surrogate pairs and filtering ASCII control characters).
#[must_use]
pub fn decode_utf16_char_unit(
    pending_high_surrogate: &mut Option<u16>,
    code_unit: u16,
) -> Option<String> {
    if (0xD800..=0xDBFF).contains(&code_unit) {
        *pending_high_surrogate = Some(code_unit);
        return None;
    }

    if (0xDC00..=0xDFFF).contains(&code_unit) {
        let high = pending_high_surrogate.take()?;
        let decoded = char::decode_utf16([high, code_unit]).next()?.ok()?;
        return Some(decoded.to_string());
    }

    *pending_high_surrogate = None;
    if code_unit < 0x20 || code_unit == 0x7F {
        return None;
    }

    char::from_u32(u32::from(code_unit)).map(|ch| ch.to_string())
}

/// Decodes a little-endian UTF-16 byte buffer returned by `ImmGetCompositionStringW` into a `String`.
#[must_use]
pub fn decode_ime_utf16_bytes(bytes: &[u8]) -> String {
    let mut units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    while units.last() == Some(&0) {
        units.pop();
    }
    String::from_utf16_lossy(&units)
}

/// Pure translation of a raw Win32 message into a [`FocusOverlayEvent`].
#[must_use]
pub fn translate_overlay_message(
    msg: u32,
    wparam: usize,
    lparam: isize,
) -> Option<FocusOverlayEvent> {
    let mouse_btn = |button: MouseButtonKind, pressed: bool| {
        let (client_x, client_y) = unpack_signed_coords(LPARAM(lparam));
        Some(FocusOverlayEvent::MouseButton {
            button,
            pressed,
            client_x,
            client_y,
        })
    };

    match msg {
        WM_KEYDOWN => translate_virtual_key(wparam as u32).map(FocusOverlayEvent::KeyPressed),
        WM_ACTIVATE if (wparam & 0xFFFF) == WA_INACTIVE_VALUE => Some(FocusOverlayEvent::FocusLost),
        WM_MOUSEMOVE => {
            let (client_x, client_y) = unpack_signed_coords(LPARAM(lparam));
            Some(FocusOverlayEvent::PointerMoved { client_x, client_y })
        }
        WM_LBUTTONDOWN => mouse_btn(MouseButtonKind::Left, true),
        WM_LBUTTONUP => mouse_btn(MouseButtonKind::Left, false),
        WM_RBUTTONDOWN => mouse_btn(MouseButtonKind::Right, true),
        WM_RBUTTONUP => mouse_btn(MouseButtonKind::Right, false),
        _ => None,
    }
}

/// Diagnostic report returned by [`run_focus_overlay_smoke_test`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FocusOverlaySmokeReport {
    /// Handle of the tested [`FocusOverlayWindow`] (destroyed before this report returns).
    pub hwnd: NativeHwnd,
    /// Non-null `IDCompositionVisual*` handle acquired from the overlay's DirectComposition tree.
    pub visual_ptr: DCompVisualPtr,
    /// Confirmed `IDCompositionDevice::Commit` succeeded.
    pub commit_succeeded: bool,
    /// Confirmed extended style has `WS_EX_TOOLWINDOW | WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST`
    /// and does NOT include `WS_EX_NOACTIVATE`.
    pub ex_style_is_focusable_topmost_tool: bool,
    /// Confirmed synthetic `WM_KEYDOWN(VK_ESCAPE)` queued `FocusOverlayEvent::KeyPressed(Escape)`.
    pub escape_event_queued: bool,
    /// Confirmed synthetic `WM_KEYDOWN(VK_LEFT/VK_RIGHT)` queued arrow key events.
    pub arrow_events_queued: bool,
    /// Confirmed synthetic `WM_ACTIVATE(WA_INACTIVE)` queued `FocusOverlayEvent::FocusLost`.
    pub focus_lost_queued: bool,
    /// Confirmed synthetic Vietnamese `WM_CHAR` (`'ệ'`, `'Đ'`) queued `TextCommitted`.
    pub vietnamese_char_events_queued: bool,
    /// Confirmed synthetic `WM_KEYDOWN(VK_BACK)` queued `FocusOverlayKey::Backspace`.
    pub backspace_event_queued: bool,
}

struct OverlayState {
    events: Arc<Mutex<Vec<FocusOverlayEvent>>>,
    pending_high_surrogate: Option<u16>,
}

/// Transient, focusable, top-most DirectComposition overlay window.
///
/// Owns the Win32 `HWND` and the DirectComposition `IDCompositionDevice` /
/// `IDCompositionTarget` / root `IDCompositionVisual` tree, tearing them down in strict reverse
/// dependency order on `Drop`.
pub struct FocusOverlayWindow {
    hwnd: NativeHwnd,
    bounds: RectI32,
    events: Arc<Mutex<Vec<FocusOverlayEvent>>>,
    state_ptr: *mut OverlayState,
    // Ordered in strict reverse dependency order for clean COM teardown.
    visual: Option<IDCompositionVisual>,
    target: Option<IDCompositionTarget>,
    device: Option<IDCompositionDevice>,
}

impl FocusOverlayWindow {
    /// Creates and initializes a transient, focusable [`FocusOverlayWindow`].
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if `config.bounds` is degenerate, or
    /// [`DomainError::Platform`] if window registration/creation or DirectComposition fails.
    pub fn create(config: FocusOverlayConfig) -> Result<Self, DomainError> {
        if !config.bounds.is_valid() {
            return Err(DomainError::Validation(
                "FocusOverlayWindow bounds must have positive width and height".into(),
            ));
        }

        let hinstance = current_module_hinstance()?;
        ensure_overlay_class_registered(hinstance)?;

        let ex_style =
            WINDOW_EX_STYLE(WS_EX_TOOLWINDOW.0 | WS_EX_NOREDIRECTIONBITMAP.0 | WS_EX_TOPMOST.0);

        let events = Arc::new(Mutex::new(Vec::new()));
        let state_ptr = Box::into_raw(Box::new(OverlayState {
            events: Arc::clone(&events),
            pending_high_surrogate: None,
        }));

        // SAFETY: `"GlassDeskFocusOverlay"` is registered on `hinstance`, `config.bounds` is
        // validated positive, and `state_ptr` is attached via `GWLP_USERDATA` after creation.
        let win_hwnd = match unsafe {
            CreateWindowExW(
                ex_style,
                w!("GlassDeskFocusOverlay"),
                w!("GlassDeskFocusOverlay"),
                WS_POPUP,
                config.bounds.left,
                config.bounds.top,
                config.bounds.width(),
                config.bounds.height(),
                None,
                None,
                Some(hinstance),
                None,
            )
        } {
            Ok(h) => h,
            Err(err) => {
                // SAFETY: `CreateWindowExW` failed so `state_ptr` was never attached to any HWND.
                drop(unsafe { Box::from_raw(state_ptr) });
                return Err(DomainError::Platform(format!(
                    "CreateWindowExW failed for FocusOverlayWindow: {err}"
                )));
            }
        };

        let Some(hwnd) = NativeHwnd::from_win32(win_hwnd) else {
            // SAFETY: `state_ptr` was never attached; free it before returning.
            drop(unsafe { Box::from_raw(state_ptr) });
            return Err(DomainError::Platform(
                "CreateWindowExW returned null HWND for FocusOverlayWindow".into(),
            ));
        };

        // SAFETY: `win_hwnd` is valid and owned by this struct; `state_ptr` remains valid until
        // `Drop` clears `GWLP_USERDATA` and destroys the window.
        unsafe { SetWindowLongPtrW(win_hwnd, GWLP_USERDATA, state_ptr as isize) };

        let mut overlay = Self {
            hwnd,
            bounds: config.bounds,
            events,
            state_ptr,
            visual: None,
            target: None,
            device: None,
        };

        // SAFETY: `DCompositionCreateDevice2(None)` creates a standalone DirectComposition device
        // compatible with DX12 swapchains and `WS_EX_NOREDIRECTIONBITMAP` windows.
        let device: IDCompositionDevice =
            unsafe { DCompositionCreateDevice2(None) }.map_err(|err| {
                DomainError::Platform(format!("DCompositionCreateDevice2 failed: {err}"))
            })?;

        // SAFETY: `win_hwnd` is a valid HWND on this thread; `topmost = true` binds the visual tree.
        let target = unsafe { device.CreateTargetForHwnd(win_hwnd, true) }.map_err(|err| {
            DomainError::Platform(format!(
                "IDCompositionDevice::CreateTargetForHwnd failed: {err}"
            ))
        })?;

        // SAFETY: `device` is a valid `IDCompositionDevice`.
        let visual = unsafe { device.CreateVisual() }.map_err(|err| {
            DomainError::Platform(format!("IDCompositionDevice::CreateVisual failed: {err}"))
        })?;

        // SAFETY: `target` and `visual` were created from the same `IDCompositionDevice`.
        unsafe { target.SetRoot(&visual) }.map_err(|err| {
            DomainError::Platform(format!("IDCompositionTarget::SetRoot failed: {err}"))
        })?;

        // SAFETY: Commits the initial DirectComposition visual tree atomically.
        unsafe { device.Commit() }.map_err(|err| {
            DomainError::Platform(format!("IDCompositionDevice::Commit failed: {err}"))
        })?;

        overlay.visual = Some(visual);
        overlay.target = Some(target);
        overlay.device = Some(device);

        if config.initially_visible {
            overlay.show_and_focus();
        }

        Ok(overlay)
    }

    /// Shows the overlay and requests foreground keyboard focus.
    pub fn show_and_focus(&self) {
        let win_hwnd = self.hwnd.to_win32();
        // SAFETY: `win_hwnd` is a live window owned by `self` on its creating UI thread.
        let _ = unsafe { ShowWindow(win_hwnd, SW_SHOW) };
        // SAFETY: Best-effort foreground activation for keyboard navigation.
        let _ = unsafe { SetForegroundWindow(win_hwnd) };
    }

    /// Returns the opaque OS-neutral handle of this overlay window.
    #[must_use]
    pub const fn hwnd(&self) -> NativeHwnd {
        self.hwnd
    }

    /// Returns a borrowed opaque pointer to the root `IDCompositionVisual` (`ADR-002`).
    ///
    /// # Errors
    /// Returns [`DomainError::Platform`] if the DirectComposition visual is not initialized.
    pub fn visual_ptr(&self) -> Result<DCompVisualPtr, DomainError> {
        let visual = self.visual.as_ref().ok_or_else(|| {
            DomainError::Platform("DirectComposition visual is not initialized".into())
        })?;
        DCompVisualPtr::from_raw_ptr(visual.as_raw()).ok_or_else(|| {
            DomainError::Platform("IDCompositionVisual raw pointer was unexpectedly null".into())
        })
    }

    /// Returns the bounding rectangle (`rcWork`) covered by this overlay.
    #[must_use]
    pub const fn bounds(&self) -> RectI32 {
        self.bounds
    }

    /// Commits pending DirectComposition visual tree changes to the DWM compositor.
    ///
    /// # Errors
    /// Returns [`DomainError::Platform`] if the device is uninitialized or `Commit` fails.
    pub fn commit_composition(&self) -> Result<(), DomainError> {
        let device = self.device.as_ref().ok_or_else(|| {
            DomainError::Platform("DirectComposition device is not initialized".into())
        })?;
        // SAFETY: `device` is a valid `IDCompositionDevice` owned by `self`.
        unsafe { device.Commit() }.map_err(|err| {
            DomainError::Platform(format!("IDCompositionDevice::Commit failed: {err}"))
        })
    }

    /// Non-blockingly pumps all queued Win32 messages for this window and returns translated events.
    pub fn pump_pending_messages(&mut self) -> Vec<FocusOverlayEvent> {
        let win_hwnd = self.hwnd.to_win32();
        let mut msg = MSG::default();

        // SAFETY: Standard non-blocking Win32 message pump scoped to `win_hwnd` on the UI thread.
        while unsafe { PeekMessageW(&mut msg, Some(win_hwnd), 0, 0, PM_REMOVE) }.as_bool() {
            // SAFETY: Translates virtual-key messages on the owning thread.
            let _ = unsafe { TranslateMessage(&msg) };
            // SAFETY: Dispatches to `overlay_wnd_proc` on this thread.
            let _ = unsafe { DispatchMessageW(&msg) };
        }

        self.events
            .lock()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default()
    }
}

impl std::fmt::Debug for FocusOverlayWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FocusOverlayWindow")
            .field("hwnd", &self.hwnd)
            .field("bounds", &self.bounds)
            .finish_non_exhaustive()
    }
}

impl Drop for FocusOverlayWindow {
    fn drop(&mut self) {
        let win_hwnd = self.hwnd.to_win32();

        // 1. Release DirectComposition COM interfaces in strict reverse dependency order.
        let _ = self.visual.take();
        let _ = self.target.take();
        let _ = self.device.take();

        // 2. Detach GWLP_USERDATA before DestroyWindow so late messages never dereference freed state.
        // SAFETY: Clearing `GWLP_USERDATA` on a valid HWND owned by `self` is always safe.
        unsafe { SetWindowLongPtrW(win_hwnd, GWLP_USERDATA, 0) };

        // 3. Destroy the Win32 window.
        // SAFETY: `win_hwnd` was created by `FocusOverlayWindow::create` on this thread.
        let _ = unsafe { DestroyWindow(win_hwnd) };

        // 4. Reclaim the boxed OverlayState.
        if !self.state_ptr.is_null() {
            // SAFETY: `self.state_ptr` was allocated via `Box::into_raw` and is no longer referenced.
            drop(unsafe { Box::from_raw(self.state_ptr) });
            self.state_ptr = std::ptr::null_mut();
        }
    }
}

/// Self-cleaning live smoke test that creates a hidden [`FocusOverlayWindow`] on `monitor.rc_work`,
/// verifies DirectComposition visual + `Commit`, checks extended styles, injects synthetic
/// `VK_ESCAPE`, `VK_LEFT`, `VK_RIGHT`, and `WM_ACTIVATE(WA_INACTIVE)`, verifies queued events,
/// and drops cleanly.
///
/// # Errors
/// Returns [`DomainError::Platform`] or [`DomainError::Validation`] if any step fails.
pub fn run_focus_overlay_smoke_test(
    monitor: &MonitorDescriptor,
) -> Result<FocusOverlaySmokeReport, DomainError> {
    let mut overlay = FocusOverlayWindow::create(FocusOverlayConfig::for_monitor(monitor, false))?;
    let hwnd = overlay.hwnd();
    let visual_ptr = overlay.visual_ptr()?;
    overlay.commit_composition()?;

    // SAFETY: `hwnd` is a live window owned by `overlay`; `GWL_EXSTYLE` is a read-only query.
    let ex_style = unsafe { GetWindowLongPtrW(hwnd.to_win32(), GWL_EXSTYLE) } as u32;
    let required = WS_EX_TOOLWINDOW.0 | WS_EX_NOREDIRECTIONBITMAP.0 | WS_EX_TOPMOST.0;
    let ex_style_ok = (ex_style & required) == required && (ex_style & WS_EX_NOACTIVATE.0) == 0;

    let send = |msg: u32, wparam: usize| {
        // SAFETY: `hwnd` is a live window owned by `overlay` on this thread.
        let _ =
            unsafe { SendMessageW(hwnd.to_win32(), msg, Some(WPARAM(wparam)), Some(LPARAM(0))) };
    };

    send(WM_KEYDOWN, VK_ESCAPE_CODE as usize);
    send(WM_KEYDOWN, VK_LEFT_CODE as usize);
    send(WM_KEYDOWN, VK_RIGHT_CODE as usize);
    send(WM_KEYDOWN, VK_BACK_CODE as usize);
    send(WM_CHAR, 0x1EC7); // Vietnamese 'ệ'
    send(WM_CHAR, 0x0110); // Vietnamese 'Đ'
    send(WM_ACTIVATE, WA_INACTIVE_VALUE);

    let events = overlay.pump_pending_messages();
    let has = |ev: &FocusOverlayEvent| events.contains(ev);

    Ok(FocusOverlaySmokeReport {
        hwnd,
        visual_ptr,
        commit_succeeded: true,
        ex_style_is_focusable_topmost_tool: ex_style_ok,
        escape_event_queued: has(&FocusOverlayEvent::KeyPressed(FocusOverlayKey::Escape)),
        arrow_events_queued: has(&FocusOverlayEvent::KeyPressed(FocusOverlayKey::ArrowLeft))
            && has(&FocusOverlayEvent::KeyPressed(FocusOverlayKey::ArrowRight)),
        focus_lost_queued: has(&FocusOverlayEvent::FocusLost),
        vietnamese_char_events_queued: has(&FocusOverlayEvent::TextCommitted("ệ".to_string()))
            && has(&FocusOverlayEvent::TextCommitted("Đ".to_string())),
        backspace_event_queued: has(&FocusOverlayEvent::KeyPressed(FocusOverlayKey::Backspace)),
    })
}

struct OwnedHimc {
    hwnd: HWND,
    himc: HIMC,
}

impl OwnedHimc {
    fn acquire(hwnd: HWND) -> Option<Self> {
        // SAFETY: `hwnd` is a valid window handle on the current UI thread.
        let himc = unsafe { ImmGetContext(hwnd) };
        if himc.is_invalid() {
            None
        } else {
            Some(Self { hwnd, himc })
        }
    }

    fn read_composition_string(
        &self,
        index: windows::Win32::UI::Input::Ime::IME_COMPOSITION_STRING,
    ) -> String {
        // SAFETY: `self.himc` is a valid acquired IMM32 context; passing `None, 0` queries byte length.
        let byte_len = unsafe { ImmGetCompositionStringW(self.himc, index, None, 0) };
        if byte_len <= 0 {
            return String::new();
        }
        let len_usize = byte_len as usize;
        let mut buf = vec![0u8; len_usize];
        // SAFETY: `buf` has exact capacity `len_usize` matching `ImmGetCompositionStringW`'s query.
        let read_bytes = unsafe {
            ImmGetCompositionStringW(
                self.himc,
                index,
                Some(buf.as_mut_ptr().cast()),
                byte_len as u32,
            )
        };
        if read_bytes <= 0 {
            return String::new();
        }
        let clamped = (read_bytes as usize).min(buf.len());
        decode_ime_utf16_bytes(&buf[..clamped])
    }
}

impl Drop for OwnedHimc {
    fn drop(&mut self) {
        // SAFETY: Releases the `HIMC` acquired for `self.hwnd` via `ImmGetContext`.
        let _ = unsafe { ImmReleaseContext(self.hwnd, self.himc) };
    }
}

fn ensure_overlay_class_registered(hinstance: HINSTANCE) -> Result<u16, DomainError> {
    let result = OVERLAY_CLASS_ATOM.get_or_init(|| {
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(overlay_wnd_proc),
            hInstance: hinstance,
            lpszClassName: w!("GlassDeskFocusOverlay"),
            ..Default::default()
        };

        // SAFETY: `wc` is initialized with valid `cbSize`, static `overlay_wnd_proc`, and static class name.
        let atom = unsafe { RegisterClassExW(&wc) };
        if atom == 0 {
            Err("RegisterClassExW failed for GlassDeskFocusOverlay".to_string())
        } else {
            Ok(atom)
        }
    });

    match result {
        Ok(atom) => Ok(*atom),
        Err(msg) => Err(DomainError::Platform(msg.clone())),
    }
}

// SAFETY: Registered Win32 window procedure for `"GlassDeskFocusOverlay"`.
// Wrapped in `catch_unwind` so no Rust panic can ever unwind across the `extern "system"` FFI boundary.
unsafe extern "system" fn overlay_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let res = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: `GWLP_USERDATA` holds either 0 or a valid `*mut OverlayState` owned by
        // `FocusOverlayWindow` on this same UI thread.
        let raw_state = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut OverlayState;
        if raw_state.is_null() {
            // SAFETY: No state attached yet (e.g., during WM_NCCREATE / teardown).
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }

        // SAFETY: `raw_state` is non-null, properly aligned, and exclusively accessed on this thread.
        let state = unsafe { &mut *raw_state };

        let push_event = |ev: FocusOverlayEvent| {
            if let Ok(mut queue) = state.events.lock() {
                queue.push(ev);
            }
        };

        match msg {
            WM_CHAR => {
                if let Some(text) =
                    decode_utf16_char_unit(&mut state.pending_high_surrogate, wparam.0 as u16)
                {
                    push_event(FocusOverlayEvent::TextCommitted(text));
                }
                return LRESULT(0);
            }
            WM_IME_STARTCOMPOSITION => {
                state.pending_high_surrogate = None;
                return LRESULT(0);
            }
            WM_IME_COMPOSITION => {
                let flags = lparam.0 as u32;
                let mut handled = false;
                if let Some(himc) = OwnedHimc::acquire(hwnd) {
                    if (flags & GCS_RESULTSTR.0) != 0 {
                        let committed = himc.read_composition_string(GCS_RESULTSTR);
                        if !committed.is_empty() {
                            push_event(FocusOverlayEvent::TextCommitted(committed));
                        }
                        push_event(FocusOverlayEvent::ImePreedit {
                            text: String::new(),
                        });
                        handled = true;
                    }
                    if (flags & GCS_COMPSTR.0) != 0 {
                        let comp = himc.read_composition_string(GCS_COMPSTR);
                        push_event(FocusOverlayEvent::ImePreedit { text: comp });
                        handled = true;
                    }
                }
                if handled {
                    return LRESULT(0);
                }
            }
            WM_IME_ENDCOMPOSITION => {
                state.pending_high_surrogate = None;
                push_event(FocusOverlayEvent::ImeEnded);
                return LRESULT(0);
            }
            _ => {}
        }

        if let Some(ev) = translate_overlay_message(msg, wparam.0, lparam.0) {
            push_event(ev);
            if msg != WM_ACTIVATE {
                return LRESULT(0);
            }
        }

        // SAFETY: Unhandled messages and `WM_ACTIVATE` delegate to `DefWindowProcW`.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }));

    match res {
        Ok(lresult) => lresult,
        Err(_) => {
            // SAFETY: Fallback to `DefWindowProcW` if a panic was caught.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}
