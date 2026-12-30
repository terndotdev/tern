//! The tab menu and settings act on the same store, even with no tabs open.

use std::time::Duration;

use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::notification::{Notification, NotificationDelivery};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_ui::surfaces;

use crate::host::{self, BrowserData, ClearError};
use crate::text::t;

/// Only live browser panels listen, including those of other threads and windows.
pub(crate) struct SitesCleared;
impl Global for SitesCleared {}

pub(crate) fn cookies(_: &ClickEvent, window: &mut Window, cx: &mut App) {
    window.open_alert_dialog(cx, |alert, _, cx| {
        let t = t(cx);
        surfaces::alert(alert, cx)
            .title(t.clear_sites_title)
            .description(t.clear_sites_body)
            .ok_text(t.clear_cookies)
            .cancel_text(t.dismiss)
            .ok_variant(ButtonVariant::Danger)
            .show_cancel(true)
            .on_ok(|_, window, cx| {
                clear(BrowserData::Sites, window, cx);
                true
            })
    });
}

pub(crate) fn cache(_: &ClickEvent, window: &mut Window, cx: &mut App) {
    clear(BrowserData::Cache, window, cx);
}

fn clear(data: BrowserData, window: &mut Window, cx: &mut App) {
    let work = host::clear(data, window, cx);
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
        cx.update(|cx| finished(data, cleared, cx));
        let _ = window.update(|window, cx| {
            let Err(error) = cleared else {
                let t = t(cx);
                let message = match data {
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

pub(crate) fn finished(data: BrowserData, cleared: Result<(), ClearError>, cx: &mut App) {
    if cleared.is_ok() && data == BrowserData::Sites {
        cx.set_global(SitesCleared);
    }
}
