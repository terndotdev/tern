//! The open workflow: where it stands over its steps with what each may do, and
//! for beside them what a person approves of it, the step that is picked, and
//! what else there is to know, such as what a start gives it.

use std::rc::Rc;

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_core::timestamps;
use tern_protocol::server::ConfirmPublishing;
use tern_protocol::shell::ModelSelection;
use tern_protocol::workflow::{
    WorkflowDefinition, WorkflowDefinitionMark, WorkflowInputKind, WorkflowPath, WorkflowPlan,
    WorkflowPlanStep, WorkflowStartKind, WorkflowStepKind, WorkflowTemplate,
};
use tern_providers_interface::{ModelChoice, modes};
use tern_scheduled::workflows::layout::Flow;
use tern_scheduled::workflows::names::Names;
use tern_scheduled::workflows::state::library::{
    Browsing, DefinitionState, Entry, Library, OpenEntry, Side, agent_words, permissions,
};
use tern_scheduled::workflows::state::{Standing, Workflows};
use tern_scheduled::workflows::{Command, steps};
use tern_ui::look::{self, Lucide};
use tern_ui::one_line::{one_line, one_line_of};
use tern_ui::room::in_room;
use tern_ui::surfaces;

use super::super::inspector::{self, Asks, Item, Part};
use super::super::launcher::Purpose;
use super::super::question::{aside, failure_card, tinted};
use super::super::rows::Place;
use super::super::run::{WIDTH, fact, fact_over, facts, heading, note, section, skeleton};
use super::super::steps::stands_for;
use super::super::text::t as page;
use super::super::{
    Host, Leave, flow, launcher, list, marks, names, on_this_server, open_pane, tabs,
};
use super::text::{Text, t};
use super::{LibraryPane, definition_title, title};
use crate::{host, pickers};

/// What the steps of the open workflow are drawn from besides themselves.
struct Shown<'a> {
    open: &'a OpenEntry,
    names: Names<'a>,
    /// What a start gives it, and which of that names the agents.
    template: &'a WorkflowTemplate,
    /// The models the server can run now.
    models: Vec<ModelChoice>,
    /// When a person confirms what the server publishes.
    confirm: ConfirmPublishing,
}

impl Shown<'_> {
    fn agent(&self, selection: Option<&ModelSelection>, of_project: bool, cx: &App) -> String {
        let text = t(cx);
        let unpicked = match of_project {
            true => text.project_model,
            false => text.picked_at_start,
        };
        selection
            .and_then(|selection| pickers::agent_name(&self.models, selection))
            .unwrap_or_else(|| unpicked.to_owned())
    }

    /// What the agent of `step` runs on. One of tern's own workflows has agents
    /// once a start names them.
    fn model(&self, step: &WorkflowPlanStep, cx: &App) -> String {
        let role = self.words(step, "role");
        let mut inputs = self.template.inputs.iter();
        let role = inputs.find(|input| Some(input.name.as_str()) == role);
        let of_project = role.is_some_and(|role| role.kind == WorkflowInputKind::ProjectModel);
        let planned = step.model_selection.as_ref();
        self.agent(planned.filter(|_| role.is_some()), of_project, cx)
    }

    /// What the definition says under `field` of what the agent of `step`
    /// does.
    fn words(&self, step: &WorkflowPlanStep, field: &str) -> Option<&str> {
        agent_words(self.open.content()?, &step.name, field)
    }

    /// The access mode `step` works in, and whether it is one of its own.
    fn mode(&self, step: &WorkflowPlanStep, cx: &App) -> Option<String> {
        let access = step.access.as_ref()?;
        Some(mode_label(access.runtime_mode.as_deref(), cx))
    }

    /// The two lines under a step's name: what it may do, and who does it.
    fn lines(&self, step: &WorkflowPlanStep, cx: &App) -> [String; 2] {
        let text = t(cx);
        let kind = || (page(cx).step_kind)(step.kind).to_owned();
        match step.kind {
            WorkflowStepKind::Agent => [
                self.mode(step, cx).unwrap_or_else(kind),
                self.model(step, cx),
            ],
            WorkflowStepKind::Ask => {
                let choices = step.question.as_ref();
                let choices = choices.map_or(0, |question| question.choices.len());
                [text.you_decide.into(), (text.choice_count)(choices)]
            }
            WorkflowStepKind::Step => {
                let does = publishes(step, self.confirm, text).unwrap_or(text.only_reads);
                [kind(), does.into()]
            }
            _ => [kind(), String::new()],
        }
    }

    /// Where the run goes from `step`, one line for each way.
    fn ways(&self, step: &WorkflowPlanStep, cx: &App) -> Vec<String> {
        let text = t(cx);
        let way = |path: &WorkflowPath| {
            let to = match path.steps.is_empty() {
                true => text.ends.to_owned(),
                false => self.names.steps(path.steps.iter().map(String::as_str)),
            };
            match path.when.as_deref() {
                Some(when) => format!("{}: {to}", self.names.choice(when)),
                None if step.next.len() > 1 => format!("{}: {to}", text.otherwise),
                None => to,
            }
        };
        step.next.iter().map(way).collect()
    }
}

