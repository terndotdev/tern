//! Tells the user when a thread finishes or needs them: with a sound and a
//! macOS notification, as the mode and where the user is say
//! ([`tern_notifications::present`]), and with the count on the Dock icon of
//! the threads whose notification they have not seen
//! ([`tern_notifications::badge`]).
//!
//! [`tern_notifications`] decides when and how. This module shows what it
//! decided, and does nothing off macOS.

use gpui_kit::{App, Global};
use tern_notifications::badge::Badge;
use tern_notifications::mode::Sound;
use tern_notifications::present::{Focus, presentation};
use tern_notifications::{Alert, AlertKind};
use tern_protocol::ids::ThreadId;

use crate::text::{self, Text};
use crate::{mutes, prefs};

/// Whether macOS lets tern show notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    /// The user has not answered macOS's question yet.
    NotAsked,
    Allowed,
    /// The user declined, then or since in System Settings.
    Denied,
}

/// What became of a notification handed to macOS.
pub enum Delivery {
    Shown,
    /// It shows once the user allows notifications, and the answer comes
    /// here.
    Asking(tokio::sync::oneshot::Receiver<bool>),
    /// The user declined notifications, or tern cannot show any.
    Refused,
}

/// What macOS last said of tern's notifications. `None` until it answers,
/// and where tern cannot show notifications at all: off macOS, or outside an
/// app bundle.
#[derive(Debug, Clone, Copy, Default)]
pub struct NotificationPermission(pub Option<Permission>);

impl Global for NotificationPermission {}

/// The threads counted on the Dock icon.
#[derive(Default)]
struct Unseen(Badge);

impl Global for Unseen {}

fn title(kind: AlertKind, t: &Text) -> &'static str {
    match kind {
        AlertKind::Completed => t.thread_completed,
        AlertKind::Approval => t.approval_needed,
        AlertKind::Input => t.input_needed,
        AlertKind::Limited => t.usage_limit_reached,
        AlertKind::Failed => t.thread_failed,
    }
}

/// Tells of `alerts` as the notification mode says, leaving out the threads
/// the user muted and the one they are looking at: a sound wherever else the
/// user is, as upstream's, and a notification while no window of tern is in
/// front, whose thread the Dock icon then counts. `key` names a thread by
/// its server too, since thread ids repeat across servers, and `focus` says
/// where the user is as it bears on the thread.
pub fn show(
    alerts: &[Alert],
    key: impl Fn(&ThreadId) -> String,
    focus: impl Fn(&ThreadId) -> Focus,
    cx: &mut App,
) {
    let mode = prefs::get(cx).mode;
    let t = text::t(cx);
    for alert in alerts {
        let key = key(&alert.thread);
        let shown = presentation(mode, mutes::is_muted(&key, cx), focus(&alert.thread));
        if shown.sound {
            play(Sound::of(alert.kind));
        }
        if !shown.banner {
            continue;
        }
        match deliver(&key, title(alert.kind, t), &alert.body) {
            Delivery::Shown => count(&key, cx),
            Delivery::Asking(answer) => {
                count(&key, cx);
                cx.spawn(async move |cx| {
                    let allowed = answer.await.unwrap_or(false);
                    cx.update(|cx| {
                        // The user came back to tern while macOS asked, so
                        // the notification shows no banner (see
                        // `user_notifications`) and the user sees for
                        // themselves.
                        if !allowed || app_in_front(cx) {
                            forget(|counted| counted == key, cx);
                        }
                        refresh_permission(cx);
                    });
                })
                .detach();
            }
            Delivery::Refused => {}
        }
    }
}

/// Whether tern is in front: any of its windows, sheets or panels, not only
/// the main window. While it is, tern shows no notifications.
pub fn app_in_front(cx: &App) -> bool {
    // AppKit knows of sheets and panels that are not GPUI windows. GPUI's
    // own active window is not asked there, as macOS can keep a main window
    // while another app is in front.
    #[cfg(target_os = "macos")]
    {
        let _ = cx;
        crate::front::is_active()
    }
    #[cfg(not(target_os = "macos"))]
    cx.active_window().is_some()
}

#[cfg(target_os = "macos")]
fn play(sound: Sound) {
    crate::sound::play(sound);
}

#[cfg(not(target_os = "macos"))]
fn play(_sound: Sound) {}

#[cfg(target_os = "macos")]
fn deliver(identifier: &str, title: &str, body: &str) -> Delivery {
    crate::user_notifications::show(identifier, title, body)
}

#[cfg(not(target_os = "macos"))]
fn deliver(_identifier: &str, _title: &str, _body: &str) -> Delivery {
    Delivery::Refused
}

/// Asks whether tern may show notifications, as picking a mode that shows
/// them does. The answer is `false` when the user declined, then or since.
/// `None` where tern cannot show notifications at all: off macOS, or outside
/// an app bundle.
pub fn request_permission() -> Option<tokio::sync::oneshot::Receiver<bool>> {
    #[cfg(target_os = "macos")]
    return crate::user_notifications::request();
    #[cfg(not(target_os = "macos"))]
    None
}

/// What macOS last said of tern's notifications, as [`refresh_permission`]
/// read it.
pub fn permission(cx: &App) -> Option<Permission> {
    cx.try_global::<NotificationPermission>()
        .and_then(|permission| permission.0)
}

/// Reads again whether macOS lets tern show notifications, into
/// [`NotificationPermission`]. The user can change it in System Settings at
/// any time, so tern reads it at launch and whenever its window comes back.
pub fn refresh_permission(cx: &mut App) {
    #[cfg(target_os = "macos")]
    if let Some(answer) = crate::user_notifications::permission() {
        cx.spawn(async move |cx| {
            if let Ok(permission) = answer.await {
                cx.update(|cx| {
                    if self::permission(cx) != Some(permission) {
                        cx.set_global(NotificationPermission(Some(permission)));
                    }
                });
            }
        })
        .detach();
    }
    #[cfg(not(target_os = "macos"))]
    let _ = cx;
}

/// Opens tern's page in System Settings' Notifications.
pub fn open_settings(cx: &App) {
    #[cfg(target_os = "macos")]
    cx.open_url(&crate::user_notifications::settings_url());
    #[cfg(not(target_os = "macos"))]
    let _ = cx;
}

fn count(key: &str, cx: &mut App) {
    update_badge(cx, |badge| badge.notified(key));
}

/// Stops counting the threads `gone` names on the Dock icon, as when the
/// user mutes one or removes its server.
pub fn forget(gone: impl Fn(&str) -> bool, cx: &mut App) {
    update_badge(cx, |badge| badge.forget(gone));
}

/// The user is back in tern and sees for themselves, or changed how tern
/// tells them: clears the Dock icon's count and takes tern's notifications
/// out of Notification Center, as upstream's `clearPending` does.
pub fn seen(cx: &mut App) {
    update_badge(cx, Badge::seen);
    #[cfg(target_os = "macos")]
    crate::user_notifications::clear();
}

fn update_badge(cx: &mut App, change: impl FnOnce(&mut Badge) -> bool) {
    let unseen = &mut cx.default_global::<Unseen>().0;
    if change(unseen) {
        #[cfg(target_os = "macos")]
        crate::dock::set_badge(unseen.label().as_deref());
    }
}

/// Starts hearing of clicks on notifications, and returns the identifiers of
/// those clicked, the keys [`show`] named them by. `None` where
/// notifications cannot show.
pub fn start() -> Option<tokio::sync::mpsc::UnboundedReceiver<String>> {
    #[cfg(target_os = "macos")]
    return crate::user_notifications::start();
    #[cfg(not(target_os = "macos"))]
    None
}
