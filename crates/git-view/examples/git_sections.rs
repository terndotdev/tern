//! The thread panel's work space and Git sections on a fake folder, under the
//! mark of its pull request as the top bar shows it, without a server or a
//! repository: `cargo run -p tern-git-view --example git_sections`.
//!
//! The Git section shows the branch, its pull request, the changes and the
//! action its status suggests. A click on the action runs it in memory: the
//! row shows a commit under way for two seconds, then what it did. With
//! `--recorded`, the thread recorded another branch than the one checked
//! out, the branch is not on its remote and nothing changed. The other rows
//! and menu items say below what the app would do.

use std::time::Duration;

use gpui_kit::component::{ActiveTheme as _, Theme, h_flex, v_flex};
use gpui_kit::*;
use tern_git::git_actions::{Progress, Summary};
use tern_git_view::pull_request_mark;
use tern_git_view::thread_panel::{
    self, ActionRow, Asks, Explain, GitPanel, Offered, Run, ShowChanges, ShowPullRequest,
    ShowStashes, StashChanges,
};
use tern_protocol::git::ActionPhase;
use tern_protocol::vcs::VcsStatus;
use tern_ui::{Sends, text};

/// The window's content: the two sections, as the card shows them.
struct Example {
    recorded: bool,
    status: VcsStatus,
    running: Option<Progress>,
    report: Option<Summary>,
    /// What the app would do for the last click.
    said: Option<SharedString>,
    _run: Option<Task<()>>,
    asks: Asks,
}

/// What a row asks for, which `act` does to the example once its click is over.
fn asks<T: 'static>(
    act: fn(&mut Example, T, &mut Context<Example>),
    window: &Window,
    cx: &Context<Example>,
) -> Sends<T> {
    Sends::new(
        cx.weak_entity(),
        window.window_handle(),
        move |ask| (act, ask),
        |this, (act, ask), _, cx| act(this, ask, cx),
    )
}

impl Example {
    fn new(recorded: bool, window: &Window, cx: &Context<Self>) -> Self {
        Self {
            recorded,
            status: tern_git::testing::status(!recorded, !recorded),
            running: None,
            report: None,
            said: None,
            _run: None,
            asks: Asks::new(
                asks(
                    |this, ShowPullRequest, cx| this.say("The app shows the pull request.", cx),
                    window,
                    cx,
                ),
                asks(
                    |this, ShowChanges, cx| this.say("The app shows the changes.", cx),
                    window,
                    cx,
                ),
                asks(Self::run, window, cx),
                asks(
                    |this, Explain(reason), cx| {
                        let said = tern_git_view::git_actions::reason_text(reason, cx);
                        this.say(said, cx);
                    },
                    window,
                    cx,
                ),
                asks(
                    |this, StashChanges, cx| this.say("The app asks for the stash's message.", cx),
                    window,
                    cx,
                ),
                asks(
                    |this, ShowStashes, cx| this.say("The app shows the stashes.", cx),
                    window,
                    cx,
                ),
            ),
        }
    }

    fn say(&mut self, said: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.said = Some(said.into());
        cx.notify();
    }

    fn open_pull_request(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.say("The app shows the pull request.", cx);
    }

    fn run(&mut self, Run { label, .. }: Run, cx: &mut Context<Self>) {
        self.said = Some(format!("Runs “{label}” in memory.").into());
        self.report = None;
        self.running = Some(Progress {
            phase: Some(ActionPhase::Commit),
            hook: None,
            output: None,
        });
        self._run = Some(cx.spawn(async |this, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let _ = this.update(cx, |this, cx| {
                this.running = None;
                this.report = Some(Summary {
                    commit: Some("4f2a9c1".into()),
                    pushed_to: Some("origin/feat/greeting".into()),
                    ..Default::default()
                });
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (workspace, machine) = thread_panel::workspace_section(
            Some("This Mac".into()),
            Some(if self.recorded {
                "/Users/me/projects/greeter".into()
            } else {
                "/Users/me/.tern/worktrees/greeter/feat-greeting".into()
            }),
            !self.recorded,
            cx,
        )
        .unwrap_or_else(|| (div().into_any_element(), String::new()));
        let action = match &self.running {
            Some(progress) => ActionRow::Running(progress),
            None => ActionRow::Offered(Offered {
                status: &self.status,
                busy: false,
                unsettled: None,
                stashes: Some(true),
                report: self.report.as_ref(),
            }),
        };
        let mark = tern_git::testing::pull_request()
            .map(|link| pull_request_mark::mark(&link, Self::open_pull_request, cx));
        let (git, standing) = thread_panel::git_section(
            GitPanel {
                branch: "feat/greeting".into(),
                recorded: self
                    .recorded
                    .then(|| "The thread worked on feat/old".to_owned()),
                status: Some(&self.status),
                pull_request: tern_git::testing::pull_request(),
                action: Some(action),
            },
            &self.asks,
            cx,
        );
        let theme = cx.theme();
        let heading = |text: String| {
            div()
                .px(px(10.))
                .pt_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        div()
            .size_full()
            .p_6()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                h_flex()
                    .pb_3()
                    .gap_2()
                    .text_sm()
                    .child("Greet the user by name")
                    .children(mark),
            )
            .child(
                v_flex()
                    .w(px(300.))
                    .p_1p5()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .child(heading(format!("Work space: {machine}")))
                    .child(workspace)
                    .child(heading(format!("Git: {standing}")))
                    .child(git),
            )
            .children(self.said.clone().map(|said| {
                div()
                    .pt_3()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(said)
            }))
    }
}

fn main() {
    let recorded = std::env::args().any(|arg| arg == "--recorded");
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(400.), px(520.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|cx| Example::new(recorded, window, cx))
            })
            .unwrap_or_else(|error| {
                eprintln!(
                    "Could not open the example window. Check your display and try again. {error}"
                );
                std::process::exit(1);
            });
            cx.activate(true);
        });
}
