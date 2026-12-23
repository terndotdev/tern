//! The dialog that starts a second opinion, on a fake server that makes its
//! plans, without a server:
//! `cargo run -p tern-scheduled-view --example workflow_launcher`.
//!
//! The buttons put the server in each state the dialog has words for before
//! they open it, and change the theme and the language. A start opens no run,
//! but says so.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Theme, ThemeMode, h_flex, v_flex};
use gpui_kit::*;
use serde_json::json;
use tern_protocol::ids::{ProjectId, WorkflowRunId};
use tern_protocol::shell::ModelSelection;
use tern_protocol::workflow::{
    WorkflowErrorReason, WorkflowPlan, WorkflowPlanInput, WorkflowRequestError, WorkflowStartInput,
    WorkflowStartResult,
};
use tern_providers_interface::ModelChoice;
use tern_scheduled::testing;
use tern_scheduled::workflows::Failure;
use tern_scheduled_view::host::{self, TaskChoices, TaskProject};
use tern_scheduled_view::workflows::launcher;
use tern_ui::text::{self, ChosenLocale};

/// The states the buttons put the server in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Server {
    Connected,
    /// It takes a while to plan.
    Slow,
    Offline,
    NoModels,
    /// It has no such workflow.
    Older,
    PlanFails,
    /// Workflows are off, so a start is refused.
    Off,
    StartUnanswered,
}

impl Server {
    const ALL: [Self; 8] = [
        Self::Connected,
        Self::Slow,
        Self::Offline,
        Self::NoModels,
        Self::Older,
        Self::PlanFails,
        Self::Off,
        Self::StartUnanswered,
    ];
}

/// What the example shows now.
struct Shown {
    server: Server,
    said: SharedString,
}

impl Global for Shown {}

fn model(instance: &str, provider: &str, driver: &str, slug: &str, name: &str) -> ModelChoice {
    ModelChoice {
        instance_id: instance.into(),
        provider: provider.into(),
        driver: Some(driver.into()),
        slug: slug.into(),
        name: name.into(),
        short_name: name.into(),
        is_legacy: false,
        runtime_modes: None,
        plan_mode: true,
        options: Vec::new(),
    }
}

fn task_choices(cx: &App) -> TaskChoices {
    let server = cx.global::<Shown>().server;
    let project = |id: &str, title: &str| TaskProject {
        id: ProjectId(id.into()),
        title: title.into(),
        root: format!("/tmp/{id}"),
    };
    let models = vec![
        model("codex", "Codex", "codex", "gpt-5", "GPT-5"),
        model("codex", "Codex", "codex", "gpt-5-mini", "GPT-5 mini"),
        model("claudeAgent", "Claude", "claudeAgent", "opus", "Opus"),
        model(
            "claudeAgent",
            "Claude",
            "claudeAgent",
            "sonnet",
            "Sonnet with a rather long name",
        ),
    ];
    TaskChoices {
        connected: server != Server::Offline,
        projects: vec![
            project(testing::PROJECT, "Sample project"),
            project("project-2", "Website"),
        ],
        models: match server {
            Server::NoModels => Vec::new(),
            _ => models,
        },
    }
}

/// The launcher's way to the fake server.
struct ExampleHost;

/// `result` once the fake server took its time.
fn answer<T: 'static>(
    result: Result<T, Failure>,
    after: Duration,
    cx: &mut App,
) -> Task<Result<T, Failure>> {
    cx.spawn(async move |cx| {
        cx.background_executor().timer(after).await;
        result
    })
}

fn refused(reason: WorkflowErrorReason, message: &str) -> Failure {
    Failure::Refused(WorkflowRequestError {
        message: message.into(),
        reason,
        decision: None,
    })
}

impl launcher::Host for ExampleHost {
    fn offers_second_opinion(&self, cx: &App) -> bool {
        cx.global::<Shown>().server != Server::Older
    }

    fn current_project(&self, _: &App) -> Option<ProjectId> {
        None
    }

    fn plan(&self, input: WorkflowPlanInput, cx: &mut App) -> Task<Result<WorkflowPlan, Failure>> {
        let server = cx.global::<Shown>().server;
        let plan = match server {
            Server::Offline => Err(Failure::Offline),
            Server::PlanFails => Err(refused(
                WorkflowErrorReason::NotFound,
                "tern cannot run Claude, which the input secondModel names. Check the provider in \
                 tern's settings, or pick another model.",
            )),
            _ => Ok(testing::second_opinion_plan(&input)),
        };
        let after = match server {
            Server::Slow => Duration::from_secs(4),
            _ => Duration::from_millis(20),
        };
        answer(plan, after, cx)
    }

    fn start(
        &self,
        _: WorkflowStartInput,
        cx: &mut App,
    ) -> Task<Result<WorkflowStartResult, Failure>> {
        let started = match cx.global::<Shown>().server {
            Server::Off => Err(refused(WorkflowErrorReason::Off, "Workflows are off.")),
            Server::StartUnanswered => Err(Failure::Unanswered),
            _ => Ok(WorkflowStartResult {
                run_id: WorkflowRunId("run-6".into()),
                started: true,
            }),
        };
        answer(started, Duration::from_secs(1), cx)
    }

    fn open_run(&self, run: WorkflowRunId, window: &mut Window, cx: &mut App) {
        cx.global_mut::<Shown>().said = format!("The app opens {run}.").into();
        window.refresh();
    }
}

/// The window's content, in place of the app.
struct Example;

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let servers = Server::ALL.map(|server| {
            Button::new(SharedString::from(format!("{server:?}")))
                .outline()
                .xsmall()
                .label(format!("{server:?}"))
                .on_click(move |_, window, cx| {
                    let shown = cx.global_mut::<Shown>();
                    shown.server = server;
                    shown.said = "".into();
                    launcher::open(Rc::new(ExampleHost), window, cx);
                })
        });
        let theme_button = Button::new("theme")
            .outline()
            .xsmall()
            .label("Theme")
            .on_click(|_, window, cx| {
                let mode = match cx.theme().is_dark() {
                    true => ThemeMode::Light,
                    false => ThemeMode::Dark,
                };
                Theme::change(mode, Some(window), cx);
                tern_ui::surfaces::apply_backdrop(cx);
            });
        let language = Button::new("language")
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
            });
        let theme = cx.theme();
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                h_flex()
                    .p_2()
                    .gap_1()
                    .flex_wrap()
                    .children(servers)
                    .child(theme_button)
                    .child(language),
            )
            .child(
                div()
                    .px_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(cx.global::<Shown>().said.clone()),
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
            cx.set_global(Shown {
                server: Server::Connected,
                said: "".into(),
            });
            cx.set_global(host::Host {
                backend: |_| None,
                task_choices,
                default_task_model: |_, _| {
                    Some(ModelSelection(
                        json!({"instanceId": "codex", "model": "gpt-5"}),
                    ))
                },
                task_model: |choice, _, _| choice.selection(),
                latest_run_thread: |_, _| None,
                open_thread: |_, _, _| {},
                default_base: |_| (None, true),
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(900.), px(800.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                tern_ui::surfaces::apply_backdrop(cx);
                cx.new(|_| Example)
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