/// Whether `workflow` can have a run now that starts as `start` says. `None` for
/// one that does not start so: a definition no one approved, or one that says
/// so.
pub(in super::super) fn starts(
    app: &dyn Host,
    workflow: &str,
    start: WorkflowStartKind,
    cx: &App,
) -> Option<bool> {
    let workflows = app.workflows(cx)?;
    let offered = workflows.offered(workflow)?;
    let allowed = match start {
        WorkflowStartKind::Manual => app.is_on(cx),
        _ => workflows.can_schedule(),
    };
    let ready = allowed && workflows.can_start(workflow, start);
    offered.starts.contains(&start).then_some(ready)
}

/// Whether the definition `name` can be deleted now.
pub(in super::super) fn can_delete(workflows: &Workflows, name: &str) -> bool {
    let sent = workflows.command_on_definition(name);
    workflows.can_remove() && sent.is_none_or(|sent| sent.failure().is_some())
}

/// Asks before the definition `name`, which goes by `title`, is deleted.
pub(in super::super) fn confirm_delete(
    app: Rc<dyn Host>,
    name: String,
    title: String,
    window: &mut Window,
    cx: &mut App,
) {
    let delete = on_this_server(app, move |app, cx| app.remove_definition(&name, cx), cx);
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let text = t(cx);
        let delete = delete.clone();
        surfaces::alert(alert, cx)
            .title((text.delete_title)(&title))
            .description(text.delete_about)
            .ok_text(text.delete_ok)
            .cancel_text(text.keep)
            .ok_variant(ButtonVariant::Danger)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                delete(cx);
                true
            })
    });
}

/// What the access mode `id` is called.
fn mode_label(id: Option<&str>, cx: &App) -> String {
    let locale = tern_ui::text::locale(cx);
    id.map_or(t(cx).mode_later, |id| modes::runtime_mode_label(id, locale))
        .to_owned()
}

/// What is to be known of a `step` that can send something where others see it.
/// The server itself only does once what goes out was confirmed, by a person or
/// by their settings.
fn publishes(
    step: &WorkflowPlanStep,
    confirm: ConfirmPublishing,
    text: &Text,
) -> Option<&'static str> {
    let access = step.access.as_ref().filter(|access| access.publishes);
    access.map(|_| match step.kind {
        WorkflowStepKind::Step => (text.publishes_confirmed)(confirm),
        _ => text.publishes,
    })
}

impl LibraryPane {
    /// The open workflow, with the way back to the list when it takes the
    /// list's place.
    pub(super) fn render_open(&self, back: bool, cx: &Context<Self>) -> AnyElement {
        let back = back.then(|| {
            let (app, focus) = (self.app.clone(), self.focus.clone());
            let leave: Leave = Box::new(move |window, cx| {
                focus.focus(window, cx);
                app.browse(Browsing::Leave, cx);
            });
            ("workflow-library-back", t(cx).back, leave)
        });
        let body = in_room(cx.processor(Self::render_parts));
        open_pane(inspector::under(self.render_heading(cx), body), back, cx)
    }

    /// Takes in what there is to say of the open workflow, and whether that has
    /// a place beside its steps.
    pub(in super::super) fn follow(&mut self, workflows: &Workflows) -> Option<inspector::Open> {
        let library = workflows.library();
        let open = library.and_then(Library::open);
        self.turn_to(open.map(OpenEntry::workflow));
        let (library, open) = library.zip(open)?;
        let entry = workflows.entry(open.workflow());
        let needs = match &entry {
            Some(Entry::Definition(definition)) => needs(workflows, definition, open),
            _ => 0,
        };
        let entry = entry.as_ref();
        let steps = open.plan().is_some() && entry.is_some_and(|it| template(it, open).is_some());
        let asks = Asks {
            open: needs,
            closed: 0,
        };
        self.inspector.follow(asks, steps, open.step());
        Some(inspector::Open {
            item: Item::Workflow(open.workflow().to_owned()),
            beside: entry.is_some() && (steps || waits(library, open)),
            calls: needs > 0 || (steps && open.failure().is_some()),
        })
    }

    /// The steps of the open workflow under its heading, in the `room` there,
    /// or what there is to say of it instead.
    fn render_parts(
        &mut self,
        room: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let text = t(cx);
        let app = self.app.clone();
        let Some((workflows, library, open)) = app.workflows(cx).and_then(opened) else {
            return div().into_any_element();
        };
        let entry = workflows.entry(open.workflow());
        if let Some((plan, shown)) = entry
            .as_ref()
            .and_then(|entry| shown(entry, open, &*self.app, cx))
        {
            return self.render_steps(plan, &shown, room.size, window, cx);
        }
        // None of another workflow's are left for the keys to go to.
        self.steps.draw(Vec::new(), Place::Flow, None, window, cx);
        let wait = match &entry {
            Some(_) if !waits(library, open) => return self.render_beside(cx),
            None if *library.standing() == Standing::Loaded => {
                let hint = Some(text.gone_hint.into());
                return look::empty_state(Lucide::Workflow, text.gone, hint, cx).into_any_element();
            }
            Some(_) if open.needs_project() && open.failure().is_none() => {
                aside(text.needs_project, cx).into_any_element()
            }
            _ => match self.render_failure(open, cx) {
                Some(failure) => failure,
                None => skeleton(text.loading_open, cx).into_any_element(),
            },
        };
        let surface = flow::surface(room.size, cx);
        surface.px_4().py_3().child(wait).into_any_element()
    }

