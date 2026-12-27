//! Local drag and keyboard reordering for provider cards and saved registrations.

use super::*;
use crate::prefs::AccountOrderPrefs;
use gpui_kit::component::notification::{Notification, NotificationDelivery};
use gpui_kit::component::tooltip::Tooltip;
use provider_accounts::order::{Card, DisplayOrders};
use tern_protocol::provider_setup::SavedAccount;

pub(super) fn cards(
    state: &ProvidersState,
    service: Service,
    instances: Vec<settings::Instance>,
    cx: &App,
) -> Vec<Card> {
    cx.try_global::<AccountOrderPrefs>()
        .map(|prefs| prefs.orders.as_ref())
        .unwrap_or(&DisplayOrders::default())
        .cards(&state.origin, service, instances)
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum List {
    LocalAgents,
    Instances(Service),
    Registrations(String),
}

impl List {
    fn key(&self) -> String {
        match self {
            Self::LocalAgents => "acpRegistry/local".to_owned(),
            Self::Instances(service) => service.driver().to_owned(),
            Self::Registrations(instance) => format!("codex/registrations/{instance}"),
        }
    }

    fn live_ids(&self, state: &ProvidersState) -> Option<Vec<String>> {
        match self {
            Self::LocalAgents => (state.local && state.connected && state.providers.is_some())
                .then(|| {
                    state
                        .saved
                        .iter()
                        .filter(|(_, entry)| settings::local_acp::local(entry))
                        .map(|(id, _)| id.clone())
                        .collect()
                }),
            Self::Instances(service) => Some(
                provider_accounts::instances(*service, state.providers.as_deref()?, &state.saved)
                    .into_iter()
                    .map(|row| row.id)
                    .collect(),
            ),
            Self::Registrations(instance) => {
                let (_, accounts) = registrations::saved(state, instance)?;
                registration_ids(accounts)
            }
        }
    }
}

/// The local list starts in registration order. Sorting only these IDs keeps
/// the built-in rows fixed and leaves the server's provider order untouched.
pub(super) fn local_agents(state: &ProvidersState, cx: &App) -> Vec<String> {
    let list = List::LocalAgents;
    let ids = list.live_ids(state).unwrap_or_default();
    match cx.try_global::<AccountOrderPrefs>() {
        Some(prefs) => prefs.orders.sorted(&state.origin, &list.key(), ids),
        None => ids,
    }
}

fn registration_ids(accounts: &[SavedAccount]) -> Option<Vec<String>> {
    let mut seen = HashSet::new();
    accounts
        .iter()
        .map(|account| {
            let id = &account.method_id;
            // The server's saved registrations use an OAuth client ID, not a token or email.
            let client_id = id.strip_prefix("chatgpt-profile:oaiapp_")?;
            (!client_id.is_empty()
                && client_id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
                && seen.insert(id))
            .then(|| id.clone())
        })
        .collect()
}

pub(super) fn registration_rows<'a>(
    state: &ProvidersState,
    instance: &str,
    accounts: &'a [SavedAccount],
    cx: &App,
) -> Vec<&'a SavedAccount> {
    let Some(ids) = registration_ids(accounts) else {
        return accounts.iter().collect();
    };
    let Some(prefs) = cx.try_global::<AccountOrderPrefs>() else {
        return accounts.iter().collect();
    };
    let by_id: HashMap<_, _> = accounts
        .iter()
        .map(|account| (&account.method_id, account))
        .collect();
    prefs
        .orders
        .sorted(
            &state.origin,
            &List::Registrations(instance.to_owned()).key(),
            ids,
        )
        .iter()
        .filter_map(|id| by_id.get(id).copied())
        .collect()
}

#[derive(Clone)]
pub(super) struct Row {
    list: List,
    id: String,
    server: AccountServer,
}

#[derive(Clone)]
struct Dragged(Row);

#[derive(PartialEq, Eq)]
pub(super) struct DropMarker {
    list: List,
    id: String,
    after: bool,
}

struct DragPreview;

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        accounts::grip(cx.theme().foreground)
            .h_8()
            .rounded(px(look::RADIUS_MD))
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .shadow_lg()
            .cursor_grabbing()
    }
}

impl Row {
    pub(super) fn new(
        state: &ProvidersState,
        list: List,
        id: &str,
        count: usize,
        cx: &App,
    ) -> Option<Self> {
        cx.try_global::<AccountOrderPrefs>()?;
        if count < 2 || state.origin.is_empty() || !state.connected {
            return None;
        }
        // Unknown registration formats stay in server order and have no handle.
        if matches!(&list, List::Registrations(_))
            && !list.live_ids(state)?.iter().any(|item| item == id)
        {
            return None;
        }
        let server = match &list {
            List::LocalAgents => AccountServer::local_agent(state, Some(id)),
            List::Instances(_) => AccountServer::new(state, None),
            List::Registrations(instance) => AccountServer::new(state, Some(instance)),
        };
        Some(Self {
            list,
            id: id.to_owned(),
            server,
        })
    }

    fn element_id(&self, prefix: &str) -> SharedString {
        format!("{prefix}-{}-{}", self.list.key(), self.id).into()
    }

