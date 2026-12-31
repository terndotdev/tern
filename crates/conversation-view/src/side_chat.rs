//! A side chat's tab beside its thread, as upstream's `SideThreadPane`: a
//! header with its title and actions over its conversation, or a note that
//! it is gone, and the question before it is deleted.

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::ids::ThreadId;
use tern_ui::Sends;
use tern_ui::look::Lucide;

use crate::text::t;

/// The user closes the tab of this side chat.
pub struct CloseSideChat(pub ThreadId);

/// The user has this side chat deleted for good, which they confirmed.
pub struct DeleteSideChat(pub ThreadId);

/// What the tab asks.
pub struct Asks {
    close: Sends<CloseSideChat>,
    delete: Sends<DeleteSideChat>,
}

impl Asks {
    pub fn new(close: Sends<CloseSideChat>, delete: Sends<DeleteSideChat>) -> Self {
        Self { close, delete }
    }
}

/// What the tab of a side chat shows.
pub struct SideChatTab {
    pub side: ThreadId,
    /// Its title, for the header and the question before it is deleted.
    pub title: SharedString,
    pub body: Body,
    pub asks: Asks,
}

/// What the tab shows under its header.
pub enum Body {
    /// The conversation of a side chat, which can be deleted once the server
    /// lists it.
    Conversation { view: AnyElement, listed: bool },
    /// The side chat was deleted.
    Deleted,
}

/// The tab of a side chat.
pub fn render(tab: SideChatTab, cx: &App) -> AnyElement {
    let SideChatTab {
        side,
        title,
        body,
        asks: Asks { close, delete },
    } = tab;
    let t = t(cx);
    let theme = cx.theme();
    let listed = matches!(body, Body::Conversation { listed: true, .. });
    let delete = {
        let (side, title) = (side.clone(), title.clone());
        Button::new("delete-side-chat")
            .ghost()
            .xsmall()
            .icon(Icon::new(Lucide::Trash).size_3p5())
            .tooltip(t.delete_side_chat)
            .disabled(!listed)
            .on_click(move |_, window, cx| {
                ask_delete(side.clone(), title.clone(), delete.clone(), window, cx)
            })
    };
    let close = Button::new("close-side-chat")
        .ghost()
        .xsmall()
        .icon(Icon::new(IconName::Close).size_3p5())
        .tooltip(t.close_side_chat)
        .on_click(move |_, _, cx| close.send(CloseSideChat(side.clone()), cx));
    let header = h_flex()
        .h(px(36.))
        .flex_none()
        .items_center()
        .gap_1()
        .pl_3()
        .pr_1()
        .border_b_1()
        .border_color(theme.border)
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_xs()
                .font_medium()
                .child(title),
        )
        .child(delete)
        .child(close);
    let body = match body {
        Body::Deleted => div()
            .p_3()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(t.side_chat_deleted),
        Body::Conversation { view, .. } => div().flex_1().min_h_0().child(view),
    };
    v_flex()
        .size_full()
        .child(header)
        .child(body)
        .into_any_element()
}

/// Asks before deleting the side chat `side` for good.
fn ask_delete(
    side: ThreadId,
    title: SharedString,
    delete: Sends<DeleteSideChat>,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let (side, delete, t) = (side.clone(), delete.clone(), t(cx));
        tern_ui::surfaces::alert(alert, cx)
            .title(t.delete_side_chat_title)
            .description((t.delete_side_chat_body)(&title))
            .ok_text(t.delete)
            .cancel_text(t.cancel)
            .ok_variant(ButtonVariant::Danger)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                delete.send(DeleteSideChat(side.clone()), cx);
                true
            })
    });
}
