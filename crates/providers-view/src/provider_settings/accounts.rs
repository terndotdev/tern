//! The Claude accounts in Claude Code's settings: each account in the
//! user's order with its last known limits, whether it is the one in use or
//! the default one, a handle to drag it to another place, a switch, or a
//! sign-in for one that needs it, and a menu to rename or remove it, then
//! whether tern switches on a usage limit and whether it goes back up the
//! order. The account in use says so only while the server finds it signed
//! in; else it leads to the card's own sign-in. "Add Account" signs a new folder in to another account in a
//! terminal on the server, then asks whether to switch to it
//! ([`tern_providers::claude_add`]).

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::Timestamp;
use std::cell::Cell;
use std::rc::Rc;
use tern_providers::claude_accounts::{Account, AccountError, Home};
use tern_providers::claude_add::{Choice, Phase};
use tern_providers::claude_shown::{AccountAsk, ShownAccounts};
use tern_providers::claude_usage::CheckFailure;
use tern_providers::provider_settings::{can_add_claude_accounts, mask_email, mask_email_in};
use tern_providers::usage_limits;

use crate::content::Content;
use crate::email;
use crate::host::AddShown;
use crate::prefs::{self, Prefs};
use crate::text::{AccountStrings, t};
use tern_ui::Sends;
use tern_ui::live_tooltip::LiveTooltip as _;
use tern_ui::look::{self, Lucide};

fn at(cx: &App) -> &'static AccountStrings {
    t(cx).accounts
}

/// Whether Claude Code can sign an account in on the server: it is
/// connected, and has `claude`.
fn can_add_accounts(content: &Content) -> bool {
    content.providers().is_some_and(|state| {
        state.connected && can_add_claude_accounts(state.providers.as_deref().unwrap_or_default())
    })
}

/// What an account step's failure says, by the accounts as they show now.
fn describe(error: &AccountError, shown: &ShownAccounts, cx: &App) -> AnyElement {
    let at = at(cx);
    let text = match error {
        AccountError::AlreadyKept { account } => {
            let kept = shown.accounts.iter().find(|kept| kept.id == *account);
            // One that was removed since has no name any more.
            let (name, email) = kept.map_or((account.as_str(), None), |kept| {
                (kept.name(), kept.email_name())
            });
            // The card's sign-in is there only then, and is no other account's.
            let again = shown.signed_out.as_ref() == Some(account);
            return v_flex()
                .child(email::text_with(&(at.error_already_kept)(name), email))
                .child(at.error_already_kept_add)
                .when(again, |this| {
                    this.child(look::with_code(at.error_already_kept_again, cx))
                })
                .into_any_element();
        }
        AccountError::SignedInToAnother { other } => {
            let says = (at.error_signed_in_to_another)(&other.text);
            return v_flex()
                .child(email::text_with(&says, other.email()))
                .child(at.error_signed_in_to_another_help)
                .into_any_element();
        }
        AccountError::NeedsSignIn => at.error_needs_sign_in.to_owned(),
        AccountError::AlreadyActive => at.error_already.to_owned(),
        AccountError::Unknown => at.error_unknown.to_owned(),
        AccountError::InUse => at.error_in_use.to_owned(),
        AccountError::StillRunning => at.error_still_running.to_owned(),
        AccountError::DefaultHome => at.error_default.to_owned(),
        AccountError::SaveInterrupted => at.error_save_interrupted.to_owned(),
        AccountError::NoServer => at.error_no_server.to_owned(),
        AccountError::LogoutFailed(error) => (at.error_logout)(error),
        AccountError::Failed(error) => (at.error_failed)(error),
    };
    look::with_code(&text, cx).into_any_element()
}

/// Whether Claude runs with an account.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Use {
    No,
    Active,
    /// It does, but the server finds the account signed out.
    SignedOut,
}

impl Use {
    fn of(account: &Account, shown: &ShownAccounts) -> Self {
        let is = |id: &Option<String>| id.as_deref() == Some(account.id.as_str());
        if is(&shown.signed_out) {
            Self::SignedOut
        } else if is(&shown.signed_in) {
            Self::Active
        } else {
            Self::No
        }
    }
}

/// What the refresh says about an account's limits.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum Check {
    #[default]
    Idle,
    /// Being checked now.
    Checking,
    /// The last check failed, so the reading it shows is old.
    Failed(CheckFailure),
}