    /// What there is to say of the open workflow beside its steps.
    pub(in super::super) fn render_beside(&self, cx: &Context<Self>) -> AnyElement {
        let parts = cx.processor(|pane: &mut Self, _: Bounds<Pixels>, _, cx| {
            let app = pane.app.clone();
            let opened = app.workflows(cx).and_then(opened);
            let parts = opened.and_then(|(workflows, _, open)| {
                let entry = workflows.entry(open.workflow())?;
                Some(pane.render_inspector(workflows, &entry, open, cx))
            });
            parts.unwrap_or_else(|| div().into_any_element())
        });
        in_room(parts).into_any_element()
    }

    fn render_inspector(
        &self,
        workflows: &Workflows,
        entry: &Entry,
        open: &OpenEntry,
        cx: &Context<Self>,
    ) -> AnyElement {
        let drawn = shown(entry, open, &*self.app, cx);
        let drawn = drawn.as_ref().map(|(plan, shown)| (*plan, shown));
        let mut content = Vec::new();
        // Without the steps, it stands in their place.
        if drawn.is_some() {
            content.extend(self.render_failure(open, cx));
        }
        match (self.inspector.part(), entry, drawn) {
            (Part::Asks, Entry::Definition(definition), _) => {
                content.extend(self.render_standing(workflows, definition, open, cx));
            }
            (Part::Step, _, Some((plan, shown))) => content.push(render_step(plan, shown, cx)),
            _ => content.push(self.render_overview(entry, open, drawn, cx)),
        }
        let pane = cx.entity();
        let choose = move |part, _: &mut Window, cx: &mut App| {
            pane.update(cx, |pane, cx| {
                pane.inspector.show(part);
                cx.notify();
            });
        };
        let tabs = self.inspector.tabs(&self.fixed, choose, cx);
        self.inspector.render(Some(tabs), content, cx)
    }

    /// Why the workflow could not be read, with the button that reads it again.
    fn render_failure(&self, open: &OpenEntry, cx: &App) -> Option<AnyElement> {
        let text = t(cx);
        let failure = open.failure()?;
        let reason = text.refused(failure).map(str::to_owned);
        let reason = reason.unwrap_or_else(|| page(cx).failure(failure));
        let again = list::try_again(
            "workflow-definition-retry",
            &self.app,
            |app, cx| app.browse(Browsing::Refresh, cx),
            cx,
        );
        let note = note(cx.theme().danger, (text.open_unread)(&reason)).child(again);
        Some(div().max_w(px(WIDTH)).pb_3().child(note).into_any_element())
    }

    /// What the workflow is for, who saved and approved it, what may start it
    /// and what a start gives it, and all of it as its file has it.
    fn render_overview(
        &self,
        entry: &Entry,
        open: &OpenEntry,
        drawn: Option<(&WorkflowPlan, &Shown)>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let text = t(cx);
        let template = template(entry, open);
        let about = match entry {
            Entry::Definition(_) => template.and_then(|template| template.description.clone()),
            Entry::BuiltIn(_) => names(open.workflow(), cx).about().map(str::to_owned),
        };
        let starts = template.map(|template| {
            let starts = template.starts.iter();
            let starts: Vec<_> = starts.filter_map(|start| text.start(*start)).collect();
            starts.join(", ")
        });
        let starts = (text.starts, starts.filter(|starts| !starts.is_empty()));
        let known = match entry {
            Entry::Definition(definition) => {
                let state = DefinitionState::of(definition);
                let approved = definition.approved.as_ref();
                let approved = approved.map(|approved| {
                    let version = (text.version)(approved.version);
                    format!("{version}, {}", when(&approved.mark, cx))
                });
                let saved = definition.saved.as_ref().map(|saved| when(saved, cx));
                let saved = saved.or_else(|| Some(text.by_hand.to_owned()));
                facts(
                    [
                        (text.name, Some(definition.name.clone())),
                        (
                            text.saved,
                            saved.filter(|_| state != DefinitionState::Missing),
                        ),
                        (text.approved, approved),
                        starts,
                    ],
                    cx,
                )
            }
            Entry::BuiltIn(_) => facts([starts], cx),
        };
        let permissions = drawn.map(|(plan, shown)| {
            let permissions = section(text.permissions, cx).pt_4();
            permissions.child(render_permissions(plan, shown, cx))
        });
        let inputs = drawn.map(|(_, shown)| render_inputs(shown, cx));
        v_flex()
            .w_full()
            .children(about.map(|about| div().pb_3().text_sm().child(about)))
            .child(known)
            .children(permissions)
            .children(inputs.into_iter().flatten())
            .children(self.render_whole(open, cx))
            .into_any_element()
    }

