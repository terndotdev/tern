//! A side chat's tab beside its thread, as upstream's `SideThreadPane`: a
//! header with its title and actions over its conversation, or a note that
//! it is gone, and the question before it is deleted.

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::ids::ThreadId;
use tern_ui::look::Lucide;

use crate::text::t;

/// The view whose panel holds the tab.
pub trait Host: Sized + 'static {
    /// The side chat's title, for its header and the question.
    fn side_chat_title(&self, side: &ThreadId, cx: &App) -> SharedString;
    /// Closes the side chat's tab.
    fn close_side_chat(&mut self, side: &ThreadId, cx: &mut Context<Self>);
    /// Deletes the side chat for good, as the user confirmed.
    fn delete_side_chat(&mut self, side: &ThreadId, cx: &mut Context<Self>);
}

/// What the tab shows under its header.
pub enum Body {
    /// The conversation of a side chat, which can be deleted once the server
    /// lists it.
    Conversation { view: AnyElement, listed: bool },
    /// The side chat was deleted.
    Deleted,
}

/// The tab of the side chat `side`.
pub fn render<H: Host>(host: &H, side: &ThreadId, body: Body, cx: &mut Context<H>) -> AnyElement {
    let t = t(cx);
    let theme = cx.theme();
    let listed = matches!(body, Body::Conversation { listed: true, .. });
    let delete = {
        let side = side.clone();
        Button::new("delete-side-chat")
            .ghost()
            .xsmall()
            .icon(Icon::new(Lucide::Trash).size_3p5())
            .tooltip(t.delete_side_chat)
            .disabled(!listed)
            .on_click(
                cx.listener(move |this, _, window, cx| ask_delete(this, side.clone(), window, cx)),
            )
    };
    let close = {
        let side = side.clone();
        Button::new("close-side-chat")
            .ghost()
            .xsmall()
            .icon(Icon::new(IconName::Close).size_3p5())
            .tooltip(t.close_side_chat)
            .on_click(cx.listener(move |this, _, _, cx| this.close_side_chat(&side, cx)))
    };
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
                .child(host.side_chat_title(side, cx)),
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
fn ask_delete<H: Host>(host: &H, side: ThreadId, window: &mut Window, cx: &mut Context<H>) {
    let title = host.side_chat_title(&side, cx);
    let host = cx.weak_entity();
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let (side, host, t) = (side.clone(), host.clone(), t(cx));
        tern_ui::surfaces::alert(alert, cx)
            .title(t.delete_side_chat_title)
            .description((t.delete_side_chat_body)(&title))
            .ok_text(t.delete)
            .cancel_text(t.cancel)
            .ok_variant(ButtonVariant::Danger)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                // The host outlives its dialogs.
                let _ = host.update(cx, |host, cx| host.delete_side_chat(&side, cx));
                true
            })
    });
}
