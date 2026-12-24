//! The installed and portable copies share the same app ID. A portable run
//! creates and owns only its per-run Start menu shortcut. No activation
//! command, COM server or registry entry is installed.

#![allow(unsafe_code)] // Shell interfaces take owned paths and call-local pointers.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{Read as _, Write as _};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::io::AsRawHandle as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::Foundation::{E_UNEXPECTED, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_DISPOSITION_INFO, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_SHARE_READ, FileDispositionInfo, GetFileInformationByHandle, SetFileInformationByHandle,
};
use windows::Win32::System::Com::StructuredStorage::{
    CreateStreamOnHGlobal, PROPVARIANT, PVCHF_DEFAULT, PropVariantChangeType,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree, IPersistFile, IPersistStream,
    STATFLAG_NONAME, STATSTG, STGM_READ, STREAM_SEEK_SET,
};
use windows::Win32::System::Variant::VT_LPWSTR;
use windows::Win32::System::WinRT::{RO_INIT_SINGLETHREADED, RoInitialize, RoUninitialize};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::UI::Shell::{
    FOLDERID_Programs, IShellLinkW, KF_FLAG_DEFAULT, SHCNE_CREATE, SHCNE_DELETE, SHCNE_MKDIR,
    SHCNE_RMDIR, SHCNF_FLUSHNOWAIT, SHCNF_PATHW, SHChangeNotify, SHGetKnownFolderPath,
    SetCurrentProcessExplicitAppUserModelID, ShellLink,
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
            Some(checked(
                "register portable shortcut",
                Portable::register(&folder),
            )?)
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
    let source = PROPVARIANT::from(APP_ID);
    let mut id = PROPVARIANT::default();
    // SAFETY: The destination is empty and owns the string allocated by
    // PropVariantChangeType. The call only borrows the BSTR source.
    unsafe { PropVariantChangeType(&mut id, &source, PVCHF_DEFAULT, VT_LPWSTR)? };
    Ok(id)
}

#[cfg(test)]
#[test]
fn shortcut_app_id_is_a_shell_string() {
    let id = app_id_property().unwrap();
    assert_eq!(id.vt(), VT_LPWSTR);
    assert_eq!(BSTR::try_from(&id).unwrap(), APP_ID);
}

struct Portable {
    folder: PathBuf,
    identity: (u32, u32, u32),
    contents: Vec<u8>,
}

impl Portable {
    fn register(folder: &Path) -> windows::core::Result<Self> {
        let exe = std::env::current_exe().map_err(windows::core::Error::from)?;
        let owned = Self::write(folder, shortcut_contents(&exe)?)?;
        notify_change(SHCNE_MKDIR, &owned.folder);
        notify_change(SHCNE_CREATE, &owned.path());
        Ok(owned)
    }

    fn path(&self) -> PathBuf {
        self.folder.join("tern.lnk")
    }

    fn write(programs: &Path, contents: Vec<u8>) -> windows::core::Result<Self> {
        static SERIAL: AtomicU32 = AtomicU32::new(0);
        let pid = std::process::id();
        // The shortcut basename supplies the display name. Keep the unique
        // part in its enclosing folder, including when a PID is reused.
        let folder = loop {
            let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
            let folder = programs.join(format!("tern - Portable ({pid}-{serial})"));
            match fs::create_dir(&folder) {
                Ok(()) => break folder,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.into()),
            }
        };
        let created = (|| -> windows::core::Result<_> {
            let mut file = OpenOptions::new()
                .write(true)
                .access_mode(GENERIC_WRITE.0 | GENERIC_READ.0 | DELETE.0)
                .share_mode(0)
                .create_new(true)
                .open(folder.join("tern.lnk"))?;
            let written = (|| -> windows::core::Result<_> {
                let identity = file_identity(&file)?;
                file.write_all(&contents)?;
                Ok(identity)
            })();
            if written.is_err() {
                let _ = delete_on_close(&file);
            }
            written
        })();
        match created {
            Ok(identity) => Ok(Self {
                folder,
                identity,
                contents,
            }),
            Err(error) => {
                let _ = fs::remove_dir(&folder);
                Err(error)
            }
        }
    }
}