    /// The button that has the workflow run, now or on a schedule as `purpose`
    /// says. `None` for one that does not start so: a definition no one
    /// approved, or one that says so.
    fn launch_button(
        &self,
        workflows: &Workflows,
        entry: &Entry,
        purpose: Purpose,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let text = t(cx);
        let workflow = entry.workflow().to_owned();
        let (id, label, start) = match purpose {
            Purpose::Start(_) => ("workflow-start", text.start, WorkflowStartKind::Manual),
            _ => (
                "workflow-schedule",
                text.schedule,
                WorkflowStartKind::Schedule,
            ),
        };
        let ready = starts(&*self.app, &workflow, start, cx)?;
        // The approval is what a change is read for.
        let first = start == WorkflowStartKind::Manual && !workflows.can_approve();
        let button = Button::new(id).small();
        let button = match first {
            true => button.primary(),
            false => button.outline(),
        };
        let (app, pane) = (self.app.clone(), cx.weak_entity());
        let title = SharedString::from(title(entry, cx));
        let button = button
            .label(label)
            .disabled(!ready)
            .on_click(move |_, window, cx| {
                let (app, purpose) = (app.clone(), purpose.clone());
                let (workflow, title) = (workflow.clone(), title.clone());
                launcher::open(app, workflow, title, purpose, pane.clone(), window, cx);
            });
        Some(self.fixed.button(id, button, cx))
    }

    /// The button that deletes `definition`, once the user confirmed it.
    fn delete_button(
        &self,
        workflows: &Workflows,
        definition: &WorkflowDefinition,
        cx: &App,
    ) -> Div {
        let sent = workflows.command_on_definition(&definition.name);
        let sent = sent.filter(|sent| sent.failure().is_none());
        let deleting = sent.is_some_and(|it| matches!(it.command(), Command::RemoveDefinition(_)));
        let title = definition_title(definition).to_owned();
        let (app, name) = (self.app.clone(), definition.name.clone());
        let button = Button::new("workflow-delete")
            .outline()
            .small()
            .label(t(cx).delete)
            .loading(deleting)
            .disabled(!can_delete(workflows, &definition.name))
            .on_click(move |_, window, cx| {
                confirm_delete(app.clone(), name.clone(), title.clone(), window, cx)
            });
        self.fixed.button("workflow-delete", button, cx)
    }

    /// What keeps a definition from being used as its file has it, and the way
    /// out of that: what is wrong with the file, that it changed meanwhile, or
    /// the approval.
    fn render_standing(
        &self,
        workflows: &Workflows,
        definition: &WorkflowDefinition,
        open: &OpenEntry,
        cx: &Context<Self>,
    ) -> Vec<AnyElement> {
        let text = t(cx);
        let theme = cx.theme();
        let state = DefinitionState::of(definition);
        let used = definition.approved.as_ref();
        let used = used.map(|approved| (text.still_used)(approved.version));
        let mut parts = Vec::new();
        match state {
            DefinitionState::Invalid => {
                let problem = definition.problem.clone();
                let lines = [Some(text.invalid.to_owned()), problem, used];
                let lines: Vec<_> = lines.into_iter().flatten().collect();
                parts.push(note(theme.danger, lines.join("\n")));
            }
            DefinitionState::Missing => {
                let lines: Vec<_> = [Some(text.missing.to_owned()), used]
                    .into_iter()
                    .flatten()
                    .collect();
                parts.push(note(theme.warning, lines.join(" ")));
            }
            _ => {}
        }
        let sent = workflows.command_on_definition(&definition.name);
        let failure = sent.and_then(|sent| sent.failure());
        if open.is_outdated() {
            let refused = failure.is_some();
            parts.push(self.render_outdated(open, refused, cx));
        } else if let Some((sent, failure)) = sent.zip(failure) {
            let refused = text.refused(failure);
            let card = failure_card(&self.app, &self.stops, 0, sent, refused, cx);
            parts.extend(card.map(|card| div().child(card)));
        }
        let open_draft = matches!(state, DefinitionState::Draft | DefinitionState::Changed);
        if open_draft && open.side() == Side::Draft && !open.is_outdated() {
            parts.extend(self.render_approval(workflows, definition, open, cx));
        }
        let parts = parts.into_iter();
        parts
            .map(|part| div().pb_3().child(part).into_any_element())
            .collect()
    }

    /// That the file holds something else than what is on screen, and the
    /// button that shows it.
    fn render_outdated(&self, open: &OpenEntry, refused: bool, cx: &Context<Self>) -> Div {
        let text = t(cx);
        let about = match refused {
            true => text.outdated_refused,
            false => text.outdated_hint,
        };
        let app = self.app.clone();
        let latest = Button::new("workflow-latest")
            .primary()
            .small()
            .label(text.show_latest)
            .loading(open.is_reading())
            .disabled(open.is_reading())
            .on_click(move |_, _, cx| app.browse(Browsing::Refresh, cx));
        let card = tinted(cx.theme().warning)
            .id("workflow-outdated")
            .debug_selector(|| "workflow-outdated".into())
            .role(Role::Alert)
            .aria_label(format!("{}. {about}", text.outdated))
            .child(card_heading(Lucide::CircleAlert, text.outdated, cx))
            .child(aside(about, cx))
            .child(h_flex().child(self.stops.button("workflow-latest", latest, cx)));
        div().child(card)
    }

