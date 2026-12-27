//! Ask the Windows shell to open the file. An image uses its file association,
//! but a browser is the handler for HTTPS, independent of the HTML editor.

use std::io;
use std::os::windows::ffi::OsStrExt as _;
use std::path::Path;
use std::ptr::null;
use std::time::Duration;

use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::UI::Shell::{
    ASSOCF_IS_PROTOCOL, ASSOCSTR_PROGID, AssocQueryStringW, SEE_MASK_CLASSNAME,
    SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows_sys::w;

enum Handler {
    Image,
    Browser,
}

pub(crate) async fn open_browser(path: &Path) -> io::Result<()> {
    open(path, Handler::Browser).await
}

pub(crate) async fn open_image(path: &Path) -> io::Result<()> {
    open(path, Handler::Image).await
}

async fn open(path: &Path, handler: Handler) -> io::Result<()> {
    let path = path.to_owned();
    // Shell extensions can block and require a single-threaded COM apartment.
    // Don't change a pool thread's apartment or wait for it on runtime shutdown.
    let (send, receive) = tokio::sync::oneshot::channel();
    std::thread::Builder::new().spawn(move || {
        let _ = send.send(launch(&path, handler));
    })?;
    tokio::time::timeout(Duration::from_secs(10), receive)
        .await?
        .map_err(io::Error::other)?
}

fn launch(path: &Path, handler: Handler) -> io::Result<()> {
    let path = std::path::absolute(path)?;
    if !path.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let flags = COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE;
    // SAFETY: COM is initialized on this fresh thread with no reserved data.
    // Every successful initialization is balanced here on the same thread.
    #[allow(unsafe_code)]
    unsafe {
        if CoInitializeEx(null(), flags as u32) < 0 {
            return Err(io::Error::other("could not initialize the Windows shell"));
        }
        let result = execute(&path, handler);
        CoUninitialize();
        result
    }
}

fn browser_class() -> io::Result<[u16; 256]> {
    let mut class = [0u16; 256];
    let mut len = class.len() as u32;
    // SAFETY: the scheme is terminated and len gives the writable buffer
    // size in UTF-16 code units. Only use a complete, nonempty ProgID.
    #[allow(unsafe_code)]
    let status = unsafe {
        AssocQueryStringW(
            ASSOCF_IS_PROTOCOL,
            ASSOCSTR_PROGID,
            w!("https"),
            null(),
            class.as_mut_ptr(),
            &mut len,
        )
    };
    if status != 0 || class[0] == 0 || !class.contains(&0) {
        return Err(io::Error::other("no default HTTPS browser"));
    }
    Ok(class)
}

fn execute(path: &Path, handler: Handler) -> io::Result<()> {
    let class = match handler {
        Handler::Browser => Some(browser_class()?),
        Handler::Image => None,
    };
    let file = wide_path(path)?;
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
        lpVerb: w!("open"),
        lpFile: file.as_ptr(),
        nShow: SW_SHOWNORMAL,
        ..Default::default()
    };
    if let Some(class) = &class {
        info.fMask |= SEE_MASK_CLASSNAME;
        info.lpClass = class.as_ptr();
    }
    // SAFETY: the initialized structure and terminated file and class strings
    // stay alive through this synchronous call. No process handle is requested.
    #[allow(unsafe_code)]
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn wide_path(path: &Path) -> io::Result<Vec<u16>> {
    let mut file: Vec<_> = path.as_os_str().encode_wide().collect();
    if file.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    file.push(0);
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shell_receives_one_terminated_path_without_command_quoting() {
        for name in [
            r"C:\QA 폴더\그림 & 1.png",
            r"C:\QA 폴더\문서 #1.html",
            r"C:\QA 폴더\문서 2.HTM",
        ] {
            assert_eq!(
                wide_path(Path::new(name)).unwrap(),
                format!("{name}\0").encode_utf16().collect::<Vec<_>>()
            );
        }
        assert!(wide_path(Path::new("part\0rest.png")).is_err());
    }

    #[tokio::test]
    async fn missing_files_fail_before_the_shell_is_called() {
        let directory = tempfile::tempdir().unwrap();
        let missing = directory.path().join("missing.html");
        assert_eq!(
            open_browser(&missing).await.unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        assert_eq!(
            open_image(directory.path()).await.unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
    }
}
