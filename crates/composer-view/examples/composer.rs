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

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Escape, InputEvent, TextareaState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_composer::attachments::AttachError;
use tern_composer::composer_attachments::{ComposerAttachments, Staged};
use tern_composer::dispatch::{self, FollowUp};
use tern_composer_view::card::{self, Composer, Follow, SendButton, Sending};
use tern_composer_view::history::History;
use tern_composer_view::intake::{self, Intake, Preview};
use tern_composer_view::menu::{self, Menu, Scope};
use tern_composer_view::text::t;
use tern_composer_view::{attachments, field, testing};
use tern_core::command::Attempt;
use tern_protocol::attachments::Attachment;
use tern_ui::text;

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
    field: Entity<TextareaState>,
    menu: Menu,
    link_hover: Rc<Cell<bool>>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    attachments: ComposerAttachments<Preview>,
    /// Why the last file was turned away.
    attach_error: Option<SharedString>,
    /// What was sent, the oldest first, and where the user browses it.
    sent: Vec<SharedString>,
    history: History,
    /// Whether the suggested prompt was put away.
    dismissed: bool,
    placeholder: SharedString,
    stopping: bool,
    _typed: Subscription,
}

impl Example {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = field::new(window, cx);
        let typed = cx.subscribe_in(&field, window, |this, field, event, window, cx| {
            match event {
                InputEvent::PressEnter { shift: false, .. } => this.send(window, cx),
                // An attachment leaves with its chip.
                InputEvent::Change => {
                    this.history.text_changed();
                    let text = field.read(cx).value();
                    this.attachments.reconcile(&text);
                    cx.notify();
                }
                _ => {}
            }
        });
        let mut menu = Menu::new(field.clone());
        menu.set_catalog(Rc::new(|_| testing::catalog()));
        let mut example = Self {
            scene: Scene::Attachments,
            field,
            menu,
            link_hover: Rc::default(),
            bounds: Rc::default(),
            attachments: ComposerAttachments::default(),
            attach_error: None,
            sent: vec![
                "Sum the totals.".into(),
                "Now round them,\nand test it.".into(),
            ],
            history: History::default(),
            dismissed: false,
            placeholder: SharedString::default(),
            stopping: false,
            _typed: typed,
        };
        example.show(Scene::Attachments, window, cx);
        example
    }

    /// Puts the composer in `scene`, with the caret at the end of its text.
    fn show(&mut self, scene: Scene, window: &mut Window, cx: &mut Context<Self>) {
        self.scene = scene;
        self.stopping = false;
        self.dismissed = false;
        self.menu.reset();
        self.history.clear();
        self.attach_error = (scene == Scene::Attachments)
            .then(|| "scan.tiff is not an image type a provider takes".into());
        self.attachments = match scene {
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
        let end = text.len();
        self.field.update(cx, |field, cx| {
            field.set_value(text, window, cx);
            field.set_selected_range(end..end, cx);
        });
        card::Host::focus_composer(self, window, cx);
        cx.notify();
    }

    /// Keeps what the composer holds as sent, and empties it.
    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.field.read(cx).value();
        if !text.trim().is_empty() {
            self.sent.push(text);
        }
        self.history.clear();
        self.field
            .update(cx, |field, cx| field.set_value("", window, cx));
        self.attachments = ComposerAttachments::default();
        self.attach_error = None;
        cx.notify();
    }

    /// Shows the suggested prompt as the placeholder while one is offered.
    fn sync_placeholder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = if self.scene == Scene::Suggestion && !self.dismissed {
            SUGGESTION
        } else {
            t(cx).composer_placeholder
        };
        if self.placeholder != placeholder {
            self.placeholder = placeholder.into();
            self.field.update(cx, |field, cx| {
                field.set_placeholder(placeholder, window, cx)
            });
        }
    }

    fn send_button(&self, window: &Window, cx: &App) -> SendButton {
        if self.scene == Scene::Question {
            return SendButton::Question {
                previous: true,
                previous_label: "Previous",
                label: "Submit answers",
                responding: false,
                can_advance: true,
                working: true,
            };
        }
        let working = self.scene == Scene::Running;
        let sending = Sending {
            empty: self.field.read(cx).value().trim().is_empty() && self.attachments.is_empty(),
            working,
            resumes: false,
            editing: false,
            ready: !self.attachments.preparing(),
        };
        let follow = || {
            let default = FollowUp::default();
            let alternate = window.modifiers().secondary(cx);
            working.then(|| Follow {
                mode: dispatch::resolve(true, alternate, default, true),
                alternate: Some(default.alternate()),
                shortcut: None,
            })
        };
        SendButton::for_message(sending, follow, t(cx))
    }
}