impl Drop for Portable {
    fn drop(&mut self) {
        let path = self.path();
        let Ok(file) = OpenOptions::new()
            .access_mode(GENERIC_READ.0 | DELETE.0)
            .share_mode(FILE_SHARE_READ.0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(&path)
        else {
            return;
        };
        if !file_identity(&file).is_ok_and(|id| id == self.identity) {
            return;
        }
        // Deny writes and renames while checking the content. Delete via the
        // same handle so a replacement link is never removed by name.
        let mut current = Vec::new();
        if (&file)
            .take(self.contents.len() as u64 + 1)
            .read_to_end(&mut current)
            .is_ok()
            && current == self.contents
            && delete_on_close(&file).is_ok()
        {
            drop(file);
            notify_change(SHCNE_DELETE, &path);
            if fs::remove_dir(&self.folder).is_ok() {
                notify_change(SHCNE_RMDIR, &self.folder);
            }
        }
    }
}

fn shortcut_contents(exe: &Path) -> windows::core::Result<Vec<u8>> {
    let exe = wide(exe);
    // SAFETY: All COM objects stay on the owning thread. The stream owns
    // its buffer, and Read writes at most the allocated byte count.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(PCWSTR(exe.as_ptr()))?;
        link.SetDescription(w!("tern"))?;
        let properties = link.cast::<IPropertyStore>()?;
        let id = app_id_property()?;
        checked(
            "set shortcut AppUserModelID",
            properties.SetValue(&PKEY_AppUserModel_ID, &id),
        )?;
        properties.Commit()?;
        let persist = link.cast::<IPersistStream>()?;
        let stream = CreateStreamOnHGlobal(Default::default(), true)?;
        checked("serialize portable shortcut", persist.Save(&stream, false))?;
        let mut stat = STATSTG::default();
        stream.Stat(&mut stat, STATFLAG_NONAME)?;
        let size =
            u32::try_from(stat.cbSize).map_err(|_| windows::core::Error::from(E_UNEXPECTED))?;
        let mut contents = vec![0; size as usize];
        let mut read = 0;
        stream.Seek(0, STREAM_SEEK_SET, None)?;
        stream
            .Read(contents.as_mut_ptr().cast(), size, Some(&mut read))
            .ok()?;
        if read != size || size == 0 {
            return Err(E_UNEXPECTED.into());
        }
        Ok(contents)
    }
}

fn file_identity(file: &File) -> windows::core::Result<(u32, u32, u32)> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: The file keeps its handle alive and info is writable.
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }?;
    Ok((
        info.dwVolumeSerialNumber,
        info.nFileIndexHigh,
        info.nFileIndexLow,
    ))
}

fn delete_on_close(file: &File) -> windows::core::Result<()> {
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: The file was opened with DELETE access and the input
    // structure is valid for FileDispositionInfo.
    unsafe {
        SetFileInformationByHandle(
            HANDLE(file.as_raw_handle()),
            FileDispositionInfo,
            (&raw const disposition).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    }
}

fn notify_change(event: windows::Win32::UI::Shell::SHCNE_ID, path: &Path) {
    let path = wide(path);
    // SAFETY: The path is NUL-terminated and lives through the call.
    unsafe {
        SHChangeNotify(
            event,
            SHCNF_PATHW | SHCNF_FLUSHNOWAIT,
            Some(path.as_ptr().cast()),
            None,
        )
    };
}

#[cfg(test)]
#[test]
fn portable_links_use_a_clean_name_and_only_remove_the_link_they_created() {
    let programs = std::env::temp_dir();
    let first = Portable::write(&programs, b"shortcut".to_vec()).unwrap();
    let second = Portable::write(&programs, b"shortcut".to_vec()).unwrap();
    let first_path = first.path();
    let second_path = second.path();
    assert_eq!(first_path.file_name().unwrap(), "tern.lnk");
    assert_eq!(second_path.file_name().unwrap(), "tern.lnk");
    assert_ne!(first_path, second_path);

    let saved = second.folder.join("saved.lnk");
    fs::rename(&second_path, &saved).unwrap();
    fs::write(&second_path, b"shortcut").unwrap();
    let second_folder = second.folder.clone();
    drop(first);
    drop(second);
    assert!(!first_path.exists());
    assert_eq!(fs::read(&second_path).unwrap(), b"shortcut");
    assert_eq!(fs::read(&saved).unwrap(), b"shortcut");
    fs::remove_file(second_path).unwrap();
    fs::remove_file(saved).unwrap();
    fs::remove_dir(second_folder).unwrap();
}

#[cfg(test)]
#[test]
fn a_saved_portable_link_contains_its_app_id_and_preserves_edits() {
    // SAFETY: This test initializes and uninitializes WinRT on its own thread.
    unsafe { RoInitialize(RO_INIT_SINGLETHREADED).unwrap() };
    let _apartment = Apartment;
    let programs = std::env::temp_dir();
    let exe = std::env::current_exe().unwrap();
    let portable = Portable::write(&programs, shortcut_contents(&exe).unwrap()).unwrap();
    let path = portable.path();
    let folder = portable.folder.clone();
    assert_eq!(existing_id(&path).unwrap(), APP_ID);
    fs::write(&path, b"user edit").unwrap();
    drop(portable);
    assert_eq!(fs::read(&path).unwrap(), b"user edit");
    fs::remove_file(path).unwrap();
    fs::remove_dir(folder).unwrap();
}
