//! Desktop launchers run off the UI thread and report a failed handoff.

use std::io;
use std::path::Path;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::process::{Output, Stdio};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::time::Duration;

use gpui_kit::component::notification::{Notification, NotificationDelivery};
use gpui_kit::component::*;
use gpui_kit::*;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use tokio::process::Command;
use tokio::runtime::{Builder, Runtime};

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
async fn run(command: &mut Command) -> io::Result<Output> {
    command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(10), command.output()).await??;
    if output.status.success() {
        Ok(output)
    } else {
        Err(io::Error::other("desktop launcher failed"))
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
async fn handoff(command: &mut Command) -> io::Result<()> {
    run(command.stdout(Stdio::null())).await.map(|_| ())
}

#[cfg(target_os = "macos")]
pub(crate) async fn open_browser(path: &Path) -> io::Result<()> {
    let browser = run(Command::new("/usr/bin/osascript").args([
        "-l",
        "JavaScript",
        "-e",
        "ObjC.import('AppKit'); $.NSWorkspace.sharedWorkspace.URLForApplicationToOpenURL($.NSURL.URLWithString('https://example.com')).path.js",
    ]))
    .await
    .ok();
    let browser = browser
        .as_ref()
        .and_then(|output| std::str::from_utf8(&output.stdout).ok())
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
    let browser = run(Command::new("xdg-settings").args(["get", "default-web-browser"])).await?;
    let args = linux_browser_args(&browser.stdout, path)?;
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

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) async fn open_browser(_: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) async fn open_image(_: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[cfg(any(target_os = "macos", target_os = "linux"))]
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
