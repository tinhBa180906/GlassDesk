//! Hidden top-level Win32 System Tray (`Shell_NotifyIconW`) & Global Hotkey (`RegisterHotKey`) host (`ADR-002`).
//!
//! Uses a **hidden top-level ownerless window** (`WS_OVERLAPPED`, NOT `WS_VISIBLE`, and explicitly
//! NOT `HWND_MESSAGE`) so Windows delivers the `TaskbarCreated` broadcast when Explorer restarts.

use std::collections::HashSet;
use std::mem::size_of;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, OnceLock};

use glassdesk_core::DomainError;
use windows::Win32::Foundation::{
    ERROR_HOTKEY_ALREADY_REGISTERED, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey,
    UnregisterHotKey,
};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
    GetCursorPos, GetSystemMetrics, GetWindowLongPtrW, HICON, IDI_APPLICATION, IMAGE_ICON,
    LR_DEFAULTCOLOR, LoadIconW, LoadImageW, MSG, PM_REMOVE, PeekMessageW, PostMessageW,
    RegisterClassExW, RegisterWindowMessageW, SM_CXSMICON, SM_CYSMICON, SendMessageW,
    SetForegroundWindow, SetWindowLongPtrW, TranslateMessage, WINDOW_EX_STYLE, WM_APP,
    WM_CONTEXTMENU, WM_HOTKEY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WNDCLASSEXW,
    WS_OVERLAPPED,
};
use windows::core::{PCWSTR, w};

use crate::context_menu::ContextMenuEntry;
use crate::handle::NativeHwnd;

const WM_TRAY_CALLBACK: u32 = WM_APP + 101;
const DEFAULT_TRAY_TOOLTIP: &str = "GlassDesk — Liquid Glass Desktop";

static TRAY_CLASS_ATOM: OnceLock<Result<u16, String>> = OnceLock::new();

/// Modifier flags for registering a Win32 global hotkey (`MOD_NOREPEAT` applied automatically).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HotkeyModifiers {
    /// Require the `Ctrl` modifier.
    pub ctrl: bool,
    /// Require the `Alt` modifier.
    pub alt: bool,
    /// Require the `Shift` modifier.
    pub shift: bool,
    /// Require the `Win` modifier.
    pub win: bool,
}

/// Global hotkey specification (`Ctrl + Alt + G` by default).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeySpec {
    /// Application-defined hotkey identifier (`1..=0xBFFF`).
    pub id: i32,
    /// Required modifier keys.
    pub modifiers: HotkeyModifiers,
    /// Win32 Virtual-Key code (e.g., `0x47` for `'G'`).
    pub virtual_key: u32,
}

impl HotkeySpec {
    /// Default global hotkey (`Ctrl + Alt + G`) toggling desktop overlay visibility.
    #[must_use]
    pub const fn default_toggle_overlay() -> Self {
        Self {
            id: 1,
            modifiers: HotkeyModifiers {
                ctrl: true,
                alt: true,
                shift: false,
                win: false,
            },
            virtual_key: 0x47,
        }
    }
}

/// Outcome of calling [`SystemTrayHost::register_hotkey`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyRegistrationStatus {
    /// Hotkey identifier from [`HotkeySpec::id`].
    pub id: i32,
    /// `true` when `RegisterHotKey` succeeded and is owned by the host.
    pub registered: bool,
    /// `true` when another application already claimed the shortcut (`ERROR_HOTKEY_ALREADY_REGISTERED`).
    pub conflict: bool,
}

/// OS-neutral event emitted by [`SystemTrayHost`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayEvent {
    /// Primary left-click on the tray icon.
    LeftClick,
    /// Left double-click on the tray icon.
    DoubleClick,
    /// Right-click / context menu request on the tray icon at screen coordinates.
    RightClick {
        /// Cursor screen X coordinate in pixels.
        screen_x: i32,
        /// Cursor screen Y coordinate in pixels.
        screen_y: i32,
    },
    /// Registered global hotkey was triggered (`WM_HOTKEY`).
    GlobalHotkeyPressed {
        /// Hotkey identifier.
        id: i32,
    },
    /// Explorer restarted and `TaskbarCreated` automatically re-added the tray icon.
    TrayIconRestored,
}

/// Configuration for [`SystemTrayHost::create`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemTrayConfig {
    /// Tooltip text displayed when hovering over the tray icon (truncated safely to <= 127 UTF-16 units).
    pub tooltip: String,
    /// Application-local tray icon identifier (`NOTIFYICONDATAW.uID`).
    pub icon_uid: u32,
}

