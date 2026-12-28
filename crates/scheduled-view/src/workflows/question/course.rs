//! Whether a run goes on or ends: the pause of the open one and its way out,
//! the commands that failed, and the button that ends it.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::notification::{Notification, NotificationDelivery};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_core::timestamps;
use tern_protocol::ids::WorkflowRunId;
use tern_protocol::workflow::{WorkflowRun, WorkflowRunStatus, WorkflowStep};
use tern_scheduled::workflows::names::Names;
use tern_scheduled::workflows::state::agents::AgentEditing;
use tern_scheduled::workflows::state::{OpenRun, Sent, Standing, Workflows};
use tern_scheduled::workflows::steps::{self, StepAgent};
use tern_scheduled::workflows::{Command, Failure};
use tern_ui::look::{self, Lucide};

use super::Decisions;
use super::card::{aside, tinted};
use super::text::t;
use crate::workflows::edits::text::t as edits;
use crate::workflows::library::text::t as library;
use crate::workflows::stops::Stops;
use crate::workflows::text::t as page;
use crate::workflows::{Host, agents, names, on_this_server};

/// The open run while it is paused.
pub(super) fn paused(workflows: &Workflows) -> Option<(&OpenRun, &WorkflowRun)> {
    let open = workflows.open_run()?;
    let run = workflows.run(open.id())?;
    (run.status == WorkflowRunStatus::Paused).then_some((open, run))
}

impl Decisions {
    /// Why the run stopped, what going on does, and the button for it.
    pub(super) fn render_pause(
        &self,
        workflows: &Workflows,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let (open, run) = paused(workflows)?;
        let text = t(cx);
        let theme = cx.theme();
        let names = self.names(open.id(), cx);
        let heading = match run.current_steps.is_empty() {
            true => text.paused.to_owned(),
            false => (text.paused_at)(&names.steps(run.current_steps.iter().map(String::as_str))),
        };
        let goes_on = run.resumes_at.as_ref().and_then(|at| at.parse().ok());
        let waits = match goes_on {
            _ if run.retired => page(cx).retired.to_owned(),
            Some(at) => (page(cx).resumes)(&timestamps::ahead_now(at, tern_ui::text::locale(cx))),
            None => text.waits_for_you.to_owned(),
        };
        let resume = course(workflows, open.id()).resume.map(|ready| {
            let effect = match open.steps_to_rerun() {
                Some(steps) => listed(&steps, names).map_or_else(
                    || text.resumes_next.to_owned(),
                    |steps| (text.reruns)(&steps),
                ),
                None => text.reruns_failed.to_owned(),
            };
            let sent = is_sent(workflows, open.id(), |command| {
                matches!(command, Command::Resume(_))
            });
            let (app, run) = (self.app.clone(), open.id().clone());
            let button = Button::new("workflow-resume")
                .primary()
                .small()
                .label(text.resume)
                .accessibility_label(format!("{}. {effect}", text.resume))
                .loading(sent)
                .disabled(!ready)
                .on_click(move |_, _, cx| app.resume(&run, cx));
            let ready = ready && !open.is_stale();
            v_flex().gap_2().child(aside(&effect, cx)).child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .child(self.stops.button("workflow-resume", button, cx))
                    .children(self.render_retry(open, ready, cx)),
            )
        });
        let offline = (*workflows.standing() != Standing::Loaded && resume.is_some())
            .then(|| aside(text.offline_course, cx));
        let card = tinted(theme.warning)
            .id("workflow-paused")
            .debug_selector(|| "workflow-paused".into())
            .role(Role::Group)
            .aria_label(heading.clone())
            .child(
                h_flex()
                    .gap_1p5()
                    .text_sm()
                    .font_medium()
                    .child(
                        Icon::new(Lucide::CircleAlert)
                            .size_3p5()
                            .flex_none()
                            .text_color(theme.warning),
                    )
                    .child(div().flex_1().min_w_0().child(heading)),
            )
            .children(
                run.detail
                    .as_deref()
                    .map(|detail| div().text_sm().child(names.detail(detail).into_owned())),
            )
            .child(aside(&waits, cx))
            .children(resume)
            .children(offline);
        Some(card.into_any_element())
    }

    /// The button that has the user pick another agent for the first step that
    /// can only be tried again. The page goes on with it where it shows that
    /// step.
    fn render_retry(&self, open: &OpenRun, ready: bool, cx: &Context<Self>) -> Option<Div> {
        let detail = open.detail()?;
        let mut steps = steps::steps(detail).into_iter();
        let step = steps.find(|step| step.agent(&detail.run) == Some(StepAgent::OnRetry))?;
        // It is there already once the user picks one.
        if open.agent_edit().is_some_and(|edit| edit.is_retry()) {
            return None;
        }
        let (app, step) = (self.app.clone(), step.name.to_owned());
        let button = Button::new("workflow-retry")
            .outline()
            .small()
            .label(agents::text::t(cx).retry)
            .disabled(!ready)
            .on_click(move |_, _, cx| {
                app.pick_step(Some(step.clone()), cx);
                app.edit_agent(AgentEditing::Start, cx);
            });
        Some(self.stops.button("workflow-retry", button, cx))
    }

    /// The commands that came to nothing, but for those that what they were
    /// about tells of.
    pub(super) fn render_failures(
        &self,
        workflows: &Workflows,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let failures = workflows.failures().into_iter();
        failures
            .enumerate()
            .filter_map(|(index, sent)| self.render_failure(index, sent, cx))
            .collect()
    }

    fn render_failure(&self, index: usize, sent: &Sent, cx: &Context<Self>) -> Option<AnyElement> {
        // The server says it in English alone.
        let refusal = sent.failure()?.refusal();
        let refused = sent.command().agents().and(refusal);
        let refused = refused.and_then(|reason| agents::text::t(cx).refused(reason));
        // What was written is not lost with the question it was for.
        let answer = match sent.command() {
            Command::Answer(answer) => {
                let choice = self.names(&answer.run_id, cx).choice(&answer.choice);
                Some(match &answer.reason {
                    Some(reason) => format!("{choice}. {reason}"),
                    None => choice.into_owned(),
                })
            }
            _ => None,
        };
        let card = failure_card(&self.app, &self.stops, index, sent, refused, cx)?;
        let answer = answer.map(|answer| aside(&(t(cx).your_answer)(&answer), cx));
        Some(card.children(answer).into_any_element())
    }
}