impl Check {
    /// The account in use reads its limits from the server, so what a
    /// check said before the switch no longer holds for it.
    fn of(account: &Account, shown: &ShownAccounts) -> Self {
        if shown.signed_in.as_deref() == Some(account.id.as_str()) {
            Check::Idle
        } else if shown.checks.checking(&account.id) {
            Check::Checking
        } else {
            shown
                .checks
                .failure(account)
                .map_or(Check::Idle, Check::Failed)
        }
    }
}

/// Why a check failed, as the row says it.
fn failure_text(failure: CheckFailure, cx: &App) -> &'static str {
    let at = at(cx);
    match failure {
        CheckFailure::SignedOut => at.check_signed_out,
        CheckFailure::Offline => at.check_offline,
        CheckFailure::RateLimited => at.check_rate_limited,
        CheckFailure::Unavailable => at.check_unavailable,
        CheckFailure::TurnRunning => at.check_turn_running,
    }
}

/// An account being dragged to another place in the user's order.
#[derive(Clone)]
struct DraggedAccount {
    id: String,
    /// Its place when the drag began.
    index: usize,
}

/// The row that follows the cursor while an account is dragged: the
/// account's summary on the card's background, as wide as the list, lifted
/// with a shadow.
#[derive(Clone)]
struct DraggedRow {
    account: Account,
    used: Use,
    check: Check,
    width: Pixels,
}

impl Render for DraggedRow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        h_flex()
            .w(self.width)
            .items_stretch()
            .rounded(px(look::RADIUS_XL))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .text_color(theme.foreground)
            .shadow_lg()
            .cursor_grabbing()
            .child(grip(theme.foreground))
            .child(h_flex().flex_1().min_w_0().py_3().pr_4().child(summary(
                &self.account,
                self.used,
                self.check,
                None,
                cx,
            )))
    }
}

/// The handle an account is dragged by: three lines, down the row's left.
pub(super) fn grip(color: Hsla) -> Div {
    h_flex()
        .flex_none()
        .w(px(GRIP_WIDTH))
        .justify_center()
        .child(Icon::new(Lucide::Menu).size_4().text_color(color))
}

pub(super) fn drop_line(top: bool, cx: &App) -> Div {
    div()
        .absolute()
        .left_0()
        .right_0()
        .h(px(2.))
        .when(top, |this| this.top(px(-1.)))
        .when(!top, |this| this.bottom(px(-1.)))
        .bg(cx.theme().primary)
}

pub(super) fn account_row_content() -> Div {
    h_flex().flex_1().min_w_0().gap_4().py_3().pr_4()
}

/// The width of the handle, which the row's left padding gives way to.
const GRIP_WIDTH: f32 = 36.;

pub(super) fn account_heading(name: AnyElement) -> Div {
    h_flex().gap_2().min_w_0().flex_wrap().child(
        div()
            .min_w_0()
            .max_w_full()
            .overflow_hidden()
            .text_sm()
            .font_medium()
            .child(name),
    )
}

pub(super) fn account_secondary(cx: &App) -> Div {
    div()
        .min_w_0()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
}

pub(super) fn account_badge(color: Hsla, text: &'static str) -> Div {
    div()
        .flex_none()
        .px_1p5()
        .rounded(px(4.))
        .bg(color.opacity(0.12))
        .text_color(color)
        .text_size(px(11.))
        .font_medium()
        .child(text)
}

