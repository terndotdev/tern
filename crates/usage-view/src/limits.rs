//! The limits tab: each agent's accounts pooled as upstream's
//! `UsageLimitsPooled` pools them, drawn as the thread panel draws its
//! limits: the agent's mark and name, then a line per window with its name,
//! when it resets, a meter and the share used (the thread panel's own
//! `window_row`, which the app gives). An agent with several accounts adds a
//! line per account under each window. Resting on an account's line opens a
//! card under it with its plan, where it is signed in, its reset, where even
//! spending would be and the reset credits it can redeem.
//! The usage pages the agents point to follow, then the comparison of every
//! account that Settings used to show.

use std::collections::BTreeSet;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use tern_core::usage_pace;
use tern_l10n::Locale;
use tern_protocol::usage_limits::UsageWindow;
use tern_ui::{hover_card, look};
use tern_usage::format;
use tern_usage::limits::{
    self, Account, CHATGPT_USAGE_URL, Countdown, Link, Member, Pool, PoolWindow, ResetStatus,
};
use tern_usage::providers;

use crate::content::{self, Ask, Content};
use crate::text::t;

/// An account card's narrowest, upstream's `w-72`; it grows so that no
/// line wraps.
const CARD_WIDTH: f32 = 288.;
/// The thread panel's heading and window lines.
const HEADING_HEIGHT: f32 = 32.;
const LINE_HEIGHT: f32 = 26.;
/// How far an account's line sits in under its window's.
const ACCOUNT_INDENT: f32 = 24.;

/// The tab: the agents not hidden, two to a row, the usage pages, then the
/// comparison the app draws.
pub(crate) fn render(content: &Entity<Content>, hidden: &BTreeSet<String>, cx: &App) -> AnyElement {
    let Some(shown) = content.read(cx).limits() else {
        return div().into_any_element();
    };
    let words = &t(cx).limits;
    let now = Timestamp::now();
    let mut accounts = shown.accounts.clone();
    accounts.retain(|account| !hidden.contains(&account.provider));
    let accounts = limits::merge(accounts);
    let pools = limits::pools(&accounts, now);
    let links = limits::links(&accounts);
    let status = shown.reset.as_ref();
    // Two columns whatever the width, so an account's card opens over the
    // other column and never past the page's panel.
    let rows = pools.chunks(2).map(|pair| {
        h_flex()
            .items_start()
            .gap_3()
            .children(pair.iter().enumerate().map(|(column, pool)| {
                pool_card(content, pool, column == 0, status, now, cx)
                    .flex_1()
                    .min_w_0()
            }))
            .when(pair.len() == 1, |row| row.child(div().flex_1()))
    });
    v_flex()
        .gap_6()
        .when(pools.is_empty() && links.is_empty(), |this| {
            this.child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(words.empty),
            )
        })
        .when(!pools.is_empty(), |this| {
            this.child(v_flex().gap_3().children(rows))
        })
        .children(links.iter().map(|link| link_section(content, link, cx)))
        .child((shown.comparison)(hidden, cx))
        .into_any_element()
}

