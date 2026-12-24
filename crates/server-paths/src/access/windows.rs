//! Owners and access lists.

// The security calls take and give raw pointers. Each block below says what keeps them sound.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Component, Path, Prefix};
use std::ptr;
use std::time::SystemTime;

use windows_sys::Win32::Foundation::{ERROR_SUCCESS, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo,
    SDDL_REVISION_1, SE_FILE_OBJECT, SE_KERNEL_OBJECT, SE_OBJECT_TYPE, SetSecurityInfo,
};
use windows_sys::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, DACL_SECURITY_INFORMATION, EqualSid, GetAce,
    GetSecurityDescriptorDacl, GetTokenInformation, INHERIT_ONLY_ACE, IsWellKnownSid,
    OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSID, SECURITY_ATTRIBUTES,
    TOKEN_QUERY, TOKEN_USER, TokenUser, WinBuiltinAdministratorsSid, WinCreatorOwnerRightsSid,
    WinLocalSystemSid,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateDirectoryW, FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_EXECUTE,
    FILE_GENERIC_READ, FILE_ID_INFO, FILE_INFO_BY_HANDLE_CLASS, FILE_STANDARD_INFO,
    FILE_WRITE_ATTRIBUTES, FileIdInfo, FileStandardInfo, GetFileInformationByHandle,
    GetFileInformationByHandleEx, READ_CONTROL, WRITE_DAC,
};
use windows_sys::Win32::System::SystemServices::{ACCESS_ALLOWED_ACE_TYPE, ACCESS_DENIED_ACE_TYPE};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

use super::Identity;

/// Opens a file or folder to read, unless `path` is a link.
pub fn open(path: &Path) -> io::Result<File> {
    let file = open_as_is(path)?;
    if file.metadata()?.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} is a link", path.display()),
        ));
    }
    Ok(file)
}

/// Opens what is at `path`, a link itself included. Windows opens a folder only for a program
/// that says it means one.
fn open_as_is(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

/// Whether the user may put entries in a folder and take them out. Windows says so by opening the
/// folder for it, which changes nothing.
pub fn may_change(folder: &Path) -> bool {
    OpenOptions::new()
        .access_mode(FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(folder)
        .is_ok()
}

/// Says a file or folder changed just now.
pub fn touch(path: &Path) -> io::Result<()> {
    OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?
        .set_modified(SystemTime::now())
}

pub fn identity(file: &File) -> io::Result<Identity> {
    if let Ok(info) = information::<FILE_ID_INFO>(file, FileIdInfo) {
        return Ok(Identity {
            volume: info.VolumeSerialNumber,
            number: u128::from_le_bytes(info.FileId.Identifier),
        });
    }
    // A FAT drive, and some shares, know only the shorter number Windows had before.
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file is open, and `info` is ours.
    succeeded(unsafe { GetFileInformationByHandle(file.as_raw_handle(), &raw mut info) })?;
    Ok(Identity {
        volume: info.dwVolumeSerialNumber.into(),
        number: u128::from(info.nFileIndexHigh) << 32 | u128::from(info.nFileIndexLow),
    })
}

/// [`identity`] of what is at `path`, which may be a link.
pub fn identity_at(path: &Path) -> io::Result<Identity> {
    identity(&open_as_is(path)?)
}

/// How many names a file has. One the user made has a single one until another program links to
/// it.
pub fn names(file: &File) -> io::Result<u64> {
    let info: FILE_STANDARD_INFO = information(file, FileStandardInfo)?;
    Ok(info.NumberOfLinks.into())
}

/// What Windows says of a file: `class` must be the one that fills a `T`.
fn information<T: Default>(file: &File, class: FILE_INFO_BY_HANDLE_CLASS) -> io::Result<T> {
    let mut info = T::default();
    // SAFETY: the file is open, and `info` is ours, of the size given. Windows writes only what
    // the fields of the type may hold.
    let done = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            class,
            (&raw mut info).cast(),
            size_of::<T>() as u32,
        )
    };
    succeeded(done).map(|()| info)
}

/// Whether the user owns a file or folder.
pub fn is_owned(file: &File) -> io::Result<bool> {
    Ok(others(file, SE_FILE_OBJECT)?.is_some())
}

/// Whether the user owns a file or folder, and no one else may read or change it.
pub fn is_private(file: &File) -> io::Result<bool> {
    Ok(others(file, SE_FILE_OBJECT)? == Some(0))
}

/// Whether the user owns a file or folder, and no one else may change it.
pub fn is_users_own(file: &File) -> io::Result<bool> {
    // Every other right changes the file, or what may be done with it.
    let reading = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE;
    Ok(others(file, SE_FILE_OBJECT)?.is_some_and(|rights| rights & !reading == 0))
}

/// Whether the user made a pipe, and no one else may use it.
pub fn is_users_pipe(pipe: &impl AsHandle) -> io::Result<bool> {
    Ok(others(pipe, SE_KERNEL_OBJECT)? == Some(0))
}

