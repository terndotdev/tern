//! A thread's mode controls, without a thread:
//! `cargo run -p tern-providers-view --example modes`.
//!
//! From the left: the top bar's plan toggle, the composer's shield and the
//! model picker's permission button. The last two open the same menu and
//! follow each other. The buttons below change the provider to one that
//! supports two modes, and to one whose settings are not known yet, where the
//! shield is off and the picker shows no button.

use gpui_kit::component::button::Button;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_providers::controls::Runtime;
use tern_providers_interface::modes::{self, PLAN_INTERACTION_MODE};
use tern_providers_view::modes::{composer_control, picker_control, plan_toggle};
use tern_ui::text;

/// Which modes the example's provider supports.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Provider {
    All,
    Two,
    Unknown,
}

/// The window's content: the modes of a thread.
struct Example {
    plan: bool,
    runtime: String,
    provider: Provider,
}

impl Example {
    /// The thread's runtime mode and those its provider supports.
    fn runtime(&self) -> Option<Runtime> {
        let two = ["approval-required".to_owned(), "full-access".to_owned()];
        let supported = match self.provider {
            Provider::All => None,
            Provider::Two => Some(two.as_slice()),
            Provider::Unknown => return None,
        };
        Some(Runtime {
            current: self.runtime.clone(),
            offered: modes::runtime_modes(supported),
        })
    }

    /// Changes the example to the mode a control picked, with `set`.
    fn pick(
        set: impl Fn(&mut Self, &'static str) + 'static,
        cx: &Context<Self>,
    ) -> impl Fn(&'static str, &mut App) + 'static {
        let example = cx.weak_entity();
        move |mode, cx| {
            // The example outlives its menus.
            let _ = example.update(cx, |this, cx| {
                set(this, mode);
                cx.notify();
            });
        }
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let plan = Self::pick(|this, mode| this.plan = mode == PLAN_INTERACTION_MODE, cx);
        let runtime = || Self::pick(|this, mode| this.runtime = mode.to_owned(), cx);
        let provider = |id: &'static str, label: &'static str, to: Provider| {
            Button::new(id)
                .label(label)
                .selected(self.provider == to)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.provider = to;
                    cx.notify();
                }))
        };
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_6()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                h_flex()
                    .gap_4()
                    .child(plan_toggle(self.plan, plan, cx))
                    .child(composer_control(self.runtime(), None, runtime(), cx))
                    .children(
                        self.runtime()
                            .map(|shown| picker_control(shown, runtime(), cx)),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(provider("all", "Every mode", Provider::All))
                    .child(provider("two", "Two modes", Provider::Two))
                    .child(provider("unknown", "Not known", Provider::Unknown)),
            )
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
                    size(px(640.), px(480.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|_| Example {
                    plan: false,
                    runtime: "full-access".to_owned(),
                    provider: Provider::All,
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
