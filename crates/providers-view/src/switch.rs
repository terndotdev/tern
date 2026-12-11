//! The switch between Claude accounts that a usage limit offers, in a
//! conversation row and in the thread panel's usage details.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::*;
use jiff::Timestamp;
use tern_providers::claude_accounts::Offer;
use tern_providers::usage_limits;
use tern_ui::look::{self, Lucide};

use crate::email;
use crate::host::{accounts_shown, open_claude_accounts, switch_claude_account};
use crate::prefs;
use crate::text::t;

/// The menu a switch opens: the other accounts, the one most likely to have
/// room first, each with its known use, then the way to the settings.
fn switch_menu(menu: PopupMenu, cx: &App) -> PopupMenu {
    let shown = accounts_shown(cx);
    let at = &t(cx).accounts;
    let now = Timestamp::now();
    let mode = prefs::get(cx).claude_switch_mode;
    let menu = shown.others(mode).into_iter().fold(menu, |menu, account| {
        // An email shows masked until the cursor is over it.
        let name = account.shown_name();
        let used = account
            .used(now)
            .map(|used| format!(" ({}%)", usage_limits::percent(used)));
        let id = account.id.clone();
        menu.item(
            PopupMenuItem::element(move |_, _| {
                h_flex()
                    .child(email::name(&name.text, name.email))
                    .children(used.clone())
            })
            .disabled(shown.busy)
            .on_click(move |_, _, cx| switch_claude_account(id.clone(), cx)),
        )
    });
    menu.separator().item(
        PopupMenuItem::new(at.manage).on_click(|_, window, cx| open_claude_accounts(window, cx)),
    )
}

/// What a Claude limit offers about accounts: "Switch Account", a menu of
/// the others, or "Add Account…" when there are none, as Orca's
/// `usageLimitActions`. `None` for a server on another computer. `row` draws
/// it as a button in a conversation row, else as a small ghost button.
pub fn switch_control(id: &str, row: bool, cx: &App) -> Option<AnyElement> {
    let shown = accounts_shown(cx);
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
        Offer::Add => Some(
            button(Lucide::UserPlus, at.add_account)
                .on_click(|_, window, cx| {
                    cx.stop_propagation();
                    open_claude_accounts(window, cx);
                })
                .into_any_element(),
        ),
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
                    |menu, _, cx| switch_menu(menu, cx),
                )
                .into_any_element(),
        ),
    }
}
