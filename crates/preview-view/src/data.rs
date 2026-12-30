//! The tab menu and settings act on the same store, even with no tabs open.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::notification::{Notification, NotificationDelivery};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_preview::profiles::Profile;
use tern_ui::surfaces;

use crate::host::{self, BrowserData, ClearError};
use crate::profiles::{self, Book, Life};
use crate::text::t;

/// Only live browser panels listen, including those of other threads and windows.
pub(crate) struct SitesCleared(pub Profile);
impl Global for SitesCleared {}

pub(crate) fn cookies(id: Profile, window: &mut Window, cx: &mut App) {
    let session = Life::find(id).map(|life| Rc::downgrade(&life));
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let session = session.clone();
        let t = t(cx);
        surfaces::alert(alert, cx)
            .title(format!(
                "{} · {}",
                t.clear_sites_title,
                profiles::label(id, cx)
            ))
            .description(t.clear_sites_body)
            .ok_text(t.clear_cookies)
            .cancel_text(t.dismiss)
            .ok_variant(ButtonVariant::Danger)
            .show_cancel(true)
            .on_ok(move |_, window, cx| {
                if id != Profile::Incognito
                    || session.as_ref().and_then(std::rc::Weak::upgrade).is_some()
                {
                    clear(id, BrowserData::Sites, window, cx);
                }
                true
            })
    });
}

pub(crate) fn cache(id: Profile, window: &mut Window, cx: &mut App) {
    clear(id, BrowserData::Cache, window, cx);
}

pub(crate) fn error(message: &'static str, window: &mut Window, cx: &mut App) {
    window.push_notification(
        Notification::error(message).delivery(NotificationDelivery::InApp),
        cx,
    );
}

pub(crate) fn remove(id: Profile, window: &mut Window, cx: &mut App) {
    let name = profiles::label(id, cx).to_owned();
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let t = t(cx);
        let name = name.clone();
        surfaces::alert(alert, cx)
            .title(format!("{} · {}", t.remove_title, name))
            .description(if host::USES_WEBVIEW2 {
                format!("{} {}", t.remove_body, t.deferred_removal)
            } else {
                t.remove_body.to_owned()
            })
            .ok_text(t.remove)
            .cancel_text(t.dismiss)
            .ok_variant(ButtonVariant::Danger)
            .show_cancel(true)
            .on_ok(move |_, window, cx| {
                if profiles::list(cx).name(id) == Some(&name) {
                    clear(id, BrowserData::Remove, window, cx);
                }
                true
            })
    });
}

fn clear(id: Profile, data: BrowserData, window: &mut Window, cx: &mut App) {
    if cx.default_global::<Book>().busy.contains(&id) {
        return error(t(cx).clear_waiting, window, cx);
    }
    let session = Life::find(id).map(|life| Rc::downgrade(&life));
    if data == BrowserData::Remove {
        if session.is_some() {
            return error(t(cx).in_use, window, cx);
        }
        let mut list = profiles::list(cx).clone();
        if !list.begin_removal(id) || !profiles::save(list, cx) {
            return error(t(cx).save_failed, window, cx);
        }
    } else if !profiles::available(id, cx) || (id == Profile::Incognito && session.is_none()) {
        return error(t(cx).clear_retry, window, cx);
    }
    cx.default_global::<Book>().busy.insert(id);
    cx.refresh_windows();
    let work = host::clear(id, data, window, cx);
    let mut window = window.to_async(cx);
    cx.spawn(async move |cx| {
        let cleared = if let Some(mut work) = work {
            let timer = cx.background_executor().timer(Duration::from_secs(30));
            tokio::select! {
                result = &mut work => result,
                () = timer => {
                    // The native operation can still finish. Keep listening so
                    // a late success also reloads the tabs.
                    let _ = window.update(|window, cx| {
                        window.push_notification(
                            Notification::warning(t(cx).clear_waiting)
                                .delivery(NotificationDelivery::InApp),
                            cx,
                        );
                    });
                    work.await
                },
            }
        } else {
            Err(ClearError::Data)
        };
        // Closing the window that asked must not stop the other tabs reloading.
        let cleared = cx.update(|cx| {
            cx.default_global::<Book>().busy.remove(&id);
            cx.refresh_windows();
            if data == BrowserData::Remove && cleared.is_ok() {
                let mut list = profiles::list(cx).clone();
                return (list.finish_removal(id) && profiles::save(list, cx))
                    .then_some(())
                    .ok_or(ClearError::Data);
            }
            if id != Profile::Incognito || session.and_then(|life| life.upgrade()).is_some() {
                finished(id, data, cleared, cx);
            }
            cleared
        });
        let _ = window.update(|window, cx| {
            let Err(error) = cleared else {
                let t = t(cx);
                let message = match data {
                    BrowserData::Remove if host::USES_WEBVIEW2 => t.deferred_removal,
                    BrowserData::Remove => t.removed,
                    BrowserData::Sites => t.sites_cleared,
                    BrowserData::Cache => t.cache_cleared,
                };
                window.push_notification(
                    Notification::success(message).delivery(NotificationDelivery::InApp),
                    cx,
                );
                return;
            };
            // A native child window can cover a notification. A dialog
            // puts the child away until the person has seen the error.
            window.open_alert_dialog(cx, move |alert, _, cx| {
                let t = t(cx);
                let (title, description) = match error {
                    ClearError::Data => (
                        match data {
                            BrowserData::Remove => t.remove_failed,
                            BrowserData::Sites => t.clear_sites_failed,
                            BrowserData::Cache => t.clear_cache_failed,
                        },
                        t.clear_retry,
                    ),
                    ClearError::Storage => (t.clear_certificates_failed, t.reset_storage_failed),
                    #[cfg(any(target_os = "linux", windows, test))]
                    ClearError::Restart => (t.clear_certificates_failed, t.restart_after_clear),
                };
                surfaces::alert(alert, cx)
                    .title(title)
                    .description(description)
                    .ok_text(t.close)
                    .show_cancel(false)
            });
        });
    })
    .detach();
}

pub(crate) fn finished(
    id: Profile,
    data: BrowserData,
    cleared: Result<(), ClearError>,
    cx: &mut App,
) {
    if cleared.is_ok() && data == BrowserData::Sites {
        cx.set_global(SitesCleared(id));
    }
}
