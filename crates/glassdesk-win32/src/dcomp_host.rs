//! DirectComposition (`WS_EX_NOREDIRECTIONBITMAP`) desktop surface host window.

use std::mem::size_of;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use glassdesk_core::{DomainError, RectI32};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice2, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::Dwm::{
    DWMWA_EXCLUDED_FROM_PEEK, DWMWA_TRANSITIONS_FORCEDISABLED, DwmSetWindowAttribute,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{RegisterDragDrop, RevokeDragDrop};
use windows::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EVENT_SYSTEM_FOREGROUND,
    GWLP_USERDATA, GetClassNameW, GetWindowLongPtrW, HTCLIENT, IDC_ARROW, IDC_HAND, IDC_SIZEALL,
    IDC_SIZENWSE, LoadCursorW, MA_NOACTIVATE, MSG, PM_REMOVE, PeekMessageW, RegisterClassExW,
    SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOZORDER, SendMessageW, SetCursor,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage, WINDOW_EX_STYLE,
    WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_CAPTURECHANGED, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCHITTEST, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_SETCURSOR, WM_WINDOWPOSCHANGING, WNDCLASSEXW, WS_EX_NOREDIRECTIONBITMAP, WS_POPUP,
};
use windows::core::{Interface, w};

use crate::com::OleApartmentGuard;
use crate::desktop_pin::{DesktopPinReport, DesktopPinner, pin_window_above_desktop_shell};
use crate::drop_target::DesktopDropTarget;
use crate::events::{SystemMessageRegistry, Win32SystemEvent};
use crate::handle::{DCompVisualPtr, NativeHwnd};
use crate::hit_test::{HitTestDecision, HitTestRegionMap, apply_window_hit_region};
use crate::monitor::MonitorDescriptor;

/// Win32 `WM_MOUSELEAVE` message constant (`0x02A3`).
const WM_MOUSELEAVE_MSG: u32 = 0x02A3;

/// Win32 `HTTRANSPARENT` hit-test constant (`-1`).
const HTTRANSPARENT_VAL: isize = -1;

/// Win32 `WM_POWERBROADCAST` message constant (`0x0218`).
const WM_POWERBROADCAST_MSG: u32 = 0x0218;
/// Win32 `PBT_APMRESUMESUSPEND` (`0x0007`) and `PBT_APMRESUMEAUTOMATIC` (`0x0012`).
const PBT_APMRESUMESUSPEND_VAL: usize = 0x0007;
const PBT_APMRESUMEAUTOMATIC_VAL: usize = 0x0012;

/// Default outer padding in pixels around interactive glass cards for shadow/glow regions.
pub const DEFAULT_HIT_REGION_PADDING_PX: i32 = 16;

static SURFACE_CLASS_ATOM: OnceLock<Result<u16, String>> = OnceLock::new();

/// Configuration for creating a [`DesktopSurfaceWindow`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SurfaceConfig {
    /// Stable Windows monitor device identifier (e.g., `\\.\DISPLAY1`).
    pub monitor_device_id: String,
    /// Target window bounds in virtual desktop coordinates (strictly `monitor.rc_work`).
    pub bounds: RectI32,
    /// Pixel padding inflated around each interactive glass card in `SetWindowRgn`.
    pub hit_region_padding_px: i32,
    /// Whether to display the window immediately upon creation (`false` for headless smoke tests).
    pub initially_visible: bool,
}

impl SurfaceConfig {
    /// Creates a [`SurfaceConfig`] aligned strictly to `monitor.rc_work`.
    #[must_use]
    pub fn for_monitor(monitor: &MonitorDescriptor, initially_visible: bool) -> Self {
        Self {
            monitor_device_id: monitor.device_id.clone(),
            bounds: monitor.rc_work,
            hit_region_padding_px: DEFAULT_HIT_REGION_PADDING_PX,
            initially_visible,
        }
    }
}

/// OS-neutral cursor shape requested for the desktop surface (`ADR-002`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DesktopCursorStyle {
    /// Standard desktop arrow cursor.
    #[default]
    Default,
    /// Pointing hand cursor for clickable controls.
    PointerHand,
    /// Four-way move cursor for dragging cards/widgets.
    MoveAll,
    /// Diagonal NW-SE resize cursor for widget corner resizing.
    ResizeNwSe,
}

/// Mouse button classification emitted by [`DesktopSurfaceEvent::MouseButton`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButtonKind {
    /// Primary (left) mouse button.
    Left,
    /// Secondary (right) mouse button.
    Right,
}

