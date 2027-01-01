//! The agent of the picked step: which one it has, whether the user can give it
//! another, and the one they are picking. The app's own model picker picks it
//! ([`super::Drawn::agent_picker`]), so a step takes what a thread does.
//!
//! What the user picks changes nothing until they apply it, here or by having a
//! step that failed tried again.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::ids::WorkflowRunId;
use tern_protocol::workflow::WorkflowAgentLock;
use tern_scheduled::workflows::state::agents::{AgentEdit, AgentEditing, Missed, Pick, Reach};
use tern_scheduled::workflows::state::{OpenRun, Standing, Workflows};
use tern_scheduled::workflows::steps::{Step, StepAgent};
use tern_ui::look::{self, Lucide};
use tern_ui::one_line::one_line;

use super::inspector::Part;
use super::question::{aside, complaint, tinted};
use super::run::{fact, fact_over};
use super::steps::Shown;
use super::{WorkflowsPage, names};
use text::t;

pub(super) mod text;

/// What the page followed of the picker in the last frame.
#[derive(Default)]
pub(super) struct Followed {
    /// The step the picker could be opened for.
    offered: Option<(WorkflowRunId, String)>,
    /// The step that is to be tried again.
    again: Option<(WorkflowRunId, String)>,
}

/// The mark on a step's card for whether it takes another agent. None while
/// nobody knows, as without a connection.
pub(super) fn mark(agent: Option<StepAgent>, shown: &Shown) -> Option<Icon> {
    let icon = match agent? {
        StepAgent::Open if shown.stale => return None,
        StepAgent::Open => Lucide::Pencil,
        StepAgent::OnRetry | StepAgent::Locked(_) => Lucide::Lock,
    };
    Some(Icon::new(icon).size_3().flex_none())
}

impl WorkflowsPage {
    /// What the app's picker is to do now, in this order: `true` opens it. It
    /// closes once the step it was there for takes no other agent, or is not
    /// picked any more, and opens for a step the user wants tried again, which
    /// then shows beside the flow.
    pub(super) fn follow_agent(&mut self, workflows: Option<&Workflows>) -> Vec<bool> {
        let open = workflows.and_then(Workflows::open_run);
        let named = |open: &OpenRun, step: &str| (open.id().clone(), step.to_owned());
        let offered = open
            .filter(|_| workflows.is_some_and(Workflows::can_pick_agent))
            .and_then(|open| Some(named(open, open.step()?)));
        let again = open.and_then(|open| {
            let edit = open.agent_edit().filter(|edit| edit.is_retry())?;
            Some(named(open, edit.step()))
        });
        let before = std::mem::replace(&mut self.agent, Followed { offered, again });
        let closes = before.offered.is_some() && before.offered != self.agent.offered;
        let opens = self.agent.again.is_some() && before.again != self.agent.again;
        if opens {
            self.inspector.show(Part::Step);
        }
        let turns = [closes.then_some(false), opens.then_some(true)];
        turns.into_iter().flatten().collect()
    }

    /// Whether the user is picking an agent, which Esc puts away first.
    pub(super) fn is_picking_agent(&self, cx: &App) -> bool {
        let workflows = self.app.workflows(cx);
        workflows.is_some_and(|workflows| {
            let edit = workflows.open_run().and_then(OpenRun::agent_edit);
            edit.is_some_and(is_shown) && !workflows.is_changing_agents()
        })
    }

