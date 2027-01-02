//! The card at the bottom of Appearance that stars tern on GitHub.
//!
//! The star is the user's, so the card asks this Mac's server, which tern runs here on the user's
//! own account, and never a server on another computer that may be someone else's. That server
//! holds tern's GitHub connection: a token, a GitHub App sign-in, or its `gh`. What the card
//! decides is in [`tern_git::github_star`]; this draws it and runs the calls.

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::button::Button;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_backend::Backend;
use tern_git::github_star::{Answer, Card, Problem, StarState, reply_of};
use tern_protocol::source_control::{STAR, STARRED, StarredInput};
use tern_ui::look::{self, Lucide};

use crate::text::t;

/// How often the card looks for this Mac's server while it waits for it.
const LOOK_AGAIN: Duration = Duration::from_secs(5);

/// This Mac's server, as the card goes by it.
pub struct LocalServer {
    /// While it is connected.
    pub backend: Option<Backend>,
    /// Whether it is the server on screen.
    pub on_screen: bool,
}

type Host = Rc<dyn Fn(&App) -> LocalServer>;

/// The card asks for the source control settings, where GitHub is connected.
pub struct OpenSourceControl;

/// The card. What it knows is kept while tern runs, apart from it.
pub struct StarCard {
    host: Host,
    /// Looks again now and then while the card waits for this Mac's server.
    watch: Option<Task<()>>,
    _star: Subscription,
}

impl EventEmitter<OpenSourceControl> for StarCard {}

/// The card's state, kept while tern runs so reopening the settings does not
/// ask GitHub again.
#[derive(Default)]
struct GithubStar(StarState);

impl Global for GithubStar {}

/// Forgets what the last check found, so the card asks again the next time
/// it shows: the user went to connect GitHub.
pub fn forget(cx: &mut App) {
    if cx.has_global::<GithubStar>() {
        cx.update_global::<GithubStar, _>(|star, _| star.0.forget());
    }
}

/// Asks this Mac's server whether tern is starred.
fn check(backend: Backend, cx: &mut App) {
    let ticket = cx.update_global::<GithubStar, _>(|star, _| star.0.begin_check());
    let reply = backend.call::<_, bool>(STARRED, StarredInput::TERN);
    cx.spawn(async move |cx| {
        let answer = Answer::from_check(reply_of(reply.await.ok()));
        cx.update(|cx| {
            cx.update_global::<GithubStar, _>(|star, _| {
                star.0.finish_check(ticket, answer, Instant::now())
            })
        });
    })
    .detach();
}

/// Stars tern through this Mac's server, from the card's button only.
fn star(host: &Host, cx: &mut App) {
    let Some(backend) = host(cx).backend else {
        return;
    };
    let now = Instant::now();
    if !cx.update_global::<GithubStar, _>(|star, _| star.0.begin_star(true, now)) {
        return;
    }
    let reply = backend.call::<_, bool>(STAR, StarredInput::TERN);
    cx.spawn(async move |cx| {
        let answer = Answer::from_star(reply_of(reply.await.ok()));
        cx.update(|cx| {
            cx.update_global::<GithubStar, _>(|star, _| star.0.finish_star(answer, Instant::now()))
        });
    })
    .detach();
}

impl StarCard {
    /// `host` says how this Mac's server is by now.
    pub fn new(host: impl Fn(&App) -> LocalServer + 'static, cx: &mut Context<Self>) -> Self {
        if !cx.has_global::<GithubStar>() {
            cx.set_global(GithubStar::default());
        }
        Self {
            host: Rc::new(host),
            watch: None,
            _star: cx.observe_global::<GithubStar>(|_, cx| cx.notify()),
        }
    }

    /// While the card shows without this Mac's server, draws it again every
    /// few seconds, so it finds the server once it is connected: nothing
    /// tells the card when another server's connection changes. A card that
    /// no longer shows is not drawn, so it stops looking.
    fn watch_for_server(&mut self, waiting: bool, cx: &mut Context<Self>) {
        if !waiting {
            self.watch = None;
        } else if self.watch.is_none() {
            self.watch = Some(cx.spawn(async |card, cx| {
                cx.background_executor().timer(LOOK_AGAIN).await;
                let _ = card.update(cx, |card, cx| {
                    card.watch = None;
                    cx.notify();
                });
            }));
        }
    }
}

impl Render for StarCard {
    /// Draws the card, and asks this Mac's server when there is no answer
    /// yet or the last one has run out.
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let local = (self.host)(cx);
        self.watch_for_server(local.backend.is_none(), cx);
        card(&self.host, local, cx)
    }
}

fn card(host: &Host, local: LocalServer, cx: &mut Context<StarCard>) -> Div {
    let LocalServer {
        backend,
        on_screen: on_local,
    } = local;
    let reachable = backend.is_some();
    let now = Instant::now();
    if let Some(backend) = backend.filter(|_| cx.global::<GithubStar>().0.needs_check(true, now)) {
        check(backend, cx);
    }
    let shown = cx.global::<GithubStar>().0.card(reachable, now);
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
            .on_click({
                let host = host.clone();
                move |_, _, cx| star(&host, cx)
            })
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
                .on_click({
                    let host = host.clone();
                    move |_, _, cx| star(&host, cx)
                }),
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
                .when(offers_source_control, |buttons| {
                    buttons.child(
                        Button::new("github-star-source-control")
                            .outline()
                            .small()
                            .label(t.github_star_open_source_control)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(OpenSourceControl))),
                    )
                })
                .children(retry)
                .children(star_button),
        )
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