/// OS-neutral event queued by [`DesktopSurfaceWindow`] and drained on the UI thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopSurfaceEvent {
    /// Translated Win32 system/shell notification.
    System(Win32SystemEvent),
    /// Pointer moved over an interactive region of the desktop surface.
    PointerMoved {
        /// Client-local X coordinate in pixels.
        client_x: i32,
        /// Client-local Y coordinate in pixels.
        client_y: i32,
    },
    /// Pointer left the desktop surface window.
    PointerLeft,
    /// Mouse button pressed or released over an interactive region.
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
    /// Surface bounds were updated (e.g., after work-area or DPI change).
    BoundsUpdated(RectI32),
    /// External OLE `CF_HDROP` drag hovered over the surface.
    ExternalDragOver {
        /// Client-local X coordinate in pixels.
        client_x: i32,
        /// Client-local Y coordinate in pixels.
        client_y: i32,
    },
    /// External OLE `CF_HDROP` drag left the surface without dropping.
    ExternalDragLeave,
    /// External files or shortcuts were dropped onto the surface via OLE `CF_HDROP`.
    ExternalFilesDropped {
        /// Client-local X coordinate in pixels.
        client_x: i32,
        /// Client-local Y coordinate in pixels.
        client_y: i32,
        /// Dropped local filesystem paths extracted via `DragQueryFileW`.
        paths: Vec<PathBuf>,
    },
    /// Display topology or resolution changed (`WM_DISPLAYCHANGE`).
    DisplayChanged,
    /// System resumed from sleep or hibernation (`WM_POWERBROADCAST`).
    PowerResumed,
    /// Win32 mouse capture was lost (`WM_CAPTURECHANGED`).
    CaptureLost,
}

/// Diagnostic report returned by [`run_dcomp_surface_smoke_test`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DCompSmokeReport {
    /// Handle of the tested `DesktopSurfaceWindow` (destroyed before this report returns).
    pub hwnd: NativeHwnd,
    /// Non-null `IDCompositionVisual*` handle acquired from the DirectComposition tree.
    pub visual_ptr: DCompVisualPtr,
    /// Desktop pinning report from `DesktopPinner`.
    pub pin_report: DesktopPinReport,
    /// Confirmed `WM_NCHITTEST` returned `HTCLIENT` for a point inside an interactive card rect.
    pub nchittest_inside_is_client: bool,
    /// Confirmed `WM_NCHITTEST` returned `HTTRANSPARENT` for a point outside all card rects.
    pub nchittest_outside_is_transparent: bool,
    /// Confirmed `IDCompositionDevice::Commit` succeeded.
    pub commit_succeeded: bool,
    /// Confirmed OLE `RegisterDragDrop` succeeded on this surface.
    pub ole_drop_registered: bool,
    /// Confirmed `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)` guard is active.
    pub foreground_hook_active: bool,
}

static FOREGROUND_SURFACE_HWND: AtomicIsize = AtomicIsize::new(0);

struct WindowState {
    bounds: RectI32,
    hit_map: HitTestRegionMap,
    registry: SystemMessageRegistry,
    events: Arc<Mutex<Vec<DesktopSurfaceEvent>>>,
    cursor_style: DesktopCursorStyle,
}

/// Borderless, alpha-composited DirectComposition desktop surface host pinned to the desktop layer.
///
/// Owns the Win32 `HWND`, the DirectComposition `IDCompositionDevice` / `IDCompositionTarget` /
/// root `IDCompositionVisual`, the OLE `IDropTarget` registration, and the cross-process
/// click-through `HitTestRegionMap`.
pub struct DesktopSurfaceWindow {
    hwnd: NativeHwnd,
    pin_report: DesktopPinReport,
    hit_region_padding_px: i32,
    ole_drop_registered: bool,
    foreground_hook: Option<HWINEVENTHOOK>,
    state_ptr: *mut WindowState,
    // Ordered in strict reverse dependency order for clean COM/OLE teardown.
    visual: Option<IDCompositionVisual>,
    target: Option<IDCompositionTarget>,
    device: Option<IDCompositionDevice>,
    _ole_guard: Option<OleApartmentGuard>,
}

