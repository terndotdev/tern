//! The installed and portable copies share the same app ID. A portable run
//! creates and owns only its per-run Start menu shortcut. No activation
//! command, COM server or registry entry is installed.

#![allow(unsafe_code)] // Shell interfaces take owned paths and call-local pointers.

use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PVCHF_DEFAULT, PropVariantChangeType,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IPersistFile, STGM_READ,
};
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::Win32::System::WinRT::{RO_INIT_SINGLETHREADED, RoInitialize, RoUninitialize};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{
    FOLDERID_Programs, IShellLinkW, KF_FLAG_DEFAULT, SHCNE_CREATE, SHCNE_DELETE, SHCNF_FLUSH,
    SHCNF_PATHW, SHChangeNotify, SHGetKnownFolderPath, SetCurrentProcessExplicitAppUserModelID,
    ShellLink,
};
use windows::core::{BSTR, Interface as _, PCWSTR, w};

use super::checked;

pub(super) const APP_ID: &str = "dev.tern.tern";

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

pub(super) fn set_process_id() -> windows::core::Result<()> {
    let id: Vec<_> = APP_ID.encode_utf16().chain([0]).collect();
    // SAFETY: The ID is terminated and the API copies it for this process.
    unsafe { SetCurrentProcessExplicitAppUserModelID(PCWSTR(id.as_ptr())) }
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: One successful initialization on the GPUI thread.
        unsafe { RoUninitialize() };
    }
}

pub(super) struct Registration {
    _portable: Option<Portable>,
    _apartment: Apartment,
}

impl Registration {
    pub(super) fn new() -> windows::core::Result<Self> {
        // SAFETY: GPUI's thread is STA and owns this registration.
        checked("initialize WinRT apartment", unsafe {
            RoInitialize(RO_INIT_SINGLETHREADED)
        })?;
        let apartment = Apartment;
        let folder = checked("locate Start menu Programs", programs())?;
        let portable = if is_installed(&folder.join("tern.lnk")) {
            None
        } else {
            Some(Portable::register(&folder)?)
        };
        Ok(Self {
            _portable: portable,
            _apartment: apartment,
        })
    }
}

fn programs() -> windows::core::Result<PathBuf> {
    // SAFETY: This known folder belongs to the current user. The returned
    // UTF-16 buffer is copied before its COM allocation is freed.
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_Programs, KF_FLAG_DEFAULT, None)?;
        let folder = PathBuf::from(OsString::from_wide(path.as_wide()));
        CoTaskMemFree(Some(path.0.cast()));
        Ok(folder)
    }
}

fn existing_id(path: &Path) -> windows::core::Result<BSTR> {
    let path = wide(path);
    // SAFETY: The shell link is loaded read-only. Surviving COM interfaces
    // own their data, and the path lives through Load.
    unsafe {
        let persist: IPersistFile = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        persist.Load(PCWSTR(path.as_ptr()), STGM_READ)?;
        let properties = persist.cast::<IPropertyStore>()?;
        BSTR::try_from(&properties.GetValue(&PKEY_AppUserModel_ID)?)
    }
}

fn is_installed(path: &Path) -> bool {
    existing_id(path).is_ok_and(|id| id == APP_ID)
}

fn app_id_property() -> windows::core::Result<PROPVARIANT> {
    let mut id = PROPVARIANT::default();
    // SAFETY: The destination is empty and owns the string allocated by
    // PropVariantChangeType. The call only borrows the BSTR source.
    unsafe {
        PropVariantChangeType(
            &mut id,
            &PROPVARIANT::from(APP_ID),
            PVCHF_DEFAULT,
            VT_LPWSTR,
        )?
    };
    Ok(id)
}

#[cfg(test)]
#[test]
fn shortcut_app_id_is_a_shell_string() {
    let id = app_id_property().unwrap();
    assert_eq!(id.vt(), VT_LPWSTR);
    assert_eq!(BSTR::try_from(&id).unwrap(), APP_ID);
}

struct Portable(PathBuf);

impl Portable {
    fn register(folder: &Path) -> windows::core::Result<Self> {
        static SERIAL: AtomicU32 = AtomicU32::new(0);
        let exe = checked(
            "locate portable executable",
            std::env::current_exe().map_err(Into::into),
        )?;
        let pid = std::process::id();
        // Reserving with create_new prevents clobbering another shortcut,
        // including when Windows reuses a PID after a crash.
        let owned = loop {
            let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
            let path = folder.join(format!("tern - Portable ({pid}-{serial}).lnk"));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(_) => break Self(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return checked("reserve portable shortcut", Err(error.into())),
            }
        };
        let exe = wide(&exe);
        let path = wide(&owned.0);
        // SAFETY: All COM objects stay on the GPUI thread. The only target
        // is current_exe(), and the link has no arguments or external data.
        unsafe {
            let link: IShellLinkW = checked(
                "create ShellLink",
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER),
            )?;
            checked("set shortcut target", link.SetPath(PCWSTR(exe.as_ptr())))?;
            checked("set shortcut description", link.SetDescription(w!("tern")))?;
            let properties = checked(
                "open shortcut property store",
                link.cast::<IPropertyStore>(),
            )?;
            let id = checked("convert AppUserModelID", app_id_property())?;
            checked(
                "set shortcut AppUserModelID",
                properties.SetValue(&PKEY_AppUserModel_ID, &id),
            )?;
            checked("commit shortcut properties", properties.Commit())?;
            let persist = checked("open shortcut persistence", link.cast::<IPersistFile>())?;
            checked(
                "save portable shortcut",
                persist.Save(PCWSTR(path.as_ptr()), false),
            )?;
            SHChangeNotify(
                SHCNE_CREATE,
                SHCNF_PATHW | SHCNF_FLUSH,
                Some(path.as_ptr().cast()),
                None,
            );
        }
        Ok(owned)
    }
}

impl Drop for Portable {
    fn drop(&mut self) {
        if fs::remove_file(&self.0).is_ok() {
            let path = wide(&self.0);
            // SAFETY: The path is NUL-terminated and lives through the
            // notification that the owner removed this shortcut.
            unsafe {
                SHChangeNotify(SHCNE_DELETE, SHCNF_PATHW, Some(path.as_ptr().cast()), None);
            }
        }
    }
}