/// An account's name, whether it is in use, who it is and its limits, with
/// what the refresh says about them. `name` takes the name's place, as the
/// field it is renamed in.
fn summary(account: &Account, used: Use, check: Check, name: Option<AnyElement>, cx: &App) -> Div {
    let at = at(cx);
    let locale = tern_ui::text::locale(cx);
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let now = Timestamp::now();
    let name = name.unwrap_or_else(|| {
        div()
            .min_w_0()
            .text_sm()
            .font_medium()
            .child(email::name(account.name(), account.email_name().is_some()))
            .into_any_element()
    });
    let badge = match used {
        Use::Active => Some(account_badge(theme.success, at.in_use)),
        Use::No if account.signed_in() => None,
        Use::SignedOut | Use::No => Some(account_badge(theme.warning, at.needs_sign_in)),
    };
    let signed_out = (used == Use::SignedOut).then(|| {
        div()
            .text_xs()
            .text_color(theme.warning)
            .child(look::with_code(at.signed_out_in_use, cx))
    });
    // The default account's folder is Claude Code's own, which is why it
    // has no Remove.
    let default = (account.home == Home::Default).then(|| {
        div()
            .id(SharedString::from(format!("default-{}", account.id)))
            .child(account_badge(muted, at.default_badge))
            .live_tooltip(at.default_help)
    });
    // Who it is, when the name does not already say.
    let who: Vec<&str> = [
        account.label.as_ref().and(account.email.as_deref()),
        account.organization.as_deref(),
    ]
    .into_iter()
    .flatten()
    .filter(|who| *who != account.name())
    .collect();
    // Being checked, the time of the reading gives way to saying so. A
    // failed check leaves the reading, its time marked as old.
    let checking = (check == Check::Checking).then(|| {
        h_flex()
            .flex_none()
            .gap_1()
            .child(look::Spinner::new().xsmall())
            .child(at.checking)
    });
    let failed = match check {
        Check::Failed(failure) => Some(failure),
        _ => None,
    };
    let limits = match &account.limits {
        Some(limits) if !limits.windows.is_empty() => {
            let windows: Vec<String> = limits
                .windows
                .iter()
                .map(|known| {
                    let window = known.window();
                    let used = if known
                        .resets_at
                        .as_deref()
                        .and_then(|at| at.parse::<Timestamp>().ok())
                        .is_some_and(|at| at <= now)
                    {
                        0.
                    } else {
                        known.used_percent
                    };
                    format!(
                        "{} {}%",
                        usage_limits::short_label(&window, locale),
                        usage_limits::percent(used)
                    )
                })
                .collect();
            let fullest = limits
                .windows
                .iter()
                .filter(|window| window.used_percent >= 100.)
                .filter_map(|window| window.resets_at.as_deref())
                .filter_map(|at| usage_limits::resets_now(at, locale))
                .next();
            let checked = usage_limits::checked_now(limits.oldest_read(), locale)
                .filter(|_| checking.is_none());
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(div().child(windows.join(", ")))
                .children(fullest.map(|resets| div().text_color(theme.warning).child(resets)))
                .children(checked.map(|checked| {
                    div()
                        .when(failed.is_some(), |this| this.text_color(theme.warning))
                        .child(checked)
                }))
                .children(checking)
                .into_any_element()
        }
        _ => h_flex()
            .gap_2()
            .flex_wrap()
            .child(div().child(at.limits_unknown))
            .children(checking)
            .into_any_element(),
    };
    let failed = failed.map(|failure| {
        h_flex()
            .gap_1p5()
            .items_start()
            .text_xs()
            .text_color(theme.warning)
            .child(
                Icon::new(Lucide::TriangleAlert)
                    .size_3()
                    .flex_none()
                    .mt(px(2.)),
            )
            .child(div().flex_1().min_w_0().child(failure_text(failure, cx)))
    });
    v_flex()
        .flex_1()
        .min_w_0()
        .gap_0p5()
        .child(
            h_flex()
                .gap_2()
                .min_w_0()
                .child(name)
                .children(badge)
                .children(default),
        )
        .children(signed_out)
        .when(!who.is_empty(), |this| {
            let email = account.label.as_ref().and(account.email.as_deref());
            this.child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(email::text_with(&who.join(", "), email)),
            )
        })
        .child(account_secondary(cx).child(limits))
        .children(failed)
}

/// The accounts, as Claude Code's card shows them.
pub struct ClaudeAccountsView {
    content: Entity<Content>,
    /// The account being renamed, and the field its name is typed in.
    renaming: Option<(String, Entity<InputState>)>,
    /// Where a dragged account would go: the gap before the account at
    /// that index, or after the last.
    drop_at: Option<usize>,
    /// The place of the account being dragged.
    dragging: Option<usize>,
    /// How wide the list was last drawn, which the dragged row takes.
    list_width: Rc<Cell<Pixels>>,
    _subscriptions: Vec<Subscription>,
}

