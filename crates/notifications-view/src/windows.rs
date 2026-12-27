//! In-process Windows toast activation and its taskbar count. The shell
//! receives text and a fixed action; the thread key stays inside tern.

pub(crate) mod badge;
mod identity;

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{Write as _, stderr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::{App, Global};
use tokio::sync::mpsc;
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{
    NotificationSetting, ToastFailedEventArgs, ToastNotification, ToastNotificationManager,
    ToastNotifier,
};
use windows::Win32::Foundation::ERROR_NOT_FOUND;
use windows::core::{HRESULT, HSTRING, Ref};

use crate::notify::{self, Click, DesktopDelivery, count, record_delivery};

const GROUP: &str = "thread-alerts";

#[derive(Clone)]
pub(crate) struct Activation(Arc<AtomicBool>);

impl Activation {
    pub(crate) fn is_current(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

struct Toast {
    native: ToastNotification,
    tag: HSTRING,
    activation: Activation,
    clicked: i64,
    failed: i64,
}

impl Toast {
    fn dismiss(self, notifier: &ToastNotifier) {
        // Invalidate any callback the shell already queued.
        self.activation.0.store(false, Ordering::Release);
        let _ = self.native.RemoveActivated(self.clicked);
        let _ = self.native.RemoveFailed(self.failed);
        let _ = notifier.Hide(&self.native);
        if let Ok(history) = ToastNotificationManager::History() {
            let _ = history.RemoveGroupedTagWithId(
                &self.tag,
                &HSTRING::from(GROUP),
                &HSTRING::from(identity::APP_ID),
            );
        }
    }
}

struct Toasts {
    notifier: ToastNotifier,
    shown: HashMap<String, Toast>,
}

impl Drop for Toasts {
    fn drop(&mut self) {
        for (_, toast) in self.shown.drain() {
            toast.dismiss(&self.notifier);
        }
    }
}

struct State {
    toasts: Option<Toasts>,
    clicks: mpsc::UnboundedSender<Click>,
    failures: mpsc::UnboundedSender<(String, Activation)>,
    serial: u64,
    // Drop last so WinRT and the shortcut remain live while clearing toasts.
    identity: Option<identity::Registration>,
}

struct WindowsNotifications(RefCell<State>);

impl Global for WindowsNotifications {}

// Windows error text can contain paths or notification content.
fn report(stage: &str, code: HRESULT) {
    let _ = writeln!(
        stderr(),
        "Windows notification: {stage} failed (HRESULT 0x{:08X})",
        code.0 as u32
    );
}

fn checked<T>(stage: &str, result: windows::core::Result<T>) -> windows::core::Result<T> {
    result.inspect_err(|error| report(stage, error.code()))
}

pub(super) fn start(cx: &mut App) -> Option<mpsc::UnboundedReceiver<Click>> {
    // The app calls this before creating its main HWND.
    if checked("set process AppUserModelID", identity::set_process_id()).is_err() {
        record_delivery(DesktopDelivery::Unavailable, cx);
        return None;
    }
    let (clicks, received) = mpsc::unbounded_channel();
    let (failures, mut failed) = mpsc::unbounded_channel::<(String, Activation)>();
    cx.set_global(WindowsNotifications(RefCell::new(State {
        toasts: None,
        clicks,
        failures,
        serial: 0,
        // Give Windows time to pick up a portable shortcut before the first
        // notification. If startup preparation fails, show will try again.
        identity: identity::Registration::new().ok(),
    })));
    cx.spawn(async move |cx| {
        while let Some((key, activation)) = failed.recv().await {
            cx.update(|cx| {
                if activation.is_current() {
                    notify::forget(|shown| shown == key, cx);
                    record_delivery(DesktopDelivery::Unavailable, cx);
                }
            });
        }
    })
    .detach();
    cx.on_app_quit(|cx| {
        if cx.try_global::<WindowsNotifications>().is_some() {
            drop(cx.remove_global::<WindowsNotifications>());
        }
        async {}
    })
    .detach();
    Some(received)
}

pub(super) fn show(key: String, title: &str, body: &str, open: &str, cx: &mut App) {
    let shown = cx.try_global::<WindowsNotifications>().and_then(|state| {
        checked(
            "prepare or show toast",
            state
                .0
                .try_borrow_mut()
                .ok()?
                .show(key.clone(), title, body, open),
        )
        .ok()
    });
    if shown.is_some() {
        count(&key, cx);
    }
    record_delivery(
        if shown.is_some() {
            DesktopDelivery::Accepted
        } else {
            DesktopDelivery::Unavailable
        },
        cx,
    );
}

/// Dismisses the toasts whose keys `gone` names, also from the notification
/// center.
pub(super) fn forget(gone: impl Fn(&str) -> bool, cx: &mut App) {
    let Some(state) = cx.try_global::<WindowsNotifications>() else {
        return;
    };
    let Ok(mut state) = state.0.try_borrow_mut() else {
        return;
    };
    if let Some(toasts) = state.toasts.as_mut() {
        for (_, toast) in toasts.shown.extract_if(|key, _| gone(key)) {
            toast.dismiss(&toasts.notifier);
        }
    }
}

impl State {
    fn show(
        &mut self,
        key: String,
        title: &str,
        body: &str,
        open: &str,
    ) -> windows::core::Result<()> {
        if self.toasts.is_none() {
            if self.identity.is_none() {
                self.identity = Some(identity::Registration::new()?);
            }
            let notifier = checked(
                "create toast notifier",
                ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(
                    identity::APP_ID,
                )),
            )?;
            self.toasts = Some(Toasts {
                notifier,
                shown: HashMap::new(),
            });
        }
        let toasts = self
            .toasts
            .as_mut()
            .ok_or_else(windows::core::Error::empty)?;
        if !checked("read notifier setting", may_show(toasts.notifier.Setting()))? {
            let _ = writeln!(stderr(), "Windows notification: notifier disabled");
            return Err(windows::core::Error::empty());
        }

        self.serial = self.serial.wrapping_add(1);
        let tag = HSTRING::from(format!("{:x}{:x}", std::process::id(), self.serial));
        let content = XmlDocument::new()?;
        content.LoadXml(&HSTRING::from(toast_xml(title, body, open)))?;
        let native = ToastNotification::CreateToastNotification(&content)?;
        native.SetGroup(&HSTRING::from(GROUP))?;
        native.SetTag(&tag)?;
        let activation = Activation(Arc::new(AtomicBool::new(true)));
        let clicks = self.clicks.clone();
        let (target, live) = (key.clone(), activation.clone());
        let clicked = native.Activated(&TypedEventHandler::new(move |_, _| {
            if live.is_current() {
                let _ = clicks.send(Click {
                    key: target.clone(),
                    windows: live.clone(),
                });
            }
            Ok(())
        }))?;
        let failures = self.failures.clone();
        let (target, live) = (key.clone(), activation.clone());
        let failed = native.Failed(&TypedEventHandler::new(
            move |_, args: Ref<ToastFailedEventArgs>| {
                match args.ok().and_then(|args| args.ErrorCode()) {
                    Ok(code) => report("deliver toast", code),
                    Err(error) => report("read toast failure", error.code()),
                }
                let _ = failures.send((target.clone(), live.clone()));
                Ok(())
            },
        ))?;
        let toast = Toast {
            native,
            tag,
            activation,
            clicked,
            failed,
        };
        if let Err(error) = checked("show toast", toasts.notifier.Show(&toast.native)) {
            toast.dismiss(&toasts.notifier);
            return Err(error);
        }
        if let Some(old) = toasts.shown.insert(key, toast) {
            old.dismiss(&toasts.notifier);
        }
        Ok(())
    }
}

fn may_show(setting: windows::core::Result<NotificationSetting>) -> windows::core::Result<bool> {
    match setting {
        Ok(setting) => Ok(setting == NotificationSetting::Enabled),
        // An unpackaged app can have no settings entry until it posts
        // its first toast. Show still enforces Windows notification policy.
        Err(error) if error.code() == HRESULT::from_win32(ERROR_NOT_FOUND.0) => Ok(true),
        Err(error) => Err(error),
    }
}

fn toast_xml(title: &str, body: &str, open: &str) -> String {
    fn escape(text: &str) -> String {
        let mut escaped = String::with_capacity(text.len());
        for c in text.chars() {
            match c {
                '&' => escaped.push_str("&amp;"),
                '<' => escaped.push_str("&lt;"),
                '>' => escaped.push_str("&gt;"),
                '"' => escaped.push_str("&quot;"),
                '\'' => escaped.push_str("&apos;"),
                '\t' | '\n' | '\r' => escaped.push(c),
                c if c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}') => {}
                c => escaped.push(c),
            }
        }
        escaped
    }
    let (title, body, open) = (escape(title), escape(body), escape(open));
    format!(
        r#"<toast launch="open"><visual><binding template="ToastGeneric"><text>{title}</text><text>{body}</text></binding></visual><actions><action content="{open}" arguments="open" activationType="foreground"/></actions><audio silent="true"/></toast>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_missing_settings_entry_allows_a_first_toast() {
        let error = windows::core::Error::from_hresult;
        assert!(may_show(Ok(NotificationSetting::Enabled)).unwrap());
        assert!(!may_show(Ok(NotificationSetting::DisabledForUser)).unwrap());
        assert!(may_show(Err(error(HRESULT::from_win32(ERROR_NOT_FOUND.0)))).unwrap());
        assert!(may_show(Err(error(windows::Win32::Foundation::E_ACCESSDENIED))).is_err());
    }

    #[test]
    fn toast_content_cannot_add_windows_actions() {
        let xml = toast_xml("A & B", "<action/>\0", "\" & 열기");
        assert!(xml.contains("A &amp; B"));
        assert!(xml.contains("&lt;action/&gt;"));
        assert!(xml.contains("&quot; &amp; 열기"));
        assert_eq!(xml.matches("<action ").count(), 1);
        assert!(!xml.contains('\0'));
    }
}
