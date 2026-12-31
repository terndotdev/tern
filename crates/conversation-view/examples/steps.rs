//! The steps an agent took, with no thread: `cargo run -p tern-conversation-view
//! --example steps`.
//!
//! The steps are `tern_conversation_view::testing::groups`: the turn under
//! way, a finished group open to its steps, a closed one, an edit with its
//! diff, a thought, an MCP tool call, a sign-in notice, an error with a
//! retry and a declined command. A click opens or closes a step or a group.
//! Signing in marks the server signed in at once, hiding a notice hides it
//! here, and a retry spins until the window closes, as no run starts.

use std::collections::HashSet;

use gpui_kit::component::{ActiveTheme as _, Theme, v_flex};
use gpui_kit::*;
use tern_conversation::mcp::NoticeState;
use tern_conversation_view::images::{ImageHost, Items, SentImages};
use tern_conversation_view::steps::{self, Group, Need};
use tern_conversation_view::testing;
use tern_protocol::ids::RunId;
use tern_protocol::mcp::McpSignInStartInput;
use tern_protocol::thread::McpStartupFailure;
use tern_ui::text;

/// The notices hidden, by server, as the app's settings keep them.
#[derive(Default)]
struct Hidden(HashSet<String>);

impl Global for Hidden {}

/// The window's content: the groups, and the steps open to their detail.
struct Example {
    groups: Vec<Group>,
    expanded: HashSet<SharedString>,
    sent: SentImages,
}

impl Example {
    fn new() -> Self {
        Self {
            groups: testing::groups(),
            expanded: testing::expanded(),
            sent: SentImages::default(),
        }
    }
}

/// The example's steps open no images, so there is no viewer to open.
impl ImageHost for Example {
    fn open_viewer(&mut self, _: Items, _: usize, _: &mut Window, _: &mut Context<Self>) {}

    fn open_image_menu(
        &mut self,
        _: Items,
        _: usize,
        _: bool,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
    }

    fn sent_images(&self) -> &SentImages {
        &self.sent
    }
}

impl steps::Host for Example {
    fn toggle_step(&mut self, step: SharedString, _: Need, _: usize, cx: &mut Context<Self>) {
        // There is no server to fetch from or follow: the detail is all
        // there is.
        if !self.expanded.remove(&step) {
            self.expanded.insert(step);
        }
        cx.notify();
    }

    fn toggle_group(&mut self, group: SharedString, cx: &mut Context<Self>) {
        for shown in &mut self.groups {
            if shown.id == group {
                shown.open = !shown.open;
            }
        }
        cx.notify();
    }

    fn retry_restarted_run(&mut self, run: RunId, cx: &mut Context<Self>) {
        for group in &mut self.groups {
            let mut changed = group.steps.to_vec();
            for step in &mut changed {
                if let Some(retry) = step.retry.as_mut().filter(|retry| retry.run == run) {
                    retry.pending = true;
                }
            }
            group.steps = changed.into();
        }
        cx.notify();
    }

    fn sign_in(&mut self, target: McpSignInStartInput, _: Option<String>, cx: &mut Context<Self>) {
        for group in &mut self.groups {
            let mut changed = group.steps.to_vec();
            for step in &mut changed {
                if let Some(sign_in) = step
                    .sign_in
                    .as_mut()
                    .filter(|sign_in| sign_in.target == target)
                {
                    sign_in.state = NoticeState::SignedIn;
                }
            }
            group.steps = changed.into();
        }
        cx.notify();
    }

    fn folder(&self) -> Option<SharedString> {
        None
    }

    fn text_size(_: &App) -> f32 {
        16.
    }

    fn mute_notices(server: &str, _: McpStartupFailure, cx: &mut App) {
        cx.default_global::<Hidden>().0.insert(server.to_owned());
        cx.refresh_windows();
    }

    fn switch_account(_: &SharedString, _: &RunId, _: &App) -> Option<AnyElement> {
        // The example has no Claude accounts to switch between.
        None
    }

    fn change_project_folder(&mut self, _: &mut Context<Self>) {
        println!("Change the project's folder");
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hidden = cx.try_global::<Hidden>().map(|hidden| hidden.0.clone());
        let hidden = hidden.unwrap_or_default();
        // A hidden server's notices leave, as the app leaves them out.
        for group in &mut self.groups {
            if group.steps.iter().any(|step| {
                step.mute
                    .as_ref()
                    .is_some_and(|(server, _)| hidden.contains(server.as_ref()))
            }) {
                group.steps = group
                    .steps
                    .iter()
                    .filter(|step| {
                        !step
                            .mute
                            .as_ref()
                            .is_some_and(|(server, _)| hidden.contains(server.as_ref()))
                    })
                    .cloned()
                    .collect();
            }
        }
        self.groups.retain(|group| !group.steps.is_empty());
        let view = cx.weak_entity();
        let rows = self
            .groups
            .iter()
            .enumerate()
            .map(|(row, group)| steps::render_group(row, group, &self.expanded, &view, cx));
        v_flex()
            .id("steps")
            .size_full()
            .p_4()
            .gap_2()
            .overflow_y_scroll()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .children(rows)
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
                    size(px(760.), px(820.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                tern_ui::surfaces::apply_backdrop(cx);
                cx.new(|_| Example::new())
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