    /// What a person approves: what the agents may do, in which content, and
    /// the button for it. `None` until the content is there to read.
    fn render_approval(
        &self,
        workflows: &Workflows,
        definition: &WorkflowDefinition,
        open: &OpenEntry,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let text = t(cx);
        let content = open.content()?;
        // What is on screen, which the approval names.
        let hash = open.detail()?.definition.hash.clone()?;
        let (heading, about) = match &definition.approved {
            Some(approved) => (
                text.review_change,
                (text.review_change_about)(approved.version),
            ),
            None => (text.review, text.review_about.to_owned()),
        };
        let shown = Shown {
            open,
            names: names(open.workflow(), cx),
            template: &content.template,
            models: Vec::new(),
            confirm: self.app.autonomy(cx).confirm_publishing,
        };
        let sent = workflows.command_on_definition(&definition.name);
        let sent = sent.filter(|sent| sent.failure().is_none());
        let approving = sent.map(|sent| matches!(sent.command(), Command::Approve(_)));
        let short = hash.strip_prefix("sha256:").unwrap_or(&hash);
        let short: String = short.chars().take(12).collect();
        let app = self.app.clone();
        let approve = Button::new("workflow-approve")
            .primary()
            .small()
            .label(text.approve)
            .accessibility_label(format!(
                "{}. {}",
                text.approve,
                definition_title(definition)
            ))
            .loading(approving == Some(true))
            .disabled(sent.is_some() || !workflows.can_approve())
            .on_click(move |_, _, cx| app.approve(&hash, cx));
        let offline = !workflows.can_remove();
        let theme = cx.theme();
        let card = tinted(theme.warning)
            .id("workflow-approval")
            .debug_selector(|| "workflow-approval".into())
            .role(Role::Group)
            .aria_label(heading)
            .child(card_heading(Lucide::ShieldAlert, heading, cx))
            .child(aside(&about, cx))
            .child(
                section(text.permissions, cx)
                    .pt_1()
                    .child(render_permissions(&content.plan, &shown, cx)),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .pt_1()
                    .gap_3()
                    .child(self.stops.button("workflow-approve", approve, cx))
                    .child(
                        h_flex()
                            .gap_1p5()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(text.hash)
                            .child(
                                div()
                                    .font_family(theme.mono_font_family.clone())
                                    .child(short),
                            ),
                    ),
            )
            .children(offline.then(|| aside(text.approve_offline, cx)));
        Some(div().child(card))
    }

    /// The title of the workflow with what there is to do with it, and where it
    /// stands. With a change to approve, tabs go between what the file has now
    /// and what was approved.
    fn render_heading(&self, cx: &Context<Self>) -> Option<Div> {
        let workflows = self.app.workflows(cx)?;
        let open = workflows.library()?.open()?;
        let entry = workflows.entry(open.workflow())?;
        let text = t(cx);
        let sides = open.has_both_sides().then(|| {
            let app = self.app.clone();
            tabs::tabs(
                "workflow-sides",
                text.sides,
                [
                    (Side::Draft, text.draft_side, "workflow-side-draft".into()),
                    (
                        Side::Approved,
                        text.approved_side,
                        "workflow-side-approved".into(),
                    ),
                ],
                open.side(),
                false,
                move |side, _, cx| app.browse(Browsing::Show(side), cx),
                cx,
            )
        });
        let sides = sides.map(|sides| sides.flex_none().into_any_element());
        let muted = cx.theme().muted_foreground;
        let (word, delete) = match &entry {
            Entry::Definition(definition) => {
                let state = DefinitionState::of(definition);
                let icon = marks::definition_icon(state, cx);
                let color = marks::definition_color(state, cx);
                let delete = self.delete_button(workflows, definition, cx);
                ((icon, (text.state)(state), color), Some(delete))
            }
            Entry::BuiltIn(_) => {
                let icon = Icon::new(Lucide::Workflow).size_3p5().flex_none();
                let icon = icon.text_color(muted).into_any_element();
                ((icon, text.built_in, muted), None)
            }
        };
        let launch = [Purpose::Start(None), Purpose::Schedule]
            .into_iter()
            .filter_map(|purpose| self.launch_button(workflows, &entry, purpose, cx));
        let title = ("workflow-definition-title", title(&entry, cx));
        let buttons = launch.chain(delete).collect();
        Some(heading(title, buttons, word, None, sides, cx))
    }

    /// The steps of `plan` as a flow in the `room` for it.
    fn render_steps(
        &mut self,
        plan: &WorkflowPlan,
        shown: &Shown,
        room: gpui_kit::Size<Pixels>,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let flow = Flow::of_plan(plan, &flow::METRICS);
        let keys = flow.nodes.iter().map(|node| node.step.name.to_owned());
        let picked = shown.open.step().map(str::to_owned);
        let focuses = self
            .steps
            .draw(keys.collect(), Place::Flow, picked.as_ref(), window, cx);
        let cards = flow.nodes.iter().zip(focuses);
        let cards: Vec<_> = cards
            .filter_map(|(node, focus)| {
                let stands_for = stands_for(&node.step, plan, cx);
                Some(self.render_card(node.step.planned?, stands_for, shown, focus, cx))
            })
            .collect();
        let picked = shown.open.step();
        let picked = picked.and_then(|name| flow.nodes.iter().position(|it| it.step.name == name));
        let around = flow::Around {
            label: page(cx).steps,
            room,
            steps: &self.steps,
            view: &self.flow,
            stops: &self.fixed,
            picked,
            opens_at: picked,
            // Nothing ran yet.
            colors: vec![cx.theme().muted_foreground; flow.nodes.len()],
            press_beside: Box::new(cx.listener(|pane, _, _, cx| pane.press_step(None, cx))),
        };
        flow::render(&flow, cards, around, window, cx)
    }