impl Default for SystemTrayConfig {
    fn default() -> Self {
        Self {
            tooltip: DEFAULT_TRAY_TOOLTIP.to_string(),
            icon_uid: 1,
        }
    }
}

/// Summary produced by [`run_system_tray_smoke_test`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemTraySmokeReport {
    /// `true` when `Shell_NotifyIconW(NIM_ADD)` succeeded.
    pub tray_added: bool,
    /// `true` when `RegisterWindowMessageW("TaskbarCreated")` returned a non-zero message ID.
    pub taskbar_created_msg_registered: bool,
    /// Registered `TaskbarCreated` message ID.
    pub taskbar_created_msg_id: u32,
    /// Non-fatal hotkey registration result.
    pub hotkey_status: HotkeyRegistrationStatus,
    /// `true` when a synthetic `WM_HOTKEY` was delivered and translated to [`TrayEvent::GlobalHotkeyPressed`].
    pub hotkey_event_queued: bool,
    /// `true` after `SystemTrayHost` dropped cleanly (`NIM_DELETE` + `DestroyWindow`).
    pub clean_teardown: bool,
}

/// Encodes `tooltip` into a 128-unit UTF-16 buffer for `NOTIFYICONDATAW.szTip` without splitting
/// UTF-16 surrogate pairs, always leaving a trailing NUL (`0u16`).
#[must_use]
pub fn encode_tray_tooltip_utf16(tooltip: &str) -> [u16; 128] {
    let mut out = [0u16; 128];
    let mut cursor = 0usize;
    let mut utf16_buf = [0u16; 2];

    for ch in tooltip.chars() {
        let encoded = ch.encode_utf16(&mut utf16_buf);
        if cursor + encoded.len() > 127 {
            break;
        }
        for &mut unit in encoded {
            out[cursor] = unit;
            cursor += 1;
        }
    }
    out[127] = 0;
    out
}

/// Converts [`HotkeyModifiers`] into the Win32 `RegisterHotKey` bitmask (`MOD_NOREPEAT` included).
#[must_use]
pub const fn modifiers_to_win32_mask(modifiers: HotkeyModifiers) -> u32 {
    let mut mask = MOD_NOREPEAT.0;
    if modifiers.alt {
        mask |= MOD_ALT.0;
    }
    if modifiers.ctrl {
        mask |= MOD_CONTROL.0;
    }
    if modifiers.shift {
        mask |= MOD_SHIFT.0;
    }
    if modifiers.win {
        mask |= MOD_WIN.0;
    }
    mask
}

struct TrayWindowState {
    events: Arc<Mutex<Vec<TrayEvent>>>,
    taskbar_created_msg: u32,
    icon_uid: u32,
    icon: HICON,
    tooltip: [u16; 128],
}

/// Hidden top-level Win32 System Tray and Global Hotkey host.
pub struct SystemTrayHost {
    hwnd: HWND,
    native_hwnd: NativeHwnd,
    state_ptr: *mut TrayWindowState,
    events: Arc<Mutex<Vec<TrayEvent>>>,
    registered_hotkeys: HashSet<i32>,
    taskbar_created_msg: u32,
    icon_uid: u32,
    owns_icon: bool,
}

impl std::fmt::Debug for SystemTrayHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SystemTrayHost")
            .field("hwnd", &self.native_hwnd)
            .field("icon_uid", &self.icon_uid)
            .field("registered_hotkeys", &self.registered_hotkeys)
            .finish_non_exhaustive()
    }
}

impl SystemTrayHost {
    /// Creates a hidden top-level ownerless window (NOT `HWND_MESSAGE`) and adds the tray icon
    /// via `Shell_NotifyIconW(NIM_ADD)`.
    ///
    /// # Errors
    /// Returns [`DomainError::Platform`] if window class registration, window creation, or
    /// `Shell_NotifyIconW(NIM_ADD)` fails.
    pub fn create(config: SystemTrayConfig) -> Result<Self, DomainError> {
        let hinstance = current_module_hinstance()?;
        let atom = register_tray_class(hinstance)?;

        let (icon, owns_icon) = load_tray_icon(hinstance)?;

        // SAFETY: `RegisterWindowMessageW` takes a static NUL-terminated UTF-16 literal.
        let taskbar_created_msg = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };

