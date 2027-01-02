//! The composer with no server:
//! `cargo run -p tern-composer-view --example composer`. The buttons along
//! the top put it in each of its states: attachments in each of theirs,
//! images only, the `@` menu with files, the `/` menu with commands, a
//! prompt suggested, a question waiting, and a run under way. The rest is as
//! in the app: typing `@`, `/` or `$` opens the menu and the keys work it,
//! Shift+Enter goes on with a Markdown list, Right Arrow and Escape take and
//! put away the suggestion, holding ⌘ (Ctrl on Linux) flips what a message
//! does during a run, Up and Down browse what was sent, and the + button,
//! Cmd-V of copied files or an image, and files dropped on the window attach
//! them.

use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_composer::composer_attachments::ComposerAttachments;
use tern_composer::dispatch::UnderWay;
use tern_composer::drafts::Draft;
use tern_composer::shown::{Question, Shown};
use tern_composer_view::card::{Failure, Parts};
use tern_composer_view::composer::{Ask, Composer};
use tern_composer_view::text::t;
use tern_composer_view::{attachments, intake, testing};
use tern_core::command::Attempt;
use tern_protocol::ids::{RunId, RuntimeRequestId};
use tern_protocol::thread::PromptSuggestion;
use tern_ui::{Sends, text};

/// The prompt the provider suggests in its scene.
const SUGGESTION: &str = "Now add tests for the totals.";

/// The composer's state the buttons put it in.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scene {
    Attachments,
    Images,
    Files,
    Commands,
    Suggestion,
    Question,
    Running,
}

impl Scene {
    const ALL: [(Scene, &str); 7] = [
        (Scene::Attachments, "Attachments"),
        (Scene::Images, "Images"),
        (Scene::Files, "@ menu"),
        (Scene::Commands, "/ menu"),
        (Scene::Suggestion, "Suggestion"),
        (Scene::Question, "Question"),
        (Scene::Running, "Running"),
    ];
}

/// The window's content: the scene buttons and the composer.
struct Example {
    scene: Scene,
    composer: Entity<Composer>,
    /// What the composer goes by, as a thread would say it.
    shown: Shown,
    /// What was sent, the oldest first.
    sent: Vec<SharedString>,
}