impl attachments::Host for Example {
    /// The example has no image viewer.
    type Gallery = ();

    fn gallery(_: &[&Staged<Preview>]) {}

    fn viewable(tile: Stateful<Div>, _: &(), _: usize, _: &WeakEntity<Self>) -> Stateful<Div> {
        tile
    }
}

impl intake::Host for Example {
    fn field(&self) -> &Entity<TextareaState> {
        &self.field
    }

    fn attachments(&mut self) -> &mut ComposerAttachments<Preview> {
        &mut self.attachments
    }

    fn intake(&self) -> Intake {
        Intake::Open
    }

    fn clear_errors(&mut self, _: &mut Context<Self>) {
        self.attach_error = None;
    }

    fn set_attach_error(&mut self, reason: Option<SharedString>) {
        self.attach_error = reason;
    }

    /// The example keeps no drafts.
    fn put_away(&mut self, _: &str) -> Option<&mut Staged<Preview>> {
        None
    }

    fn finish_elsewhere(
        &mut self,
        _: &str,
        _: Result<Arc<Attachment>, AttachError>,
        _: Option<Preview>,
        _: &mut Context<Self>,
    ) {
    }
}

impl menu::Host for Example {
    fn menu(&self) -> &Menu {
        &self.menu
    }

    fn menu_mut(&mut self) -> &mut Menu {
        &mut self.menu
    }

    fn opens_menu(&self) -> bool {
        true
    }

    fn menu_scope(&self, _: &App) -> Scope {
        Scope {
            attached: !self.attachments.is_empty(),
            skills_in_commands: true,
            side_chat: true,
        }
    }

    /// Answers after a moment, as a server does.
    fn search_files(&mut self, query: String, cx: &mut Context<Self>) {
        cx.spawn(async move |example, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(200))
                .await;
            // The window may have closed meanwhile.
            let _ = example.update(cx, |example, cx| {
                let found = testing::files(&query);
                if example.menu.take_files(query, Ok(found)) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The example has no model menu.
    fn open_model_menu(_: &mut Window, _: &mut Context<Self>) {}

    fn arrow(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        let sent = || self.sent.clone();
        if self
            .history
            .browse(down, &self.field, &self.attachments, sent, window, cx)
        {
            cx.notify();
        }
    }
}

impl card::Host for Example {
    fn focus_composer(&self, window: &mut Window, cx: &mut App) {
        self.field.focus_handle(cx).focus(window, cx);
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        self.stopping = true;
        cx.notify();
    }

    fn previous_question(&mut self, _: &mut Window, _: &mut Context<Self>) {}

    fn advance_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show(Scene::Running, window, cx);
    }

    fn resume_queue(&mut self, _: &mut Context<Self>) {}

    fn save_queued_edit(&mut self, _: &mut Context<Self>) {}

    fn send_clicked(&mut self, _: Modifiers, window: &mut Window, cx: &mut Context<Self>) {
        self.send(window, cx);
    }

    fn continues_lists(_: &App) -> bool {
        true
    }

    fn suggestion(&self, cx: &App) -> Option<String> {
        let offered = self.scene == Scene::Suggestion && !self.dismissed;
        (offered && self.field.read(cx).value().is_empty()).then(|| SUGGESTION.to_owned())
    }

    fn dismiss_suggestion(&mut self, _: &mut Context<Self>) {
        self.dismissed = true;
    }

    fn escape_stops(&mut self, _: &Escape, _: &mut Window, cx: &mut Context<Self>) {
        cx.propagate();
    }

    fn open_link(href: &str, _: bool, _: &mut Window, cx: &mut App) {
        cx.open_url(href);
    }
}

impl Render for Example {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        menu::sync(self, window, cx);
        self.sync_placeholder(window, cx);
        let command_error = (self.scene == Scene::Question).then(|| card::Failure {
            says: t(cx).failed(Attempt::Message, "The server did not answer."),
            action: None,
        });
        let queue_notice = (self.scene == Scene::Running)
            .then(|| SharedString::from("The message you were editing was already sent."));
        let composer = Composer {
            link_hover: self.link_hover.clone(),
            somewhere: true,
            stopping: self.stopping,
            send: self.send_button(window, cx),
            attachments: &self.attachments,
            locale: text::locale(cx),
            mode: None,
            model: None,
            limit_banner: None,
            question_banner: None,
            bounds: self.bounds.clone(),
            notice: None,
            queue_notice,
            attach_error: self.attach_error.clone(),
            command_error,
        };
        let composer = card::composer(
            self,
            composer,
            // The send button previews what a modified click does.
            |column, cx| column.on_modifiers_changed(cx.listener(|_, _, _, cx| cx.notify())),
            window,
            cx,
        );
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
                intake::drop_files(this, paths, window, cx)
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
