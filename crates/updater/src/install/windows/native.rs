use std::ffi::OsString;
use std::os::windows::{ffi::OsStringExt, process::CommandExt};
use std::process::{Command, Stdio};
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD};

use super::super::{Unavailable, tool};
use super::*;
use crate::{download_folder, running_version};

const PROBE: &str = concat!(
    include_str!("probe.ps1"),
    "\nif (!(Test-Installation)) { exit 1 }"
);
const SETUP: &str = concat!(
    include_str!("probe.ps1"),
    "\n",
    include_str!("setup.ps1"),
    "\nInvoke-Update"
);

// The process inherits a caller-controlled PATH and SystemRoot. Only the
// Windows system directory can supply PowerShell. GetSystemDirectoryW
// writes at most the supplied number of UTF-16 units into our live buffer.
#[allow(unsafe_code)]
fn system_directory() -> Option<PathBuf> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    }
    let mut buffer = [0u16; 512];
    let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) } as usize;
    (length > 0 && length < buffer.len()).then(|| OsString::from_wide(&buffer[..length]).into())
}

pub(super) fn powershell(script: &str) -> Result<Command, Unavailable> {
    let system = system_directory().ok_or(Unavailable::Platform)?;
    let mut command = Command::new(system.join(r"WindowsPowerShell\v1.0\powershell.exe"));
    let bytes: Vec<_> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    command
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
        .current_dir(system)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
        ])
        .arg(STANDARD.encode(bytes))
        .env("TERN_UPDATE_CURRENT", env!("CARGO_PKG_VERSION"));
    Ok(command)
}

fn local_folder() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
}

pub fn availability(executable: &Path) -> Result<PathBuf, Unavailable> {
    let folder = installed_folder(&local_folder().ok_or(Unavailable::Platform)?, executable)
        .ok_or(Unavailable::Platform)?;
    let mut probe = powershell(PROBE)?;
    probe.env("TERN_UPDATE_FOLDER", &folder);
    let output =
        tool::run(&mut probe, Duration::from_secs(15)).map_err(|_| Unavailable::Platform)?;
    output
        .status
        .success()
        .then_some(folder)
        .ok_or(Unavailable::Platform)
}

pub fn asset(folder: &Path) -> Result<Asset, Unavailable> {
    let local = local_folder().ok_or(Unavailable::Platform)?;
    installed_folder(&local, &folder.join("tern.exe"))
        .map(|_| Asset::Windows)
        .ok_or(Unavailable::Platform)
}

pub fn install(archive: &Path, release: &Release, folder: &Path) -> Result<(), InstallError> {
    asset(folder).map_err(|_| InstallError::Unavailable)?;
    let downloads = download_folder().ok_or(InstallError::Unavailable)?;
    validate(
        archive,
        &downloads,
        release,
        running_version().ok_or(InstallError::Unavailable)?,
    )?;
    let mut helper = powershell(SETUP).map_err(|_| InstallError::Installer)?;
    let result = reserve(&downloads)?;
    helper
        .env("TERN_UPDATE_PARENT", std::process::id().to_string())
        .env("TERN_UPDATE_FOLDER", folder)
        .env("TERN_UPDATE_VERSION", release.version.to_string())
        .env("TERN_UPDATE_SIZE", release.size.to_string())
        .env("TERN_UPDATE_SHA256", &release.sha256)
        .stdin(Stdio::null())
        .stdout(result)
        .stderr(Stdio::null());
    // Like macOS relaunch, this process must outlive tern. The helper itself
    // bounds the waits for the parent, the server and Setup.
    if helper.spawn().is_err() {
        drop(helper);
        let _ = fs::remove_file(downloads.join(RESULT));
        return Err(InstallError::Installer);
    }
    Ok(())
}

pub fn outcome(folder: &Path) -> Option<Result<Version, InstallError>> {
    asset(folder).ok()?;
    consume(&download_folder()?, running_version()?)
}