impl DesktopSurfaceWindow {
    /// Creates, pins, and initializes a DirectComposition-backed [`DesktopSurfaceWindow`].
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if `config.bounds` is invalid, or
    /// [`DomainError::Platform`] if window class registration, window creation, desktop pinning,
    /// or DirectComposition initialization fails.
    pub fn create(config: SurfaceConfig) -> Result<Self, DomainError> {
        if !config.bounds.is_valid() {
            return Err(DomainError::Validation(
                "DesktopSurfaceWindow bounds must have positive width and height".into(),
            ));
        }

        let ole_guard = OleApartmentGuard::initialize()?;
        let registry = SystemMessageRegistry::register()?;
        let hinstance = current_module_hinstance()?;
        ensure_surface_class_registered(hinstance)?;

        let ex_style =
            WINDOW_EX_STYLE(DesktopPinner::DESKTOP_SURFACE_EX_STYLE | WS_EX_NOREDIRECTIONBITMAP.0);

        let shared_events = Arc::new(Mutex::new(Vec::new()));
        let boxed_state = Box::new(WindowState {
            bounds: config.bounds,
            hit_map: HitTestRegionMap::new(),
            registry,
            events: Arc::clone(&shared_events),
            cursor_style: DesktopCursorStyle::Default,
        });
        let state_ptr = Box::into_raw(boxed_state);

        // SAFETY: The class `"GlassDeskDesktopSurface"` is registered on `hinstance` and
        // `config.bounds` is validated. `state_ptr` is attached via `GWLP_USERDATA` after creation.
        let win_hwnd = match unsafe {
            CreateWindowExW(
                ex_style,
                w!("GlassDeskDesktopSurface"),
                w!("GlassDeskDesktopSurface"),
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
                // SAFETY: `CreateWindowExW` failed so `state_ptr` was never attached to any window.
                drop(unsafe { Box::from_raw(state_ptr) });
                return Err(DomainError::Platform(format!(
                    "CreateWindowExW failed for DesktopSurfaceWindow ({}): {err}",
                    config.monitor_device_id
                )));
            }
        };

        let Some(hwnd) = NativeHwnd::from_win32(win_hwnd) else {
            // SAFETY: `state_ptr` was never attached; free it before returning.
            drop(unsafe { Box::from_raw(state_ptr) });
            return Err(DomainError::Platform(
                "CreateWindowExW returned null HWND".into(),
            ));
        };

        // SAFETY: `win_hwnd` is valid and owned by this struct; `state_ptr` remains valid until `Drop`
        // clears `GWLP_USERDATA` and destroys the window.
        unsafe { SetWindowLongPtrW(win_hwnd, GWLP_USERDATA, state_ptr as isize) };

        let mut surface = Self {
            hwnd,
            pin_report: DesktopPinReport {
                topology: crate::DesktopTopology::FallbackUnowned,
                owner_hwnd: None,
                pinned_bottom: false,
            },
            hit_region_padding_px: config.hit_region_padding_px.max(0),
            ole_drop_registered: false,
            foreground_hook: None,
            state_ptr,
            visual: None,
            target: None,
            device: None,
            _ole_guard: Some(ole_guard),
        };

        let drop_target = DesktopDropTarget::create_com_target(hwnd, shared_events);
        // SAFETY: `OleInitialize` succeeded on this STA thread, `win_hwnd` is valid, and
        // `RevokeDragDrop` is guaranteed to run in `Drop` before `DestroyWindow` and `OleUninitialize`.
        match unsafe { RegisterDragDrop(win_hwnd, &drop_target) } {
            Ok(()) => {
                surface.ole_drop_registered = true;
            }
            Err(err) => {
                tracing::warn!(error = %err, "RegisterDragDrop failed on DesktopSurfaceWindow");
            }
        }

        surface.pin_report = DesktopPinner::pin_window_to_desktop(hwnd)?;
        apply_dwm_desktop_attributes(win_hwnd);

        FOREGROUND_SURFACE_HWND.store(hwnd.as_raw(), Ordering::Release);
        // SAFETY: `foreground_win_event_proc` is a static `extern "system" fn` wrapped in
        // `catch_unwind`; `WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS` requires no DLL injection
        // and runs on this UI message loop thread. Unhooked in `Drop`.
        let hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(foreground_win_event_proc),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            )
        };
        if !hook.is_invalid() && !hook.0.is_null() {
            surface.foreground_hook = Some(hook);
        }

        // SAFETY: `DCompositionCreateDevice2(None)` creates a standalone DirectComposition device
        // compatible with DX12 swapchains and `WS_EX_NOREDIRECTIONBITMAP` windows.
        let device: IDCompositionDevice =
            unsafe { DCompositionCreateDevice2(None) }.map_err(|err| {
                DomainError::Platform(format!("DCompositionCreateDevice2 failed: {err}"))
            })?;

        // SAFETY: `win_hwnd` is a valid HWND on this thread; `topmost = true` binds the visual tree
        // to the window's DirectComposition surface.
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

        surface.visual = Some(visual);
        surface.target = Some(target);
        surface.device = Some(device);

        // Start 100% click-through until interactive glass card regions are registered.
        surface.apply_current_hit_region()?;

        if config.initially_visible {
            // SAFETY: Shows the surface without activating or stealing focus from foreground apps.
            let _ = unsafe { ShowWindow(win_hwnd, SW_SHOWNOACTIVATE) };
            let _ = pin_window_above_desktop_shell(hwnd)?;
        }

        Ok(surface)
    }

    /// Returns the opaque OS-neutral handle of this desktop surface window.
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

    /// Returns the current bounding rectangle (`rcWork`) of this surface window.
    #[must_use]
    pub fn bounds(&self) -> RectI32 {
        // SAFETY: `self.state_ptr` is owned by `self` and valid for the entire lifetime of `self`.
        unsafe { (*self.state_ptr).bounds }
    }

    /// Returns the most recent [`DesktopPinReport`] for this surface.
    #[must_use]
    pub const fn pin_report(&self) -> &DesktopPinReport {
        &self.pin_report
    }

    /// Returns `true` if OLE `IDropTarget` (`RegisterDragDrop`) is currently registered on this window.
    #[must_use]
    pub const fn is_ole_drop_registered(&self) -> bool {
        self.ole_drop_registered
    }

    /// Returns `true` if the `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)` Z-order guard is active.
    #[must_use]
    pub const fn is_foreground_hook_active(&self) -> bool {
        self.foreground_hook.is_some()
    }

    /// Shows (`SW_SHOWNOACTIVATE`) or hides (`SW_HIDE`) the desktop surface without stealing focus.
    ///
    /// # Errors
    /// Returns [`DomainError`] if re-pinning above `Progman` fails when showing.
    pub fn set_visible(&mut self, visible: bool) -> Result<(), DomainError> {
        let cmd = if visible { SW_SHOWNOACTIVATE } else { SW_HIDE };
        // SAFETY: `self.hwnd` is a valid live window owned by this thread; `SW_SHOWNOACTIVATE`
        // never steals foreground focus from active user windows.
        let _ = unsafe { ShowWindow(self.hwnd.to_win32(), cmd) };
        if visible {
            let _ = pin_window_above_desktop_shell(self.hwnd)?;
        }
        Ok(())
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

    /// Replaces the interactive client-local hit-test rectangles and updates the Win32 `HRGN`
    /// so empty desktop regions pass clicks cross-process to Windows Explorer.
    ///
    /// # Errors
    /// Returns [`DomainError::Platform`] if `SetWindowRgn` fails.
    pub fn set_hit_regions(&mut self, rects: Vec<RectI32>) -> Result<(), DomainError> {
        // SAFETY: Exclusive `&mut self` guarantees no concurrent access to `state_ptr` on the UI thread.
        unsafe { (*self.state_ptr).hit_map.set_regions(rects) };
        self.apply_current_hit_region()
    }

    /// Enables or disables full-surface pointer capture (e.g., during active desktop dragging).
    ///
    /// # Errors
    /// Returns [`DomainError::Platform`] if `SetWindowRgn` fails.
    pub fn set_full_pointer_capture(&mut self, enabled: bool) -> Result<(), DomainError> {
        // SAFETY: Exclusive `&mut self` guarantees no concurrent access to `state_ptr`.
        unsafe { (*self.state_ptr).hit_map.set_full_capture(enabled) };
        self.apply_current_hit_region()
    }

    /// Updates the OS-neutral cursor style applied on `WM_SETCURSOR` (`HTCLIENT`).
    pub fn set_cursor_style(&mut self, style: DesktopCursorStyle) {
        // SAFETY: Exclusive `&mut self` guarantees no concurrent access to `state_ptr` on the UI thread.
        let changed = unsafe {
            let state = &mut *self.state_ptr;
            let diff = state.cursor_style != style;
            state.cursor_style = style;
            diff
        };
        if changed {
            apply_win32_cursor(style);
        }
    }

    /// Acquires or releases Win32 mouse capture (`SetCapture` / `ReleaseCapture`) for smooth
    /// drag-to-move and corner drag-to-resize even when the pointer moves fast outside card bounds.
    pub fn set_mouse_capture(&mut self, capture: bool) {
        if capture {
            // SAFETY: `self.hwnd` is a valid top-level window on the current UI thread.
            let _ = unsafe { SetCapture(self.hwnd.to_win32()) };
        } else {
            // SAFETY: Releases mouse capture held by this thread cleanly.
            let _ = unsafe { ReleaseCapture() };
        }
    }

    /// Moves and resizes this surface to `rc_work` without activating, preserving `HWND_BOTTOM`.
    ///
    /// # Errors
    /// Returns [`DomainError::Validation`] if `rc_work` is degenerate, or [`DomainError::Platform`]
    /// if `SetWindowPos` fails.
    pub fn set_bounds(&mut self, rc_work: RectI32) -> Result<(), DomainError> {
        if !rc_work.is_valid() {
            return Err(DomainError::Validation(
                "DesktopSurfaceWindow::set_bounds requires a valid positive RectI32".into(),
            ));
        }

        // SAFETY: `self.hwnd` is valid; `SetWindowPos` moves/resizes to `rc_work` without activating.
        unsafe {
            SetWindowPos(
                self.hwnd.to_win32(),
                None,
                rc_work.left,
                rc_work.top,
                rc_work.width(),
                rc_work.height(),
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        }
        .map_err(|err| DomainError::Platform(format!("SetWindowPos(set_bounds) failed: {err}")))?;
        let _ = pin_window_above_desktop_shell(self.hwnd)?;

        // SAFETY: Exclusive `&mut self` grants safe mutation of `WindowState`.
        unsafe {
            (*self.state_ptr).bounds = rc_work;
            if let Ok(mut queue) = (*self.state_ptr).events.lock() {
                queue.push(DesktopSurfaceEvent::BoundsUpdated(rc_work));
            }
        }
        Ok(())
    }

    /// Non-blockingly pumps all queued Win32 messages for this window and returns translated events.
    pub fn pump_pending_messages(&mut self) -> Vec<DesktopSurfaceEvent> {
        let win_hwnd = self.hwnd.to_win32();
        let mut msg = MSG::default();

        // SAFETY: Standard non-blocking Win32 message pump scoped to `win_hwnd` on the owning UI thread.
        while unsafe { PeekMessageW(&mut msg, Some(win_hwnd), 0, 0, PM_REMOVE) }.as_bool() {
            // SAFETY: Translates and dispatches the dequeued Win32 message to `surface_wnd_proc`.
            let _ = unsafe { TranslateMessage(&msg) };
            // SAFETY: Dispatches to the window procedure owned by this thread.
            let _ = unsafe { DispatchMessageW(&msg) };
        }

        // SAFETY: `self.state_ptr` is valid for the lifetime of `self`.
        unsafe {
            (*self.state_ptr)
                .events
                .lock()
                .map(|mut q| std::mem::take(&mut *q))
                .unwrap_or_default()
        }
    }

    /// Re-inspects the desktop hierarchy and re-applies desktop pinning after an Explorer restart.
    ///
    /// # Errors
    /// Returns [`DomainError::Platform`] if re-pinning fails.
    pub fn reattach_desktop_pin(&mut self) -> Result<DesktopPinReport, DomainError> {
        let report = DesktopPinner::reattach_after_explorer_restart(self.hwnd)?;
        self.pin_report = report;
        Ok(report)
    }

    fn apply_current_hit_region(&self) -> Result<(), DomainError> {
        // SAFETY: `self.state_ptr` is valid for the lifetime of `self`.
        let hit_map = unsafe { &(*self.state_ptr).hit_map };
        apply_window_hit_region(self.hwnd, hit_map, self.hit_region_padding_px)
    }
}

impl Drop for DesktopSurfaceWindow {
    fn drop(&mut self) {
        let win_hwnd = self.hwnd.to_win32();

        if FOREGROUND_SURFACE_HWND.load(Ordering::Acquire) == self.hwnd.as_raw() {
            FOREGROUND_SURFACE_HWND.store(0, Ordering::Release);
        }
        if let Some(hook) = self.foreground_hook.take() {
            // SAFETY: `hook` was returned by `SetWinEventHook` on this UI thread.
            let _ = unsafe { UnhookWinEvent(hook) };
        }

        // 1. Revoke OLE IDropTarget strictly BEFORE DestroyWindow and OleUninitialize.
        if self.ole_drop_registered {
            // SAFETY: `win_hwnd` is still alive and registered via `RegisterDragDrop` on this STA thread.
            let _ = unsafe { RevokeDragDrop(win_hwnd) };
            self.ole_drop_registered = false;
        }

        // 2. Release DirectComposition COM interfaces in strict reverse dependency order.
        let _ = self.visual.take();
        let _ = self.target.take();
        let _ = self.device.take();

        // 3. Detach GWLP_USERDATA before DestroyWindow so WM_DESTROY/WM_NCDESTROY never dereference freed state.
        // SAFETY: Clearing `GWLP_USERDATA` on a valid HWND owned by `self` is always safe.
        unsafe { SetWindowLongPtrW(win_hwnd, GWLP_USERDATA, 0) };

        // 4. Destroy the Win32 window.
        // SAFETY: `win_hwnd` was created by `DesktopSurfaceWindow::create` on this thread and destroyed once.
        let _ = unsafe { DestroyWindow(win_hwnd) };

        // 5. Reclaim the boxed WindowState.
        if !self.state_ptr.is_null() {
            // SAFETY: `self.state_ptr` was allocated with `Box::into_raw` and is no longer referenced by `GWLP_USERDATA`.
            drop(unsafe { Box::from_raw(self.state_ptr) });
            self.state_ptr = std::ptr::null_mut();
        }

        // 6. Uninitialize OLE last, after all OLE/COM objects and HWNDs are released.
        let _ = self._ole_guard.take();
    }
}

/// Self-cleaning live smoke test that creates a hidden [`DesktopSurfaceWindow`] on `monitor.rc_work`,
/// verifies DirectComposition visual acquisition + `Commit`, updates hit-test regions, and verifies
/// live `WM_NCHITTEST` `HTCLIENT` vs `HTTRANSPARENT` responses before dropping cleanly.
///
/// # Errors
/// Returns [`DomainError::Platform`] or [`DomainError::Validation`] if any step fails.
pub fn run_dcomp_surface_smoke_test(
    monitor: &MonitorDescriptor,
) -> Result<DCompSmokeReport, DomainError> {
    let config = SurfaceConfig::for_monitor(monitor, false);
    let mut surface = DesktopSurfaceWindow::create(config)?;

    let hwnd = surface.hwnd();
    let visual_ptr = surface.visual_ptr()?;
    let pin_report = *surface.pin_report();
    let ole_drop_registered = surface.is_ole_drop_registered();

    // Register two sample interactive glass card rects in client-local coordinates.
    let card_a = RectI32 {
        left: 40,
        top: 40,
        right: 240,
        bottom: 240,
    };
    let card_b = RectI32 {
        left: 300,
        top: 40,
        right: 500,
        bottom: 240,
    };
    surface.set_hit_regions(vec![card_a, card_b])?;

    let bounds = surface.bounds();
    let inside_screen_x = bounds.left.saturating_add(100);
    let inside_screen_y = bounds.top.saturating_add(100);
    let outside_screen_x = bounds.left.saturating_add(5);
    let outside_screen_y = bounds.top.saturating_add(5);

    // SAFETY: `hwnd` is a live window owned by `surface` on this thread; `WM_NCHITTEST` is a
    // read-only geometric query expecting packed signed 16-bit screen coordinates in `lparam`.
    let inside_hit = unsafe {
        SendMessageW(
            hwnd.to_win32(),
            WM_NCHITTEST,
            Some(WPARAM(0)),
            Some(pack_screen_lparam(inside_screen_x, inside_screen_y)),
        )
    };
    // SAFETY: Same preconditions as above for a point outside all registered card rects.
    let outside_hit = unsafe {
        SendMessageW(
            hwnd.to_win32(),
            WM_NCHITTEST,
            Some(WPARAM(0)),
            Some(pack_screen_lparam(outside_screen_x, outside_screen_y)),
        )
    };

    // Exercise full capture -> empty pass-through transitions and DirectComposition commit.
    surface.set_full_pointer_capture(true)?;
    surface.set_full_pointer_capture(false)?;
    surface.set_hit_regions(Vec::new())?;
    surface.commit_composition()?;
    let _ = surface.pump_pending_messages();

    Ok(DCompSmokeReport {
        hwnd,
        visual_ptr,
        pin_report,
        nchittest_inside_is_client: inside_hit == LRESULT(HTCLIENT as isize),
        nchittest_outside_is_transparent: outside_hit == LRESULT(HTTRANSPARENT_VAL),
        commit_succeeded: true,
        ole_drop_registered,
        foreground_hook_active: surface.is_foreground_hook_active(),
    })
}

pub(crate) fn current_module_hinstance() -> Result<HINSTANCE, DomainError> {
    // SAFETY: `GetModuleHandleW(None)` retrieves the current executable's module handle.
    let hmodule = unsafe { GetModuleHandleW(None) }
        .map_err(|err| DomainError::Platform(format!("GetModuleHandleW failed: {err}")))?;
    Ok(HINSTANCE(hmodule.0))
}

fn ensure_surface_class_registered(hinstance: HINSTANCE) -> Result<u16, DomainError> {
    let result = SURFACE_CLASS_ATOM.get_or_init(|| {
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(surface_wnd_proc),
            hInstance: hinstance,
            lpszClassName: w!("GlassDeskDesktopSurface"),
            ..Default::default()
        };

        // SAFETY: `wc` is initialized with valid `cbSize`, static `surface_wnd_proc`, and static class name.
        let atom = unsafe { RegisterClassExW(&wc) };
        if atom == 0 {
            Err("RegisterClassExW failed for GlassDeskDesktopSurface".to_string())
        } else {
            Ok(atom)
        }
    });

    match result {
        Ok(atom) => Ok(*atom),
        Err(msg) => Err(DomainError::Platform(msg.clone())),
    }
}

