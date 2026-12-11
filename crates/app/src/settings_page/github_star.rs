//! The card at the bottom of Appearance that stars tern on GitHub.
//!
//! The star is the user's, so the card asks this Mac's server, which tern runs here on the user's
//! own account, and never a server on another computer that may be someone else's. That server
//! holds tern's GitHub connection: a token, a GitHub App sign-in, or its `gh`. What the card
//! decides is in [`state`]; this draws it and runs the calls.

mod state;

use std::time::Instant;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_core::RpcError;
use tern_protocol::source_control::{STAR, STARRED, StarError, StarredInput};
use tern_ui::look::{self, Lucide};
use tokio::sync::oneshot;

use super::SettingsPage;
use crate::l10n::t;
use crate::prefs;
use crate::workspace;
use state::{Answer, Card, Problem, StarState};

/// The card's state, kept while tern runs so reopening the settings does not
/// ask GitHub again.
#[derive(Default)]
pub(super) struct GithubStar(StarState);

impl Global for GithubStar {}

/// Sets up the card's state once.
pub(super) fn init(cx: &mut App) {
    if !cx.has_global::<GithubStar>() {
        cx.set_global(GithubStar::default());
    }
}

/// Forgets what the last check found, so the card asks again the next time
/// it shows: the user went to connect GitHub.
pub(super) fn forget(cx: &mut App) {
    if cx.has_global::<GithubStar>() {
        cx.update_global::<GithubStar, _>(|star, _| star.0.forget());
    }
}

/// Asks this Mac's server whether tern is starred.
fn check(backend: tern_backend::Backend, cx: &mut App) {
    let ticket = cx.update_global::<GithubStar, _>(|star, _| star.0.begin_check());
    let reply = backend.call::<_, bool>(STARRED, StarredInput::TERN);
    cx.spawn(async move |cx| {
        let answer = Answer::from_check(reply_of(reply.await));
        cx.update(|cx| {
            cx.update_global::<GithubStar, _>(|star, _| {
                star.0.finish_check(ticket, answer, Instant::now())
            })
        });
    })
    .detach();
}

/// Stars tern through this Mac's server, from the card's button only.
fn star(cx: &mut App) {
    let Some(backend) = workspace::local_backend(cx) else {
        return;
    };
    let now = Instant::now();
    if !cx.update_global::<GithubStar, _>(|star, _| star.0.begin_star(true, now)) {
        return;
    }
    let reply = backend.call::<_, bool>(STAR, StarredInput::TERN);
    cx.spawn(async move |cx| {
        let answer = Answer::from_star(reply_of(reply.await));
        cx.update(|cx| {
            cx.update_global::<GithubStar, _>(|star, _| star.0.finish_star(answer, Instant::now()))
        });
    })
    .detach();
}

/// The server's answer, with its error read as a star error when it is one.
/// Any other failure, such as a closed connection or an older server's own
/// error, is one the card cannot name.
fn reply_of(
    reply: Result<Result<bool, RpcError>, oneshot::error::RecvError>,
) -> Result<bool, Option<StarError>> {
    match reply {
        Ok(Ok(starred)) => Ok(starred),
        Ok(Err(RpcError::Failed(error))) => Err(serde_json::from_value(error).ok()),
        Ok(Err(_)) | Err(_) => Err(None),
    }
}

