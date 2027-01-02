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
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::{ActiveTheme as _, Theme, v_flex};
use gpui_kit::*;
use tern_conversation::mcp::NoticeState;
use tern_conversation_view::conversation::Ask;
use tern_conversation_view::rows::{RowAsk, RowContext};
use tern_conversation_view::steps::{self, Group, Step};
use tern_conversation_view::{Uses, testing};
use tern_ui::{Sends, text};

/// The notices hidden, by server, as the app's settings keep them.
#[derive(Default)]
struct Hidden(HashSet<String>);

impl Global for Hidden {}

/// The window's content: the groups, and what they are drawn with.
struct Example {
    groups: Vec<Group>,
    context: RowContext,
}

impl Example {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let asks = Sends::new(
            cx.weak_entity(),
            window.window_handle(),
            |ask| ask,
            Self::take,
        );
        let uses = Uses {
            mute_notices: |server, _, cx| {
                cx.default_global::<Hidden>().0.insert(server.to_owned());
                cx.refresh_windows();
            },
            ..testing::uses()
        };
        Self {
            groups: testing::groups(),
            context: RowContext {
                uses: Arc::new(uses),
                expanded: Rc::new(testing::expanded()),
                ..testing::row_context(asks)
            },
        }
    }

    fn take(&mut self, ask: RowAsk, _: &mut Window, cx: &mut Context<Self>) {
        match ask {
            // There is no server to fetch from or follow: the detail is all
            // there is.
            RowAsk::Toggle { id, .. } => {
                let expanded = Rc::make_mut(&mut self.context.expanded);
                if !expanded.remove(id.as_ref()) {
                    expanded.insert(id.to_string());
                }
            }
            RowAsk::ToggleGroup(group) => {
                for shown in self.groups.iter_mut().filter(|shown| shown.id == group) {
                    shown.open = !shown.open;
                }
            }
            RowAsk::Retry(run) => self.change_steps(|step| {
                if let Some(retry) = step.retry.as_mut().filter(|retry| retry.run == run) {
                    retry.pending = true;
                }
            }),
            RowAsk::Window(Ask::McpSignIn(target, _)) => self.change_steps(|step| {
                let sign_in = step.sign_in.as_mut();
                if let Some(sign_in) = sign_in.filter(|sign_in| sign_in.target == target) {
                    sign_in.state = NoticeState::SignedIn;
                }
            }),
            RowAsk::Window(ask) => testing::tell(&ask),
            _ => {}
        }
        cx.notify();
    }

    fn change_steps(&mut self, change: impl Fn(&mut Step)) {
        for group in &mut self.groups {
            let mut changed = group.steps.to_vec();
            changed.iter_mut().for_each(&change);
            group.steps = changed.into();
        }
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
        let rows = self.groups.iter().enumerate();
        let rows = rows.map(|(row, group)| steps::render_group(row, group, &self.context, cx));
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