impl ClaudeAccountsView {
    pub fn new(content: Entity<Content>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            renaming: None,
            drop_at: None,
            dragging: None,
            list_width: Rc::new(Cell::new(px(560.))),
            _subscriptions: vec![
                cx.observe(&content, |_, _, cx| cx.notify()),
                cx.observe_global_in::<Prefs>(window, |_, _, cx| cx.notify()),
            ],
            content,
        }
    }

    fn start_rename(&mut self, account: &Account, window: &mut Window, cx: &mut Context<Self>) {
        let id = account.id.clone();
        let name = account.label.clone().unwrap_or_default();
        let placeholder = account.email.as_deref().map(mask_email).unwrap_or_default();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(name)
        });
        let editing =
            cx.subscribe_in(
                &input,
                window,
                |this, _, event: &InputEvent, _, cx| match event {
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        this.finish_rename(true, cx)
                    }
                    _ => {}
                },
            );
        input.update(cx, |input, cx| input.focus(window, cx));
        self._subscriptions.push(editing);
        self.renaming = Some((id, input));
        cx.notify();
    }

    fn ask(&self, ask: AccountAsk, cx: &mut Context<Self>) {
        let asks = self.content.read(cx).asks().accounts.clone();
        asks.send(ask, cx);
    }

    fn finish_rename(&mut self, save: bool, cx: &mut Context<Self>) {
        let Some((id, input)) = self.renaming.take() else {
            return;
        };
        if save {
            let label = input.read(cx).value().to_string();
            let rename = AccountAsk::Rename { account: id, label };
            self.ask(rename, cx);
        }
        cx.notify();
    }

    /// The accounts and the account the CLI is signed in to, as one row of
    /// the card.
    fn render_accounts(
        &self,
        shown: &ShownAccounts,
        accounts: Vec<AnyElement>,
        cx: &App,
    ) -> AnyElement {
        let at = at(cx);
        let theme = cx.theme();
        let kept = shown
            .signed_in
            .as_deref()
            .and_then(|id| shown.accounts.iter().find(|account| account.id == id));
        // The account in use already shows in the card above and as the
        // list's "in use" badge, so only the states those miss get a line.
        let current = match (&shown.signed_in, kept) {
            (_, _) if shown.loading => None,
            (None, _) => Some(div().child(at.signed_out)),
            (Some(_), Some(_)) => None,
            (Some(_), None) => Some(div().child(at.current_not_kept)),
        };
        let error = shown.error.as_ref().map(|error| {
            div()
                .text_xs()
                .text_color(theme.danger)
                .child(describe(error, shown, cx))
        });
        let info_with = |text: AnyElement| {
            h_flex()
                .gap_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(Icon::new(Lucide::Info).size_3p5().flex_none())
                .child(div().flex_1().min_w_0().child(text))
        };
        let info = |text: String| info_with(div().child(text).into_any_element());
        let remote = (!shown.local).then(|| info(at.remote.to_owned()));
        // Every account at its limit says when tern carries on; else going
        // back may wait for the turns running.
        let locale = tern_ui::text::locale(cx);
        let waiting = match (&shown.all_limited, &shown.waiting) {
            (Some(wake), _) => {
                let when = wake.map(|at| tern_core::timestamps::ahead_now(at, locale));
                Some(info((at.all_limited)(when.as_deref())))
            }
            (None, Some((name, until))) => {
                let when = tern_core::timestamps::ahead_now(*until, locale);
                Some(info_with(email::text_with(
                    &(at.waiting_to_go_back)(&name.text, &when),
                    name.email(),
                )))
            }
            (None, None) => None,
        };
        let running = shown.running_notice.as_ref().map(|name| {
            info_with(email::text_with(
                &(at.switched_while_running)(&name.text),
                name.email(),
            ))
        });
        let list = if shown.loading {
            saved_accounts_skeleton(at.loading, cx).into_any_element()
        } else if accounts.is_empty() {
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(at.empty)
                .into_any_element()
        } else {
            let width = self.list_width.clone();
            super::saved_account_list(cx)
                .relative()
                .children(accounts)
                .child(
                    canvas(
                        move |bounds, _, _| width.set(bounds.size.width),
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .size_full(),
                )
                .into_any_element()
        };
        let help = v_flex()
            .gap_0p5()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(at.section_help)
            .children(current)
            .into_any_element();
        let content = self.content.read(cx);
        let (adding, can_add) = (content.adding(), can_add_accounts(content));
        let asks = &content.asks().accounts;
        let add = Button::new("add-claude-account")
            .outline()
            .small()
            .icon(Lucide::UserPlus)
            .label(at.add)
            .tooltip(if shown.signed_out.is_some() {
                at.add_help_signed_out
            } else {
                at.add_help
            })
            .loading(matches!(
                adding.map(|shown| &shown.adding.phase),
                Some(Phase::Preparing)
            ))
            .disabled(!shown.local || !can_add || shown.loading || shown.busy || adding.is_some())
            .on_click(click(asks, || AccountAsk::Add));
        let under = v_flex()
            .gap_2()
            .children(error)
            .children(remote)
            .children(waiting)
            .children(running)
            .children(adding.map(|adding| render_adding(adding, asks, cx)))
            .child(list)
            .into_any_element();
        super::row(at.row, help, add.into_any_element(), Some(under), cx)
    }

    /// One account: a handle to drag it by, its summary, then a switch and
    /// its menu. While an account is dragged, a line shows where it would
    /// go, and the account itself is dimmed.
    fn render_account(
        &self,
        index: usize,
        count: usize,
        account: &Account,
        shown: &ShownAccounts,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let at = at(cx);
        let theme = cx.theme();
        let used = Use::of(account, shown);

        let renaming = self
            .renaming
            .as_ref()
            .filter(|(id, _)| *id == account.id)
            .map(|(_, input)| Input::new(input).small().w(px(240.)).into_any_element());
        let check = Check::of(account, shown);
        let summary = summary(account, used, check, renaming, cx);

        let id = account.id.clone();
        let content = self.content.read(cx);
        let (adding, can_add) = (content.adding().is_some(), can_add_accounts(content));
        let asks = &content.asks().accounts;
        let switch = (used == Use::No).then(|| {
            let id = id.clone();
            if account.signed_in() {
                Button::new(("switch-account", index))
                    .outline()
                    .small()
                    .label(at.switch)
                    .tooltip(mask_email_in(
                        &(at.switch_to)(account.name()),
                        account.email_name(),
                    ))
                    .disabled(!shown.local || shown.busy)
                    .on_click(click(asks, move || AccountAsk::Switch(id.clone())))
            } else {
                // Signing in again runs as adding does, in a new folder.
                Button::new(("sign-in-account", index))
                    .outline()
                    .small()
                    .label(at.sign_in)
                    .tooltip(mask_email_in(
                        &(at.sign_in_to)(account.name()),
                        account.email_name(),
                    ))
                    .disabled(!shown.local || shown.busy || adding || !can_add)
                    .on_click(click(asks, move || AccountAsk::SignInAgain(id.clone())))
            }
        });
        // Neither the account in use nor the default one is removed.
        let removable = used == Use::No && account.home != Home::Default;
        let menu_view = cx.weak_entity();
        let (menu_account, menu_asks) = (account.clone(), asks.clone());
        let menu = Button::new(("account-menu", index))
            .ghost()
            .xsmall()
            .icon(IconName::Ellipsis)
            .tooltip(at.actions)
            .disabled(shown.busy)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                let at = self::at(cx);
                let (view, account) = (menu_view.clone(), menu_account.clone());
                let (removed, asks) = (menu_account.clone(), menu_asks.clone());
                let menu = menu.item(PopupMenuItem::new(at.rename).icon(Lucide::Pencil).on_click(
                    move |_, window, cx| {
                        let _ = view.update(cx, |view, cx| view.start_rename(&account, window, cx));
                    },
                ));
                if removable {
                    menu.item(PopupMenuItem::new(at.remove).icon(Lucide::Trash).on_click(
                        move |_, window, cx| remove_dialog(&removed, asks.clone(), window, cx),
                    ))
                } else {
                    menu
                }
            });

        // Dragged by its handle; the row follows the cursor from where it
        // was grabbed, since the handle starts at the row's corner.
        let draggable = count > 1 && !shown.busy;
        let view = cx.weak_entity();
        let dragged = DraggedAccount {
            id: account.id.clone(),
            index,
        };
        let preview = DraggedRow {
            account: account.clone(),
            used,
            check,
            width: self.list_width.get(),
        };
        let handle = grip(if draggable {
            theme.muted_foreground
        } else {
            theme.muted_foreground.opacity(0.4)
        })
        .id(("account-grip", index))
        .when(draggable, |this| {
            this.cursor_grab()
                .live_tooltip(self::at(cx).drag_to_reorder)
                .on_drag(dragged, move |dragged, _, _, cx| {
                    let index = dragged.index;
                    let _ = view.update(cx, |view, cx| {
                        view.dragging = Some(index);
                        cx.notify();
                    });
                    cx.new(|_| preview.clone())
                })
        });

        let dropping = self.drop_at;
        h_flex()
            .id(("account-row", index))
            .relative()
            .w_full()
            .items_stretch()
            .when(index > 0, |this| {
                this.border_t_1().border_color(theme.border)
            })
            .child(handle)
            .child(
                account_row_content()
                    .child(summary)
                    .child(h_flex().flex_none().gap_1().children(switch).child(menu)),
            )
            .when(self.dragging == Some(index), |this| this.opacity(0.4))
            .on_drag_move(
                cx.listener(move |this, event: &DragMoveEvent<DraggedAccount>, _, cx| {
                    let bounds = event.bounds;
                    let position = event.event.position;
                    if !bounds.contains(&position) {
                        return;
                    }
                    let lower = position.y > bounds.center().y;
                    let slot = index + usize::from(lower);
                    // A slot next to the account itself leaves it where it is.
                    let from = event.drag(cx).index;
                    let slot = (slot != from && slot != from + 1).then_some(slot);
                    if this.drop_at != slot {
                        this.drop_at = slot;
                        cx.notify();
                    }
                }),
            )
            .on_drop(cx.listener(|this, dragged: &DraggedAccount, _, cx| {
                if let Some(slot) = this.drop_at.take() {
                    let account = dragged.id.clone();
                    this.ask(AccountAsk::Move { account, slot }, cx);
                }
                cx.notify();
            }))
            .when(dropping == Some(index), |this| {
                this.child(drop_line(true, cx))
            })
            .when(dropping == Some(count) && index + 1 == count, |this| {
                this.child(drop_line(false, cx))
            })
            .into_any_element()
    }
}