/// Draws the card, and asks this Mac's server when there is no answer yet or
/// the last one has run out.
pub(super) fn card(cx: &mut Context<SettingsPage>) -> AnyElement {
    let backend = workspace::local_backend(cx);
    let reachable = backend.is_some();
    let now = Instant::now();
    if let Some(backend) = backend.filter(|_| cx.global::<GithubStar>().0.needs_check(true, now)) {
        check(backend, cx);
    }
    let shown = cx.global::<GithubStar>().0.card(reachable, now);
    let on_local = workspace::on_local_server(cx);
    let t = t(cx);
    let theme = cx.theme();

    let title = match shown {
        Card::Starred => t.github_star_starred_title,
        _ => t.github_star_title,
    };
    let line = match shown {
        Card::Checking => t.github_star_checking,
        Card::NoServer => t.github_star_no_server,
        Card::SignedOut if on_local => t.github_star_signed_out,
        Card::SignedOut => t.github_star_signed_out_elsewhere,
        Card::NotStarred | Card::Starring => t.github_star_help,
        Card::Starred => t.github_star_starred_help,
        Card::CheckFailed(problem) => problem_line(problem, false, cx),
        Card::StarFailed(problem) => problem_line(problem, true, cx),
    };
    let tone = match shown {
        Card::CheckFailed(_) | Card::StarFailed(_) => theme.danger,
        _ => theme.muted_foreground,
    };

    // Source Control shows the server on screen, so it is offered only while
    // that is this Mac's.
    let offers_source_control = on_local
        && matches!(
            shown,
            Card::SignedOut
                | Card::CheckFailed(Problem::NotAllowed)
                | Card::StarFailed(Problem::NotAllowed)
        );
    let star_button = matches!(
        shown,
        Card::NotStarred | Card::Starring | Card::SignedOut | Card::NoServer
    )
    .then(|| {
        Button::new("github-star")
            .outline()
            .small()
            .icon(Icon::new(Lucide::Star).size_3p5())
            .label(t.github_star_star)
            .loading(shown == Card::Starring)
            // Not connected leaves the button where it is, and says why
            // beside it.
            .disabled(shown != Card::NotStarred)
            .on_click(|_, _, cx| star(cx))
    });
    let retry = match shown {
        Card::CheckFailed(_) => Some(
            Button::new("github-star-retry")
                .outline()
                .small()
                .label(t.github_star_retry)
                .on_click(|_, _, cx| forget(cx)),
        ),
        Card::StarFailed(_) => Some(
            Button::new("github-star-retry")
                .outline()
                .small()
                .label(t.github_star_retry)
                .on_click(|_, _, cx| star(cx)),
        ),
        _ => None,
    };

    h_flex()
        .mt_4()
        .w_full()
        .flex_wrap()
        .gap_x_4()
        .gap_y_2()
        .rounded(px(look::RADIUS_LG))
        .border_1()
        .border_color(theme.border)
        .p_3()
        .child(
            v_flex()
                .flex_1()
                .flex_basis(px(200.))
                .min_w_0()
                .gap_0p5()
                .child(
                    h_flex()
                        .gap_1p5()
                        .text_sm()
                        .font_medium()
                        .when(shown == Card::Starred, |title| {
                            title.child(
                                Icon::new(Lucide::Check)
                                    .size_3p5()
                                    .text_color(theme.success),
                            )
                        })
                        .child(title),
                )
                .child(div().text_xs().text_color(tone).child(line)),
        )
        .child(
            h_flex()
                .flex_wrap()
                .gap_1()
                .child(
                    Button::new("dismiss-github-star-prompt")
                        .ghost()
                        .small()
                        .label(t.dismiss)
                        .on_click(|_, _, cx| prefs::dismiss_github_star_prompt(cx)),
                )
                .when(offers_source_control, |buttons| {
                    buttons.child(
                        Button::new("github-star-source-control")
                            .outline()
                            .small()
                            .label(t.github_star_open_source_control)
                            .on_click(cx.listener(|page, _, window, cx| {
                                page.show_source_control(window, cx)
                            })),
                    )
                })
                .children(retry)
                .children(star_button),
        )
        .into_any_element()
}

/// What went wrong, and what to do.
fn problem_line(problem: Problem, starring: bool, cx: &App) -> &'static str {
    let t = t(cx);
    match problem {
        Problem::Offline => t.github_star_offline,
        Problem::NotAllowed => t.github_star_not_allowed,
        Problem::RateLimited => t.github_star_rate_limited,
        Problem::Other if starring => t.github_star_star_failed,
        Problem::Other => t.github_star_check_failed,
    }
}
