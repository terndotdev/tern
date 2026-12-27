//! Shows macOS notifications through `UNUserNotificationCenter` and hands
//! clicks on them back to the app.
//!
//! Hearing of a click, and keeping a notification back while tern is in
//! front, take an Objective-C class that conforms to
//! `UNUserNotificationCenterDelegate`, and declaring one is `unsafe` in objc2,
//! so this module is one of the places in tern that needs it. Every block
//! states what it relies on.
//!
//! The notification center works only in an app bundle with a bundle
//! identifier, and raises an exception otherwise. A bare `cargo run` binary
//! has none, so there every call here does nothing.
#![allow(unsafe_code)]

use std::ptr::NonNull;
use std::sync::{Mutex, OnceLock};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AllocAnyThread, define_class, msg_send};
use objc2_foundation::{NSArray, NSBundle, NSError, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNAuthorizationStatus, UNMutableNotificationContent, UNNotification,
    UNNotificationPresentationOptions, UNNotificationRequest, UNNotificationResponse,
    UNNotificationSettings, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};
use tokio::sync::{mpsc, oneshot};

use crate::notify::{Click, Delivery, Permission};

/// Where clicks go, once [`start`] set it.
static CLICKS: OnceLock<mpsc::UnboundedSender<Click>> = OnceLock::new();

/// A notification waiting for the user to answer whether tern may show any.
struct Pending {
    identifier: String,
    title: String,
    body: String,
}

enum Authorization {
    /// Not asked yet in this launch, or the user has not answered macOS yet.
    Unasked,
    /// Asked, with the notifications to show if the user allows them and
    /// those who wait for the answer.
    Asking {
        queue: Vec<Pending>,
        waiting: Vec<oneshot::Sender<bool>>,
    },
    /// Answered, allowed or not. A notification the user does not allow,
    /// then or later in System Settings, macOS drops on its own.
    Answered(bool),
}

static AUTHORIZATION: Mutex<Authorization> = Mutex::new(Authorization::Unasked);

fn authorization() -> std::sync::MutexGuard<'static, Authorization> {
    AUTHORIZATION
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the class holds
    // no state of its own.
    #[unsafe(super(NSObject))]
    #[name = "TernNotificationDelegate"]
    struct Delegate;

    // SAFETY: NSObjectProtocol has no requirements beyond NSObject's.
    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: the methods below have the signatures the protocol declares.
    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        /// macOS asks here before it shows a notification while tern runs.
        /// tern hands macOS one only while no window of it is in front, but
        /// the user can come back before macOS shows it, or while a
        /// notification waits for their answer about notifications. tern in
        /// front then shows none, as the rules in `docs/notifications.md`
        /// say.
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            completion_handler: &block2::DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            completion_handler.call((presentation_options(crate::front::is_active()),));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            completion_handler: &block2::DynBlock<dyn Fn()>,
        ) {
            // Each notification is named after what it is about.
            let identifier = response.notification().request().identifier().to_string();
            if let Some(clicks) = CLICKS.get() {
                let _ = clicks.send(Click { key: identifier });
            }
            completion_handler.call(());
        }
    }
);

/// How macOS shows a notification of tern's: as a banner and in
/// Notification Center while another app is in front, and not at all while
/// tern is, where the user sees for themselves. tern's notifications make no
/// sound of their own and tern badges its Dock icon itself, so neither is
/// asked for.
fn presentation_options(tern_in_front: bool) -> UNNotificationPresentationOptions {
    if tern_in_front {
        UNNotificationPresentationOptions::empty()
    } else {
        UNNotificationPresentationOptions::Banner | UNNotificationPresentationOptions::List
    }
}

impl Delegate {
    fn new() -> Retained<Self> {
        let this = Self::alloc().set_ivars(());
        // SAFETY: NSObject's `init` takes no arguments and returns the object.
        unsafe { msg_send![super(this), init] }
    }
}

