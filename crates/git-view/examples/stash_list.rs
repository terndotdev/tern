//! The Source Control tab on a fake folder's stashes, without a server or a
//! repository: `cargo run -p tern-git-view --example stash_list`.
//!
//! The tab lists three stashes and offers to stash the working changes.
//! Stashing, applying, popping and dropping change the list in memory only,
//! and say how they went as the app does. Choosing the `git` CLI does
//! nothing, as there is no settings page to ask from.

use std::rc::Rc;

use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::*;
use jiff::Timestamp;
use tern_git::stash::{self, Action, Done, Failure, Op, Stash};
use tern_git_view::stash as git_stash;
use tern_git_view::stash_list::{
    self, Act, Asks, ChooseGit, Refresh, ShowChanges, StashChanges, Tab,
};
use tern_protocol::vcs::VcsStatus;
use tern_ui::{Sends, text};

/// The folder the fake stashes are of.
const FOLDER: &str = "/Users/me/projects/greeter";

/// The window's content: the tab, as wide as the panel shows it, over the
/// fake folder.
struct Example {
    /// The folder's state: a repository with working changes to stash.
    status: VcsStatus,
    list: Result<Vec<Stash>, String>,
    report: Option<(String, Op, Result<Done, Failure>)>,
    /// The stash picked to show, as the Changes tab would.
    shown: Option<String>,
    asks: Asks,
}

/// What a control asks for, which `act` does to the example once its click is over.
fn asks<T: 'static>(
    act: fn(&mut Example, T, &mut Window, &mut Context<Example>),
    window: &Window,
    cx: &Context<Example>,
) -> Sends<T> {
    Sends::new(
        cx.weak_entity(),
        window.window_handle(),
        move |ask| (act, ask),
        |this, (act, ask), window, cx| {
            act(this, ask, window, cx);
            cx.notify();
        },
    )
}

impl Example {
    fn new(window: &Window, cx: &Context<Self>) -> Self {
        Self {
            status: VcsStatus {
                is_repo: true,
                has_working_tree_changes: true,
                ..VcsStatus::default()
            },
            list: Ok(tern_git::testing::stashes(Timestamp::now())),
            report: None,
            shown: None,
            asks: Asks::new(
                asks(
                    |_, StashChanges, window, cx| git_stash::ask(Self::runner(cx), window, cx),
                    window,
                    cx,
                ),
                asks(|this, Refresh, _, _| this.report = None, window, cx),
                asks(
                    |this, ShowChanges(picked), _, _| this.shown = Some(picked.oid),
                    window,
                    cx,
                ),
                asks(Self::act, window, cx),
                asks(|_, ChooseGit, _, _| {}, window, cx),
            ),
        }
    }

    /// Runs `op` on the list in memory, as `git` would on the folder.
    fn run(&mut self, op: Op, cx: &mut Context<Self>) {
        let Ok(list) = &mut self.list else {
            return;
        };
        let result = match &op {
            Op::Push { message, .. } => {
                let untitled = message.trim().is_empty();
                list.insert(
                    0,
                    Stash {
                        index: 0,
                        oid: format!("{:040x}", list.len() + 1),
                        branch: Some("main".into()),
                        message: if untitled {
                            "Initial commit".into()
                        } else {
                            message.trim().to_owned()
                        },
                        untitled,
                        created: Some(Timestamp::now()),
                    },
                );
                Ok(Done::Stashed)
            }
            Op::Entry(action, oid) => match list.iter().position(|entry| &entry.oid == oid) {
                None => Err(Failure::Gone),
                Some(at) => match action {
                    Action::Apply => Ok(Done::Applied),
                    Action::Pop | Action::Drop => {
                        list.remove(at);
                        if self.shown.as_ref() == Some(oid) {
                            self.shown = None;
                        }
                        Ok(if *action == Action::Pop {
                            Done::Popped
                        } else {
                            Done::Dropped
                        })
                    }
                },
            },
        };
        for (index, entry) in list.iter_mut().enumerate() {
            entry.index = index;
        }
        self.report = Some((FOLDER.to_owned(), op, result));
        cx.notify();
    }

    /// What a dialog runs: the command, on the example.
    fn runner(cx: &mut Context<Self>) -> git_stash::Run {
        let example = cx.weak_entity();
        Rc::new(move |op, cx| {
            let _ = example.update(cx, |this, cx| this.run(op, cx));
        })
    }

    fn act(&mut self, Act { action, stash }: Act, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            Action::Drop => git_stash::confirm_drop(&stash, Self::runner(cx), window, cx),
            Action::Apply | Action::Pop => self.run(Op::Entry(action, stash.oid), cx),
        }
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = Tab {
            context: stash::Context {
                local: true,
                git_found: true,
                status: Some(&self.status),
                unsettled: None,
                busy: false,
            },
            folder: Some(FOLDER),
            list: Some(&self.list),
            reading: false,
            running: None,
            report: self.report.as_ref(),
            shown: self.shown.clone(),
        };
        let tab = stash_list::render(&tab, &self.asks, cx);
        div()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(tab)
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(440.), px(560.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|cx| Example::new(window, cx))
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