    /// The model `step` works on, and with it what the user can do about it and
    /// is doing.
    pub(super) fn render_agent(
        &self,
        step: &Step,
        shown: &Shown,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let name = super::text::t(cx).model;
        let model = shown.model(step);
        let app = self.app.clone();
        let workflows = app.workflows(cx)?;
        let open = workflows.open_run()?;
        let missed = open.missed().map(|missed| self.render_missed(missed, cx));
        let Some(agent) = shown.agent(step) else {
            // Nothing can be changed about it: it is no agent's, or the server
            // is an older one.
            let model = model.map(|model| one_line("model", model));
            return (model.is_some() || missed.is_some()).then(|| {
                let about = v_flex().gap_2().children(model).children(missed);
                fact(name, about, cx)
            });
        };
        let edit = open.agent_edit().filter(|edit| edit.step() == step.name);
        let picks = match agent {
            StepAgent::Open => true,
            StepAgent::OnRetry => edit.is_some(),
            StepAgent::Locked(_) => false,
        };
        let picker = picks.then(|| self.render_picker(workflows, cx)).flatten();
        let has_picker = picker.is_some();
        let has = match picker {
            Some(picker) => picker,
            None => h_flex()
                .gap_1p5()
                .children(model.map(|model| one_line("model", model)))
                .children(
                    mark(Some(agent), shown)
                        .map(|mark| mark.text_color(cx.theme().muted_foreground)),
                ),
        };
        // Without a connection nothing can be changed, whatever the step takes.
        let waits = match workflows.standing() {
            _ if matches!(agent, StepAgent::Locked(_)) => None,
            Standing::Loaded => shown.stale.then_some(t(cx).updating),
            _ => Some(t(cx).offline),
        };
        let about = match edit.filter(|edit| is_shown(edit)) {
            Some(edit) => self
                .render_edit(workflows, edit, step, shown, cx)
                .children(waits.map(|waits| aside(waits, cx))),
            None => v_flex()
                .gap_2()
                .child(render_takes(agent, waits, cx))
                .children(
                    (agent == StepAgent::OnRetry).then(|| self.render_retry(waits.is_none(), cx)),
                ),
        };
        let about = v_flex()
            .debug_selector(|| "workflow-agent".into())
            .map(|about| match has_picker {
                true => about.gap_2(),
                false => about.gap_1(),
            })
            .child(has)
            .child(about)
            .children(missed.map(|missed| div().py_1().child(missed)));
        Some(match has_picker {
            true => fact_over(name, about, cx),
            false => fact(name, about, cx),
        })
    }