/// The notification center, when tern runs as an app bundle.
fn center() -> Option<Retained<UNUserNotificationCenter>> {
    NSBundle::mainBundle().bundleIdentifier()?;
    Some(UNUserNotificationCenter::currentNotificationCenter())
}

/// Starts hearing of clicks on tern's notifications, and returns the
/// identifiers of those clicked. `None` outside an app bundle. Call it while the app launches, so
/// the click that launched it is heard too.
///
/// What an earlier launch left in Notification Center goes: tern counts what
/// the user has not seen anew, and nothing in it would take those out later.
pub fn start() -> Option<mpsc::UnboundedReceiver<Click>> {
    let center = center()?;
    let (sender, receiver) = mpsc::unbounded_channel();
    CLICKS.set(sender).ok()?;
    let delegate = Delegate::new();
    center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    // The center holds its delegate weakly, and tern needs it until it quits.
    std::mem::forget(delegate);
    center.removeAllDeliveredNotifications();
    Some(receiver)
}

/// Shows a notification named `identifier`, which names what it is about, in
/// place of any earlier one with that name. The first one asks the user
/// whether tern may show notifications, and shows once they allow it.
pub fn show(identifier: &str, title: &str, body: &str) -> Delivery {
    let Some(center) = center() else {
        return Delivery::Refused;
    };
    let pending = Pending {
        identifier: identifier.to_owned(),
        title: title.into(),
        body: body.into(),
    };
    let mut authorization = authorization();
    match &mut *authorization {
        Authorization::Answered(true) => {
            add(&center, &pending);
            Delivery::Shown
        }
        Authorization::Answered(false) => Delivery::Refused,
        Authorization::Asking { queue, waiting } => {
            queue.push(pending);
            let (sender, receiver) = oneshot::channel();
            waiting.push(sender);
            Delivery::Asking(receiver)
        }
        Authorization::Unasked => {
            let (sender, receiver) = oneshot::channel();
            *authorization = Authorization::Asking {
                queue: vec![pending],
                waiting: vec![sender],
            };
            drop(authorization);
            ask(&center);
            Delivery::Asking(receiver)
        }
    }
}

/// Asks whether tern may show notifications, and returns the answer, as
/// upstream asks when the user picks a mode that shows them. macOS asks the
/// user only the first time; after that it answers with what the user chose,
/// then or since in System Settings. `None` outside an app bundle, where
/// notifications never show.
pub fn request() -> Option<oneshot::Receiver<bool>> {
    let center = center()?;
    let (sender, receiver) = oneshot::channel();
    let mut authorization = authorization();
    match &mut *authorization {
        // The question in flight answers this one too.
        Authorization::Asking { waiting, .. } => waiting.push(sender),
        _ => {
            *authorization = Authorization::Asking {
                queue: Vec::new(),
                waiting: vec![sender],
            };
            drop(authorization);
            ask(&center);
        }
    }
    Some(receiver)
}

/// Asks macOS for leave to show alerts and badge the Dock icon, then shows
/// the notifications that waited for the answer and hands the answer to
/// those who wait. If the user is back in tern by then, those show nothing,
/// as macOS asks the delegate first.
///
/// It asks for no sound, as tern's notifications make none of their own:
/// [`crate::sound`] plays tern's. Asking for more later would not ask the
/// user again, as macOS asks only once.
fn ask(center: &UNUserNotificationCenter) {
    let block = RcBlock::new(move |granted: Bool, _error: *mut NSError| {
        let granted = granted.as_bool();
        let (queue, waiting) =
            match std::mem::replace(&mut *authorization(), Authorization::Answered(granted)) {
                Authorization::Asking { queue, waiting } => (queue, waiting),
                _ => (Vec::new(), Vec::new()),
            };
        if granted && let Some(center) = self::center() {
            for pending in &queue {
                add(&center, pending);
            }
        }
        for sender in waiting {
            let _ = sender.send(granted);
        }
    });
    center.requestAuthorizationWithOptions_completionHandler(
        UNAuthorizationOptions::Alert | UNAuthorizationOptions::Badge,
        &block,
    );
}