impl Example {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let composer = cx.new(|cx| Composer::new(testing::USES, window, cx));
        cx.observe(&composer, |_, _, cx| cx.notify()).detach();
        let to = cx.weak_entity();
        let asks = Sends::new(to.clone(), window.window_handle(), |ask| ask, Self::asked);
        composer.update(cx, |composer, cx| {
            composer.offer_commands(testing::catalog(), cx);
            composer.browse_sent(move |cx| {
                let example = to.upgrade();
                example.map_or_else(Vec::new, |example| example.read(cx).sent.clone())
            });
            composer.turn(true, asks, cx);
        });
        let mut example = Self {
            scene: Scene::Attachments,
            composer,
            shown: Shown::nothing(),
            sent: vec![
                "Sum the totals.".into(),
                "Now round them,\nand test it.".into(),
            ],
        };
        example.show(Scene::Attachments, window, cx);
        example
    }

    /// Puts the composer in `scene`, with the caret at the end of its text.
    fn show(&mut self, scene: Scene, window: &mut Window, cx: &mut Context<Self>) {
        self.scene = scene;
        let nothing = Shown {
            side_chats: true,
            folder: Some("/project".into()),
            ..Shown::nothing()
        };
        self.shown = match scene {
            Scene::Attachments | Scene::Images | Scene::Files | Scene::Commands => nothing,
            Scene::Suggestion => Shown {
                suggestion: Some(PromptSuggestion {
                    run_id: RunId("run".into()),
                    text: SUGGESTION.into(),
                }),
                ..nothing
            },
            Scene::Question => Shown {
                working: true,
                question: Some(Question {
                    key: (RuntimeRequestId("request".into()), 1),
                    has_previous: true,
                    takes_files: true,
                    responding: false,
                    moves_on: true,
                    moves_on_with_files: true,
                }),
                ..nothing
            },
            Scene::Running => Shown {
                working: true,
                under_way: Some(UnderWay { can_steer: true }),
                ..nothing
            },
        };
        let attachments = match scene {
            Scene::Attachments => testing::attachments(),
            Scene::Images => testing::images(),
            _ => ComposerAttachments::default(),
        };
        let text = match scene {
            Scene::Attachments => "Here is what I have so far, see https://example.com/notes.",
            Scene::Images | Scene::Suggestion | Scene::Question => "",
            Scene::Files => "@",
            Scene::Commands => "/",
            Scene::Running => "And bump the version.",
        };
        self.composer.update(cx, |composer, cx| {
            composer.leave(cx);
            let draft = Draft {
                text: text.into(),
                attachments: attachments.into_items(),
            };
            composer.hold(draft, cx);
            composer.settle(window, cx);
            composer.go_to_end(cx);
            composer.focus(window, cx);
        });
        self.tell(cx);
    }

    /// Gives the composer what it goes by now.
    fn tell(&self, cx: &mut Context<Self>) {
        let shown = self.shown.clone();
        self.composer
            .update(cx, |composer, cx| composer.show(shown, cx));
        cx.notify();
    }

    /// Does what the composer asks, as a thread would.
    fn asked(&mut self, ask: Ask, window: &mut Window, cx: &mut Context<Self>) {
        match ask {
            // What it holds is kept as sent, and it is empty.
            Ask::Send { .. } => {
                let text = self.composer.read(cx).text(cx);
                if !text.trim().is_empty() {
                    self.sent.push(text.into());
                }
                self.composer.update(cx, |composer, cx| {
                    composer.compose(Some(String::new()), Some(Vec::new()), cx)
                });
            }
            Ask::Stop => {
                self.shown.stopping = true;
                self.tell(cx);
            }
            Ask::Dismiss(_) => {
                self.shown.suggestion = None;
                self.tell(cx);
            }
            Ask::Leave { .. } => self.show(Scene::Running, window, cx),
            // It answers after a moment, as a server does.
            Ask::Search { folder, query } => {
                let composer = self.composer.clone();
                cx.spawn(async move |_, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(200))
                        .await;
                    composer.update(cx, |composer, cx| {
                        let found = testing::files(&query);
                        composer.take_files(&folder, query, Ok(found), cx);
                    });
                })
                .detach();
            }
            Ask::Pick => {
                let paths = intake::ask_for_files(cx);
                let composer = self.composer.clone();
                cx.spawn_in(window, async move |_, cx| {
                    let Some(paths) = paths.await else {
                        return;
                    };
                    let _ = composer.update_in(cx, |composer, window, cx| {
                        composer.attach_picked(paths, window, cx);
                    });
                })
                .detach();
            }
            Ask::OpenLink { href, .. } => cx.open_url(&href),
            // The example has no queue, no answers and no drafts.
            Ask::Resume
            | Ask::Attach
            | Ask::Type { .. }
            | Ask::BringBack { .. }
            | Ask::FileRead { .. }
            | Ask::TakeDraft => {}
        }
    }
}

impl Render for Example {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let asks = self.scene == Scene::Question;
        let parts = Parts {
            question: asks.then_some(testing::QUESTION_WORDS),
            failure: asks.then(|| Failure {
                says: t(cx).failed(Attempt::Message, "The server did not answer."),
                action: None,
            }),
            queue_notice: (self.scene == Scene::Running)
                .then(|| SharedString::from("The message you were editing was already sent.")),
            ..testing::no_parts()
        };
        let composer = self.composer.clone();
        let composer = composer.update(cx, |composer, cx| {
            composer.render(parts, |column| column, window, cx)
        });
        let buttons = Scene::ALL.map(|(scene, label)| {
            Button::new(label)
                .small()
                .label(label)
                .when(scene == self.scene, |this| this.primary())
                .when(scene != self.scene, |this| this.ghost())
                .on_click(cx.listener(move |this, _, window, cx| this.show(scene, window, cx)))
        });
        v_flex()
            .size_full()
            .p_4()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .group(attachments::drop_group())
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.composer
                    .update(cx, |composer, cx| composer.drop_files(paths, window, cx));
            }))
            .child(h_flex().gap_1().flex_wrap().children(buttons))
            .child(div().flex_1())
            .child(composer)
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
                    size(px(720.), px(620.)),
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