fn apply_dwm_desktop_attributes(win_hwnd: HWND) {
    let enabled: u32 = 1;
    let attr_size = size_of::<u32>() as u32;

    // SAFETY: `enabled` is a valid stack `u32` matching the documented `BOOL` size for `DWMWA_EXCLUDED_FROM_PEEK`.
    if let Err(err) = unsafe {
        DwmSetWindowAttribute(
            win_hwnd,
            DWMWA_EXCLUDED_FROM_PEEK,
            (&raw const enabled).cast(),
            attr_size,
        )
    } {
        tracing::warn!(error = %err, "DwmSetWindowAttribute(DWMWA_EXCLUDED_FROM_PEEK) failed");
    }

    // SAFETY: `enabled` is a valid stack `u32` matching `DWMWA_TRANSITIONS_FORCEDISABLED`.
    if let Err(err) = unsafe {
        DwmSetWindowAttribute(
            win_hwnd,
            DWMWA_TRANSITIONS_FORCEDISABLED,
            (&raw const enabled).cast(),
            attr_size,
        )
    } {
        tracing::warn!(error = %err, "DwmSetWindowAttribute(DWMWA_TRANSITIONS_FORCEDISABLED) failed");
    }
}

pub(crate) const fn unpack_signed_coords(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam.0 as i16) as i32;
    let y = ((lparam.0 >> 16) as i16) as i32;
    (x, y)
}