/// Reads whether macOS lets tern show notifications now, which the user can
/// change in System Settings at any time. `None` outside an app bundle.
pub fn permission() -> Option<oneshot::Receiver<Permission>> {
    let center = center()?;
    let (sender, receiver) = oneshot::channel();
    let sender = Mutex::new(Some(sender));
    let block = RcBlock::new(move |settings: NonNull<UNNotificationSettings>| {
        // SAFETY: macOS hands the handler settings that live through the call.
        let status = unsafe { settings.as_ref() }.authorizationStatus();
        let permission = match status {
            UNAuthorizationStatus::NotDetermined => Permission::NotAsked,
            UNAuthorizationStatus::Denied => Permission::Denied,
            _ => Permission::Allowed,
        };
        // A change in System Settings holds from here on, unless a question
        // is in flight, whose answer comes on its own.
        let mut authorization = authorization();
        if !matches!(*authorization, Authorization::Asking { .. }) {
            *authorization = match permission {
                Permission::NotAsked => Authorization::Unasked,
                Permission::Allowed => Authorization::Answered(true),
                Permission::Denied => Authorization::Answered(false),
            };
        }
        drop(authorization);
        if let Some(sender) = sender
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
        {
            let _ = sender.send(permission);
        }
    });
    center.getNotificationSettingsWithCompletionHandler(&block);
    Some(receiver)
}

/// The page of System Settings that holds tern's notifications.
pub fn settings_url() -> String {
    let id = NSBundle::mainBundle()
        .bundleIdentifier()
        .map(|id| id.to_string())
        .unwrap_or_default();
    format!("x-apple.systempreferences:com.apple.Notifications-Settings.extension?id={id}")
}

fn add(center: &UNUserNotificationCenter, pending: &Pending) {
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(&pending.title));
    content.setBody(&NSString::from_str(&pending.body));
    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
        &NSString::from_str(&pending.identifier),
        &content,
        None,
    );
    // One that macOS refuses, as when the user declined, is dropped.
    center.addNotificationRequest_withCompletionHandler(&request, None);
}

/// Takes every notification of tern's out of Notification Center, and those
/// that wait for the user's answer about notifications with them.
pub fn clear() {
    drop_waiting(|_| true);
    if let Some(center) = center() {
        center.removeAllDeliveredNotifications();
    }
}

/// Takes the notifications named `identifiers` out of Notification Center,
/// once nobody needs to see them any more, and drops them where they still
/// wait for the user's answer about notifications.
pub fn remove(identifiers: &[String]) {
    if identifiers.is_empty() {
        return;
    }
    drop_waiting(|identifier| identifiers.iter().any(|gone| gone == identifier));
    if let Some(center) = center() {
        let identifiers: Vec<_> = identifiers
            .iter()
            .map(|identifier| NSString::from_str(identifier))
            .collect();
        center.removeDeliveredNotificationsWithIdentifiers(&NSArray::from_retained_slice(
            &identifiers,
        ));
    }
}

/// Drops the notifications `gone` names that wait for the user's answer about
/// notifications, so allowing them later shows none that was seen meanwhile.
fn drop_waiting(gone: impl Fn(&str) -> bool) {
    if let Authorization::Asking { queue, .. } = &mut *authorization() {
        queue.retain(|pending| !gone(&pending.identifier));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tern_in_front_shows_no_notification() {
        assert!(presentation_options(true).is_empty());
    }

    #[test]
    fn another_app_in_front_shows_a_banner_and_keeps_it_in_notification_center() {
        let options = presentation_options(false);
        assert!(options.contains(UNNotificationPresentationOptions::Banner));
        assert!(options.contains(UNNotificationPresentationOptions::List));
        assert!(!options.contains(UNNotificationPresentationOptions::Sound));
    }
}