        let events = Arc::new(Mutex::new(Vec::new()));
        let tooltip = encode_tray_tooltip_utf16(&config.tooltip);
        let state_box = Box::new(TrayWindowState {
            events: Arc::clone(&events),
            taskbar_created_msg,
            icon_uid: config.icon_uid,
            icon,
            tooltip,
        });
        let state_ptr = Box::into_raw(state_box);

        // Hidden top-level ownerless WS_OVERLAPPED window (NOT WS_VISIBLE, NOT HWND_MESSAGE)
        // so Windows delivers `TaskbarCreated` broadcasts when Explorer restarts.
        // SAFETY: `atom` was registered in this process and `hinstance` is the current module.
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                windows::core::PCWSTR(usize::from(atom) as *const u16),
                w!("GlassDeskTrayHost"),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hinstance),
                None,
            )
        }
        .map_err(|err| {
            // SAFETY: `CreateWindowExW` failed before attaching `state_ptr`; reclaim allocation.
            let _ = unsafe { Box::from_raw(state_ptr) };
            if owns_icon {
                // SAFETY: `icon` was exclusively loaded by `load_tray_icon` and creation failed.
                let _ = unsafe { DestroyIcon(icon) };
            }
            DomainError::Platform(format!("CreateWindowExW(tray) failed: {err}"))
        })?;

        let Some(native_hwnd) = NativeHwnd::from_raw(hwnd.0 as isize) else {
            // SAFETY: `hwnd` is invalid/null; destroy if non-null and reclaim `state_ptr`.
            let _ = unsafe { DestroyWindow(hwnd) };
            let _ = unsafe { Box::from_raw(state_ptr) };
            if owns_icon {
                // SAFETY: `icon` was exclusively loaded by `load_tray_icon` and creation failed.
                let _ = unsafe { DestroyIcon(icon) };
            }
            return Err(DomainError::Platform(
                "CreateWindowExW(tray) returned null HWND".into(),
            ));
        };

        // SAFETY: `hwnd` is newly created on this thread and `state_ptr` remains valid until `Drop`.
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize) };

        let nid = build_notify_icon_data(hwnd, config.icon_uid, icon, &tooltip);
        // SAFETY: `nid` has valid `cbSize`, live `hwnd`, valid shared `icon`, and NUL-terminated `szTip`.
        let added = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool();
        if !added {
            // SAFETY: Clear `GWLP_USERDATA` before destroying window and freeing `state_ptr`.
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
            let _ = unsafe { DestroyWindow(hwnd) };
            let _ = unsafe { Box::from_raw(state_ptr) };
            if owns_icon {
                // SAFETY: `icon` was exclusively loaded by `load_tray_icon` and `NIM_ADD` failed.
                let _ = unsafe { DestroyIcon(icon) };
            }
            return Err(DomainError::Platform(
                "Shell_NotifyIconW(NIM_ADD) failed".into(),
            ));
        }

        Ok(Self {
            hwnd,
            native_hwnd,
            state_ptr,
            events,
            registered_hotkeys: HashSet::new(),
            taskbar_created_msg,
            icon_uid: config.icon_uid,
            owns_icon,
        })
    }

    /// Returns the OS-neutral [`NativeHwnd`] of the hidden tray host window.
    #[must_use]
    pub const fn hwnd(&self) -> NativeHwnd {
        self.native_hwnd
    }

    /// Returns the `RegisterWindowMessageW("TaskbarCreated")` message ID.
    #[must_use]
    pub const fn taskbar_created_msg_id(&self) -> u32 {
        self.taskbar_created_msg
    }

    /// Updates the system tray hover tooltip via `Shell_NotifyIconW(NIM_MODIFY)`.
    ///
    /// # Errors
    /// Returns [`DomainError::Platform`] if `Shell_NotifyIconW(NIM_MODIFY)` fails.
    pub fn set_tooltip(&mut self, tooltip: &str) -> Result<(), DomainError> {
        let encoded = encode_tray_tooltip_utf16(tooltip);
        // SAFETY: `self.state_ptr` is uniquely owned by `self` on the UI thread and not aliased
        // while `tray_wnd_proc` is not running.
        let state = unsafe { &mut *self.state_ptr };
        state.tooltip = encoded;

        let nid = build_notify_icon_data(self.hwnd, self.icon_uid, state.icon, &state.tooltip);
        // SAFETY: `nid` references a valid live `hwnd`, `icon`, and NUL-terminated `szTip`.
        let ok = unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) }.as_bool();
        if !ok {
            return Err(DomainError::Platform(
                "Shell_NotifyIconW(NIM_MODIFY) failed".into(),
            ));
        }
        Ok(())
    }

    /// Registers a global hotkey on this host window.
    ///
    /// If another application already holds the hotkey (`ERROR_HOTKEY_ALREADY_REGISTERED`), this
    /// returns `Ok(HotkeyRegistrationStatus { registered: false, conflict: true, .. })` instead
    /// of failing startup.
    ///
    /// # Errors
    /// Returns [`DomainError::Platform`] only for unexpected Win32 `RegisterHotKey` errors.
    pub fn register_hotkey(
        &mut self,
        spec: HotkeySpec,
    ) -> Result<HotkeyRegistrationStatus, DomainError> {
        let mods = HOT_KEY_MODIFIERS(modifiers_to_win32_mask(spec.modifiers));
        // SAFETY: `self.hwnd` is a valid live window owned by this thread.
        let res = unsafe { RegisterHotKey(Some(self.hwnd), spec.id, mods, spec.virtual_key) };
        match res {
            Ok(()) => {
                self.registered_hotkeys.insert(spec.id);
                Ok(HotkeyRegistrationStatus {
                    id: spec.id,
                    registered: true,
                    conflict: false,
                })
            }
            Err(err) => {
                // SAFETY: `GetLastError` reads the calling thread's error code after `RegisterHotKey`.
                let last = unsafe { GetLastError() };
                if last == ERROR_HOTKEY_ALREADY_REGISTERED {
                    tracing::warn!(
                        hotkey_id = spec.id,
                        vk = spec.virtual_key,
                        "global hotkey already registered by another process; continuing without conflict"
                    );
                    Ok(HotkeyRegistrationStatus {
                        id: spec.id,
                        registered: false,
                        conflict: true,
                    })
                } else {
                    Err(DomainError::Platform(format!(
                        "RegisterHotKey(id={}) failed: {err}",
                        spec.id
                    )))
                }
            }
        }
    }

    /// Unregisters a previously registered global hotkey `id`.
    ///
    /// # Errors
    /// Returns [`DomainError::Platform`] if `UnregisterHotKey` fails.
    pub fn unregister_hotkey(&mut self, id: i32) -> Result<(), DomainError> {
        if !self.registered_hotkeys.remove(&id) {
            return Ok(());
        }
        // SAFETY: `self.hwnd` is valid and `id` was registered on this window.
        unsafe { UnregisterHotKey(Some(self.hwnd), id) }.map_err(|err| {
            DomainError::Platform(format!("UnregisterHotKey(id={id}) failed: {err}"))
        })
    }

    /// Displays a native Win32 tray popup menu at `(screen_x, screen_y)` following standard
    /// Win32 tray dismissal rules (`SetForegroundWindow` before + `PostMessageW(WM_NULL)` after).
    ///
    /// # Errors
    /// Returns [`DomainError::Platform`] if menu creation or display fails.
    pub fn show_context_menu(
        &self,
        screen_x: i32,
        screen_y: i32,
        entries: &[ContextMenuEntry],
    ) -> Result<Option<u32>, DomainError> {
        // SAFETY: `self.hwnd` is a valid top-level hidden window; `SetForegroundWindow` ensures
        // clicking outside the popup menu dismisses it per Win32 `TrackPopupMenuEx` rules.
        let _ = unsafe { SetForegroundWindow(self.hwnd) };
        let choice =
            crate::context_menu::show_context_menu(self.native_hwnd, screen_x, screen_y, entries)?;
        // SAFETY: Posting `WM_NULL` wakes the message loop so menu task-switching completes cleanly.
        let _ = unsafe { PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0)) };
        Ok(choice)
    }

    /// Pumps pending Win32 messages for this tray host and returns all queued [`TrayEvent`]s.
    pub fn pump_events(&mut self) -> Vec<TrayEvent> {
        let mut msg = MSG::default();
        // SAFETY: `self.hwnd` belongs to the current UI thread; standard Peek/Translate/Dispatch loop.
        unsafe {
            while PeekMessageW(&mut msg, Some(self.hwnd), 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        self.take_queued_events()
    }

    fn take_queued_events(&self) -> Vec<TrayEvent> {
        match self.events.lock() {
            Ok(mut guard) => std::mem::take(&mut *guard),
            Err(poisoned) => std::mem::take(&mut *poisoned.into_inner()),
        }
    }
}

impl Drop for SystemTrayHost {
    fn drop(&mut self) {
        for id in self.registered_hotkeys.drain() {
            // SAFETY: `self.hwnd` is still valid before `DestroyWindow` and `id` was registered.
            let _ = unsafe { UnregisterHotKey(Some(self.hwnd), id) };
        }

        // SAFETY: `self.state_ptr` is valid until reclaimed below.
        let icon = unsafe { (*self.state_ptr).icon };
        let empty_tip = [0u16; 128];
        let nid = build_notify_icon_data(self.hwnd, self.icon_uid, icon, &empty_tip);
        // SAFETY: `self.hwnd` is valid; remove tray icon via `NIM_DELETE` before destroying window.
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };

        // SAFETY: Detach `GWLP_USERDATA` before destroying window and freeing `state_ptr`.
        unsafe { SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0) };
        let _ = unsafe { DestroyWindow(self.hwnd) };
        let _ = unsafe { Box::from_raw(self.state_ptr) };

        if self.owns_icon {
            // SAFETY: `icon` was exclusively loaded via `LoadImageW(..., LR_DEFAULTCOLOR)` with
            // `owns_icon == true` and is no longer referenced by `NOTIFYICONDATAW` after `NIM_DELETE`.
            let _ = unsafe { DestroyIcon(icon) };
        }
    }
}