/// Adding an account: what it waits for, with the sign-in's terminal, or
/// the question it ends with, as upstream's onboarding terminal sits in a
/// bordered box with a strip above it.
fn render_adding(shown: &AddShown, asks: &Sends<AccountAsk>, cx: &App) -> AnyElement {
    let AddShown { adding, terminal } = shown;
    let at = at(cx);
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let frame = || {
        v_flex()
            .w_full()
            .rounded(px(look::RADIUS_LG))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .overflow_hidden()
    };
    match (&adding.phase, terminal) {
        (Phase::Preparing, _) => div()
            .text_xs()
            .text_color(muted)
            .child(at.preparing)
            .into_any_element(),
        (Phase::SigningIn, terminal) => {
            let signing_in = match &adding.again {
                Some(again) => email::text_with(&(at.signing_in_again)(&again.text), again.email()),
                None if adding.here => div().child(at.signing_in_here).into_any_element(),
                None => div().child(at.signing_in).into_any_element(),
            };
            frame()
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .px_3()
                        .py_1p5()
                        .border_b_1()
                        .border_color(theme.border)
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .child(div().text_color(theme.foreground).child(signing_in))
                                .child(div().text_color(muted).child(at.terminal_hint)),
                        )
                        .child(
                            Button::new("cancel-adding-claude")
                                .ghost()
                                .xsmall()
                                .label(t(cx).cancel)
                                .on_click(click(asks, || AccountAsk::CancelAdding)),
                        ),
                )
                .child(
                    div()
                        .h(px(256.))
                        .w_full()
                        .children(terminal.clone().map(IntoElement::into_any_element)),
                )
                .into_any_element()
        }
        (Phase::Keeping { .. }, _) => div()
            .text_xs()
            .text_color(muted)
            .child(at.keeping_added)
            .into_any_element(),
        (Phase::Finished { .. }, _) => {
            let Some(added) = &adding.added else {
                return div()
                    .text_xs()
                    .text_color(muted)
                    .child(at.keeping_added)
                    .into_any_element();
            };
            let active = adding.active.as_ref().filter(|_| adding.can_switch);
            let buttons = h_flex()
                .gap_1p5()
                .flex_none()
                .when(adding.can_switch, |this| {
                    this.child(
                        Button::new("adding-claude-stay")
                            .outline()
                            .small()
                            .label(at.stay)
                            .on_click(click(asks, || AccountAsk::FinishAdding(Choice::Stay))),
                    )
                })
                .child(
                    Button::new("adding-claude-switch")
                        .primary()
                        .small()
                        .label(if adding.can_switch {
                            at.switch_now
                        } else {
                            at.done
                        })
                        .on_click(click(asks, || AccountAsk::FinishAdding(Choice::Switch))),
                );
            frame()
                .child(
                    h_flex()
                        .w_full()
                        .gap_4()
                        .px_4()
                        .py_3()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_0p5()
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .text_sm()
                                        .font_medium()
                                        .child(
                                            Icon::new(Lucide::UserCheck)
                                                .size_4()
                                                .text_color(theme.success),
                                        )
                                        .child(email::text_with(
                                            &(at.added)(&added.text),
                                            added.email(),
                                        )),
                                )
                                .children(active.map(|active| {
                                    div().text_xs().text_color(muted).child(email::text_with(
                                        &(at.finish_help)(&active.text),
                                        active.email(),
                                    ))
                                })),
                        )
                        .child(buttons),
                )
                .into_any_element()
        }
    }
}

