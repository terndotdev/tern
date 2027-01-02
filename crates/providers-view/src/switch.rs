//! The switch between Claude accounts that a usage limit offers, in a
//! conversation row and in the thread panel's usage details.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::*;
use jiff::Timestamp;
use tern_providers::claude_accounts::Offer;
use tern_providers::claude_shown::AccountAsk;
use tern_providers::usage_limits;
use tern_ui::look::{self, Lucide};

use crate::content::Content;
use crate::email;
use crate::text::t;

/// The menu a switch opens: the other accounts, the first with room before
/// the rest, each with its known use, then the way to the settings.
fn switch_menu(menu: PopupMenu, content: &Entity<Content>, cx: &App) -> PopupMenu {
    let (shown, asks) = (content.read(cx).accounts(), content.read(cx).asks());
    let at = &t(cx).accounts;
    let now = Timestamp::now();
    let menu = shown.others().into_iter().fold(menu, |menu, account| {
        // An email shows masked until the cursor is over it.
        let name = account.shown_name();
        let used = account
            .used(now)
            .map(|used| format!(" ({}%)", usage_limits::percent(used)));
        let (id, accounts) = (account.id.clone(), asks.accounts.clone());
        menu.item(
            PopupMenuItem::element(move |_, _| {
                h_flex()
                    .child(email::name(&name.text, name.email))
                    .children(used.clone())
            })
            .disabled(shown.busy)
            .on_click(move |_, _, cx| accounts.send(AccountAsk::Switch(id.clone()), cx)),
        )
    });
    let manage = asks.show_accounts.clone();
    menu.separator()
        .item(PopupMenuItem::new(at.manage).on_click(move |_, _, cx| manage.send((), cx)))
}

/// What a Claude limit offers about accounts: "Switch Account", a menu of
/// the others, or "Add Account…" when there are none, as Orca's
/// `usageLimitActions`. `None` for a server on another computer. `row` draws
/// it as a button in a conversation row, else as a small ghost button. The menu lists the
/// accounts of `content` as it opens.
pub fn switch_control(
    id: &str,
    row: bool,
    content: &Entity<Content>,
    cx: &App,
) -> Option<AnyElement> {
    let shown = content.read(cx).accounts();
    let at = &t(cx).accounts;
    let id = SharedString::from(format!("switch-account-{id}"));
    let button = |icon: Lucide, label: &'static str| {
        if row {
            look::row_button(id.clone(), icon, label)
        } else {
            Button::new(id.clone())
                .ghost()
                .xsmall()
                .icon(icon)
                .label(label)
        }
    };
    match shown.offer() {
        Offer::Remote => None,
        Offer::Add => {
            let show = content.read(cx).asks().show_accounts.clone();
            let add = button(Lucide::UserPlus, at.add_account).on_click(move |_, _, cx| {
                cx.stop_propagation();
                show.send((), cx);
            });
            Some(add.into_any_element())
        }
        Offer::Switch => Some(
            button(Lucide::ArrowLeftRight, at.switch_account)
                .loading(shown.busy)
                .dropdown_caret(true)
                // In the usage details, the menu opens upward.
                .dropdown_menu_with_anchor(
                    if row {
                        Anchor::TopLeft
                    } else {
                        Anchor::BottomLeft
                    },
                    {
                        let content = content.clone();
                        move |menu, _, cx| switch_menu(menu, &content, cx)
                    },
                )
                .into_any_element(),
        ),
    }
}