fn muted(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

/// An agent, as the thread panel shows one: its mark and name, then its
/// windows, and what redeeming a credit from the page did.
fn pool_card(
    content: &Entity<Content>,
    pool: &Pool,
    left_column: bool,
    status: Option<&ResetStatus>,
    now: Timestamp,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    let presentation = providers::presentation(&pool.provider);
    let heading = h_flex()
        .min_h(px(HEADING_HEIGHT))
        .px(px(10.))
        .gap(px(10.))
        .text_size(px(13.))
        .font_medium()
        .text_color(theme.foreground.opacity(0.8))
        .child(
            div()
                .size_4()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(content.read(cx).drawn().mark(presentation.driver, 14., cx)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(providers::label(&pool.provider).to_owned()),
        );
    v_flex()
        .py_1p5()
        .rounded(px(look::RADIUS_LG))
        .border_1()
        .border_color(theme.border.opacity(0.6))
        .child(heading)
        .children(
            pool.windows
                .iter()
                .flat_map(|window| window_lines(content, pool, window, left_column, now, cx)),
        )
        .children(redeem_line(pool, status, cx))
}

/// A window's line, the pool's when several accounts share it, then a line
/// per account; with one account its own line is the window's.
fn window_lines(
    content: &Entity<Content>,
    pool: &Pool,
    window: &PoolWindow,
    left_column: bool,
    now: Timestamp,
    cx: &App,
) -> Vec<AnyElement> {
    if window.members.len() == 1 {
        return vec![
            account_line(
                content,
                pool,
                &window.members[0],
                window.label.clone(),
                false,
                left_column,
                cx,
            )
            .into_any_element(),
        ];
    }
    let next = window.next_refill(now).or_else(|| window.resets.first());
    let pooled = UsageWindow {
        id: window.id.clone(),
        kind: window.kind,
        label: window.label.clone(),
        model_ids: None,
        provider_ids: None,
        used_percent: f64::from(window.used_percent),
        resets_at: next.map(|reset| reset.at.to_string()),
        window_duration_mins: None,
    };
    // The pool's line counts down to its next refill, not to a reset of
    // its own, so it has no pace; each account's line below has.
    std::iter::once(
        line(content, &pooled, window.label.clone(), false, false, cx).into_any_element(),
    )
    .chain(window.members.iter().map(|member| {
        account_line(
            content,
            pool,
            member,
            pool.accounts[member.account].name.clone(),
            true,
            left_column,
            cx,
        )
        .into_any_element()
    }))
    .collect()
}

/// A window's line as the thread panel draws it, with its even pace marked
/// when `pace` is set.
fn line(
    content: &Entity<Content>,
    window: &UsageWindow,
    label: String,
    indent: bool,
    pace: bool,
    cx: &App,
) -> Div {
    let row = content.read(cx).drawn().window_row;
    h_flex()
        .min_h(px(LINE_HEIGHT))
        .px(px(10.))
        .when(indent, |line| line.pl(px(10. + ACCOUNT_INDENT)))
        .child(div().flex_1().min_w_0().child(row(window, label, pace, cx)))
}

/// An account's line, whose card opens under it as the pointer rests on it,
/// aligned with the line's own agent card: by their left edges in the left
/// column and their right edges in the right one, so it stays clear of the
/// other column. With no room below it opens above the line.
fn account_line(
    content: &Entity<Content>,
    pool: &Pool,
    member: &Member,
    label: String,
    indent: bool,
    left_column: bool,
    cx: &App,
) -> Stateful<Div> {
    let (account, window) = (&pool.accounts[member.account], &member.window);
    let id = ElementId::Name(
        format!(
            "usage-limit-{}-{}-{}",
            pool.provider, window.id, account.key
        )
        .into(),
    );
    let row = line(content, window, label, indent, true, cx)
        .id(id.clone())
        .rounded(px(look::RADIUS_LG))
        .hover(|style| style.bg(cx.theme().accent.opacity(0.5)));
    let card_of = (pool.provider.clone(), account.clone(), window.clone());
    let content = content.clone();
    let card = move |cx: &App| {
        let (provider, account, window) = card_of;
        Some(segment_card(&content, &provider, &account, &window, cx).into_any_element())
    };
    let side = if left_column {
        hover_card::Side::BelowStart
    } else {
        hover_card::Side::BelowEnd
    };
    hover_card::hover_card_on_side(row, id, None, card, side, cx)
}

/// What redeeming a credit from the page did, under its agent, as upstream
/// keeps it outside the card, which closed as the confirmation opened.
fn redeem_line(pool: &Pool, status: Option<&ResetStatus>, cx: &App) -> Option<Div> {
    let status = status?;
    let account = pool
        .accounts
        .iter()
        .find(|account| account.redeem.as_deref() == Some(status.instance.as_str()))?;
    let words = &t(cx).limits;
    let outcome = status
        .outcome
        .clone()
        .unwrap_or_else(|| words.using_credit.to_owned());
    Some(
        h_flex()
            .px(px(10.))
            .pt_1()
            .gap_1()
            .flex_wrap()
            .text_xs()
            .child(
                div()
                    .font_medium()
                    .text_color(cx.theme().foreground)
                    .child(account.name.clone()),
            )
            .child(muted(outcome, cx)),
    )
}

/// A label and its value, upstream's `Row`.
/// Each on one line: the card grows to fit, rather than wrap a value.
fn card_row(label: &'static str, value: impl IntoElement, cx: &App) -> Div {
    h_flex()
        .gap_3()
        .whitespace_nowrap()
        .child(muted(label, cx).w(px(72.)).flex_none())
        .child(
            div()
                .flex_none()
                .text_color(cx.theme().foreground)
                .child(value),
        )
}

fn card_section(cx: &App) -> Div {
    v_flex()
        .gap_1()
        .pt(px(10.))
        .border_t_1()
        .border_color(cx.theme().border.opacity(0.6))
}

/// A segment's card: the account, its plan and where it is signed in, what
/// is left, when it resets and where even spending would be, then the reset
/// credits it can redeem.
fn segment_card(
    content: &Entity<Content>,
    provider: &str,
    account: &Account,
    window: &UsageWindow,
    cx: &App,
) -> Div {
    let drawn = content.read(cx).drawn();
    let reset = content
        .read(cx)
        .limits()
        .and_then(|limits| limits.reset.as_ref());
    let theme = cx.theme();
    let words = &t(cx).limits;
    let locale = tern_ui::text::locale(cx);
    let now = Timestamp::now();
    let presentation = providers::presentation(provider);
    let pace = usage_pace::pace(window, now);
    // An account named by its email shows the agent's name over it.
    let named = account.email.is_none() || !account.name.contains('@');
    let title = if named {
        account.name.clone()
    } else {
        providers::label(provider).to_owned()
    };
    let resets = limits::reset_at(window).map(|at| {
        let when = reset_time(at, now, locale);
        match limits::countdown(window, now) {
            Some(Countdown::In { millis }) => {
                (words.resets_at)(&when, &format::duration(millis, locale))
            }
            Some(Countdown::Momentarily) => words.resets_soon.to_owned(),
            _ => words.resets_now.to_owned(),
        }
    });
    let busy = reset.is_some_and(|status| {
        Some(status.instance.as_str()) == account.redeem.as_deref() && status.outcome.is_none()
    });
    let choices: Vec<AnyElement> = account
        .redeem
        .clone()
        .zip(account.reset_credits.as_ref())
        .filter(|(_, credits)| credits.available_count > 0)
        .map(|(instance, credits)| {
            limits::choices(credits)
                .into_iter()
                .enumerate()
                .map(|(index, choice)| {
                    let summary = (words.banked)(choice.label.as_deref(), choice.available);
                    let expires = choice.expires_at.map(|at| {
                        let wait = format::duration((at - now).as_millis() as i64, locale);
                        (words.expires_in)(&wait)
                    });
                    let (content, instance) = (content.clone(), instance.clone());
                    h_flex()
                        .gap_3()
                        .whitespace_nowrap()
                        .child(div().flex_none().child(summary))
                        .children(expires.map(|expires| div().flex_none().child(expires)))
                        .when(choice.available > 0, |this| {
                            this.child(
                                Button::new(ElementId::Name(
                                    format!("usage-use-credit-{instance}-{index}").into(),
                                ))
                                .ml_auto()
                                .outline()
                                .xsmall()
                                .disabled(busy)
                                .label(if busy { words.using } else { words.use_credit })
                                .on_click(move |_, window, cx| {
                                    hover_card::dismiss_window(window, cx);
                                    let reset = Ask::UseReset(instance.clone(), choice.clone());
                                    content::ask(&content, reset, cx);
                                }),
                            )
                        })
                        .into_any_element()
                })
                .collect()
        })
        .unwrap_or_default();
    v_flex()
        .min_w(px(CARD_WIDTH))
        .gap(px(10.))
        .p_3()
        .rounded(px(look::RADIUS_MD))
        .border_1()
        .border_color(theme.foreground.opacity(0.1))
        .bg(theme.popover)
        .shadow_lg()
        .text_xs()
        .text_color(theme.popover_foreground)
        .child(
            v_flex()
                .min_w_0()
                .gap_0p5()
                .child(
                    h_flex()
                        .gap_2()
                        .text_sm()
                        .font_medium()
                        .text_color(theme.foreground)
                        .child(drawn.mark(presentation.driver, 16., cx))
                        .child(div().min_w_0().truncate().child(title)),
                )
                .children(account.email.as_deref().map(|email| {
                    div()
                        .text_color(theme.muted_foreground)
                        .child((drawn.email)(email))
                })),
        )
        .when(
            account.plan.is_some() || !account.signed_in.is_empty(),
            |this| {
                this.child(
                    card_section(cx)
                        .children(
                            account
                                .plan
                                .clone()
                                .map(|plan| card_row(words.plan, plan, cx)),
                        )
                        .when(!account.signed_in.is_empty(), |section| {
                            section.child(card_row(
                                words.signed_in,
                                account.signed_in.join(", "),
                                cx,
                            ))
                        }),
                )
            },
        )
        .child(
            card_section(cx)
                .child(card_row(
                    words.left_label,
                    format!("{}%", limits::remaining_percent(window)),
                    cx,
                ))
                .children(resets.map(|resets| card_row(words.resets, resets, cx)))
                .children(pace.map(|pace| {
                    card_row(
                        words.even_pace,
                        (words.even_pace_value)(pace.remaining_percent()),
                        cx,
                    )
                }))
                // The line's color came from its use projected at the
                // reset, as the thread panel's hover text says.
                .when(
                    usage_pace::runs_out_early(window.used_percent, pace.as_ref()),
                    |section| section.child(muted(words.runs_out_early, cx)),
                )
                .when(account.cached, |section| {
                    section.child(muted(words.cached, cx))
                }),
        )
        .when(!choices.is_empty(), |this| {
            this.child(
                card_section(cx)
                    .gap(px(6.))
                    .text_color(theme.muted_foreground)
                    .children(choices),
            )
        })
}

/// When a window resets, in the user's time: the hour today, else the day
/// and the hour.
fn reset_time(at: Timestamp, now: Timestamp, locale: Locale) -> String {
    let zone = TimeZone::system();
    let at = at.to_zoned_datetime(zone.clone());
    let today = now.to_zoned_datetime(zone).date() == at.date();
    match (locale, today) {
        (Locale::English, true) => at.strftime("%-I:%M %p").to_string(),
        (Locale::English, false) => at.strftime("%b %-d, %-I:%M %p").to_string(),
        (Locale::Korean, true) => korean_hour(&at),
        (Locale::Korean, false) => format!("{}월 {}일 {}", at.month(), at.day(), korean_hour(&at)),
    }
}

fn korean_hour(at: &jiff::ZonedDateTime) -> String {
    let half = if at.hour() < 12 { "오전" } else { "오후" };
    let hour = match at.hour() % 12 {
        0 => 12,
        hour => hour,
    };
    format!("{half} {hour}:{:02}", at.minute())
}

/// A usage page an agent points to, with the accounts it is for and a
/// button that opens it.
fn link_section(content: &Entity<Content>, link: &Link, cx: &App) -> Div {
    let drawn = content.read(cx).drawn();
    let words = &t(cx).limits;
    let chatgpt = link.url == CHATGPT_USAGE_URL;
    let url = link.url.clone();
    let hint = if chatgpt {
        Some(words.chatgpt_hint.to_owned())
    } else {
        link.message.clone()
    };
    h_flex()
        .flex_wrap()
        .justify_between()
        .gap_3()
        .p_4()
        .rounded(px(look::RADIUS_XL))
        .border_1()
        .border_color(cx.theme().border)
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .gap_3()
                .when(chatgpt, |this| this.child(drawn.mark("codex", 20., cx)))
                .child(
                    v_flex()
                        .min_w_0()
                        .gap_1()
                        .child(div().text_sm().font_medium().child(link.label.clone()))
                        .child(muted(link.accounts.join(", "), cx).text_xs())
                        .children(hint.map(|hint| muted(hint, cx).text_xs())),
                ),
        )
        .child(
            Button::new(ElementId::Name(format!("usage-manage-{}", link.url).into()))
                .ghost()
                .xsmall()
                .label(words.manage_usage)
                .icon(Icon::empty().path("icons/external-link.svg"))
                .on_click(move |_, _, cx| cx.open_url(&url)),
        )
}