    pub(super) fn handle(&self, name: &str, cx: &mut Context<ProvidersView>) -> Stateful<Div> {
        let hint = pt(cx).reorder_account;
        let row = self.clone();
        let view = cx.weak_entity();
        let id = self.element_id("reorder");
        accounts::grip(cx.theme().muted_foreground)
            .id(id.clone())
            .debug_selector(move || id.to_string())
            .cursor_grab()
            .focusable()
            .tab_index(0)
            .focus_visible(|style| style.bg(cx.theme().muted))
            .role(Role::Button)
            .aria_label(format!("{name}. {hint}"))
            .tooltip(move |window, cx| Tooltip::new(hint).build(window, cx))
            .on_drag(Dragged(self.clone()), move |_, _, _, cx| {
                let _ = view.update(cx, |view, cx| {
                    view.drop_marker = None;
                    cx.notify();
                });
                cx.new(|_| DragPreview)
            })
            .on_key_down(cx.listener(move |_, event: &KeyDownEvent, window, cx| {
                let after = match event.keystroke.key.as_str() {
                    "up" => false,
                    "down" => true,
                    _ => return,
                };
                cx.stop_propagation();
                row.move_one(after, window, cx);
            }))
    }

    pub(super) fn target(
        &self,
        element: Div,
        marker: Option<&DropMarker>,
        cx: &mut Context<ProvidersView>,
    ) -> Stateful<Div> {
        let target = self.clone();
        let drop_target = self.clone();
        let accepted = self.list.clone();
        let marker = marker.filter(|marker| {
            marker.list == self.list && marker.id == self.id && cx.has_active_drag()
        });
        element
            .id(self.element_id("drop"))
            .relative()
            .children(marker.map(|marker| accounts::drop_line(!marker.after, cx)))
            .can_drop(move |dragged, _, _| {
                dragged
                    .downcast_ref::<Dragged>()
                    .is_some_and(|dragged| dragged.0.list == accepted)
            })
            .on_drag_move(
                cx.listener(move |this, event: &DragMoveEvent<Dragged>, _, cx| {
                    let source = &event.drag(cx).0;
                    let pointer = event.event.position;
                    if source.list != target.list {
                        return;
                    }
                    if event.bounds.contains(&pointer) {
                        let next = (source.id != target.id).then(|| DropMarker {
                            list: target.list.clone(),
                            id: target.id.clone(),
                            after: pointer.y > event.bounds.center().y,
                        });
                        if this.drop_marker != next {
                            this.drop_marker = next;
                            cx.notify();
                        }
                    } else if target.list == List::LocalAgents
                        && this.drop_marker.as_ref().is_some_and(|marker| {
                            marker.list == target.list && marker.id == target.id
                        })
                    {
                        // The fixed rows above this list cannot accept a drop.
                        this.drop_marker = None;
                        cx.notify();
                    }
                }),
            )
            .on_drop(cx.listener(move |this, dragged: &Dragged, window, cx| {
                let marker = this.drop_marker.take();
                if let Some(marker) = marker
                    && marker.list == drop_target.list
                    && marker.id == drop_target.id
                    && dragged.0.list == drop_target.list
                    && dragged.0.server.current(cx).is_some()
                {
                    dragged.0.place(&drop_target.id, marker.after, window, cx);
                }
                cx.notify();
            }))
    }

    fn move_one(&self, after: bool, window: &mut Window, cx: &mut Context<ProvidersView>) {
        let Some(state) = self.server.current(cx) else {
            return;
        };
        let Some(ids) = self.list.live_ids(state) else {
            return;
        };
        let prefs = cx.global::<AccountOrderPrefs>();
        let ids = prefs.orders.sorted(&state.origin, &self.list.key(), ids);
        let Some(index) = ids.iter().position(|id| *id == self.id) else {
            return;
        };
        let other = if after {
            index.checked_add(1)
        } else {
            index.checked_sub(1)
        };
        if let Some(id) = other.and_then(|index| ids.get(index)) {
            self.place(id, after, window, cx);
        }
    }

    fn place(
        &self,
        target: &str,
        after: bool,
        window: &mut Window,
        cx: &mut Context<ProvidersView>,
    ) {
        let Some(state) = self.server.current(cx) else {
            return;
        };
        let Some(ids) = self.list.live_ids(state) else {
            return;
        };
        let prefs = cx.global::<AccountOrderPrefs>();
        let mut orders = (*prefs.orders).clone();
        if orders.place(
            &state.origin,
            &self.list.key(),
            ids,
            &self.id,
            target,
            after,
        ) {
            if (prefs.save)(orders, cx).is_err() {
                let message = match self.list {
                    List::LocalAgents => t(cx).local_acp.order_failed,
                    _ => pt(cx).account_order_failed,
                };
                let note = Notification::error(message).delivery(NotificationDelivery::InApp);
                window.push_notification(note, cx);
            }
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn only_unique_stable_registration_ids_can_be_saved() {
        let account = |id: &str| SavedAccount {
            method_id: id.into(),
            display_name: "masked@example.invalid".into(),
            active: false,
            can_select: true,
        };
        let a = account("chatgpt-profile:oaiapp_a");
        let b = account("chatgpt-profile:oaiapp_b");
        assert_eq!(
            registration_ids(&[a.clone(), b.clone()]).unwrap(),
            [a.method_id.clone(), b.method_id]
        );
        assert!(registration_ids(&[a.clone(), a]).is_none());
        assert!(registration_ids(&[account("unknown")]).is_none());
        assert!(
            registration_ids(&[account("chatgpt-profile:oaiapp_account@example.invalid")])
                .is_none()
        );
    }
}