    /// Shows what there is to say of `step`, whose card was pressed, or lets go
    /// of it where that shows already or the press was beside the cards.
    fn press_step(&mut self, step: Option<String>, cx: &mut Context<Self>) {
        let pick = self.inspector.press(step, &self.panel);
        self.flow.show_picked();
        // The app reaches the page, which is busy with this.
        let app = self.app.clone();
        cx.defer(move |cx| app.browse(Browsing::PickStep(pick), cx));
        cx.notify();
    }

    /// A step: its name, then what it may do and how many it stands for, then
    /// who does it.
    fn render_card(
        &self,
        step: &WorkflowPlanStep,
        stands_for: Option<String>,
        shown: &Shown,
        focus: FocusHandle,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let text = t(cx);
        let theme = cx.theme();
        let picked = shown.open.step() == Some(&step.name);
        let name = shown.names.step(&step.name).into_owned();
        let [may, who] = shown.lines(step, cx);
        let publishes = publishes(step, shown.confirm, text);
        let kind = (page(cx).step_kind)(step.kind).to_owned();
        let mut said = vec![name.clone(), kind, may.clone(), who.clone()];
        said.dedup();
        said.extend(stands_for.clone());
        said.extend(publishes.filter(|words| *words != who).map(str::to_owned));
        said.retain(|line| !line.is_empty());
        let pressed = step.name.clone();
        let id = format!("workflow-step-{}", step.name);
        let card = flow::card()
            .id(SharedString::from(id.clone()))
            .debug_selector(move || id)
            .track_focus(&focus)
            .role(Role::ListItem)
            .aria_label(said.join(". "))
            .aria_selected(picked)
            .cursor_pointer()
            .on_click(
                cx.listener(move |pane, _, _, cx| pane.press_step(Some(pressed.clone()), cx)),
            );
        let icon = |icon: Lucide, color: Hsla| {
            let icon = Icon::new(icon).size_3p5().flex_none();
            icon.text_color(color).into_any_element()
        };
        let line = |said: String| {
            let words = div().flex_1().min_w_0().truncate().child(said);
            flow::line(cx).child(words)
        };
        flow::frame(card, picked, None, said.join("\n").into(), cx)
            .child(
                flow::headline(
                    icon(marks::kind_icon(step.kind), theme.muted_foreground),
                    name,
                    theme.foreground,
                )
                .children(publishes.map(|_| icon(Lucide::ShieldAlert, theme.warning))),
            )
            .child(line(may).children(stands_for.map(|many| div().flex_none().child(many))))
            .child(line(who))
    }

    /// The whole of what the open definition says, as its file has it, behind a
    /// button.
    fn render_whole(&self, open: &OpenEntry, cx: &Context<Self>) -> Option<Div> {
        let content = open.content()?;
        let text = t(cx);
        let theme = cx.theme();
        let (label, icon) = match self.whole {
            true => (text.hide_json, IconName::ChevronDown),
            false => (text.show_json, IconName::ChevronRight),
        };
        let button = Button::new("workflow-json")
            .ghost()
            .xsmall()
            .icon(icon)
            .label(label)
            .on_click(cx.listener(|pane, _, _, cx| {
                pane.whole = !pane.whole;
                cx.notify();
            }));
        let whole = self.whole.then(|| {
            let json = serde_json::to_string_pretty(&content.content).unwrap_or_default();
            div()
                .debug_selector(|| "workflow-whole".into())
                .w_full()
                .p_3()
                .rounded(theme.radius_lg)
                .border_1()
                .border_color(look::code_border(cx))
                .bg(look::code_surface(cx))
                .font_family(theme.mono_font_family.clone())
                .text_xs()
                .child(json)
        });
        // Its label starts where the lines above do.
        let button = h_flex()
            .ml_neg_1()
            .child(self.stops.button("workflow-json", button, cx));
        Some(v_flex().pt_4().gap_2().child(button).children(whole))
    }
}

/// How much [`LibraryPane::render_standing`] has to say of `definition`.
fn needs(workflows: &Workflows, definition: &WorkflowDefinition, open: &OpenEntry) -> usize {
    use DefinitionState::{Changed, Draft, Invalid, Missing};
    let state = DefinitionState::of(definition);
    let sent = workflows.command_on_definition(&definition.name);
    let failed = sent.is_some_and(|sent| sent.failure().is_some());
    let hash = open.detail().and_then(|it| it.definition.hash.as_ref());
    let read = open.content().is_some() && hash.is_some();
    let approves = matches!(state, Draft | Changed) && read && open.side() == Side::Draft;
    [
        matches!(state, Invalid | Missing),
        open.is_outdated() || failed,
        approves && !open.is_outdated(),
    ]
    .map(usize::from)
    .iter()
    .sum()
}

