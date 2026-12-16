//! The scheduled tasks section on a fake server's tasks, without a server:
//! `cargo run -p tern-scheduled-view --example scheduled_tasks`. The form
//! opens, but saving, running or changing a task does nothing.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::*;
use serde_json::json;
use tern_protocol::ids::ProjectId;
use tern_protocol::shell::ModelSelection;
use tern_providers_interface::ModelChoice;
use tern_scheduled_view::host::{
    Host, ScheduledState, ScheduledTasksShown, TaskChoices, TaskProject,
};
use tern_scheduled_view::scheduled_tasks::ScheduledTasksView;
use tern_ui::text;

/// The one project and model the fake server offers.
fn task_choices(_: &App) -> TaskChoices {
    TaskChoices {
        connected: true,
        projects: vec![TaskProject {
            id: ProjectId(tern_scheduled::testing::PROJECT.into()),
            title: "tern".into(),
            root: "/tmp/tern".into(),
        }],
        models: vec![ModelChoice {
            instance_id: "codex".into(),
            provider: "Codex".into(),
            driver: Some("codex".into()),
            slug: "gpt-5".into(),
            name: "GPT-5".into(),
            short_name: "GPT-5".into(),
            is_legacy: false,
            runtime_modes: None,
            plan_mode: true,
            options: Vec::new(),
        }],
    }
}

fn default_task_model(_: &ProjectId, _: &App) -> Option<ModelSelection> {
    Some(ModelSelection(
        json!({"instanceId": "codex", "model": "gpt-5"}),
    ))
}

/// The window's content: the section, as the settings page shows it.
struct Example {
    section: Entity<ScheduledTasksView>,
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p_6()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(self.section.clone())
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            let list = tern_scheduled::testing::task_list(jiff::Timestamp::now());
            cx.set_global(ScheduledTasksShown(Some(ScheduledState::Loaded(list))));
            cx.set_global(Host {
                backend: |_| None,
                task_choices,
                default_task_model,
                task_model: |choice, _, _| choice.selection(),
                latest_run_thread: |_, _| None,
                open_thread: |_, _, _| {},
                default_base: |_| (None, true),
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(760.), px(720.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|cx| Example {
                    section: cx.new(ScheduledTasksView::new),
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
