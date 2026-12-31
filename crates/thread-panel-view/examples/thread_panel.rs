//! The thread panel's card on a fake thread, without a server:
//! `cargo run -p tern-thread-panel-view --example thread_panel`.
//!
//! The button at the top right opens the card as a popover, and its pin
//! keeps it beside the conversation while the window is wide enough. The
//! card shows the workspace, fake resource readings and the fake task list; the ⋯ menu shows and
//! hides sections, and a section's heading folds it. The choices live in
//! memory only. Pass `--light` or `--dark` to choose the theme.

use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode};
use gpui_kit::*;
use tern_protocol::thread_resources::{Sample, SharedUsage, Usage};
use tern_thread_panel::card::{self as placement, CARD_WIDTH, GAP, PanelFlags};
use tern_thread_panel::sections::{Section, SectionChoices};
use tern_thread_panel_view::card::{
    self, Asks, Card, Content, Filled, Left, Opened, Pin, Toggle, row,
};
use tern_thread_panel_view::{resources, tasks};
use tern_ui::Sends;
use tern_ui::look::Lucide;
use tern_ui::text;

actions!(example, [TogglePanel]);

/// The window's content: a top bar with the panel's button over an empty
/// conversation, where the pinned card sits.
struct Example {
    open: bool,
    pinned: bool,
    /// Which sections show and which are folded, as the app's prefs keep them.
    choices: SectionChoices,
    area: std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
    card: Entity<Card>,
}

/// What the card asks for, which `act` does to the example once its click is over.
fn asks<T: 'static>(act: fn(&mut Example, T), window: &Window, cx: &Context<Example>) -> Sends<T> {
    Sends::new(
        cx.weak_entity(),
        window.window_handle(),
        move |ask| (act, ask),
        |this, (act, ask), _, cx| {
            act(this, ask);
            cx.notify();
        },
    )
}

impl Example {
    fn new(window: &Window, cx: &mut Context<Self>) -> Self {
        let asks = Asks::new(
            asks(|this, Toggle| this.open = !this.open, window, cx),
            asks(|this, Opened(open)| this.open = open, window, cx),
            asks(
                |this, Left| this.open &= !this.flags().transient(),
                window,
                cx,
            ),
            asks(
                |this, Pin(pinned)| {
                    this.open = this.flags().pin(pinned).open;
                    this.pinned = pinned;
                },
                window,
                cx,
            ),
            asks(|this, choice| this.choices.choose(choice), window, cx),
        );
        let mut choices = SectionChoices::default();
        choices.set_visible(Section::Tasks, true);
        Self {
            open: true,
            pinned: true,
            choices,
            area: Default::default(),
            card: cx.new(|cx| Card::new(asks, cx)),
        }
    }

    fn flags(&self) -> PanelFlags {
        PanelFlags {
            open: self.open,
            pinned: self.pinned,
            available: true,
            room: placement::has_room(f32::from(self.area.get().size.width)),
        }
    }

    fn content(&self, cx: &App) -> Content {
        let workspace = Filled {
            section: Section::Workspace,
            summary: Some("This Mac".to_owned()),
            summary_tooltip: None,
            rows: div()
                .child(row(Lucide::Laptop.into(), "This Mac", cx))
                .child(row(Lucide::Folder.into(), "greeter", cx))
                .into_any_element(),
        };
        let sample = resource_sample();
        let resources = resources::section(&sample, cx).map(|(rows, summary)| Filled {
            section: Section::Resources,
            summary: Some(summary),
            summary_tooltip: resources::shared_tooltip(&sample, cx),
            rows,
        });
        let tasks = tasks::section(tern_thread_panel::testing::task_list(), cx);
        let tasks = tasks.map(|(rows, summary)| Filled {
            section: Section::Tasks,
            summary: Some(summary),
            summary_tooltip: None,
            rows,
        });
        let sections = [Some(workspace), resources, tasks].into_iter().flatten();
        Content {
            sections: sections
                .filter(|filled| self.choices.is_visible(filled.section))
                .collect(),
            choices: self.choices.clone(),
        }
    }
}

impl Render for Example {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (background, foreground, border) = (theme.background, theme.foreground, theme.border);
        let flags = self.flags();
        self.card.update(cx, |card, _| card.show(flags));
        let this = cx.weak_entity();
        let content = move |cx: &mut App| this.update(cx, |this, cx| this.content(cx)).ok();
        let button = card::button(&self.card, 28., &TogglePanel, content, cx);
        let height = f32::from(self.area.get().size.height);
        let pinned = flags
            .pinned_here()
            .then(|| card::pinned_card(&self.card, self.content(cx), height, window, cx));
        let room = if flags.pinned_here() {
            CARD_WIDTH + GAP
        } else {
            0.
        };
        let area = self.area.clone();
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(background)
            .text_color(foreground)
            .on_action(cx.listener(|this, _: &TogglePanel, _, cx| {
                this.open = !this.open;
                this.card.update(cx, |card, _| card.stay());
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .p_2()
                    .border_b_1()
                    .border_color(border)
                    .child(button),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .pr(px(room))
                    .child(
                        canvas(move |bounds, _, _| area.set(bounds), |_, _, _, _| {})
                            .absolute()
                            .inset_0()
                            .size_full(),
                    )
                    .children(pinned),
            )
    }
}

fn resource_sample() -> Sample {
    Sample {
        dedicated: Some(Usage {
            resident_bytes: 512_000_000,
            cpu_percent: Some(12.0),
        }),
        shared: vec![SharedUsage {
            thread_count: 3,
            usage: Usage {
                resident_bytes: 1_200_000_000,
                cpu_percent: Some(40.0),
            },
        }],
    }
}

fn main() {
    let mode = match std::env::args().nth(1).as_deref() {
        Some("--light") => Some(ThemeMode::Light),
        Some("--dark") => Some(ThemeMode::Dark),
        _ => None,
    };
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(880.), px(620.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                if let Some(mode) = mode {
                    Theme::change(mode, Some(window), cx);
                } else {
                    Theme::sync_system_appearance(Some(window), cx);
                }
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