/// What the command `sent` was to do, and why it came to nothing, or may have:
/// as `refused` says, or else as the server does. `None` for one that did not
/// fail.
fn said_of(sent: &Sent, refused: Option<&str>, cx: &App) -> Option<(&'static str, String)> {
    let text = t(cx);
    let failure = sent.failure()?;
    let cause = refused.map_or_else(|| text.cause(failure), str::to_owned);
    let heading = match failure {
        Failure::Unanswered => (text.unsure)(sent.command()),
        _ => (text.failed)(sent.command()),
    };
    Some((heading, cause))
}

/// What [`failure_card`] says of the command `sent`, for over the window: what
/// a menu asked for may be about nothing that is on screen. It stays until the
/// user puts it away. `server` is where it was sent when that is not the one on
/// screen. `None` for what no menu has, which the page tells of when it shows.
pub fn failure_note(sent: &Sent, server: Option<&str>, cx: &App) -> Option<Notification> {
    let failure = sent.failure()?;
    let gone = failure.is_not_found().then_some(edits(cx).gone);
    let refused = match sent.command() {
        Command::Pause(_) | Command::Resume(_) | Command::Cancel(_) => gone,
        Command::Pin(_) | Command::Rename(_) | Command::Delete(_) => gone,
        Command::SwitchTrigger(_) | Command::DeleteTrigger(_) => None,
        Command::RemoveDefinition(_) => library(cx).refused(failure),
        _ => return None,
    };
    let unsure = matches!(failure, Failure::Unanswered).then_some(t(cx).may_show_there);
    let (heading, cause) = said_of(sent, refused.or(unsure), cx)?;
    let heading = match server {
        Some(server) => format!("{server}: {heading}"),
        None => heading.to_owned(),
    };
    let note = Notification::error(cause).title(heading).autohide(false);
    Some(note.delivery(NotificationDelivery::InApp))
}

/// That the command `sent` came to nothing, or may have, and why
/// ([`said_of`]). A button puts it away.
pub(crate) fn failure_card(
    app: &Rc<dyn Host>,
    stops: &Stops,
    index: usize,
    sent: &Sent,
    refused: Option<&str>,
    cx: &App,
) -> Option<Stateful<Div>> {
    let theme = cx.theme();
    let (heading, cause) = said_of(sent, refused, cx)?;
    let (app, command) = (app.clone(), sent.id());
    let id = ("workflow-dismiss", index);
    let label = t(cx).dismiss;
    let dismiss = look::row_icon_button(id, IconName::Close, label)
        .accessibility_label(label)
        .on_click(move |_, _, cx| app.dismiss(command, cx));
    let dismiss = stops.button(format!("workflow-dismiss-{index}"), dismiss, cx);
    let card = tinted(theme.danger)
        .id(("workflow-failure", index))
        .role(Role::Alert)
        .aria_label(format!("{heading}. {cause}"))
        .child(
            h_flex()
                .gap_1p5()
                .text_sm()
                .child(
                    Icon::new(Lucide::CircleAlert)
                        .size_3p5()
                        .flex_none()
                        .text_color(theme.danger),
                )
                .child(div().flex_1().min_w_0().font_medium().child(heading))
                .child(dismiss),
        )
        .child(aside(&cause, cx));
    Some(card)
}

/// The names of `steps` for a sentence. `None` when there are none.
fn listed(steps: &[&WorkflowStep], names: Names) -> Option<String> {
    let steps = steps.iter().map(|step| step.name.as_str());
    Some(names.steps(steps)).filter(|names| !names.is_empty())
}

