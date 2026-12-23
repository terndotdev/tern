//! The Workflows page beside the thread panel's sections, on a fake server's
//! runs and scheduled tasks, without a server:
//! `cargo run -p tern-scheduled-view --example workflows`.
//!
//! The server has a run of each shape and in each state. The buttons along the
//! top put it in each state the page has words for, and change the theme and
//! the language. The thread panel's section
//! opens the run at the step its thread works for. What would leave the page,
//! such as opening a step's thread, says so along the top instead.

use std::rc::Rc;

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Theme, ThemeMode, h_flex, v_flex};
use gpui_kit::*;
use jiff::Timestamp;
use serde_json::json;
use tern_backend::{ConnectionStatus, WorkflowEvent};
use tern_core::RpcError;
use tern_protocol::ids::{ThreadId, WorkflowRunId};
use tern_protocol::scheduled_task::ScheduledTaskList;
use tern_protocol::shell::WorkflowOrigin;
use tern_protocol::workflow::{WorkflowRunsSnapshot, WorkflowThread};
use tern_providers_interface::ModelChoice;
use tern_scheduled::testing;
use tern_scheduled::workflows::state::Workflows;
use tern_scheduled_view::host::{self, TaskChoices};
use tern_scheduled_view::thread_panel;
use tern_scheduled_view::workflows::{Host, ServerChoice, WorkflowsPage};
use tern_ui::text::{self, ChosenLocale};

/// The thread the panel's sections are about.
const THREAD: &str = "thread-comparison";

/// The models the fake runs' agents work on.
fn task_choices(_: &App) -> TaskChoices {
    let model = |slug: &str, name: &str| ModelChoice {
        instance_id: "codex".into(),
        provider: "Codex".into(),
        driver: Some("codex".into()),
        slug: slug.into(),
        name: name.into(),
        short_name: name.into(),
        is_legacy: false,
        runtime_modes: None,
        plan_mode: true,
        options: Vec::new(),
    };
    TaskChoices {
        models: vec![model("gpt-5", "GPT-5"), model("gpt-5-mini", "GPT-5 mini")],
        ..Default::default()
    }
}

/// The states the buttons put the server in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Server {
    Connected,
    Loading,
    Empty,
    Failed,
    Offline,
    Unsupported,
    None,
}

impl Server {
    const ALL: [Self; 7] = [
        Self::Connected,
        Self::Loading,
        Self::Empty,
        Self::Failed,
        Self::Offline,
        Self::Unsupported,
        Self::None,
    ];

    fn workflows(self) -> Option<Workflows> {
        let now = Timestamp::now();
        let mut workflows = match self {
            Self::None => return None,
            Self::Connected | Self::Offline => testing::shaped_workflows(now),
            _ => Workflows::default(),
        };
        match self {
            Self::Empty => workflows.receive(WorkflowEvent::Runs(Box::new(WorkflowRunsSnapshot {
                revision: 1,
                workflows: Vec::new(),
                runs: Vec::new(),
                history: None,
                questions: Vec::new(),
            }))),
            Self::Failed => {
                let refusal = json!({"message": "The disk is full.", "reason": "failed"});
                workflows.receive(WorkflowEvent::RunsFailed(RpcError::Failed(refusal)));
            }
            Self::Offline => {
                workflows.status(&ConnectionStatus::Disconnected("The network went.".into()));
            }
            Self::Unsupported => {
                let config = json!({"providers": [], "environment": {"environmentId": "home"}});
                if let Ok(config) = serde_json::from_value(config) {
                    workflows.config(&config);
                }
            }
            _ => {}
        }
        Some(workflows)
    }
}

/// The window's content, in place of the app.
struct Example {
    server: Server,
    workflows: Option<Workflows>,
    tasks: ScheduledTaskList,
    page: Entity<WorkflowsPage>,
    said: SharedString,
}

impl Example {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut tasks = testing::task_list(Timestamp::now());
        for task in &mut tasks.tasks {
            task.thread_id = Some(ThreadId(THREAD.into()));
        }
        let host = Rc::new(ExampleHost(cx.weak_entity()));
        let page = cx.new(|cx| WorkflowsPage::new(host, window, cx));
        page.focus_handle(cx).focus(window, cx);
        Self {
            server: Server::Connected,
            workflows: Server::Connected.workflows(),
            tasks,
            page,
            said: "".into(),
        }
    }

    fn connect(&mut self, server: Server, cx: &mut Context<Self>) {
        self.server = server;
        self.workflows = server.workflows();
        self.page.update(cx, WorkflowsPage::arrive);
        cx.notify();
    }

    fn open(&mut self, run: Option<WorkflowRunId>, cx: &mut Context<Self>) {
        if let Some(workflows) = &mut self.workflows {
            testing::open_workflow_run(workflows, run, Timestamp::now());
        }
        self.drawn(cx);
    }

    fn drawn(&self, cx: &mut Context<Self>) {
        App::notify(cx, self.page.entity_id());
        cx.notify();
    }

    fn say(&mut self, said: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.said = said.into();
        cx.notify();
    }
}

impl thread_panel::Host for Example {
    fn show_scheduled_tasks(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.say("The app opens the scheduled tasks in the settings.", cx);
    }
}

impl thread_panel::WorkflowsHost for Example {
    fn show_workflow_step(
        &mut self,
        step: WorkflowOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open(Some(step.run_id), cx);
        if let Some(workflows) = &mut self.workflows {
            workflows.pick_step(Some(step.step));
        }
        self.page.focus_handle(cx).focus(window, cx);
        self.page.update(cx, WorkflowsPage::arrive);
    }
}

