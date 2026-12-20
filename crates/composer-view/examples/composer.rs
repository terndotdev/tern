//! The composer with no server:
//! `cargo run -p tern-composer-view --example composer`. The buttons along
//! the top put it in each of its states: attachments in each of theirs,
//! images only, the `@` menu with files, the `/` menu with commands, a
//! question waiting, and a run under way. Cmd-V of copied files or an image
//! attaches them, as the composer does.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Enter, Escape, Textarea, TextareaState};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Theme, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_composer::composer_attachments::{ComposerAttachments, Staged};
use tern_composer::composer_menu::{Trigger, TriggerKind};
use tern_composer_view::card::{self, Composer, SendButton};
use tern_composer_view::intake::{self, Preview, Source};
use tern_composer_view::menu::{self, Row};
use tern_composer_view::{attachments, chips, links, testing};
use tern_core::command::Attempt;
use tern_ui::look::Lucide;
use tern_ui::text;

/// The composer's state the buttons put it in.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Scene {
    Attachments,
    Images,
    Files,
    Commands,
    Question,
    Running,
}

impl Scene {
    const ALL: [(Scene, &str); 6] = [
        (Scene::Attachments, "Attachments"),
        (Scene::Images, "Images"),
        (Scene::Files, "@ menu"),
        (Scene::Commands, "/ menu"),
        (Scene::Question, "Question"),
        (Scene::Running, "Running"),
    ];
}

/// The window's content: the scene buttons and the composer.
struct Example {
    scene: Scene,
    field: Entity<TextareaState>,
    link_hover: Rc<Cell<bool>>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    attachments: ComposerAttachments<Preview>,
    scroll: ScrollHandle,
    stopping: bool,
}

impl Example {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 10));
        let mut example = Self {
            scene: Scene::Attachments,
            field,
            link_hover: Rc::default(),
            bounds: Rc::default(),
            attachments: ComposerAttachments::default(),
            scroll: ScrollHandle::new(),
            stopping: false,
        };
        example.show(Scene::Attachments, window, cx);
        example
    }

    /// Puts the composer in `scene`.
    fn show(&mut self, scene: Scene, window: &mut Window, cx: &mut Context<Self>) {
        self.scene = scene;
        self.stopping = false;
        self.attachments = match scene {
            Scene::Attachments => testing::attachments(),
            Scene::Images => testing::images(),
            _ => ComposerAttachments::default(),
        };
        let text = match scene {
            Scene::Attachments => "Here is what I have so far, see https://example.com/notes.",
            Scene::Images | Scene::Question => "",
            Scene::Files => "@",
            Scene::Commands => "/",
            Scene::Running => "And bump the version.",
        };
        let end = text.len();
        self.field.update(cx, |field, cx| {
            field.set_value(text, window, cx);
            field.set_selected_range(end..end, cx);
        });
        cx.notify();
    }

    /// The menu over the card in the menu scenes.
    fn menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (kind, rows, highlighted) = match self.scene {
            Scene::Files => (TriggerKind::Path, testing::file_rows(), 0),
            Scene::Commands => (TriggerKind::Command, testing::command_rows(), 2),
            _ => return None,
        };
        let trigger = Trigger {
            kind,
            query: String::new(),
            range: 0..1,
        };
        Some(menu::menu(
            self,
            &trigger,
            rows,
            highlighted,
            &self.scroll,
            cx,
        ))
    }
}

impl attachments::Host for Example {
    /// The example has no image viewer.
    type Gallery = ();

    fn gallery(_: &[&Staged<Preview>]) {}

    fn viewable(tile: Stateful<Div>, _: &(), _: usize, _: &WeakEntity<Self>) -> Stateful<Div> {
        tile
    }

    fn remove_attachment(&mut self, id: &str, _: &mut Window, cx: &mut Context<Self>) {
        self.attachments.remove(id);
        cx.notify();
    }
}

