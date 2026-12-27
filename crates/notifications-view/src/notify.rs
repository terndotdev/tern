//! Tells the user when a thread finishes or needs them, or a workflow run
//! does: with a sound and a desktop notification, as the mode and where the
//! user is say ([`tern_notifications::present`]). Those whose notification
//! they have not seen are kept in [`Unseen`] on every platform, which the dots
//! in the sidebar and the count on the app's icon read
//! ([`tern_notifications::badge`]).
//!
//! [`tern_notifications`] decides when and how. This module shows what it
//! decided through the platform backend.

use gpui_kit::{App, Global, Window};
use tern_notifications::badge::Badge;
use tern_notifications::mode::Sound;
use tern_notifications::present::{Focus, presentation};
use tern_notifications::{About, Alert, AlertKind};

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

/// The result of the last attempted desktop notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopDelivery {
    Unavailable,
    Accepted,
}

impl Global for DesktopDelivery {}

pub fn desktop_delivery(cx: &App) -> Option<DesktopDelivery> {
    cx.try_global::<DesktopDelivery>().copied()
}

#[cfg(any(target_os = "linux", windows))]
pub(crate) fn record_delivery(delivery: DesktopDelivery, cx: &mut App) {
    if desktop_delivery(cx) != Some(delivery) {
        cx.set_global(delivery);
    }
}

/// Whether tern can play its own notification sounds.
pub const SOUND_AVAILABLE: bool = cfg!(target_os = "macos");

/// The alerts whose notification the user has not seen. A view that shows
/// which these are ([`is_unseen`]) observes this to draw again.
#[derive(Default)]
pub struct Unseen(pub(crate) Badge);

impl Global for Unseen {}

/// Whether what `key` names, such as a thread, has a notification the user has
/// not seen.
pub fn is_unseen(key: &str, cx: &App) -> bool {
    cx.try_global::<Unseen>()
        .is_some_and(|unseen| unseen.0.contains(key))
}

/// A system notification the user clicked.
pub struct Click {
    /// Names what it is about, as [`show`] did.
    pub key: String,
    #[cfg(target_os = "linux")]
    pub(crate) linux: crate::linux::Activation,
    #[cfg(windows)]
    pub(crate) windows: crate::windows::Activation,
}

impl Click {
    /// A Linux banner can be cleared while its click is queued for the app.
    pub fn is_current(&self) -> bool {
        #[cfg(target_os = "linux")]
        return self.linux.is_current();
        #[cfg(windows)]
        return self.windows.is_current();
        #[cfg(not(any(target_os = "linux", windows)))]
        true
    }

    pub fn activate(&self, window: &Window) {
        #[cfg(target_os = "linux")]
        crate::linux_activation::activate(window, self.linux.token.as_deref());
        #[cfg(not(target_os = "linux"))]
        window.activate_window();
    }
}

pub(crate) fn title(kind: AlertKind, t: &Text) -> &'static str {
    match kind {
        AlertKind::Completed => t.thread_completed,
        AlertKind::Approval => t.approval_needed,
        AlertKind::Input => t.input_needed,
        AlertKind::Limited => t.usage_limit_reached,
        AlertKind::Failed => t.thread_failed,
        AlertKind::WorkflowQuestion => t.workflow_question,
        AlertKind::WorkflowPaused => t.workflow_paused,
    }
}

/// What the button that opens it says.
pub(crate) fn open_label(about: &About, t: &Text) -> &'static str {
    match about {
        About::Thread(_) => t.open_thread,
        About::Run(..) => t.open_workflow,
    }
}

