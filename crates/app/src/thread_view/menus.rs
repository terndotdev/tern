//! Right-click menus in the conversation: a message's, with the link under
//! the pointer and the text selected, a command step's, and the composer's.
//!
//! The text view reports a right click on a link only as the button comes
//! up, after a menu opened on the button going down was already built. So a
//! message opens its menu itself as the button comes up, once the link had
//! its say.

use gpui_kit::base::TextSelection;
use gpui_kit::component::input;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::native_menu::NativeMenu;
use tern_conversation::file_links::LinkItem;
use tern_conversation::markdown;

use super::*;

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
pub(super) struct MessageTarget {
    pub author: Author,
    pub text: SharedString,
    pub fork: Option<(ThreadId, RunId)>,
    /// The turn count a rewind to before a user message goes to.
    pub rewind: Option<u64>,
}

/// Whether a link click was the right button, which asks for a menu rather
/// than opening the link.
pub(super) fn is_right_click(event: &ClickEvent) -> bool {
    matches!(event, ClickEvent::Mouse(click) if click.up.button == MouseButton::Right)
}

/// Keeps a right click on a link for the menu of its message.
pub(super) fn note_link(href: &SharedString, cx: &mut App) {
    cx.set_global(ClickedLink(Some(href.clone())));
}

/// `message` opening its menu on a right click.
pub(super) fn with_menu(
    message: AnyElement,
    id: &SharedString,
    target: MessageTarget,
    view: &WeakEntity<ThreadView>,
) -> AnyElement {
    let view = view.clone();
    div()
        .id(SharedString::from(format!("message-menu-{id}")))
        .group(super::rows::MESSAGE_GROUP)
        .w_full()
        // Before the text view sees the press, which may end a selection.
        .capture_any_mouse_down(|event, window, cx| {
            if event.button == MouseButton::Right {
                let selected = TextSelection::selected_text(window, cx);
                cx.set_global(SelectedText(selected));
                cx.set_global(super::images::ImageMenuOpened(false));
            }
        })
        .capture_any_mouse_up(move |event, window, cx| {
            if event.button != MouseButton::Right {
                return;
            }
            cx.set_global(ClickedLink(None));
            // An image in the message opened its own menu.
            if cx.default_global::<super::images::ImageMenuOpened>().0 {
                return;
            }
            let (view, target, position) = (view.clone(), target.clone(), event.position);
            // After the text view had the release, and told of a link.
            window.defer(cx, move |window, cx| {
                let link = cx.default_global::<ClickedLink>().0.take();
                let selected = std::mem::take(&mut cx.default_global::<SelectedText>().0);
                // The view outlives its list, so the update only fails while it closes.
                let _ = view.update(cx, |view, cx| {
                    view.open_message_menu(target, link, selected, position, window, cx)
                });
            });
        })
        .child(message)
        .into_any_element()
}

impl ThreadView {
    fn open_message_menu(
        &mut self,
        target: MessageTarget,
        link: Option<SharedString>,
        selected: String,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.weak_entity();
        let menu = PopupMenu::build(window, cx, move |menu, _, cx| {
            message_menu(menu, &target, link.as_ref(), &selected, &view, cx)
        });
        menu.focus_handle(cx).focus(window, cx);
        let dismissed = cx.subscribe(&menu, |this, _, _: &DismissEvent, cx| {
            this.menu = None;
            cx.notify();
        });
        self.menu = Some((menu, position, dismissed));
        cx.notify();
    }

    /// The menu open over the conversation, if any.
    pub(super) fn render_menu(&self) -> Option<impl IntoElement + use<>> {
        let (menu, position, _) = self.menu.as_ref()?;
        Some(
            deferred(
                anchored()
                    .position(*position)
                    .snap_to_window_with_margin(px(8.))
                    .child(menu.clone()),
            )
            // Over the image viewer too, whose image it may be about.
            .with_priority(super::viewer::PRIORITY + 1),
        )
    }
}

fn message_menu(
    menu: PopupMenu,
    target: &MessageTarget,
    link: Option<&SharedString>,
    selected: &str,
    view: &WeakEntity<ThreadView>,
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
        for item in crate::workspace::link_menu(href, cx) {
            let label = match item {
                LinkItem::OpenInTern => t.link_open_in_tern,
                LinkItem::OpenInFinder => t.link_open_in_finder,
                LinkItem::OpenInBrowser => t.link_open_in_browser,
                LinkItem::CopyPath => t.copy_path,
                LinkItem::CopyRelativePath => t.copy_relative_path,
                LinkItem::OpenThread => t.link_open_thread,
                LinkItem::CopyLink => t.copy_link,
            };
            let href = href.clone();
            menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                crate::workspace::act_on_link(&href, item, window, cx)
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
        let view = view.clone();
        menu = menu
            .separator()
            .item(PopupMenuItem::new(t.fork).on_click(move |_, _, cx| {
                let (thread, run) = (thread.clone(), run.clone());
                // The view outlives its menus.
                let _ = view.update(cx, |_, cx| cx.emit(ThreadViewEvent::Fork(thread, run)));
            }));
    }
    if let Some(turn_count) = target.rewind {
        let (view, text) = (view.clone(), target.text.clone());
        menu = menu
            .separator()
            .item(
                PopupMenuItem::new(t.rewind_ellipsis).on_click(move |_, window, cx| {
                    let text = text.clone();
                    // The view outlives its menus.
                    let _ =
                        view.update(cx, |view, cx| view.ask_rewind(turn_count, text, window, cx));
                }),
            );
    }
    menu
}

/// The menu of a command step: its command, and its output once known.
pub(super) fn command_menu(
    menu: PopupMenu,
    input: &SharedString,
    output: Option<&SharedString>,
    cx: &App,
) -> PopupMenu {
    let t = t(cx);
    let input = input.to_string();
    let output = output.map(SharedString::to_string);
    menu.item(
        PopupMenuItem::new(t.copy_command).on_click(move |_, window, cx| {
            tern_ui::copy_feedback::copy_from_menu(
                ClipboardItem::new_string(input.clone()),
                window,
                cx,
            );
        }),
    )
    .when_some(output, |menu, output| {
        menu.item(
            PopupMenuItem::new(t.copy_output).on_click(move |_, window, cx| {
                tern_ui::copy_feedback::copy_from_menu(
                    ClipboardItem::new_string(output.clone()),
                    window,
                    cx,
                );
            }),
        )
    })
}

/// The composer's menu, in tern's language. Its text is plain already, so
/// Paste pastes plain text.
pub(super) fn composer_menu(menu: NativeMenu, selected: bool, cx: &App) -> NativeMenu {
    let t = l10n::t(cx);
    menu.menu_with_disabled(t.cut, !selected, Box::new(input::Cut))
        .menu_with_disabled(t.copy, !selected, Box::new(input::Copy))
        .menu(t.paste, Box::new(input::Paste))
        .separator()
        .menu(t.select_all, Box::new(input::SelectAll))
}