    /// The app's model picker, and the way back to the plan's agent.
    fn render_picker(&self, workflows: &Workflows, cx: &Context<Self>) -> Option<Div> {
        let theme = cx.theme();
        let picker = self.app.agent_picker(cx)?;
        let picker = div()
            .min_w_0()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.input)
            .child(picker);
        let edit = workflows.open_run().and_then(OpenRun::agent_edit);
        let planned = edit.and_then(AgentEdit::pick) == Some(&Pick::Planned);
        let app = self.app.clone();
        let label = t(cx).to_planned;
        let to_planned = look::icon_button("workflow-agent-planned", Lucide::RotateCcw, label)
            .accessibility_label(label)
            .disabled(planned || !workflows.can_pick_agent())
            .on_click(move |_, _, cx| {
                app.edit_agent(AgentEditing::Pick(Pick::Planned), cx);
            });
        Some(
            h_flex()
                .gap_1()
                .child(self.stops.group("workflow-agent-picker", picker, cx))
                .child(self.stops.button("workflow-agent-planned", to_planned, cx)),
        )
    }

    /// The button that has the user pick the agent a step is tried again by.
    fn render_retry(&self, ready: bool, cx: &Context<Self>) -> Div {
        let app = self.app.clone();
        let button = Button::new("workflow-agent-retry")
            .outline()
            .small()
            .label(t(cx).retry)
            .disabled(!ready)
            .on_click(move |_, _, cx| app.edit_agent(AgentEditing::Start, cx));
        h_flex().child(self.stops.button("workflow-agent-retry", button, cx))
    }

    /// What the user picked and is yet to apply: for which steps, in place of
    /// which agent, and the buttons for it.
    fn render_edit(
        &self,
        workflows: &Workflows,
        edit: &AgentEdit,
        step: &Step,
        shown: &Shown,
        cx: &Context<Self>,
    ) -> Div {
        let text = t(cx);
        let names = names(&shown.run.workflow, cx);
        let of_role = workflows.steps_of_role();
        let reach = (!edit.is_retry() && of_role.len() > 1)
            .then(|| self.render_reach(edit.reach(), workflows.is_changing_agents(), cx));
        let means = match edit.reach() {
            _ if edit.is_retry() => Some((text.retry_means)(&names.step(step.name))),
            Reach::Role if reach.is_some() => {
                let steps = of_role.iter().map(|step| step.name);
                Some((text.changes)(&names.steps(steps)))
            }
            _ => None,
        };
        // Which one it has shows where the picked one does not.
        let had = shown.model(step).filter(|had| {
            let picked = workflows.picked_agent();
            edit.pick().is_some()
                && picked.and_then(|agent| shown.model_name(agent)).as_ref() != Some(had)
        });
        let failure = workflows
            .failed_change()
            .map(|failure| complaint(text.failed(failure), cx));
        let sending = workflows.is_changing_agents();
        let apply = {
            let app = self.app.clone();
            Button::new("workflow-agent-apply")
                .primary()
                .small()
                .label(match edit.is_retry() {
                    true => text.retry_with,
                    false => text.apply,
                })
                .loading(sending)
                .disabled(workflows.change_agents().is_none())
                .on_click(move |_, _, cx| app.change_agents(cx))
        };
        let cancel = {
            let app = self.app.clone();
            Button::new("workflow-agent-cancel")
                .ghost()
                .small()
                .label(text.cancel)
                .disabled(sending)
                .on_click(move |_, _, cx| app.edit_agent(AgentEditing::Leave, cx))
        };
        // Apart from the facts below.
        v_flex()
            .gap_2()
            .pb_1()
            .children(had.map(|had| aside(&(text.now)(&had), cx)))
            .children(reach)
            .children(means.map(|means| aside(&means, cx)))
            .children(failure)
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .child(self.stops.button("workflow-agent-apply", apply, cx))
                    .child(self.stops.button("workflow-agent-cancel", cancel, cx)),
            )
    }

    /// Whether the pick is for this step alone or for all that do the same.
    fn render_reach(&self, current: Reach, sending: bool, cx: &Context<Self>) -> Stateful<Div> {
        let text = t(cx);
        let theme = cx.theme();
        let (muted, foreground, accent, ring) = (
            theme.muted_foreground,
            theme.foreground,
            theme.accent,
            theme.ring,
        );
        let choices = [
            (Reach::Step, "workflow-agent-step", text.this_step),
            (Reach::Role, "workflow-agent-role", text.whole_role),
        ];
        // No wider than its choices, which stand below each other without room.
        h_flex()
            .id("workflow-agent-reach")
            .role(Role::RadioGroup)
            .aria_label(text.reach)
            .flex_wrap()
            .self_start()
            .p_0p5()
            .gap_0p5()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .children(choices.map(|(reach, id, label)| {
                let chosen = reach == current;
                let app = self.app.clone();
                let focus = self.stops.focus(&id.into(), cx).tab_index(0).tab_stop(true);
                let choice = h_flex()
                    .id(id)
                    .track_focus(&focus)
                    .role(Role::RadioButton)
                    .aria_label(label)
                    .aria_selected(chosen)
                    .aria_toggled(match chosen {
                        true => accesskit::Toggled::True,
                        false => accesskit::Toggled::False,
                    })
                    .px_2p5()
                    .h_6()
                    .rounded_sm()
                    .border_1()
                    .border_color(transparent_black())
                    .focus_visible(move |style| style.border_color(ring))
                    .map(|choice| match chosen {
                        true => choice.bg(accent).font_medium().text_color(foreground),
                        false => choice.text_color(muted),
                    })
                    .when(!sending, |choice| {
                        choice
                            .cursor_pointer()
                            .hover(move |style| style.text_color(foreground))
                            .on_click(move |_, _, cx| {
                                app.edit_agent(AgentEditing::Reach(reach), cx);
                            })
                    })
                    .child(label);
                self.stops.stop(id, focus, choice)
            }))
    }

    /// Why the step kept its agent, though the user was picking another.
    fn render_missed(&self, missed: Missed, cx: &Context<Self>) -> Stateful<Div> {
        let text = t(cx);
        let warning = cx.theme().warning;
        let line = (text.missed)(missed);
        let app = self.app.clone();
        let id = "workflow-agent-missed-dismiss";
        let dismiss = look::row_icon_button(id, IconName::Close, text.dismiss)
            .accessibility_label(text.dismiss)
            .on_click(move |_, _, cx| app.edit_agent(AgentEditing::Leave, cx));
        tinted(warning)
            .id("workflow-agent-missed")
            .debug_selector(|| "workflow-agent-missed".into())
            .role(Role::Alert)
            .aria_label(line)
            .child(
                h_flex()
                    .items_start()
                    .gap_1p5()
                    .child(
                        Icon::new(Lucide::CircleAlert)
                            .size_3p5()
                            .flex_none()
                            .mt_0p5()
                            .text_color(warning),
                    )
                    .child(div().flex_1().min_w_0().child(line))
                    .child(self.stops.button(id, dismiss, cx)),
            )
    }
}

/// Whether the step takes another `agent`, or what that `waits` for. Where there
/// is nothing to do about it, why it does not is on one line.
fn render_takes(agent: StepAgent, waits: Option<&'static str>, cx: &App) -> AnyElement {
    let line = waits.unwrap_or((t(cx).takes)(agent));
    match agent {
        StepAgent::Locked(lock) if lock != WorkflowAgentLock::Failed => {
            one_line("workflow-agent-locked", line)
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .into_any_element()
        }
        _ => aside(line, cx).into_any_element(),
    }
}

/// Whether there is something of `edit` to apply or to put away: looking at the
/// picker alone is neither.
fn is_shown(edit: &AgentEdit) -> bool {
    edit.pick().is_some() || edit.is_retry()
}
