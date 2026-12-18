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

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::*;
use tern_git::branches::{self, Choice, Pick, PreviousWorktree, Refs, Workspace as Place};
use tern_git_view::branch_toolbar::{self, Host, Toolbar};
use tern_protocol::vcs::VcsRef;
use tern_ui::text;

/// The folder of the fake project.
const PROJECT: &str = "/Users/me/projects/greeter";

/// The window's content: the line, at the bottom as under the composer,
/// over the fake project.
struct Example {
    choice: Choice,
    /// The branches, or none while they are read.
    refs: Option<Refs>,
    branch_open: bool,
    query: Entity<InputState>,
    workspace_focus: FocusHandle,
    _query_events: Subscription,
}

impl Example {
    fn new(loading: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let placeholder = tern_git_view::text::t(cx).search_branches;
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let query_events = cx.subscribe(&query, |_, _, event, cx| {
            if let InputEvent::Change = event {
                cx.notify();
            }
        });
        Self {
            choice: Choice::default(),
            refs: (!loading).then(tern_git::testing::branches),
            branch_open: false,
            query,
            workspace_focus: cx.focus_handle(),
            _query_events: query_events,
        }
    }
}

impl Host for Example {
    fn branch_toolbar(&self, _: &App) -> Toolbar<'_> {
        Toolbar {
            choice: &self.choice,
            previous: Some(PreviousWorktree {
                worktree_path: "/Users/me/.tern/worktrees/greeter/release-notes".into(),
            })
            .filter(|previous| {
                self.choice.workspace != Place::Worktree(previous.worktree_path.clone())
            }),
            refs: self.refs.as_ref(),
            first_read: self.refs.is_none(),
            reading: self.refs.is_none(),
            error: None,
            checking_out: false,
            branch_open: self.branch_open,
            query: &self.query,
            workspace_focus: &self.workspace_focus,
        }
    }

    fn choose_workspace(&mut self, choice: Choice, cx: &mut Context<Self>) {
        self.choice = choice;
        cx.notify();
    }

    fn workspace_picker_opened(
        _: &WeakEntity<Self>,
    ) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
        |_, _, _| {}
    }

    fn open_branch_picker(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.branch_open = open;
        if open {
            self.query
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        cx.notify();
    }

    fn choose_branch(&mut self, picked: VcsRef, window: &mut Window, cx: &mut Context<Self>) {
        self.open_branch_picker(false, window, cx);
        self.choice = match branches::pick(&self.choice, PROJECT, &picked) {
            Pick::Choose(choice) => choice,
            Pick::Checkout {
                local_name,
                workspace,
                ..
            } => Choice {
                workspace,
                branch: Some(local_name),
            },
        };
        cx.notify();
    }

    fn create_branch_named(&mut self, name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.open_branch_picker(false, window, cx);
        if let Some(refs) = &mut self.refs {
            refs.refs.push(VcsRef {
                name: name.clone(),
                is_remote: false,
                remote_name: None,
                current: false,
                is_default: false,
                worktree_path: None,
            });
        }
        self.choice.branch = Some(name);
        cx.notify();
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let line = branch_toolbar::render(self, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .justify_end()
            .pt_4()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(line)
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
