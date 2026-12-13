//! Step buttons for the account detail page only.

use super::*;
use crate::prefs::AccountOrderPrefs;
use gpui_kit::component::notification::{Notification, NotificationDelivery};
use provider_accounts::order::{Card, DisplayOrders};

pub(super) fn cards(
    state: &ProvidersState,
    service: Service,
    instances: Vec<settings::Instance>,
    cx: &App,
) -> Vec<Card> {
    let orders = cx
        .try_global::<AccountOrderPrefs>()
        .map(|prefs| prefs.orders.as_ref());
    orders
        .unwrap_or(&DisplayOrders::default())
        .cards(&state.origin, service, instances)
}

pub(super) fn buttons(
    state: &ProvidersState,
    service: Service,
    id: &str,
    index: usize,
    count: usize,
    cx: &mut Context<ProvidersView>,
) -> Option<Div> {
    if count < 2
        || !provider_accounts::adds_instances(service)
        || state.origin.is_empty()
        || cx.try_global::<AccountOrderPrefs>().is_none()
    {
        return None;
    }
    let labels = pt(cx);
    let mut buttons = h_flex().gap_1();
    for (step, icon, label, disabled) in [
        (-1, Lucide::ChevronUp, labels.move_account_up, index == 0),
        (
            1,
            Lucide::ChevronDown,
            labels.move_account_down,
            index + 1 == count,
        ),
    ] {
        let origin = state.origin.clone();
        let id = id.to_owned();
        buttons = buttons.child(
            look::icon_button(SharedString::from(format!("move-{step}-{id}")), icon, label)
                .accessibility_label(label)
                .disabled(disabled)
                .on_click(cx.listener(move |_, _, window, cx| {
                    // A refresh or server change can land between drawing and clicking.
                    let Some(state) = shown(cx).filter(|state| state.origin == origin) else {
                        return;
                    };
                    let Some(providers) = &state.providers else {
                        return;
                    };
                    let instances = provider_accounts::instances(service, providers, &state.saved);
                    let prefs = cx.global::<AccountOrderPrefs>();
                    let mut orders = (*prefs.orders).clone();
                    if !orders.move_by(&origin, service, instances, &id, step) {
                        return;
                    }
                    if (prefs.save)(orders, cx).is_err() {
                        let note = Notification::error(pt(cx).account_order_failed)
                            .delivery(NotificationDelivery::InApp);
                        window.push_notification(note, cx);
                    }
                    cx.notify();
                })),
        );
    }
    Some(buttons)
}