/// What anyone but the user may do with an object, or `None` when it is not the user's.
fn others(object: &impl AsHandle, kind: SE_OBJECT_TYPE) -> io::Result<Option<u32>> {
    let user = User::current()?;
    let (mut owner, mut list) = (ptr::null_mut(), ptr::null_mut());
    let mut descriptor = ptr::null_mut();
    // SAFETY: the object is open, and each pointer is to a variable of ours.
    let status = unsafe {
        GetSecurityInfo(
            object.as_handle().as_raw_handle(),
            kind,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &raw mut owner,
            ptr::null_mut(),
            &raw mut list,
            ptr::null_mut(),
            &raw mut descriptor,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(status.cast_signed()));
    }
    // `owner` and `list` point into it.
    let _descriptor = Local(descriptor);
    // SAFETY: Windows gave the owner, which lives as long as the descriptor.
    if owner.is_null() || !unsafe { user.is(owner) } {
        return Ok(None);
    }
    // An object without a list lets everyone do everything.
    if list.is_null() {
        return Ok(Some(u32::MAX));
    }
    let mut rights = 0;
    // SAFETY: Windows gave the list, which lives as long as the descriptor.
    for index in 0..u32::from(unsafe { (*list).AceCount }) {
        let mut entry = ptr::null_mut();
        // SAFETY: as for the list above, and `index` is below its count.
        succeeded(unsafe { GetAce(list, index, &raw mut entry) })?;
        // SAFETY: every entry starts with a header.
        let header = unsafe { *entry.cast::<ACE_HEADER>() };
        // It is for what will be made in the folder, not for the folder.
        if u32::from(header.AceFlags) & INHERIT_ONLY_ACE != 0 {
            continue;
        }
        match u32::from(header.AceType) {
            ACCESS_DENIED_ACE_TYPE => {}
            ACCESS_ALLOWED_ACE_TYPE => {
                let entry = entry.cast::<ACCESS_ALLOWED_ACE>();
                // SAFETY: the type says the entry is this one, whose last field is where the
                // account it is for starts.
                let (mask, account) = unsafe { ((*entry).Mask, &raw mut (*entry).SidStart) };
                // SAFETY: as above.
                if !unsafe { user.is(account.cast()) } {
                    rights |= mask;
                }
            }
            // Of a kind files are not known to have, so it may let anyone in.
            _ => rights = u32::MAX,
        }
    }
    Ok(Some(rights))
}

/// The user this program runs as.
struct User {
    /// A `TOKEN_USER` and the account it points to.
    information: Vec<u64>,
}

impl User {
    fn current() -> io::Result<Self> {
        let mut token = ptr::null_mut();
        // SAFETY: this process's handle to itself is always open, and `token` is ours.
        succeeded(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) })?;
        // SAFETY: Windows has just given it to this function alone.
        let token = unsafe { OwnedHandle::from_raw_handle(token) };
        let mut length = 0;
        // SAFETY: the token is open. Without a buffer this only says how long one must be.
        unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                ptr::null_mut(),
                0,
                &raw mut length,
            );
        }
        let mut information = vec![0_u64; (length as usize).div_ceil(size_of::<u64>())];
        // SAFETY: the token is open, and the buffer is as long as `length` says.
        succeeded(unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                information.as_mut_ptr().cast(),
                length,
                &raw mut length,
            )
        })?;
        if (length as usize) < size_of::<TOKEN_USER>() {
            return Err(io::Error::other("Windows did not say who the user is."));
        }
        Ok(Self { information })
    }

    fn account(&self) -> PSID {
        // SAFETY: `current` had Windows fill it with a `TOKEN_USER`, for which it is long enough
        // and aligned.
        unsafe { (*self.information.as_ptr().cast::<TOKEN_USER>()).User.Sid }
    }

    /// Whether `account` is the user, or one that may take any file anyway.
    ///
    /// # Safety
    ///
    /// `account` must point to an account's number.
    unsafe fn is(&self, account: PSID) -> bool {
        // SAFETY: the caller and `account` answer for the two numbers.
        unsafe {
            EqualSid(account, self.account()) != 0
                || [
                    WinLocalSystemSid,
                    WinBuiltinAdministratorsSid,
                    // Whoever owns the file, who is asked about apart.
                    WinCreatorOwnerRightsSid,
                ]
                .into_iter()
                .any(|kind| IsWellKnownSid(account, kind) != 0)
        }
    }

    /// The account as text, such as `S-1-5-21-…-1001`.
    fn text(&self) -> io::Result<String> {
        let mut text = ptr::null_mut();
        // SAFETY: the account is Windows' own, and `text` is ours.
        succeeded(unsafe { ConvertSidToStringSidW(self.account(), &raw mut text) })?;
        let text = Local(text.cast());
        let start = text.0.cast::<u16>();
        // SAFETY: Windows wrote text there, which a zero ends.
        let written = unsafe {
            let length = (0..).take_while(|&at| *start.add(at) != 0).count();
            std::slice::from_raw_parts(start, length)
        };
        Ok(String::from_utf16_lossy(written))
    }
}

