//! A message's right-click menu, with the link under the pointer and the
//! text selected: copy, fork from an answer, and rewind to before a message
//! of the user's.
//!
//! The text view reports a right click on a link only as the button comes
//! up, after a menu opened on the button going down was already built. So a
//! message opens its menu itself as the button comes up, once the link had
//! its say.

use std::sync::Arc;

use gpui_kit::base::TextSelection;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::*;
use tern_conversation::Author;
use tern_conversation::file_links::LinkItem;
use tern_conversation::markdown;
use tern_protocol::ids::{RunId, ThreadId};
use tern_ui::Sends;

use crate::conversation::Ask;
use crate::images::ImageMenuOpened;
use crate::rewind_dialog::Rewind;
use crate::rows::RowAsk;
use crate::text::t;
use crate::{Uses, message_actions};

/// The link a right click landed on, which the text view reports between
/// the message's own handlers.
#[derive(Default)]
struct ClickedLink(Option<SharedString>);

impl Global for ClickedLink {}

/// The text selected when the right button went down.
#[derive(Default)]
struct SelectedText(String);

impl Global for SelectedText {}

/// What a message's menu acts on.
#[derive(Clone)]
pub struct MessageTarget {
    pub author: Author,
    pub text: SharedString,
    pub fork: Option<(ThreadId, RunId)>,
    /// For a user message, the thread that a rewind to before it is of, and the
    /// turn count it goes to.
    pub rewind: Option<(ThreadId, u64)>,
}

/// Whether a link click was the right button, which asks for a menu rather
/// than opening the link.
fn is_right_click(event: &ClickEvent) -> bool {
    matches!(event, ClickEvent::Mouse(click) if click.up.button == MouseButton::Right)
}

/// Opens the link `href` in a message, or keeps it for the menu of the message where the
/// click was with the right button. Shift opens a web page or an HTML file the other way
/// from the user's choice.
pub fn follow_link(asks: &Sends<RowAsk>, href: &SharedString, event: &ClickEvent, cx: &mut App) {
    if is_right_click(event) {
        cx.set_global(ClickedLink(Some(href.clone())));
    } else {
        let open = Ask::OpenLink {
            href: href.clone(),
            other_way: event.modifiers().shift,
        };
        asks.send(RowAsk::Window(open), cx);
    }
}

/// `message` opening its menu on a right click.
pub fn with_menu(
    message: AnyElement,
    id: &SharedString,
    target: MessageTarget,
    asks: &Sends<RowAsk>,
) -> AnyElement {
    let asks = asks.clone();
    div()
        .id(SharedString::from(format!("message-menu-{id}")))
        .group(message_actions::MESSAGE_GROUP)
        .w_full()
        // Before the text view sees the press, which may end a selection.
        .capture_any_mouse_down(|event, window, cx| {
            if event.button == MouseButton::Right {
                let selected = TextSelection::selected_text(window, cx);
                cx.set_global(SelectedText(selected));
                cx.set_global(ImageMenuOpened(false));
            }
        })
        .capture_any_mouse_up(move |event, window, cx| {
            if event.button != MouseButton::Right {
                return;
            }
            cx.set_global(ClickedLink(None));
            // An image in the message opened its own menu.
            if cx.default_global::<ImageMenuOpened>().0 {
                return;
            }
            let (asks, target, position) = (asks.clone(), target.clone(), event.position);
            // After the text view had the release, and told of a link.
            window.defer(cx, move |_, cx| {
                let link = cx.default_global::<ClickedLink>().0.take();
                let selected = std::mem::take(&mut cx.default_global::<SelectedText>().0);
                let menu = RowAsk::Menu {
                    target,
                    link,
                    selected,
                    position,
                };
                asks.send(menu, cx);
            });
        })
        .child(message)
        .into_any_element()
}

pub fn menu(
    menu: PopupMenu,
    target: &MessageTarget,
    link: Option<&SharedString>,
    selected: &str,
    asks: &Sends<RowAsk>,
    uses: &Arc<Uses>,
    cx: &App,
) -> PopupMenu {
    let t = t(cx);
    let copy = |label: &'static str, text: String| {
        PopupMenuItem::new(label).on_click(move |_, window, cx| {
            tern_ui::copy_feedback::copy_from_menu(
                ClipboardItem::new_string(text.clone()),
                window,
                cx,
            );
        })
    };
    let mut menu = menu;
    if let Some(href) = link {
        for item in (uses.link_items)(href, cx) {
            let label = match item {
                LinkItem::OpenInTern => t.link_open_in_tern,
                LinkItem::OpenInFinder => t.link_open_in_finder,
                LinkItem::OpenInBrowser => t.link_open_in_browser,
                LinkItem::CopyPath => t.copy_path,
                LinkItem::CopyRelativePath => t.copy_relative_path,
                LinkItem::OpenThread => t.link_open_thread,
                LinkItem::CopyLink => t.copy_link,
            };
            let (href, asks) = (href.clone(), asks.clone());
            menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                let act = Ask::ActOnLink(href.clone(), item);
                asks.send(RowAsk::Window(act), cx);
            }));
        }
        menu = menu.separator();
    }
    if !selected.trim().is_empty() {
        menu = menu.item(copy(t.copy_selection, selected.to_owned()));
    }
    let text = target.text.to_string();
    menu = match target.author {
        // An answer is Markdown: Copy takes the text it reads as.
        Author::Assistant => menu
            .item(copy(t.copy, markdown::plain_text(&text)))
            .item(copy(t.copy_as_markdown, text)),
        Author::User => menu.item(copy(t.copy, text)),
    };
    if let Some((thread, run)) = target.fork.clone() {
        let asks = asks.clone();
        menu = menu
            .separator()
            .item(PopupMenuItem::new(t.fork).on_click(move |_, _, cx| {
                let fork = Ask::Fork(thread.clone(), run.clone());
                asks.send(RowAsk::Window(fork), cx);
            }));
    }
    if let Some((thread, turn_count)) = target.rewind.clone() {
        let text = target.text.clone();
        let rewind = Rewind {
            thread,
            turn_count,
            text,
        };
        let asks = asks.clone();
        menu = menu.separator().item(
            PopupMenuItem::new(t.rewind_ellipsis)
                .on_click(move |_, _, cx| asks.send(RowAsk::Rewind(rewind.clone()), cx)),
        );
    }
    menu
}