impl intake::Host for Example {
    /// Reads each of `sources` at once, as the example's are small.
    fn attach(&mut self, sources: Vec<Source>, _: &mut Window, cx: &mut Context<Self>) {
        for source in sources {
            let name = source.name();
            let id = self.attachments.begin(&name, false).id.clone();
            let (result, preview) = intake::prepare(&name, source);
            self.attachments.finish(&id, result, preview);
        }
        cx.notify();
    }
}

impl menu::Host for Example {
    fn choose(&mut self, _: Trigger, row: Row, window: &mut Window, cx: &mut Context<Self>) {
        let text = match row {
            Row::File(file) => format!("{} ", file.path),
            Row::Command(item) => format!("{} ", item.label),
        };
        self.show(Scene::Running, window, cx);
        self.field
            .update(cx, |field, cx| field.set_value(text, window, cx));
    }

    fn files_empty_text(&self, _: &Trigger, _: &App) -> SharedString {
        "No files".into()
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
        self.field
            .update(cx, |field, cx| field.set_value("", window, cx));
        self.attachments = ComposerAttachments::default();
        cx.notify();
    }

    fn pick_attachments(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show(Scene::Attachments, window, cx);
    }

    fn continue_list(&mut self, _: &Enter, _: &mut Window, _: &mut Context<Self>) {}

    fn suggestion_key(&mut self, _: &KeyDownEvent, _: &mut Window, _: &mut Context<Self>) {}

    fn escape_stops(&mut self, _: &Escape, _: &mut Window, cx: &mut Context<Self>) {
        cx.propagate();
    }

    fn open_link(href: &str, _: bool, _: &mut Window, cx: &mut App) {
        cx.open_url(href);
    }
}

impl Render for Example {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Web links in the text show as the conversation shows a link.
        let link = cx.theme().link;
        self.field.update(cx, |field, cx| {
            let decorations = links::decorations(&field.value(), link);
            field.set_decorations(decorations, cx);
        });
        let empty = self.field.read(cx).value().trim().is_empty() && self.attachments.is_empty();
        let send = match self.scene {
            Scene::Question => SendButton::Question {
                previous: true,
                previous_label: "Previous",
                label: "Submit answers",
                responding: false,
                can_advance: true,
                working: true,
            },
            Scene::Running if empty => SendButton::Stop,
            Scene::Running => SendButton::Send {
                icon: Lucide::ListPlus,
                tooltip: "Queue".into(),
            },
            _ if empty || self.attachments.preparing() => SendButton::Idle,
            _ => SendButton::Send {
                icon: Lucide::ArrowUp,
                tooltip: "Send".into(),
            },
        };
        let attach_error = (self.scene == Scene::Attachments)
            .then(|| SharedString::from("scan.tiff is not an image type a provider takes"));
        let command_error = (self.scene == Scene::Question).then(|| {
            (
                Attempt::Message,
                SharedString::from("The server did not answer."),
            )
        });
        let queue_notice = (self.scene == Scene::Running)
            .then(|| SharedString::from("A message sent now waits for the run under way."));
        let locale = text::locale(cx);
        let composer = Composer {
            text: Textarea::new(&self.field)
                .appearance(false)
                .token(chips::token_renderer(&self.attachments, locale))
                .on_paste(intake::paste_handler(cx.weak_entity()))
                .into_any_element(),
            field: self.field.clone(),
            link_hover: self.link_hover.clone(),
            focused: self.field.read(cx).focus_handle(cx).is_focused(window),
            somewhere: true,
            stopping: self.stopping,
            suggestion: self.scene == Scene::Images,
            send,
            attachments: attachments::strip(self.attachments.items(), locale, cx),
            mode: None,
            model: None,
            menu: self.menu(cx),
            limit_banner: None,
            question_banner: None,
            bounds: self.bounds.clone(),
            notice: None,
            queue_notice,
            attach_error,
            command_error,
        };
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
            .child(h_flex().gap_1().flex_wrap().children(buttons))
            .child(div().flex_1())
            .child(div().group(attachments::drop_group()).child(card::composer(
                composer,
                |column, _| column,
                cx,
            )))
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