/// Loads embedded icon resource ID `1` at system small-icon metrics, falling back to
/// `IDI_APPLICATION` in test harnesses that omit `.res` resources.
fn load_tray_icon(hinstance: HINSTANCE) -> Result<(HICON, bool), DomainError> {
    // SAFETY: `GetSystemMetrics` queries integer system icon dimensions with no preconditions.
    let cx = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16);
    // SAFETY: `GetSystemMetrics` queries integer system icon dimensions with no preconditions.
    let cy = unsafe { GetSystemMetrics(SM_CYSMICON) }.max(16);

    // SAFETY: Resource ID `1` is an integer resource identifier (`MAKEINTRESOURCEW(1)`) for
    // `hinstance`; `LoadImageW` returns an error cleanly when resource ID `1` is absent.
    if let Ok(handle) = unsafe {
        LoadImageW(
            Some(hinstance),
            PCWSTR(std::ptr::without_provenance::<u16>(1)),
            IMAGE_ICON,
            cx,
            cy,
            LR_DEFAULTCOLOR,
        )
    } && !handle.0.is_null()
    {
        return Ok((HICON(handle.0), true));
    }

    // SAFETY: `LoadIconW(None, IDI_APPLICATION)` loads a shared system icon that must not be
    // passed to `DestroyIcon`.
    let fallback = unsafe { LoadIconW(None, IDI_APPLICATION) }.map_err(|err| {
        DomainError::Platform(format!("LoadIconW(IDI_APPLICATION) failed: {err}"))
    })?;
    Ok((fallback, false))
}

