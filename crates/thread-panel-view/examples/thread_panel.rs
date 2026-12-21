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
use tern_thread_panel_view::card::{self, Host, row};
use tern_thread_panel_view::{resources, tasks};
use tern_ui::look::Lucide;
use tern_ui::text;

/// Which sections show and which are folded, as the app's prefs keep them.
struct Choices(SectionChoices);

impl Global for Choices {}

actions!(example, [TogglePanel]);

/// The window's content: a top bar with the panel's button over an empty
/// conversation, where the pinned card sits.
struct Example {
    open: bool,
    pinned: bool,
    area: std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
    focus: FocusHandle,
}

impl Host for Example {
    const BUTTON_SIZE: f32 = 28.;

    fn toggle_action() -> Box<dyn Action> {
        Box::new(TogglePanel)
    }

    fn panel_flags(&self, _: &App) -> PanelFlags {
        PanelFlags {
            open: self.open,
            pinned: self.pinned,
            available: true,
            room: placement::has_room(f32::from(self.area.get().size.width)),
        }
    }

    fn panel_area(&self) -> Bounds<Pixels> {
        self.area.get()
    }

    fn panel_focus(&self) -> &FocusHandle {
        &self.focus
    }

    fn panel_sections(&self, cx: &mut Context<Self>) -> Vec<(Section, Option<String>, AnyElement)> {
        let choices = Self::section_choices(cx);
        let workspace = div()
            .child(row(Lucide::Laptop.into(), "This Mac", cx))
            .child(row(Lucide::Folder.into(), "greeter", cx))
            .into_any_element();
        let mut sections = vec![(Section::Workspace, Some("This Mac".to_owned()), workspace)];
        if let Some((body, summary)) = resources::section(&resource_sample(), cx) {
            sections.push((Section::Resources, Some(summary), body));
        }
        if let Some((body, summary)) = tasks::section(tern_thread_panel::testing::task_list(), cx) {
            sections.push((Section::Tasks, Some(summary), body));
        }
        sections
            .into_iter()
            .filter(|(section, _, _)| choices.is_visible(*section))
            .collect()
    }

    fn summary_tooltip(&self, section: Section, cx: &App) -> Option<String> {
        (section == Section::Resources)
            .then(|| resources::shared_tooltip(&resource_sample(), cx))
            .flatten()
    }

    fn toggle_panel(&mut self, cx: &mut Context<Self>) {
        self.open = !self.open;
        cx.notify();
    }

    fn set_panel_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.open = open;
        cx.notify();
    }

    fn set_panel_pinned(&mut self, pinned: bool, cx: &mut Context<Self>) {
        self.open = self.panel_flags(cx).pin(pinned).open;
        self.pinned = pinned;
        cx.notify();
    }

    fn panel_pointer_moved(&mut self, inside: bool, _: &mut Window, cx: &mut Context<Self>) {
        // The app waits a moment and keeps the card while a menu in it is
        // open; here it closes as soon as the pointer leaves.
        if !inside && self.panel_flags(cx).transient() {
            self.open = false;
            cx.notify();
        }
    }

    fn section_choices(cx: &App) -> SectionChoices {
        cx.try_global::<Choices>()
            .map(|choices| choices.0.clone())
            .unwrap_or_default()
    }

    fn update_section_choices(cx: &mut App, change: impl FnOnce(&mut SectionChoices)) {
        if let Some(choices) = cx.try_global::<Choices>() {
            let mut choices = choices.0.clone();
            change(&mut choices);
            cx.set_global(Choices(choices));
        }
        cx.refresh_windows();
    }
}

impl Render for Example {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (background, foreground, border) = (theme.background, theme.foreground, theme.border);
        let button = card::button(self, cx);
        let pinned = card::pinned_card(self, window, cx);
        let room = if self.panel_flags(cx).pinned_here() {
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
            .on_action(cx.listener(|this, _: &TogglePanel, _, cx| this.toggle_panel(cx)))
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
            let mut choices = SectionChoices::default();
            choices.set_visible(Section::Tasks, true);
            cx.set_global(Choices(choices));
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
                cx.new(|cx| Example {
                    open: true,
                    pinned: true,
                    area: Default::default(),
                    focus: cx.focus_handle(),
                })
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