/// Whether one of the commands on `run` that `which` picks is on its way.
pub(in crate::workflows) fn is_sent(
    workflows: &Workflows,
    run: &WorkflowRunId,
    which: impl Fn(&Command) -> bool,
) -> bool {
    workflows
        .commands_on(run)
        .any(|sent| sent.failure().is_none() && which(sent.command()))
}

/// What there is to do about the course of a run, each with whether it can be
/// done now. `None` for what the run or its server does not take.
pub(in crate::workflows) struct Course {
    pub pause: Option<bool>,
    pub resume: Option<bool>,
    pub cancel: Option<bool>,
}

/// The [`Course`] of `run`, which its buttons and its menu both go by.
pub(in crate::workflows) fn course(workflows: &Workflows, run: &WorkflowRunId) -> Course {
    let ready = |command: Option<Command>, holds_up: fn(&Command) -> bool| {
        command.map(|_| workflows.can_decide() && !is_sent(workflows, run, holds_up))
    };
    Course {
        pause: ready(workflows.pause(run), |sent| {
            matches!(sent, Command::Pause(_) | Command::Cancel(_))
        }),
        resume: ready(workflows.resume(run), |_| true),
        cancel: ready(workflows.cancel(run), |sent| {
            matches!(sent, Command::Cancel(_))
        }),
    }
}

/// The button that has the open run start no further step. `None` unless a run
/// that goes on is open, on a server that can pause it.
pub(crate) fn pause_button(app: Rc<dyn Host>, cx: &App) -> Option<Button> {
    let workflows = app.workflows(cx)?;
    let run = workflows.open_run()?.id().clone();
    let ready = course(workflows, &run).pause?;
    let text = t(cx);
    let sent = is_sent(workflows, &run, |command| {
        matches!(command, Command::Pause(_))
    });
    let button = Button::new("workflow-pause")
        .outline()
        .small()
        .icon(Lucide::CirclePause)
        .label(text.pause_run)
        .tooltip(text.pause_means)
        .accessibility_label(format!("{}. {}", text.pause_run, text.pause_means))
        .loading(sent)
        .disabled(!ready)
        .on_click(move |_, _, cx| app.pause(&run, cx));
    Some(button)
}

/// The button that ends the open run, once the user confirmed which work
/// stops with it. `None` unless a run that can end is open.
pub(crate) fn cancel_button(app: Rc<dyn Host>, cx: &App) -> Option<Button> {
    let workflows = app.workflows(cx)?;
    let run = workflows.open_run()?.id().clone();
    let ready = course(workflows, &run).cancel?;
    let sent = is_sent(workflows, &run, |command| {
        matches!(command, Command::Cancel(_))
    });
    let button = Button::new("workflow-cancel")
        .outline()
        .small()
        .label(t(cx).cancel_run)
        .loading(sent)
        .disabled(!ready)
        .on_click(move |_, window, cx| confirm_cancel(app.clone(), run.clone(), window, cx));
    Some(button)
}

/// Asks before `run` ends, and names the agents that stop as they start and
/// finish meanwhile. One that is not on screen goes by its title.
pub(in crate::workflows) fn confirm_cancel(
    app: Rc<dyn Host>,
    run: WorkflowRunId,
    window: &mut Window,
    cx: &mut App,
) {
    let titled = app
        .workflows(cx)
        .filter(|_| open_id(&*app, cx).as_ref() != Some(&run))
        .and_then(|workflows| workflows.run(&run))
        .map(|run| names(&run.workflow, cx).title(run).to_owned());
    let (ended, is_titled) = (run.clone(), titled.is_some());
    let cancel = move |app: &dyn Host, cx: &mut App| {
        // Another run can have come on screen, from a notification.
        if is_titled || open_id(app, cx).as_ref() == Some(&ended) {
            app.cancel(&ended, cx);
        }
    };
    let cancel = on_this_server(app.clone(), cancel, cx);
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let text = t(cx);
        let workflows = app.workflows(cx);
        let open = workflows.and_then(Workflows::open_run);
        // Only the steps of the open run are here.
        let open = open.filter(|open| titled.is_none() || *open.id() == run);
        let run_open = open.and_then(|open| workflows?.run(open.id()));
        let names = names(run_open.map_or("", |run| &run.workflow), cx);
        let stops = match open.and_then(OpenRun::working_agents) {
            Some(steps) => listed(&steps, names)
                .map_or_else(|| text.stops_none.to_owned(), |steps| (text.stops)(&steps)),
            None => text.stops_unknown.to_owned(),
        };
        let title = titled.as_deref();
        let title = title.map_or_else(|| text.cancel_title.to_owned(), text.cancel_named);
        let cancel = cancel.clone();
        tern_ui::surfaces::alert(alert, cx)
            .title(title)
            .description(format!("{stops} {}", text.cancel_is_final))
            .ok_text(text.cancel_ok)
            .cancel_text(text.keep_going)
            .ok_variant(ButtonVariant::Danger)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                cancel(cx);
                true
            })
    });
}

fn open_id(app: &dyn Host, cx: &App) -> Option<WorkflowRunId> {
    let open = app.workflows(cx)?.open_run()?;
    Some(open.id().clone())
}
