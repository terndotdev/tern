//! The read-only comparison of saved Claude accounts and agent instances,
//! under the Usage page's limits tab.

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::{Timestamp, tz::TimeZone};
use tern_l10n::Locale;
use tern_protocol::usage_limits::UsageWindow;
use tern_providers::provider_settings::Service;
use tern_providers::usage_comparison::{Availability, Reading, Source};
use tern_providers::usage_limits::{self, Status};
use tern_ui::look;

use crate::text::{UsageComparison, t};
use crate::{email, usage};

pub fn render(sources: &[Source], cx: &App) -> AnyElement {
    let words = t(cx).comparison;
    let now = Timestamp::now();
    let zone = TimeZone::system();
    let sections = [Service::Claude, Service::Codex, Service::Google]
        .into_iter()
        .filter_map(|service| {
            let mut cards = sources
                .iter()
                .filter(|source| source.service == service)
                .peekable();
            cards.peek()?;
            let label = match service {
                Service::Claude => "Claude Code",
                Service::Codex => "Codex",
                Service::Google => "Google",
            };
            Some(
                v_flex()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_2()
                            .text_sm()
                            .font_semibold()
                            .child(usage::provider_icon(Some(service.driver()), 15., cx))
                            .child(label),
                    )
                    .child(
                        h_flex()
                            .items_stretch()
                            .flex_wrap()
                            .gap_2()
                            .children(cards.map(|source| card(source, now, &zone, cx))),
                    ),
            )
        });
    v_flex()
        .gap_4()
        .py_3()
        .child(
            v_flex()
                .gap_1()
                .child(div().font_semibold().text_sm().child(words.title))
                .child(muted(words.help, cx)),
        )
        .when(sources.is_empty(), |view| {
            view.child(muted(words.empty, cx))
        })
        .children(sections)
        .into_any_element()
}

fn muted(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

fn card(source: &Source, now: Timestamp, zone: &TimeZone, cx: &App) -> Div {
    let theme = cx.theme();
    let words = t(cx);
    let copy = words.comparison;
    let reading = source.reading.as_ref();
    let cached = reading.is_some_and(|reading| reading.is_cached(now));
    let email = source.email.as_deref();
    let detail = match source.availability {
        Availability::Reported => None,
        Availability::Disabled => Some(words.providers.status_disabled),
        Availability::SignedOut => Some(words.providers.status_signed_out),
        Availability::NeedsAccess => Some(copy.needs_access),
        Availability::Unsupported => Some(copy.unsupported),
        Availability::Unavailable => Some(copy.unavailable),
        Availability::Missing => Some(copy.missing),
    };
    v_flex()
        .flex_basis(px(280.))
        .flex_grow(1.)
        .min_w_0()
        .p_3()
        .gap_2()
        .border_1()
        .border_color(theme.border)
        .rounded(px(look::RADIUS_LG))
        .child(
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .font_medium()
                                .text_sm()
                                .child(email::text_with(&source.name, email)),
                        )
                        .when(source.active, |row| {
                            row.child(badge(words.accounts.in_use, theme.success, cx))
                        }),
                )
                .children(
                    email
                        .filter(|email| !source.name.contains(email))
                        .map(|address| {
                            div()
                                .overflow_hidden()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(email::masked(address))
                        }),
                )
                .children(reading.map(|reading| checked(reading, cached, now, zone, copy, cx)))
                .children(detail.map(|detail| muted(detail, cx))),
        )
        .children(reading.into_iter().flat_map(|reading| {
            usage_limits::ordered(&reading.windows)
                .into_iter()
                .map(|window| window_row(window, now, zone, cx))
        }))
}

fn checked(
    reading: &Reading,
    cached: bool,
    now: Timestamp,
    zone: &TimeZone,
    words: &UsageComparison,
    cx: &App,
) -> Div {
    let at = reading
        .checked_at
        .parse::<Timestamp>()
        .ok()
        .filter(|at| *at <= now);
    h_flex()
        .gap_2()
        .flex_wrap()
        .when(cached, |row| {
            row.child(badge(words.cached, cx.theme().muted_foreground, cx))
        })
        .child(muted(
            at.map(|at| (words.checked)(&date(at, now, zone)))
                .unwrap_or_else(|| words.check_unknown.to_owned()),
            cx,
        ))
}

fn date(at: Timestamp, now: Timestamp, zone: &TimeZone) -> String {
    let at = at.to_zoned_datetime(zone.clone());
    let now = now.to_zoned_datetime(zone.clone());
    let format = if at.year() == now.year() {
        "%m/%d %H:%M"
    } else {
        "%Y/%m/%d %H:%M"
    };
    at.strftime(format).to_string()
}

fn window_row(window: &UsageWindow, now: Timestamp, zone: &TimeZone, cx: &App) -> Div {
    let theme = cx.theme();
    let words = t(cx).comparison;
    let locale = tern_ui::text::locale(cx);
    let reset = window
        .resets_at
        .as_deref()
        .and_then(|at| at.parse::<Timestamp>().ok());
    let elapsed = reset.is_some_and(|at| at <= now);
    let used = window.used_percent;
    let (status, color) = if elapsed {
        (words.reset_passed, theme.muted_foreground)
    } else if used >= 100. {
        (words.at_limit, theme.danger)
    } else {
        match usage_limits::status(used) {
            Status::Ok => (words.below_warning, theme.muted_foreground),
            Status::Warning => (words.warning, theme.warning),
            Status::Urgent => (words.urgent, theme.danger),
        }
    };
    let label = usage_limits::label(window, locale);
    let label = match locale {
        Locale::English => label,
        Locale::Korean => label.replace(" · ", " / "),
    };
    v_flex()
        .gap_1()
        .border_t_1()
        .border_color(theme.border)
        .pt_2()
        .child(
            h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .font_medium()
                        .child(label),
                )
                .when(!elapsed, |row| row.child(usage::meter(used, px(42.), cx)))
                .child(if elapsed {
                    muted(format!("{}%", usage_limits::percent(used)), cx)
                } else {
                    usage::percent_text(used, cx).text_color(theme.foreground)
                }),
        )
        .child(
            h_flex()
                .justify_between()
                .flex_wrap()
                .gap_x_2()
                .gap_y_1()
                .child(muted(
                    reset
                        .map(|at| (words.reset)(&date(at, now, zone)))
                        .unwrap_or_else(|| words.reset_unknown.to_owned()),
                    cx,
                ))
                .child(badge(status, color, cx)),
        )
}

fn badge(label: &'static str, color: Hsla, cx: &App) -> Div {
    div()
        .flex_none()
        .px_1p5()
        .rounded(px(4.))
        .bg(color.opacity(0.12))
        .text_color(cx.theme().foreground)
        .text_xs()
        .child(label)
}
