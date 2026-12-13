//! Native multi-select Windows shortcut & application picker (`IFileOpenDialog`, `ADR-002`).
//!
//! Uses `FOS_NODEREFERENCELINKS` so `.lnk` desktop shortcuts are returned verbatim instead of
//! being dereferenced to their target `.exe`, preserving shortcut names, arguments, and icons.

use std::path::PathBuf;

use glassdesk_core::DomainError;
use windows::Win32::Foundation::ERROR_CANCELLED;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOS_ALLOWMULTISELECT, FOS_FILEMUSTEXIST, FOS_NODEREFERENCELINKS,
    FOS_PATHMUSTEXIST, FileOpenDialog, IFileOpenDialog, IShellItem, KNOWN_FOLDER_FLAG,
    SHGetKnownFolderItem, SIGDN_FILESYSPATH,
};
use windows::core::{HRESULT, w};

use crate::com::ComApartmentGuard;
use crate::handle::NativeHwnd;

/// Opens a native Windows multi-select file dialog rooted at the user's Desktop (`FOLDERID_Desktop`)
/// with `FOS_NODEREFERENCELINKS` so `.lnk`, `.exe`, and `.url` shortcuts remain intact.
///
/// Returns `Ok(Vec::new())` if the user cancels the dialog.
///
/// # Errors
/// Returns [`DomainError::Platform`] if COM initialization, dialog creation, or path extraction fails.
pub fn pick_desktop_shortcuts_dialog(
    owner: Option<NativeHwnd>,
) -> Result<Vec<PathBuf>, DomainError> {
    let _com = ComApartmentGuard::initialize_sta()?;

    // SAFETY: COM STA is initialized for this scope; `FileOpenDialog` is an in-proc Shell COM class.
    let dialog: IFileOpenDialog =
        unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) }.map_err(
            |err| DomainError::Platform(format!("CoCreateInstance(FileOpenDialog) failed: {err}")),
        )?;

    // SAFETY: `dialog` is a valid `IFileOpenDialog` COM interface on this STA thread.
    let current_opts = unsafe { dialog.GetOptions() }.map_err(|err| {
        DomainError::Platform(format!("IFileOpenDialog::GetOptions failed: {err}"))
    })?;
    let desired_opts = current_opts
        | FOS_ALLOWMULTISELECT
        | FOS_FILEMUSTEXIST
        | FOS_PATHMUSTEXIST
        | FOS_NODEREFERENCELINKS;
    // SAFETY: `desired_opts` is a valid combination of `FILEOPENDIALOGOPTIONS` flags.
    unsafe { dialog.SetOptions(desired_opts) }.map_err(|err| {
        DomainError::Platform(format!("IFileOpenDialog::SetOptions failed: {err}"))
    })?;

    // SAFETY: Static NUL-terminated UTF-16 literal.
    unsafe { dialog.SetTitle(w!("Chọn ứng dụng hoặc lối tắt để thêm vào nhóm")) }
        .map_err(|err| DomainError::Platform(format!("IFileOpenDialog::SetTitle failed: {err}")))?;

    let filters = [
        COMDLG_FILTERSPEC {
            pszName: w!("Ứng dụng & Lối tắt (*.lnk;*.exe;*.url)"),
            pszSpec: w!("*.lnk;*.exe;*.url"),
        },
        COMDLG_FILTERSPEC {
            pszName: w!("Tất cả tệp (*.*)"),
            pszSpec: w!("*.*"),
        },
    ];
    // SAFETY: `filters` contains valid static UTF-16 string pointers for the duration of `SetFileTypes`.
    unsafe { dialog.SetFileTypes(&filters) }.map_err(|err| {
        DomainError::Platform(format!("IFileOpenDialog::SetFileTypes failed: {err}"))
    })?;

    // SAFETY: `FOLDERID_Desktop` is a static `KNOWNFOLDERID`; if resolved, set as default folder.
    if let Ok(desktop_item) =
        unsafe { SHGetKnownFolderItem::<IShellItem>(&FOLDERID_Desktop, KNOWN_FOLDER_FLAG(0), None) }
    {
        // SAFETY: `desktop_item` is a valid `IShellItem`.
        let _ = unsafe { dialog.SetDefaultFolder(&desktop_item) };
    }

    let owner_hwnd = owner.map(NativeHwnd::to_win32);
    // SAFETY: `Show` runs a modal Win32 Shell dialog on the current STA UI thread.
    if let Err(err) = unsafe { dialog.Show(owner_hwnd) } {
        let cancelled_hr = HRESULT::from_win32(ERROR_CANCELLED.0);
        if err.code() == cancelled_hr {
            return Ok(Vec::new());
        }
        return Err(DomainError::Platform(format!(
            "IFileOpenDialog::Show failed: {err}"
        )));
    }

    // SAFETY: `Show` returned `S_OK`, so `GetResults` yields the selected `IShellItemArray`.
    let results = unsafe { dialog.GetResults() }.map_err(|err| {
        DomainError::Platform(format!("IFileOpenDialog::GetResults failed: {err}"))
    })?;
    // SAFETY: `results` is a valid `IShellItemArray`.
    let count = unsafe { results.GetCount() }
        .map_err(|err| DomainError::Platform(format!("IShellItemArray::GetCount failed: {err}")))?;

    let mut paths = Vec::with_capacity(count as usize);
    for idx in 0..count {
        // SAFETY: `idx < count` on a valid `IShellItemArray`.
        let item = unsafe { results.GetItemAt(idx) }.map_err(|err| {
            DomainError::Platform(format!("IShellItemArray::GetItemAt({idx}) failed: {err}"))
        })?;
        // SAFETY: `item` is a valid `IShellItem`; `SIGDN_FILESYSPATH` allocates a `PWSTR` with `CoTaskMemAlloc`.
        if let Ok(pwstr) = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) } {
            if !pwstr.is_null() {
                // SAFETY: `pwstr` is NUL-terminated UTF-16 allocated by Shell COM.
                if let Ok(text) = unsafe { pwstr.to_string() }
                    && !text.is_empty()
                {
                    paths.push(PathBuf::from(text));
                }
                // SAFETY: Free COM-allocated string buffer via `CoTaskMemFree`.
                unsafe { CoTaskMemFree(Some(pwstr.0.cast())) };
            }
        }
    }

    Ok(paths)
}