/// The workflow that is open in the library of `workflows`.
fn opened(workflows: &Workflows) -> Option<(&Workflows, &Library, &OpenEntry)> {
    let library = workflows.library()?;
    Some((workflows, library, library.open()?))
}

/// The steps of `entry` with what they are drawn from, once they came.
fn shown<'a>(
    entry: &Entry<'a>,
    open: &'a OpenEntry,
    app: &dyn Host,
    cx: &App,
) -> Option<(&'a WorkflowPlan, Shown<'a>)> {
    let shown = Shown {
        open,
        names: names(open.workflow(), cx),
        template: template(entry, open)?,
        models: host::task_choices(cx).models,
        confirm: app.autonomy(cx).confirm_publishing,
    };
    Some((open.plan()?, shown))
}

/// Whether something stands in place of the steps until they came: why they did
/// not, or that they are on their way. A definition can have none to show.
fn waits(library: &Library, open: &OpenEntry) -> bool {
    let comes = open.is_reading() && *library.standing() != Standing::Disconnected;
    open.failure().is_some() || open.needs_project() || comes
}

/// What a start gives `entry` and which of that names its agents, once it is
/// known.
fn template<'a>(entry: &Entry<'a>, open: &'a OpenEntry) -> Option<&'a WorkflowTemplate> {
    match entry {
        Entry::Definition(_) => open.content().map(|content| &content.template),
        Entry::BuiltIn(template) => Some(*template),
    }
}

/// When something was done with a definition, and who did it.
fn when(mark: &WorkflowDefinitionMark, cx: &App) -> String {
    let at = timestamps::day_aware_now(&mark.at, tern_ui::text::locale(cx));
    let who = t(cx).who(mark).map(str::to_owned);
    at.into_iter().chain(who).collect::<Vec<_>>().join(", ")
}

/// The first line of a card that asks something of the user.
fn card_heading(icon: Lucide, line: &'static str, cx: &App) -> Div {
    h_flex()
        .gap_1p5()
        .text_sm()
        .font_medium()
        .child(
            Icon::new(icon)
                .size_3p5()
                .flex_none()
                .text_color(cx.theme().warning),
        )
        .child(div().flex_1().min_w_0().child(line))
}

/// What the agents of `plan` may do, once for all the steps it is for.
fn render_permissions(plan: &WorkflowPlan, shown: &Shown, cx: &App) -> Div {
    let text = t(cx);
    let theme = cx.theme();
    let list = v_flex().w_full().gap_2().text_xs();
    let permissions = permissions(plan);
    if permissions.is_empty() {
        return list.child(div().child(text.no_agents));
    }
    list.children(permissions.into_iter().map(|permission| {
        let place = match permission.in_worktree {
            true => text.in_worktree,
            false => text.in_project,
        };
        let steps = shown.names.steps(permission.steps.iter().copied());
        let (icon, color) = match permission.publishes {
            true => (Lucide::ShieldAlert, theme.warning),
            false => (Lucide::Shield, theme.muted_foreground),
        };
        let line = |words: String| div().text_color(theme.muted_foreground).child(words);
        h_flex()
            .items_start()
            .gap_2()
            .child(
                Icon::new(icon)
                    .size_3p5()
                    .flex_none()
                    .mt_0p5()
                    .text_color(color),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().font_medium().child(mode_label(permission.mode, cx)))
                    .children(
                        permission
                            .publishes
                            .then(|| div().text_color(theme.warning).child(text.publishes)),
                    )
                    .child(line(place.to_owned()))
                    .child(line((text.for_steps)(&steps))),
            )
    }))
}

/// All there is to say of the step of `plan` that is picked in the flow, or how
/// to have that.
fn render_step(plan: &WorkflowPlan, shown: &Shown, cx: &App) -> AnyElement {
    let mut steps = steps::planned(plan).into_iter();
    let step = steps.find(|step| Some(step.name) == shown.open.step());
    let Some((step, planned)) = step.and_then(|step| Some((step, step.planned?))) else {
        return aside(page(cx).pick_step, cx).into_any_element();
    };
    let workers = step.workers(plan);
    let workers = workers.map(|(count, at_once)| (page(cx).workers_line)(count, at_once));
    render_picked(planned, workers, shown, cx).into_any_element()
}