/// Runs a live self-cleaning Win32 System Tray + Global Hotkey smoke test.
///
/// # Errors
/// Returns [`DomainError::Platform`] if tray creation, tooltip update, or synthetic `WM_HOTKEY`
/// dispatch fails.
pub fn run_system_tray_smoke_test() -> Result<SystemTraySmokeReport, DomainError> {
    let mut host = SystemTrayHost::create(SystemTrayConfig {
        tooltip: "GlassDesk — Chẩn đoán khay hệ thống".to_string(),
        icon_uid: 42,
    })?;
    let taskbar_created_msg_id = host.taskbar_created_msg_id();
    host.set_tooltip("GlassDesk — Đang hoạt động")?;

    let test_hotkey = HotkeySpec {
        id: 0x2F01,
        modifiers: HotkeyModifiers {
            ctrl: true,
            alt: true,
            shift: true,
            win: false,
        },
        virtual_key: 0x7B, // VK_F12
    };
    let hotkey_status = host.register_hotkey(test_hotkey)?;

    // Dispatch a synthetic `WM_HOTKEY` directly to verify message queue translation.
    // SAFETY: `host.hwnd` is valid on this thread; `SendMessageW` invokes `tray_wnd_proc`.
    let _ = unsafe {
        SendMessageW(
            host.hwnd,
            WM_HOTKEY,
            Some(WPARAM(test_hotkey.id as usize)),
            Some(LPARAM(0)),
        )
    };
    let events = host.pump_events();
    let hotkey_event_queued = events.iter().any(|ev| {
        matches!(
            ev,
            TrayEvent::GlobalHotkeyPressed { id } if *id == test_hotkey.id
        )
    });

    drop(host);

    Ok(SystemTraySmokeReport {
        tray_added: true,
        taskbar_created_msg_registered: taskbar_created_msg_id != 0,
        taskbar_created_msg_id,
        hotkey_status,
        hotkey_event_queued,
        clean_teardown: true,
    })
}

