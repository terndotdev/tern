//! The read-only comparison of saved Claude accounts and agent instances,
//! under the Usage page's limits tab, its windows drawn as the thread panel
//! draws them.

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::{Timestamp, tz::TimeZone};
use tern_l10n::Locale;
use tern_protocol::usage_limits::UsageWindow;
use tern_providers::provider_settings::Service;
use tern_providers::usage_comparison::{Availability, Reading, Source};
use tern_providers::usage_limits;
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
            // The names the page's agent picker and pools use.
            let label = match service {
                Service::Claude => "Claude Code",
                Service::Codex => "Codex",
                Service::Google => "Antigravity",
            };
            Some(
                v_flex()
                    .gap_3()
                    .child(
                        h_flex()
                            .gap_2()
                            .text_sm()
                            .font_medium()
                            .text_color(cx.theme().foreground)
                            .child(usage::provider_icon(Some(service.driver()), 16., cx))
                            .child(label),
                    )
                    .child(h_flex().items_stretch().flex_wrap().gap_3().children(
                        cards.enumerate().map(|(index, source)| {
                            // Accounts share window ids, so each card
                            // keeps its windows' hover text apart.
                            card(source, now, &zone, cx).id(ElementId::Name(
                                format!("usage-comparison-{}-{index}", service.driver()).into(),
                            ))
                        }),
                    )),
            )
        });
    v_flex()
        .gap_8()
        .child(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .font_medium()
                        .text_color(cx.theme().foreground)
                        .child(words.title),
                )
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
        .py_1p5()
        .gap_1()
        .border_1()
        .border_color(theme.border.opacity(0.6))
        .rounded(px(look::RADIUS_LG))
        .child(
            v_flex()
                .px(px(10.))
                .pb_1()
                .gap_0p5()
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
                                .text_color(theme.foreground)
                                .child(email::text_with(&source.name, email)),
                        )
                        .when(source.active, |row| {
                            row.child(
                                div()
                                    .flex_none()
                                    .text_xs()
                                    .text_color(theme.success)
                                    .child(words.accounts.in_use),
                            )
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
                .map(|window| window_line(window, cx))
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
        .when(cached, |row| row.child(muted(words.cached, cx)))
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

/// A window's line, the thread panel's own.
fn window_line(window: &UsageWindow, cx: &App) -> Div {
    let locale = tern_ui::text::locale(cx);
    let label = usage_limits::label(window, locale);
    let label = match locale {
        Locale::English => label,
        Locale::Korean => label.replace(" · ", " / "),
    };
    h_flex()
        .min_h(px(26.))
        .px(px(10.))
        .child(div().flex_1().min_w_0().child(usage::window_row(
            window,
            label,
            usage::PaceMark::Explained,
            locale,
            cx,
        )))
}
