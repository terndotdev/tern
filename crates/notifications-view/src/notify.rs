//! Tells the user when a thread finishes or needs them, or a workflow run
//! does: with a sound and a desktop notification, as the mode and where the
//! user is say ([`tern_notifications::present`]), and with the count on the
//! Dock icon of those whose notification they have not seen
//! ([`tern_notifications::badge`]).
//!
//! [`tern_notifications`] decides when and how. This module shows what it
//! decided through the platform backend.

use gpui_kit::{App, Global, Window};
use tern_notifications::badge::Badge;
use tern_notifications::mode::Sound;
use tern_notifications::present::{Focus, Presentation, presentation};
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
pub const SOUND_AVAILABLE: bool = cfg!(any(target_os = "macos", target_os = "linux", windows));

pub(crate) fn sound_available(cx: &App) -> bool {
    #[cfg(any(target_os = "linux", windows))]
    return crate::playback::available(cx);
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let _ = cx;
        SOUND_AVAILABLE
    }
}

/// Accepted desktop alerts. The sidebar observes the same set as the app icon.
#[derive(Default)]
pub struct Unseen(Badge);

impl Global for Unseen {}

pub fn unseen(key: &str, cx: &App) -> bool {
    cx.try_global::<Unseen>()
        .is_some_and(|alerts| alerts.0.contains(key))
}

/// What has an alert that the user has not seen.
pub fn all_unseen(cx: &App) -> Badge {
    (cx.try_global::<Unseen>()).map_or_else(Badge::default, |alerts| alerts.0.clone())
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
/// front, which the Dock icon then counts. `key` names what an alert is about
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
        dispatch(shown, alert.kind, cx, play, |cx| {
            let open = open_label(&alert.about, t);
            deliver(key, title(alert.kind, t), &alert.body, open, cx);
        });
    }
}

/// The banner always requests silence. A failed sound must never cancel
/// the banner or cause a second attempt through the desktop.
fn dispatch(
    shown: Presentation,
    kind: AlertKind,
    cx: &mut App,
    play: impl FnOnce(Sound, &mut App),
    banner: impl FnOnce(&mut App),
) {
    if shown.sound {
        play(Sound::of(kind), cx);
    }
    if shown.banner {
        banner(cx);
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
fn play(sound: Sound, _cx: &mut App) {
    crate::sound::play(sound);
}

#[cfg(any(target_os = "linux", windows))]
use crate::playback::play;

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
fn play(_sound: Sound, _cx: &mut App) {}

/// Dropping a task cancels a banner while the permission prompt is open.
#[cfg(target_os = "macos")]
#[derive(Default)]
struct Waiting(std::collections::HashMap<String, gpui_kit::Task<()>>);

#[cfg(target_os = "macos")]
impl Global for Waiting {}

#[cfg(target_os = "macos")]
fn deliver(key: String, title: &'static str, body: &str, _open: &'static str, cx: &mut App) {
    deliver_when_allowed(key, title, body, cx);
}

#[cfg(target_os = "macos")]
fn deliver_when_allowed(key: String, title: &'static str, body: &str, cx: &mut App) {
    cx.default_global::<Waiting>().0.remove(&key);
    match crate::user_notifications::show(&key, title, body) {
        Delivery::Shown => delivered(&key, cx),
        Delivery::Asking(answer) => {
            let pending = key.clone();
            let body = body.to_owned();
            let task = cx.spawn(async move |cx| {
                let allowed = answer.await.unwrap_or(false);
                cx.update(|cx| {
                    if let Some(task) = cx.global_mut::<Waiting>().0.remove(&pending) {
                        task.detach();
                    }
                    if allowed && !app_in_front(cx) {
                        deliver_when_allowed(pending, title, &body, cx);
                    }
                    refresh_permission(cx);
                });
            });
            cx.global_mut::<Waiting>().0.insert(key, task);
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
                        if permission == Permission::Denied {
                            seen(cx);
                        }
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

/// Count only accepted banners, even if the OS later expires them.
pub fn delivered(key: &str, cx: &mut App) {
    cx.default_global::<Unseen>().0.notified(key);
    // A replacement launcher may never have received the previous count.
    update_badge(cx);
}

/// Retire delivered banners and cancel pending delivery for the same keys.
pub fn forget(gone: impl Fn(&str) -> bool, cx: &mut App) {
    #[cfg(target_os = "macos")]
    cx.default_global::<Waiting>().0.retain(|key, _| !gone(key));
    #[cfg(target_os = "linux")]
    crate::linux::forget(&gone, cx);
    #[cfg(windows)]
    crate::windows::forget(&gone, cx);
    let removed = cx.default_global::<Unseen>().0.forget(gone);
    if !removed.is_empty() {
        #[cfg(target_os = "macos")]
        crate::user_notifications::remove(&removed);
        update_badge(cx);
    }
}

/// Changing notification mode discards all previous desktop notifications.
pub fn seen(cx: &mut App) {
    forget(|_| true, cx);
    #[cfg(target_os = "macos")]
    crate::user_notifications::clear();
}

/// Attaches the main window's native notification badge.
pub fn attach_main_window(window: &Window) {
    #[cfg(windows)]
    crate::windows::badge::attach(window);
    #[cfg(not(windows))]
    let _ = window;
}

fn update_badge(cx: &App) {
    let badge = &cx.global::<Unseen>().0;
    #[cfg(target_os = "macos")]
    crate::dock::set_badge(badge.label().as_deref());
    #[cfg(windows)]
    crate::windows::badge::update(badge.count());
    #[cfg(target_os = "linux")]
    crate::linux::update_badge(badge.count(), cx);
}

/// Whether tern leaves the system's notifications alone, for a run that must
/// not reach the person's own (`TERN_NOTIFICATIONS=off`): on Windows they need
/// a shortcut in the Start menu, whose folder no scratch home moves.
pub(crate) fn off() -> bool {
    std::env::var("TERN_NOTIFICATIONS").is_ok_and(|value| value == "off")
}

/// Starts hearing of clicks on notifications, and returns those clicked, by
/// the keys [`show`] named them. `None` where notifications cannot show, and
/// where they are [`off`], after which none is handed to the system.
pub fn start(cx: &mut App) -> Option<tokio::sync::mpsc::UnboundedReceiver<Click>> {
    if off() {
        return None;
    }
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

#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;

    use super::*;

    #[gpui_kit::test]
    fn each_eligible_alert_has_one_app_sound_and_an_independent_banner(cx: &mut TestAppContext) {
        use tern_notifications::mode::NotificationMode;

        cx.update(|cx| {
            for (kind, sound) in [
                (AlertKind::Completed, Sound::Completion),
                (AlertKind::Approval, Sound::Input),
                (AlertKind::Input, Sound::Input),
            ] {
                for mode in NotificationMode::ALL {
                    for muted in [false, true] {
                        for focus in [Focus::OnThread, Focus::Elsewhere, Focus::Away] {
                            let mut sounds = Vec::new();
                            let mut banners = 0;
                            dispatch(
                                presentation(mode, muted, focus),
                                kind,
                                cx,
                                |clip, _| sounds.push(clip),
                                |_| banners += 1,
                            );
                            let audible = mode.has_sound() && !muted && focus != Focus::OnThread;
                            let visible =
                                mode.has_notifications() && !muted && focus == Focus::Away;
                            assert_eq!(sounds.as_slice(), audible.then_some(sound).as_slice());
                            assert_eq!(banners, usize::from(visible));
                        }
                    }
                }
            }
        });
    }

    // Not on macOS: `NotificationPermission` says there whether any can show.
    #[cfg(any(target_os = "linux", windows))]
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
