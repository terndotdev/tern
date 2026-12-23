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
use tern_git::git_actions::{Progress, Reason, Summary};
use tern_git_view::pull_request_mark;
use tern_git_view::thread_panel::{self, ActionRow, GitSection, Host};
use tern_protocol::git::{ActionPhase, StackedAction};
use tern_protocol::vcs::VcsStatus;
use tern_ui::text;

/// The window's content: the two sections, as the card shows them.
struct Example {
    recorded: bool,
    status: VcsStatus,
    running: Option<Progress>,
    report: Option<Summary>,
    /// What the app would do for the last click.
    said: Option<SharedString>,
    _run: Option<Task<()>>,
}

impl Example {
    fn new(recorded: bool) -> Self {
        Self {
            recorded,
            status: tern_git::testing::status(!recorded, !recorded),
            running: None,
            report: None,
            said: None,
            _run: None,
        }
    }

    fn say(&mut self, said: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.said = Some(said.into());
        cx.notify();
    }
}

impl Host for Example {
    fn show_pull_request(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.say("The app shows the pull request.", cx);
    }

    fn show_changes(&mut self, cx: &mut Context<Self>) {
        self.say("The app shows the changes.", cx);
    }

    fn start_git_action(
        &mut self,
        _: StackedAction,
        label: &'static str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    fn git_click_unsettled(&mut self, _: Reason, cx: &mut Context<Self>) {
        self.say("The app reads the status again.", cx);
    }

    fn show_git_notice(&mut self, notice: Option<SharedString>, cx: &mut Context<Self>) {
        self.said = notice;
        cx.notify();
    }

    fn stash_changes(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.say("The app asks for the stash's message.", cx);
    }

    fn show_stashes(&mut self, cx: &mut Context<Self>) {
        self.say("The app shows the stashes.", cx);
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
        let actions = match &self.running {
            Some(progress) => thread_panel::running_action_row(progress, cx),
            None => thread_panel::action_row(
                ActionRow {
                    status: &self.status,
                    busy: false,
                    unsettled: None,
                    stashes: Some(true),
                    report: self.report.as_ref(),
                },
                cx,
            ),
        };
        let mark = tern_git::testing::pull_request()
            .map(|link| pull_request_mark::mark(&link, Self::show_pull_request, cx));
        let status = self.status.clone();
        let (git, standing) = thread_panel::git_section(
            GitSection {
                branch: "feat/greeting".into(),
                recorded: self
                    .recorded
                    .then(|| "The thread worked on feat/old".to_owned()),
                status: Some(&status),
                pull_request: tern_git::testing::pull_request(),
                actions: Some(actions),
            },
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
                cx.new(|_| Example::new(recorded))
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