/// Asks this of the accounts on a click.
fn click<A: Fn() -> AccountAsk + 'static>(
    asks: &Sends<AccountAsk>,
    ask: A,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + use<A> {
    let asks = asks.clone();
    move |_, _, cx| asks.send(ask(), cx)
}

/// Asks before forgetting an account.
fn remove_dialog(account: &Account, asks: Sends<AccountAsk>, window: &mut Window, cx: &mut App) {
    let (id, name) = (account.id.clone(), account.shown_name());
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let at = at(cx);
        let (id, asks) = (id.clone(), asks.clone());
        tern_ui::surfaces::alert(alert, cx)
            .title(email::text_with(
                &(at.remove_title)(&name.text),
                name.email(),
            ))
            .description(at.remove_body)
            .ok_text(at.remove)
            .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
            .cancel_text(t(cx).cancel)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                asks.send(AccountAsk::Remove(id.clone()), cx);
                true
            })
    });
}

fn saved_accounts_skeleton(label: &'static str, cx: &App) -> Stateful<Div> {
    use look::SkeletonShape::{Card, Line, Pill};

    let border = cx.theme().border;
    v_flex()
        .id("claude-accounts-loading")
        .role(Role::ProgressIndicator)
        .aria_label(label)
        .w_full()
        .rounded(px(look::RADIUS_XL))
        .border_1()
        .border_color(border)
        .children([true, false].map(|first| {
            h_flex()
                .min_h(px(60.))
                .gap_2()
                .px_2()
                .when(!first, |row| row.border_t_1().border_color(border))
                .child(look::skeleton(Line, cx).w_2().h_4().flex_none())
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1p5()
                        .child(look::skeleton(Line, cx).w_32().h_3p5())
                        .child(look::skeleton(Pill, cx).w_20().h_3()),
                )
                .child(look::skeleton(Card, cx).w_12().h_6().flex_none())
                .child(look::skeleton(Line, cx).size_5().flex_none())
        }))
}

