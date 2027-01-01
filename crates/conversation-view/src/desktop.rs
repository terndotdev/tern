//! Desktop launchers run off the UI thread and report a failed handoff.

use std::io;
#[cfg(not(windows))]
use std::path::Path;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::process::Stdio;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::time::Duration;

use gpui_kit::component::notification::{Notification, NotificationDelivery};
use gpui_kit::component::*;
use gpui_kit::*;
use tokio::runtime::{Builder, Runtime};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use tokio::{io::AsyncReadExt as _, process::Command};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::{open_browser, open_image};

/// Whether tern knows how to find the user's browser on this platform, to
/// open a file in it ([`open_browser`]).
pub(crate) const FINDS_BROWSER: bool = cfg!(any(target_os = "macos", target_os = "linux", windows));

pub(crate) fn launch(
    window: AnyWindowHandle,
    failure: &'static str,
    cx: &mut App,
    open: impl FnOnce(Runtime) -> io::Result<()> + Send + 'static,
) {
    let task = cx.background_executor().spawn(async move {
        Builder::new_current_thread()
            .enable_all()
            .build()
            .and_then(open)
    });
    cx.spawn(async move |cx| {
        if task.await.is_err() {
            cx.update(|cx| show_failure(window, failure, cx));
        }
    })
    .detach();
}

pub(crate) fn show_failure(window: AnyWindowHandle, failure: &'static str, cx: &mut App) {
    let _ = window.update(cx, |_, window, cx| {
        window.push_notification(
            Notification::error(failure).delivery(NotificationDelivery::InApp),
            cx,
        );
    });
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
async fn run(command: &mut Command, capture_stdout: bool) -> io::Result<Vec<u8>> {
    let mut child = command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(if capture_stdout {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .kill_on_drop(true)
        .spawn()?;
    let mut output = Vec::new();
    let stdout = child.stdout.take();
    let read = async {
        if let Some(stdout) = stdout {
            stdout.take(16 * 1024).read_to_end(&mut output).await?;
        }
        Ok(())
    };
    let status = match tokio::time::timeout(Duration::from_secs(10), async {
        let (status, ()) = tokio::try_join!(child.wait(), read)?;
        Ok::<_, io::Error>(status)
    })
    .await
    {
        Ok(result) => result?,
        Err(elapsed) => {
            // Give Tokio time to reap the killed child before its runtime closes.
            let _ = tokio::time::timeout(Duration::from_secs(1), child.kill()).await;
            return Err(elapsed.into());
        }
    };
    if status.success() {
        Ok(output)
    } else {
        Err(io::Error::other("desktop launcher failed"))
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
async fn handoff(command: &mut Command) -> io::Result<()> {
    run(command, false).await.map(|_| ())
}

#[cfg(target_os = "macos")]
pub(crate) async fn open_browser(path: &Path) -> io::Result<()> {
    let browser = run(Command::new("/usr/bin/osascript").args([
        "-l",
        "JavaScript",
        "-e",
        "ObjC.import('AppKit'); $.NSWorkspace.sharedWorkspace.URLForApplicationToOpenURL($.NSURL.URLWithString('https://example.com')).path.js",
    ]), true)
    .await
    .ok();
    let browser = browser
        .as_ref()
        .and_then(|output| std::str::from_utf8(output).ok())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or("Safari");
    handoff(
        Command::new("/usr/bin/open")
            .args(["-a", browser, "--"])
            .arg(path),
    )
    .await
}

#[cfg(target_os = "linux")]
pub(crate) async fn open_browser(path: &Path) -> io::Result<()> {
    // Opening the file directly with xdg-open uses the file's MIME association.
    // Ask for the web browser explicitly, then give it the encoded file URI.
    let browser = run(
        Command::new("xdg-settings").args(["get", "default-web-browser"]),
        true,
    )
    .await?;
    let args = linux_browser_args(&browser, path)?;
    match handoff(Command::new("gtk4-launch").args(&args)).await {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            handoff(Command::new("gtk-launch").args(args)).await
        }
        result => result,
    }
}

#[cfg(target_os = "linux")]
fn linux_browser_args(handler: &[u8], path: &Path) -> io::Result<[String; 3]> {
    let browser = std::str::from_utf8(handler)
        .map_err(io::Error::other)?
        .trim();
    if !browser.ends_with(".desktop") || browser.contains(['/', '\n', '\r']) {
        return Err(io::Error::other("no default web browser"));
    }
    let file = url::Url::from_file_path(std::path::absolute(path)?)
        .map_err(|()| io::Error::new(io::ErrorKind::InvalidInput, "invalid file path"))?;
    Ok(["--".into(), browser.into(), file.into()])
}

#[cfg(target_os = "macos")]
fn image_command(path: &Path) -> io::Result<Command> {
    let mut command = Command::new("/usr/bin/open");
    command.args(["-a", "Preview", "--"]).arg(path);
    Ok(command)
}

#[cfg(target_os = "linux")]
fn image_command(path: &Path) -> io::Result<Command> {
    let mut command = Command::new("gio");
    command.arg("open").arg(std::path::absolute(path)?);
    Ok(command)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) async fn open_image(path: &Path) -> io::Result<()> {
    handoff(&mut image_command(path)?).await
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub(crate) async fn open_browser(_: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub(crate) async fn open_image(_: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

// Not on Windows: `desktop/windows.rs` has tests of its own.
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests {
    use super::*;

    // Not on macOS, Windows: only Linux's launcher takes the file as a URI.
    #[cfg(target_os = "linux")]
    #[::core::prelude::v1::test]
    fn the_default_browser_receives_an_encoded_file_uri() {
        let path = Path::new("/project/report #1 한국어.html");
        assert_eq!(
            linux_browser_args(b"fixture-browser.desktop\n", path).unwrap(),
            [
                "--",
                "fixture-browser.desktop",
                "file:///project/report%20%231%20%ED%95%9C%EA%B5%AD%EC%96%B4.html",
            ]
        );
        assert!(linux_browser_args(b"", path).is_err());
        assert!(linux_browser_args(b"/tmp/fixture-browser.desktop", path).is_err());
    }

    #[::core::prelude::v1::test]
    fn the_image_launcher_passes_a_path_as_one_argument() {
        let path = Path::new("/project/image with spaces.png");
        let command = image_command(path).unwrap();
        let command = command.as_std();
        let args: Vec<_> = command.get_args().collect();
        #[cfg(target_os = "macos")]
        {
            assert_eq!(command.get_program(), "/usr/bin/open");
            assert_eq!(
                args,
                ["-a", "Preview", "--", "/project/image with spaces.png"]
            );
        }
        #[cfg(target_os = "linux")]
        {
            assert_eq!(command.get_program(), "gio");
            assert_eq!(args, ["open", "/project/image with spaces.png"]);
        }
    }
}