fn build_notify_icon_data(
    hwnd: HWND,
    icon_uid: u32,
    icon: HICON,
    tooltip: &[u16; 128],
) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: icon_uid,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_TRAY_CALLBACK,
        hIcon: icon,
        szTip: *tooltip,
        ..Default::default()
    }
}

fn current_module_hinstance() -> Result<HINSTANCE, DomainError> {
    // SAFETY: `GetModuleHandleW(None)` retrieves the current executable's `HMODULE`.
    let hmodule = unsafe { GetModuleHandleW(None) }
        .map_err(|err| DomainError::Platform(format!("GetModuleHandleW(None) failed: {err}")))?;
    Ok(hmodule.into())
}

fn register_tray_class(hinstance: HINSTANCE) -> Result<u16, DomainError> {
    let cached = TRAY_CLASS_ATOM.get_or_init(|| {
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(tray_wnd_proc),
            hInstance: hinstance,
            lpszClassName: w!("GlassDeskTrayHostClass"),
            ..Default::default()
        };
        // SAFETY: `wc` is valid for `RegisterClassExW` and `tray_wnd_proc` is panic-guarded.
        let atom = unsafe { RegisterClassExW(&wc) };
        if atom == 0 {
            Err("RegisterClassExW(GlassDeskTrayHostClass) failed".to_string())
        } else {
            Ok(atom)
        }
    });
    cached.clone().map_err(DomainError::Platform)
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let result = catch_unwind(AssertUnwindSafe(|| -> Option<LRESULT> {
        // SAFETY: `GWLP_USERDATA` is either 0 or points to a live `TrayWindowState` owned by `SystemTrayHost`.
        let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const TrayWindowState;
        if ptr.is_null() {
            return None;
        }
        // SAFETY: `ptr` is non-null and remains alive until `SystemTrayHost::drop` clears `GWLP_USERDATA`.
        let state = unsafe { &*ptr };

        if state.taskbar_created_msg != 0 && msg == state.taskbar_created_msg {
            let nid = build_notify_icon_data(hwnd, state.icon_uid, state.icon, &state.tooltip);
            // SAFETY: Explorer restarted; re-register the tray icon using `NIM_ADD`.
            let _ = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) };
            push_tray_event(&state.events, TrayEvent::TrayIconRestored);
            return Some(LRESULT(0));
        }

        if msg == WM_TRAY_CALLBACK {
            let notify_msg = (lparam.0 & 0xFFFF) as u32;
            match notify_msg {
                WM_LBUTTONUP => {
                    push_tray_event(&state.events, TrayEvent::LeftClick);
                    return Some(LRESULT(0));
                }
                WM_LBUTTONDBLCLK => {
                    push_tray_event(&state.events, TrayEvent::DoubleClick);
                    return Some(LRESULT(0));
                }
                WM_RBUTTONUP | WM_CONTEXTMENU => {
                    let mut pt = POINT::default();
                    // SAFETY: `pt` is a valid stack `POINT` for `GetCursorPos`.
                    let _ = unsafe { GetCursorPos(&mut pt) };
                    push_tray_event(
                        &state.events,
                        TrayEvent::RightClick {
                            screen_x: pt.x,
                            screen_y: pt.y,
                        },
                    );
                    return Some(LRESULT(0));
                }
                _ => {}
            }
        }

        if msg == WM_HOTKEY {
            push_tray_event(
                &state.events,
                TrayEvent::GlobalHotkeyPressed {
                    id: wparam.0 as i32,
                },
            );
            return Some(LRESULT(0));
        }

        None
    }));

    match result {
        Ok(Some(lres)) => lres,
        Ok(None) | Err(_) => {
            // SAFETY: Fallback to `DefWindowProcW` for unhandled messages or caught panics.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }
}

fn push_tray_event(events: &Arc<Mutex<Vec<TrayEvent>>>, ev: TrayEvent) {
    match events.lock() {
        Ok(mut guard) => guard.push(ev),
        Err(poisoned) => poisoned.into_inner().push(ev),
    }
}