impl Render for ClaudeAccountsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = self.content.read(cx).accounts().clone();
        let at = at(cx);
        let count = shown.accounts.len();
        // A drag that ended outside the list leaves no line or dimmed row.
        if !cx.has_active_drag() {
            self.drop_at = None;
            self.dragging = None;
        }
        let accounts: Vec<AnyElement> = shown
            .accounts
            .iter()
            .enumerate()
            .map(|(index, account)| self.render_account(index, count, account, &shown, cx))
            .collect();
        let prefs = prefs::get(cx);
        let auto_switch = super::row(
            at.auto_switch,
            super::help_text(at.auto_switch_help, cx),
            Switch::new("auto-switch-claude")
                .checked(prefs.auto_switch_claude)
                .on_change(|on, _, cx| prefs::set_auto_switch_claude(*on, cx))
                .into_any_element(),
            None,
            cx,
        );
        let return_to_higher = super::row(
            at.return_to_higher,
            super::help_text(at.return_to_higher_help, cx),
            Switch::new("claude-return-to-higher")
                .checked(prefs.claude_return_to_higher)
                .disabled(!prefs.auto_switch_claude)
                .on_change(|on, _, cx| prefs::set_claude_return_to_higher(*on, cx))
                .into_any_element(),
            None,
            cx,
        );
        v_flex()
            .id("claude-accounts")
            .w_full()
            .child(self.render_accounts(&shown, accounts, cx))
            .child(auto_switch)
            .child(return_to_higher)
    }
}

#[cfg(test)]
mod tests;
