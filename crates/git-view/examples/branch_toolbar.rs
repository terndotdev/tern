//! The line under the composer where a new thread picks its workspace and
//! branch, on a fake project's branches, without a server or a repository:
//! `cargo run -p tern-git-view --example branch_toolbar`.
//!
//! The workspace picker offers the project's folder, a new worktree and
//! the worktree of the project's latest thread. The branch picker lists the
//! fake branches, filters them as you type and offers to create the branch
//! typed. Picking or creating a branch changes the choice in memory only,
//! as if the checkout had succeeded. With `--loading`, the branches are
//! never read, so the picker shows its skeleton.

use std::rc::Rc;

use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::*;
use tern_git::branches::{self, Choice, PreviousWorktree};
use tern_git::draft::Draft;
use tern_git_view::branch_toolbar::{Asks, BranchToolbar, Create, Pick, ReadBranches, Work};
use tern_protocol::vcs::VcsRef;
use tern_ui::{Sends, text};

/// The folder of the fake project.
const PROJECT: &str = "/Users/me/projects/greeter";

/// The window's content: the line, at the bottom as under the composer,
/// over the fake project.
struct Example {
    draft: Draft,
    line: Entity<BranchToolbar>,
    asks: Asks,
}

/// What the line asks for, which `act` does to the example once its click is over.
fn asks<T: 'static>(act: fn(&mut Example, T), window: &Window, cx: &Context<Example>) -> Sends<T> {
    Sends::new(
        cx.weak_entity(),
        window.window_handle(),
        move |ask| (act, ask),
        |this, (act, ask), _, cx| {
            act(this, ask);
            this.show(cx);
        },
    )
}

impl Example {
    fn new(loading: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut draft = Draft::default();
        draft.start_read(PROJECT.into());
        if !loading {
            draft.finish_read(Ok(tern_git::testing::branches()));
        }
        let this = Self {
            draft,
            line: cx.new(|cx| BranchToolbar::new(Rc::new(|_, _, _| {}), window, cx)),
            asks: Asks::new(
                asks(|this, Work(choice)| this.work(choice), window, cx),
                asks(|_, ReadBranches| {}, window, cx),
                asks(|this, Pick(picked)| this.pick(&picked), window, cx),
                asks(|this, Create(name)| this.create(name), window, cx),
            ),
        };
        this.show(cx);
        this
    }

    fn show(&self, cx: &mut Context<Self>) {
        let path = "/Users/me/.tern/worktrees/greeter/release-notes";
        let previous = (self.draft.worktree() != Some(path)).then(|| PreviousWorktree {
            worktree_path: path.into(),
        });
        let toolbar = self.draft.toolbar(previous, self.draft.refs().is_none());
        let shown = Some((toolbar, self.asks.clone()));
        self.line.update(cx, |line, cx| line.show(shown, cx));
    }

    fn work(&mut self, choice: Choice) {
        self.draft.choose(choice);
    }

    fn pick(&mut self, picked: &VcsRef) {
        let choice = match branches::pick(self.draft.choice(), PROJECT, picked) {
            branches::Pick::Choose(choice) => choice,
            branches::Pick::Checkout {
                local_name,
                workspace,
                ..
            } => Choice {
                workspace,
                branch: Some(local_name),
            },
        };
        self.work(choice);
    }

    fn create(&mut self, name: String) {
        let mut refs = self.draft.refs().cloned().unwrap_or_default();
        refs.refs.push(VcsRef {
            name: name.clone(),
            is_remote: false,
            remote_name: None,
            current: false,
            is_default: false,
            worktree_path: None,
        });
        self.draft.finish_read(Ok(refs));
        self.work(Choice {
            workspace: self.draft.choice().workspace.clone(),
            branch: Some(name),
        });
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_end()
            .pt_4()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.line.clone())
    }
}

fn main() {
    let loading = std::env::args().any(|arg| arg == "--loading");
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(520.), px(440.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|cx| Example::new(loading, window, cx))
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