/// All there is to say of a picked step, with the whole of what its agent is
/// told and how many `workers` work through its list.
fn render_picked(step: &WorkflowPlanStep, workers: Option<String>, shown: &Shown, cx: &App) -> Div {
    let (text, page) = (t(cx), page(cx));
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let access = step.access.as_ref();
    let is_agent = step.kind == WorkflowStepKind::Agent;
    let locale = tern_ui::text::locale(cx);
    let mode = access.filter(|_| is_agent).map(|access| {
        let id = access.runtime_mode.as_deref();
        let modes = modes::RUNTIME_MODES.iter();
        let known = modes.into_iter().find(|mode| Some(mode.id) == id);
        let means = known.map(|mode| one_line("means", mode.description(locale)));
        div()
            .child(mode_label(id, cx))
            .children(means.map(|means| means.text_color(muted)))
    });
    let place = access.filter(|_| is_agent).map(|access| {
        let place = match &access.worktree {
            Some(_) if step.fan_out.is_some() => text.own_worktrees.to_owned(),
            Some(name) => (text.worktree)(name),
            None => text.in_project.to_owned(),
        };
        let whole = place.replace('`', "");
        div().child(one_line_of("place", look::with_code(&place, cx), whole))
    });
    let question = step.question.as_ref();
    let asked = question.and_then(|question| question.title.as_deref());
    let asked = asked.map(|title| div().child(shown.names.question(title).into_owned()));
    let choices = question.map(|question| {
        v_flex()
            .gap_1()
            .children(question.choices.iter().enumerate().map(|(at, choice)| {
                let means = shown.names.means(choice).map(|means| means.into_owned());
                let means = means.map(|means| one_line(("means", at), means).text_color(muted));
                div()
                    .child(shown.names.choice(&choice.value).into_owned())
                    .children(means)
            }))
    });
    let ways = shown.ways(step, cx).into_iter().enumerate();
    let ways = v_flex().children(ways.map(|(at, way)| one_line(("way", at), way)));
    let prompt = shown.words(step, "prompt");
    let role = shown.words(step, "role");
    let line = |words: String| div().child(one_line("line", words));
    let rows = [
        (
            page.kind,
            Some(line((page.step_kind)(step.kind).to_owned())),
        ),
        (text.role, role.map(|role| line(role.to_owned()))),
        (page.workers, workers.map(line)),
        (page.model, is_agent.then(|| line(shown.model(step, cx)))),
        (text.access, mode),
        (text.place, place),
        (
            text.publishing,
            publishes(step, shown.confirm, text)
                .map(|words| div().text_color(theme.warning).child(words)),
        ),
        (text.question, asked),
        (text.choices, choices),
        (text.next, Some(ways)),
    ];
    let rows = rows.into_iter();
    // Plain, so that nothing of it is drawn as something else.
    let prompt = prompt.map(|prompt| fact_over(text.prompt, prompt.to_owned(), cx));
    v_flex()
        .debug_selector(|| "workflow-picked-step".into())
        .w_full()
        .gap_2()
        .child(
            h_flex()
                .gap_2()
                .child(
                    Icon::new(marks::kind_icon(step.kind))
                        .size_3p5()
                        .flex_none()
                        .text_color(muted),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .font_medium()
                        .child(shown.names.step(&step.name).into_owned()),
                ),
        )
        .child(
            v_flex()
                .gap_1()
                .text_xs()
                .children(rows.filter_map(|(name, value)| Some(fact(name, value?, cx).id(name))))
                .children(prompt),
        )
}

/// What a start gives the workflow, then the agents that do its steps.
fn render_inputs(shown: &Shown, cx: &App) -> impl Iterator<Item = Div> + use<> {
    let text = t(cx);
    let muted = cx.theme().muted_foreground;
    let row = |name: &str, more: Option<String>, about: Option<&str>| {
        v_flex()
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_x_2()
                    .child(div().child(name.to_owned()))
                    .children(more.map(|more| div().text_color(muted).child(more))),
            )
            .children(about.map(|about| div().text_color(muted).child(about.to_owned())))
    };
    let (mut inputs, mut agents) = (Vec::new(), Vec::new());
    for input in &shown.template.inputs {
        let name = shown.names.input(&input.name);
        let about = input.description.as_deref();
        match input.kind {
            WorkflowInputKind::Model | WorkflowInputKind::ProjectModel => {
                let of_project = input.kind == WorkflowInputKind::ProjectModel;
                let agent = shown.agent(input.default_model.as_ref(), of_project, cx);
                agents.push(row(name, Some(agent), about));
            }
            _ => {
                let more = (!input.required).then(|| text.optional.to_owned());
                inputs.push(row(name, more, about));
            }
        }
    }
    let groups = [(text.inputs, inputs), (text.roles, agents)];
    let groups = groups.map(|(name, rows)| {
        (!rows.is_empty()).then(|| {
            let rows = v_flex().gap_1p5().text_xs().children(rows);
            section(name, cx).pt_4().child(rows)
        })
    });
    groups.into_iter().flatten()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::text::{EN, KO};
    use super::{ConfirmPublishing, WorkflowPlanStep, publishes};

    #[test]
    fn a_step_says_whether_it_publishes_and_whether_a_person_confirms_it() {
        let step = |kind: &str, publishes: bool| -> WorkflowPlanStep {
            let access = json!({ "publishes": publishes });
            let step = json!({ "name": "open", "kind": kind, "access": access, "next": [] });
            serde_json::from_value(step).unwrap()
        };
        use ConfirmPublishing::{Always, ExceptDrafts, Never};
        for text in [&EN, &KO] {
            let says = [Always, ExceptDrafts, Never].map(|confirm| {
                assert_eq!(publishes(&step("step", false), confirm, text), None);
                assert_eq!(publishes(&step("agent", false), confirm, text), None);
                // Nobody confirms what an agent itself sends, whatever is set.
                let unasked = publishes(&step("agent", true), confirm, text);
                assert_eq!(unasked, Some(text.publishes));
                publishes(&step("step", true), confirm, text).unwrap()
            });
            assert!(says[0] != says[1] && says[1] != says[2] && says[0] != says[2]);
        }
    }
}