/// The page's way to the example.
struct ExampleHost(WeakEntity<Example>);

impl ExampleHost {
    fn update(&self, cx: &mut App, change: impl FnOnce(&mut Example, &mut Context<Example>)) {
        // The window's content outlives the page in it.
        let _ = self.0.update(cx, change);
    }
}

impl Host for ExampleHost {
    fn workflows<'a>(&self, cx: &'a App) -> Option<&'a Workflows> {
        self.0.upgrade()?.read(cx).workflows.as_ref()
    }

    fn servers(&self, cx: &App) -> Vec<ServerChoice> {
        let shown = self.0.upgrade().map(|example| example.read(cx).server);
        let choice = |server: Server, name: &'static str| ServerChoice {
            key: name.into(),
            name: name.into(),
            active: shown == Some(server),
        };
        vec![
            choice(Server::Connected, "This Mac"),
            choice(Server::Empty, "Build machine"),
        ]
    }

    fn show_server(&self, key: &str, _: &mut Window, cx: &mut App) {
        let server = match key {
            "This Mac" => Server::Connected,
            _ => Server::Empty,
        };
        self.update(cx, |example, cx| example.connect(server, cx));
    }

    fn open_run(&self, run: Option<WorkflowRunId>, cx: &mut App) {
        self.update(cx, |example, cx| example.open(run, cx));
    }

    fn pick_step(&self, step: Option<String>, cx: &mut App) {
        self.update(cx, |example, cx| {
            if let Some(workflows) = &mut example.workflows {
                workflows.pick_step(step);
            }
            example.drawn(cx);
        });
    }

    fn reload(&self, cx: &mut App) {
        self.update(cx, |example, cx| example.connect(Server::Connected, cx));
    }

    fn load_older(&self, cx: &mut App) {
        self.update(cx, |example, cx| {
            if let Some(workflows) = &mut example.workflows {
                testing::load_older_workflow_runs(workflows, Timestamp::now());
            }
            example.drawn(cx);
        });
    }

    fn open_thread(&self, thread: WorkflowThread, _: &mut Window, cx: &mut App) {
        self.update(cx, |example, cx| {
            example.say(format!("The app opens {}.", thread.thread_id), cx)
        });
    }

    fn close(&self, _: &mut Window, cx: &mut App) {
        self.update(cx, |example, cx| {
            example.say("The app goes back to the conversation.", cx)
        });
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let thread = ThreadId(THREAD.into());
        let tasks = self.tasks.clone();
        let automations = thread_panel::automations_section(&tasks, &[], &thread, cx);
        let origin = WorkflowOrigin {
            environment_id: "home".into(),
            run_id: WorkflowRunId("run-1".into()),
            workflow: "second-opinion".into(),
            step: "comparison".into(),
        };
        let workflows = self.workflows.take();
        let step = workflows
            .as_ref()
            .map(|workflows| thread_panel::workflows_section(workflows, origin, cx));
        self.workflows = workflows;
        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, theme.border);
        let heading = |title: &'static str, summary: String| {
            h_flex()
                .px(px(10.))
                .pt_2()
                .justify_between()
                .text_xs()
                .text_color(muted)
                .child(title)
                .child(summary)
        };
        let card = v_flex()
            .flex_none()
            .w(px(300.))
            .h_full()
            .p_1p5()
            .border_l_1()
            .border_color(border)
            .children(
                automations
                    .map(|(body, count)| v_flex().child(heading("Automations", count)).child(body)),
            )
            .children(
                step.map(|(body, state)| v_flex().child(heading("Workflows", state)).child(body)),
            );
        let servers = Server::ALL.map(|server| {
            Button::new(SharedString::from(format!("{server:?}")))
                .outline()
                .xsmall()
                .label(format!("{server:?}"))
                .on_click(cx.listener(move |example, _, _, cx| example.connect(server, cx)))
        });
        let controls = h_flex()
            .flex_none()
            .p_2()
            .gap_1()
            .border_b_1()
            .border_color(border)
            .children(servers)
            .child(
                Button::new("theme")
                    .outline()
                    .xsmall()
                    .label("Theme")
                    .on_click(|_, window, cx| {
                        let mode = match cx.theme().is_dark() {
                            true => ThemeMode::Light,
                            false => ThemeMode::Dark,
                        };
                        Theme::change(mode, Some(window), cx);
                    }),
            )
            .child(
                Button::new("language")
                    .outline()
                    .xsmall()
                    .label("Language")
                    .on_click(|_, window, cx| {
                        let locale = match text::locale(cx) {
                            tern_l10n::Locale::English => tern_l10n::Locale::Korean,
                            tern_l10n::Locale::Korean => tern_l10n::Locale::English,
                        };
                        cx.set_global(ChosenLocale(Some(locale)));
                        window.refresh();
                    }),
            )
            .child(div().text_xs().text_color(muted).child(self.said.clone()));
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(controls)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .child(div().flex_1().min_w_0().child(self.page.clone()))
                    .child(card),
            )
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(ChosenLocale(None));
            cx.set_global(host::Host {
                backend: |_| None,
                task_choices,
                default_task_model: |_, _| None,
                task_model: |choice, _, _| choice.selection(),
                latest_run_thread: |_, _| None,
                open_thread: |_, _, _| {},
                default_base: |_| (None, true),
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1280.), px(800.)),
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