const fn pack_screen_lparam(x: i32, y: i32) -> LPARAM {
    let lo = (x as i16 as u16) as usize;
    let hi = ((y as i16 as u16) as usize) << 16;
    LPARAM((lo | hi) as isize)
}

// SAFETY: Registered Win32 window procedure for `"GlassDeskDesktopSurface"`.
// Wrapped in `catch_unwind` so no Rust panic can ever unwind across the `extern "system"` FFI boundary.
unsafe extern "system" fn surface_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let res = catch_unwind(AssertUnwindSafe(|| {
        if msg == WM_WINDOWPOSCHANGING {
            let _ = DesktopPinner::apply_bottom_zorder_to_windowpos(lparam.0);
            // SAFETY: Continue default Win32 processing after clamping `hwndInsertAfter`.
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }

        if msg == WM_MOUSEACTIVATE {
            return LRESULT(MA_NOACTIVATE as isize);
        }

        // SAFETY: `GWLP_USERDATA` holds either 0 or a valid `*mut WindowState` owned by
        // `DesktopSurfaceWindow` on this same UI thread.
        let raw_state = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
        if raw_state.is_null() {
            // SAFETY: No state attached yet (e.g. during WM_NCCREATE / teardown); delegate to default.
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }

        // SAFETY: `raw_state` is non-null, properly aligned, and exclusively accessed on the UI thread.
        let state = unsafe { &mut *raw_state };

        if msg == WM_NCHITTEST {
            let (screen_x, screen_y) = unpack_signed_coords(lparam);
            return match state.hit_map.test_screen_point(
                state.bounds.left,
                state.bounds.top,
                screen_x,
                screen_y,
            ) {
                HitTestDecision::ClientInteractive => LRESULT(HTCLIENT as isize),
                HitTestDecision::PassThrough => LRESULT(HTTRANSPARENT_VAL),
            };
        }

        if let Some(sys_ev) = state.registry.translate_message(msg, wparam.0, lparam.0) {
            if sys_ev == Win32SystemEvent::ExplorerRestarted
                && let Some(native_hwnd) = NativeHwnd::from_win32(hwnd)
            {
                let _ = DesktopPinner::reattach_after_explorer_restart(native_hwnd);
            }
            if let Ok(mut queue) = state.events.lock() {
                queue.push(DesktopSurfaceEvent::System(sys_ev));
                if sys_ev == Win32SystemEvent::DisplayTopologyChanged {
                    queue.push(DesktopSurfaceEvent::DisplayChanged);
                }
            }
            // SAFETY: Allow default processing for system notifications.
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }

        if msg == WM_POWERBROADCAST_MSG
            && (wparam.0 == PBT_APMRESUMEAUTOMATIC_VAL || wparam.0 == PBT_APMRESUMESUSPEND_VAL)
        {
            if let Ok(mut queue) = state.events.lock() {
                queue.push(DesktopSurfaceEvent::PowerResumed);
            }
            // SAFETY: Continue default Win32 power broadcast handling.
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }

        let push_ui_event = |ev: DesktopSurfaceEvent| {
            if let Ok(mut queue) = state.events.lock() {
                queue.push(ev);
            }
        };

        match msg {
            WM_MOUSEMOVE => {
                let (client_x, client_y) = unpack_signed_coords(lparam);
                push_ui_event(DesktopSurfaceEvent::PointerMoved { client_x, client_y });
                LRESULT(0)
            }
            WM_MOUSELEAVE_MSG => {
                push_ui_event(DesktopSurfaceEvent::PointerLeft);
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let (client_x, client_y) = unpack_signed_coords(lparam);
                push_ui_event(DesktopSurfaceEvent::MouseButton {
                    button: MouseButtonKind::Left,
                    pressed: true,
                    client_x,
                    client_y,
                });
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let (client_x, client_y) = unpack_signed_coords(lparam);
                push_ui_event(DesktopSurfaceEvent::MouseButton {
                    button: MouseButtonKind::Left,
                    pressed: false,
                    client_x,
                    client_y,
                });
                LRESULT(0)
            }
            WM_RBUTTONDOWN => {
                let (client_x, client_y) = unpack_signed_coords(lparam);
                push_ui_event(DesktopSurfaceEvent::MouseButton {
                    button: MouseButtonKind::Right,
                    pressed: true,
                    client_x,
                    client_y,
                });
                LRESULT(0)
            }
            WM_RBUTTONUP => {
                let (client_x, client_y) = unpack_signed_coords(lparam);
                push_ui_event(DesktopSurfaceEvent::MouseButton {
                    button: MouseButtonKind::Right,
                    pressed: false,
                    client_x,
                    client_y,
                });
                LRESULT(0)
            }
            WM_SETCURSOR => {
                let hit_code = (lparam.0 & 0xFFFF) as i16 as i32;
                if hit_code == HTCLIENT as i32 {
                    apply_win32_cursor(state.cursor_style);
                    return LRESULT(1);
                }
                // SAFETY: Non-client areas delegate to `DefWindowProcW`.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            WM_CAPTURECHANGED => {
                push_ui_event(DesktopSurfaceEvent::CaptureLost);
                LRESULT(0)
            }
            _ => {
                // SAFETY: Unhandled messages delegate directly to Win32 `DefWindowProcW`.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
        }
    }));

    match res {
        Ok(lresult) => lresult,
        Err(_) => {
            // SAFETY: Fallback to `DefWindowProcW` if a panic was caught.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

fn apply_win32_cursor(style: DesktopCursorStyle) {
    let cursor_id = match style {
        DesktopCursorStyle::Default => IDC_ARROW,
        DesktopCursorStyle::PointerHand => IDC_HAND,
        DesktopCursorStyle::MoveAll => IDC_SIZEALL,
        DesktopCursorStyle::ResizeNwSe => IDC_SIZENWSE,
    };
    // SAFETY: `LoadCursorW(None, cursor_id)` loads a shared system cursor; `SetCursor` applies it
    // on the current UI thread.
    if let Ok(hcursor) = unsafe { LoadCursorW(None, cursor_id) } {
        unsafe {
            SetCursor(Some(hcursor));
        }
    }
}

// SAFETY: Registered out-of-context WinEvent callback on the UI thread, wrapped in `catch_unwind`.
unsafe extern "system" fn foreground_win_event_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let surface_raw = FOREGROUND_SURFACE_HWND.load(Ordering::Acquire);
        let Some(surface_hwnd) = NativeHwnd::from_raw(surface_raw) else {
            return;
        };
        if hwnd.0.is_null() {
            return;
        }
        let mut buf = [0u16; 64];
        // SAFETY: `buf` is a stack-allocated 64-unit UTF-16 buffer for `GetClassNameW`.
        let len = unsafe { GetClassNameW(hwnd, &mut buf) };
        if len <= 0 {
            return;
        }
        let class_name = String::from_utf16_lossy(&buf[..len as usize]);
        if class_name == "Progman" || class_name == "WorkerW" {
            let _ = pin_window_above_desktop_shell(surface_hwnd);
        }
    }));
}