/// What Windows allocated for this program to free.
struct Local(*mut c_void);

impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: `LocalAlloc` made it, as the calls that fill a `Local` say, and nothing else
        // frees it.
        unsafe { LocalFree(self.0) };
    }
}

/// The access list `list` makes, for the user's own objects. `{user}` in it is the user.
fn descriptor(list: &str) -> io::Result<Local> {
    let user = User::current()?.text()?;
    let text: Vec<u16> = format!("O:{user}{}", list.replace("{user}", &user))
        .encode_utf16()
        .chain([0])
        .collect();
    let mut descriptor = ptr::null_mut();
    // SAFETY: a zero ends the text, and `descriptor` is ours.
    succeeded(unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            SDDL_REVISION_1,
            &raw mut descriptor,
            ptr::null_mut(),
        )
    })?;
    Ok(Local(descriptor))
}

/// Only the user, SYSTEM and administrators, for a folder and all that will be in it, whatever
/// the folder above it says.
const PRIVATE_FOLDER: &str = "D:P(A;OICI;FA;;;{user})(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";

/// The same for a file.
const PRIVATE_FILE: &str = "D:P(A;;FA;;;{user})(A;;FA;;;SY)(A;;FA;;;BA)";

/// Makes a folder only the user may reach. It fails where there is one.
pub fn make_private(folder: &Path) -> io::Result<()> {
    let descriptor = descriptor(PRIVATE_FOLDER)?;
    let attributes = attributes(&descriptor);
    let folder = wide(folder)?;
    // SAFETY: a zero ends the path, and the attributes point to a descriptor that is still there.
    succeeded(unsafe { CreateDirectoryW(folder.as_ptr(), &raw const attributes) })
}

/// Lets only the user reach a folder that is there, and what is in it.
pub fn keep_private(folder: &Path) -> io::Result<()> {
    let_in_by(folder, PRIVATE_FOLDER)
}

/// Lets only the user reach a file of theirs. It is [`io::ErrorKind::Unsupported`] on a drive that
/// keeps no owners, such as one in FAT.
pub fn keep_file_private(file: &Path) -> io::Result<()> {
    let_in_by(file, PRIVATE_FILE)
}

/// Gives a file or folder the access list `private`, unless it is the user's alone already.
fn let_in_by(path: &Path, private: &str) -> io::Result<()> {
    let opened = OpenOptions::new()
        .access_mode(READ_CONTROL | WRITE_DAC)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    if is_private(&opened)? {
        return Ok(());
    }
    let descriptor = descriptor(private)?;
    let (mut present, mut defaulted) = (0, 0);
    let mut list: *mut ACL = ptr::null_mut();
    // SAFETY: the descriptor is Windows' own, and the other pointers are to variables of ours.
    succeeded(unsafe {
        GetSecurityDescriptorDacl(
            descriptor.0,
            &raw mut present,
            &raw mut list,
            &raw mut defaulted,
        )
    })?;
    // SAFETY: it is open with the right to change its list, and the new one lives as long
    // as the descriptor.
    let status = unsafe {
        SetSecurityInfo(
            opened.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            list,
            ptr::null(),
        )
    };
    if status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(status.cast_signed()));
    }
    if !is_private(&opened)? {
        // Such as on a drive in FAT, which has no owners.
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "Windows cannot keep {} from other users of this PC. Use a folder on a drive formatted with NTFS.",
                path.display()
            ),
        ));
    }
    Ok(())
}

fn attributes(descriptor: &Local) -> SECURITY_ATTRIBUTES {
    SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    }
}

/// The access list a named pipe is made with, which lets in the user alone.
pub struct PipeAccess {
    attributes: SECURITY_ATTRIBUTES,
    _descriptor: Local,
}

// SAFETY: nothing changes what the pointers lead to until it is freed, which any thread may do.
unsafe impl Send for PipeAccess {}

impl PipeAccess {
    pub fn new() -> io::Result<Self> {
        let descriptor = descriptor("D:P(A;;GA;;;{user})")?;
        Ok(Self {
            attributes: attributes(&descriptor),
            _descriptor: descriptor,
        })
    }

    /// The `SECURITY_ATTRIBUTES` to make the pipe with, there as long as this is.
    pub fn as_ptr(&mut self) -> *mut c_void {
        (&raw mut self.attributes).cast()
    }
}

/// `path` for a call of Windows' own, ended by a zero. Windows takes one of more than 259
/// characters only in the form that starts with `\\?\`.
fn wide(path: &Path) -> io::Result<Vec<u16>> {
    let path = std::path::absolute(path)?;
    let on_drive = matches!(
        path.components().next(),
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_))
    );
    let start = if on_drive { r"\\?\" } else { "" };
    let mut text: Vec<u16> = start.encode_utf16().collect();
    text.extend(path.as_os_str().encode_wide());
    if text.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "A path cannot contain a zero.",
        ));
    }
    text.push(0);
    Ok(text)
}

fn succeeded(result: i32) -> io::Result<()> {
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