/// Tells of `alerts` as the notification mode says, leaving out the threads
/// the user muted and the one they are looking at: a sound wherever else the
/// user is, as upstream's, and a notification while no window of tern is in
/// front, which then counts as unseen. `key` names what an alert is about
/// by its server too, since ids repeat across servers, and `focus` says where
/// the user is as it bears on that.
pub fn show(
    alerts: &[Alert],
    key: impl Fn(&About) -> String,
    focus: impl Fn(&About) -> Focus,
    cx: &mut App,
) {
    let mode = prefs::get(cx).mode;
    let t = text::t(cx);
    for alert in alerts {
        let key = key(&alert.about);
        let shown = presentation(mode, mutes::is_muted(&key, cx), focus(&alert.about));
        if shown.sound {
            play(Sound::of(alert.kind));
        }
        if !shown.banner {
            continue;
        }
        #[cfg(any(test, feature = "testing"))]
        if crate::testing::accepts(cx) {
            count(&key, cx);
            continue;
        }
        let open = open_label(&alert.about, t);
        deliver(key, title(alert.kind, t), &alert.body, open, cx);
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
fn deliver(key: String, title: &str, body: &str, _open: &str, cx: &mut App) {
    match crate::user_notifications::show(&key, title, body) {
        Delivery::Shown => count(&key, cx),
        Delivery::Asking(answer) => {
            count(&key, cx);
            cx.spawn(async move |cx| {
                let allowed = answer.await.unwrap_or(false);
                cx.update(|cx| {
                    // A user who came back to tern while macOS asked gets no
                    // banner, and the alert still counts until they see what
                    // it is about.
                    if !allowed {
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

#[cfg(target_os = "linux")]
fn deliver(key: String, title: &'static str, body: &str, open: &'static str, cx: &mut App) {
    crate::linux::show(key, title, body, open, cx);
}

#[cfg(windows)]
fn deliver(key: String, title: &str, body: &str, open: &str, cx: &mut App) {
    crate::windows::show(key, title, body, open, cx);
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn deliver(_key: String, _title: &str, _body: &str, _open: &str, _cx: &mut App) {}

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

/// Counts what `key` names until the user sees it, once its notification
/// shows.
#[cfg(any(
    target_os = "macos",
    target_os = "linux",
    windows,
    test,
    feature = "testing"
))]
pub(crate) fn count(key: &str, cx: &mut App) {
    if !is_unseen(key, cx) {
        cx.default_global::<Unseen>().0.notified(key);
    }
    // Also when it counted before: a launcher that started anew meanwhile
    // never had the count.
    show_count(cx);
}

/// Forgets the alerts whose keys `gone` names, as when the user sees or mutes
/// a thread, removes a server or decided a workflow's question: their dots,
/// their places in the count and their notifications go together.
pub fn forget(gone: impl Fn(&str) -> bool, cx: &mut App) {
    let any = cx
        .try_global::<Unseen>()
        .is_some_and(|unseen| unseen.0.any(&gone));
    if any {
        let forgotten = cx.global_mut::<Unseen>().0.forget(&gone);
        #[cfg(target_os = "macos")]
        crate::user_notifications::remove(&forgotten);
        #[cfg(not(target_os = "macos"))]
        drop(forgotten);
        show_count(cx);
    }
    // Those on their way to the desktop do not count yet, and go too.
    #[cfg(target_os = "linux")]
    crate::linux::forget(gone, cx);
    #[cfg(windows)]
    crate::windows::forget(gone, cx);
}

/// Forgets every alert, as when the user changes how tern notifies.
pub fn clear(cx: &mut App) {
    forget(|_| true, cx);
    #[cfg(target_os = "macos")]
    crate::user_notifications::clear();
}

/// Puts the count of what is unseen on the app's icon: the Dock's on macOS, the
/// launcher's on Linux and the taskbar's on Windows.
fn show_count(cx: &App) {
    let Some(Unseen(unseen)) = cx.try_global::<Unseen>() else {
        return;
    };
    #[cfg(target_os = "macos")]
    crate::dock::set_badge(unseen.label().as_deref());
    #[cfg(target_os = "linux")]
    crate::linux::show_count(unseen.count(), cx);
    #[cfg(windows)]
    crate::windows::badge::update(unseen.count());
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    let _ = unseen;
}

/// Attaches the main window's native notification badge.
pub fn attach_main_window(window: &Window) {
    #[cfg(windows)]
    crate::windows::badge::attach(window);
    #[cfg(not(windows))]
    let _ = window;
}

/// Starts hearing of clicks on notifications, and returns those clicked, by
/// the keys [`show`] named them. `None` where notifications cannot show.
pub fn start(cx: &mut App) -> Option<tokio::sync::mpsc::UnboundedReceiver<Click>> {
    #[cfg(target_os = "macos")]
    {
        let _ = cx;
        crate::user_notifications::start()
    }
    #[cfg(target_os = "linux")]
    {
        crate::linux::start(cx)
    }
    #[cfg(windows)]
    {
        crate::windows::start(cx)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = cx;
        None
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use gpui_kit::TestAppContext;

    use super::*;

    #[gpui_kit::test]
    fn delivery_recovers_after_the_desktop_accepts_an_alert(cx: &mut TestAppContext) {
        cx.update(|cx| {
            assert_eq!(desktop_delivery(cx), None);
            record_delivery(DesktopDelivery::Unavailable, cx);
            assert_eq!(desktop_delivery(cx), Some(DesktopDelivery::Unavailable));
            record_delivery(DesktopDelivery::Accepted, cx);
            assert_eq!(desktop_delivery(cx), Some(DesktopDelivery::Accepted));
        });
    }
}
