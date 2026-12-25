//! The open workflow: what it is and where it stands, what a person approves of
//! it, its steps with what each may do, and what a start gives it.

use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_core::timestamps;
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
use tern_ui::room::in_room;
use tern_ui::surfaces;

use super::super::launcher::Purpose;
use super::super::question::{aside, failure_card, tinted};
use super::super::rows::Place;
use super::super::run::{column, fact, facts, note, section, skeleton};
use super::super::steps::{INDENT, stands_for};
use super::super::text::t as page;
use super::super::{Leave, flow, launcher, list, marks, names, open_pane, tabs};
use super::text::{Text, t};
use super::{LibraryPane, definition_title, title};
use crate::{host, pickers};

/// The narrowest the title goes with a button beside it.
const TITLE_WIDTH: f32 = 140.;

/// What the steps of the open workflow are drawn from besides themselves.
struct Shown<'a> {
    open: &'a OpenEntry,
    names: Names<'a>,
    /// What a start gives it, and which of that names the agents.
    template: &'a WorkflowTemplate,
    /// The models the server can run now.
    models: Vec<ModelChoice>,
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
                let does = publishes(step, text).unwrap_or(text.only_reads);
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

/// What the access mode `id` is called.
fn mode_label(id: Option<&str>, cx: &App) -> String {
    let locale = tern_ui::text::locale(cx);
    id.map_or(t(cx).mode_later, |id| modes::runtime_mode_label(id, locale))
        .to_owned()
}

/// What is to be known of a `step` that can send something where others see it.
/// The server itself only does right after a person confirmed what goes out.
fn publishes(step: &WorkflowPlanStep, text: &Text) -> Option<&'static str> {
    let access = step.access.as_ref().filter(|access| access.publishes);
    access.map(|_| match step.kind {
        WorkflowStepKind::Step => text.publishes_confirmed,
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
        open_pane(in_room(cx.processor(Self::render_parts)), back, cx)
    }

    /// What there is of the open workflow, in the `room` it has.
    fn render_parts(
        &mut self,
        room: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        self.view = room;
        // Each part is a child of the scrolled element, so the flow can be
        // scrolled to.
        let mut parts: Vec<AnyElement> = Vec::new();
        let app = self.app.clone();
        if let Some(workflows) = app.workflows(cx)
            && let Some(library) = workflows.library()
            && let Some(open) = library.open()
        {
            self.add_parts(workflows, library, open, &mut parts, window, cx);
        }
        div()
            .id("workflow-definition")
            .debug_selector(|| "workflow-definition".into())
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.steps.scroll)
            // As the run's `VIEW_PADDING` says.
            .px_6()
            .pt_4()
            .pb_6()
            .children(parts)
    }

    fn add_parts(
        &mut self,
        workflows: &Workflows,
        library: &Library,
        open: &OpenEntry,
        parts: &mut Vec<AnyElement>,
        window: &Window,
        cx: &Context<Self>,
    ) {
        let text = t(cx);
        let Some(entry) = workflows.entry(open.workflow()) else {
            parts.push(match library.standing() {
                Standing::Loaded => {
                    look::empty_state(Lucide::Workflow, text.gone, Some(text.gone_hint.into()), cx)
                        .into_any_element()
                }
                _ => column(skeleton(text.loading_open, cx)),
            });
            return;
        };
        let read = open.content().map(|content| &content.template);
        let template = match &entry {
            Entry::Definition(_) => read,
            Entry::BuiltIn(template) => Some(*template),
        };
        parts.push(column(
            self.render_heading(workflows, &entry, open, template, cx),
        ));
        if let Entry::Definition(definition) = &entry {
            parts.extend(self.render_standing(workflows, definition, open, cx));
        }
        if let Some(failure) = open.failure() {
            let reason = text.refused(failure).map(str::to_owned);
            let reason = reason.unwrap_or_else(|| page(cx).failure(failure));
            let again = list::try_again(
                "workflow-definition-retry",
                &self.app,
                |app, cx| app.browse(Browsing::Refresh, cx),
                cx,
            );
            let note = note(cx.theme().danger, (text.open_unread)(&reason)).child(again);
            parts.push(column(div().pb_3().child(note)));
        }
        let (Some(template), Some(plan)) = (template, open.plan()) else {
            if open.needs_project() {
                parts.push(column(aside(text.needs_project, cx)));
            } else if open.is_reading() && *library.standing() != Standing::Disconnected {
                parts.push(column(skeleton(text.loading_open, cx)));
            }
            // None of another workflow's are left for the keys to go to.
            let place = Place::After(parts.len());
            self.steps.draw(Vec::new(), place, None, window, cx);
            return;
        };
        let shown = Shown {
            open,
            names: names(open.workflow(), cx),
            template,
            models: host::task_choices(cx).models,
        };
        if !workflows.can_approve() {
            let permissions = section(text.permissions, cx).pb_4();
            parts.push(column(
                permissions.child(render_permissions(plan, &shown, cx)),
            ));
        }
        self.add_steps(plan, &shown, parts, window, cx);
        parts.extend(render_inputs(&shown, cx).map(column));
        parts.extend(self.render_whole(open, cx).map(column));
    }

    /// The title of the workflow with what there is to do with it, where it
    /// stands, and what is known of it.
    fn render_heading(
        &self,
        workflows: &Workflows,
        entry: &Entry,
        open: &OpenEntry,
        template: Option<&WorkflowTemplate>,
        cx: &Context<Self>,
    ) -> Div {
        let text = t(cx);
        let theme = cx.theme();
        let names = names(open.workflow(), cx);
        let about = match entry {
            Entry::Definition(_) => template.and_then(|template| template.description.clone()),
            Entry::BuiltIn(_) => names.about().map(str::to_owned),
        };
        let starts = template.map(|template| {
            let starts = template.starts.iter();
            let starts: Vec<_> = starts.filter_map(|start| text.start(*start)).collect();
            starts.join(", ")
        });
        let starts = (text.starts, starts.filter(|starts| !starts.is_empty()));
        let (standing, known) = match entry {
            Entry::Definition(definition) => {
                let state = DefinitionState::of(definition);
                let word = div().text_color(marks::definition_color(state, cx));
                let approved = definition.approved.as_ref();
                let approved = approved.map(|approved| {
                    let version = (text.version)(approved.version);
                    format!("{version}, {}", when(&approved.mark, cx))
                });
                let saved = definition.saved.as_ref().map(|saved| when(saved, cx));
                let saved = saved.or_else(|| Some(text.by_hand.to_owned()));
                let known = facts(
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
                );
                let icon = marks::definition_icon(state, cx);
                let standing = h_flex().child(icon).child(word.child((text.state)(state)));
                (standing, known)
            }
            Entry::BuiltIn(_) => {
                let word = div().text_color(theme.muted_foreground);
                let standing = h_flex().child(word.child(text.built_in));
                (standing, facts([starts], cx))
            }
        };
        let delete = match entry {
            Entry::Definition(definition) => Some(self.delete_button(workflows, definition, cx)),
            Entry::BuiltIn(_) => None,
        };
        let launch = [Purpose::Start, Purpose::Schedule]
            .into_iter()
            .filter_map(|purpose| self.launch_button(workflows, entry, purpose, cx));
        v_flex()
            .gap_3()
            .pb_4()
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        // The buttons go below the title without room for both.
                        h_flex()
                            .flex_wrap()
                            .items_start()
                            .gap_x_3()
                            .gap_y_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(TITLE_WIDTH))
                                    .text_lg()
                                    .font_semibold()
                                    .child(title(entry, cx)),
                            )
                            .child(
                                h_flex()
                                    .flex_none()
                                    .gap_2()
                                    .children(launch)
                                    .children(delete),
                            ),
                    )
                    .child(standing.gap_1p5().text_sm()),
            )
            .children(about.map(|about| div().text_sm().child(about)))
            .child(known)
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
        let (id, label, start, ready) = match purpose {
            Purpose::Start => (
                "workflow-start",
                text.start,
                WorkflowStartKind::Manual,
                self.app.is_on(cx),
            ),
            _ => (
                "workflow-schedule",
                text.schedule,
                WorkflowStartKind::Schedule,
                workflows.can_schedule(),
            ),
        };
        let offered = workflows.offered(&workflow)?;
        if !offered.starts.contains(&start) {
            return None;
        }
        let ready = ready && workflows.can_start(&workflow, start);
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
        Some(self.stops.button(id, button, cx))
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
        let deleting = sent.map(|sent| matches!(sent.command(), Command::RemoveDefinition(_)));
        let title = definition_title(definition).to_owned();
        let (app, name) = (self.app.clone(), definition.name.clone());
        let button = Button::new("workflow-delete")
            .outline()
            .small()
            .label(t(cx).delete)
            .loading(deleting == Some(true))
            .disabled(sent.is_some() || !workflows.can_remove())
            .on_click(move |_, window, cx| {
                let (app, name, title) = (app.clone(), name.clone(), title.clone());
                window.open_alert_dialog(cx, move |alert, _, cx| {
                    let text = t(cx);
                    let (app, name) = (app.clone(), name.clone());
                    surfaces::alert(alert, cx)
                        .title((text.delete_title)(&title))
                        .description(text.delete_about)
                        .ok_text(text.delete_ok)
                        .cancel_text(text.keep)
                        .ok_variant(ButtonVariant::Danger)
                        .show_cancel(true)
                        .on_ok(move |_, _, cx| {
                            app.remove_definition(&name, cx);
                            true
                        })
                });
            });
        self.stops.button("workflow-delete", button, cx)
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
            .map(|part| column(div().pb_3().child(part)))
            .collect::<Vec<_>>()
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

    /// Adds the steps to the `parts`: their heading, with which content they are
    /// of, then their flow and what there is to say of the picked one.
    fn add_steps(
        &mut self,
        plan: &WorkflowPlan,
        shown: &Shown,
        parts: &mut Vec<AnyElement>,
        window: &Window,
        cx: &Context<Self>,
    ) {
        let text = t(cx);
        let sides = shown.open.has_both_sides().then(|| {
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
                shown.open.side(),
                false,
                move |side, _, cx| app.browse(Browsing::Show(side), cx),
                cx,
            )
        });
        let heading = h_flex()
            .justify_between()
            .gap_3()
            .pb(px(6.))
            .child(section(page(cx).steps, cx).w_auto())
            .children(sides);
        parts.push(column(heading));
        let flow = Flow::of_plan(plan, &flow::METRICS);
        let keys = flow.nodes.iter().map(|node| node.step.name.to_owned());
        let picked = shown.open.step().map(str::to_owned);
        let place = Place::In(parts.len());
        let focuses = self
            .steps
            .draw(keys.collect(), place, picked.as_ref(), window, cx);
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
            room: self.view.size,
            steps: &self.steps,
            view: &self.flow,
            stops: &self.stops,
            picked,
            opens_at: picked,
            // Nothing ran yet.
            colors: vec![cx.theme().muted_foreground; flow.nodes.len()],
        };
        parts.push(flow::render_box(&flow, cards, around, window, cx));
        let steps = steps::planned(plan);
        let picked = steps
            .into_iter()
            .find(|step| Some(step.name) == shown.open.step());
        if let Some((step, planned)) = picked.and_then(|step| Some((step, step.planned?))) {
            let workers = step.workers(plan);
            let workers = workers.map(|(count, at_once)| (page(cx).workers_line)(count, at_once));
            let picked = render_picked(planned, workers, shown, cx);
            parts.push(column(div().pt_3().child(picked)));
        }
    }

    /// A step: its name, then what it may do and how many it stands for, then
    /// who does it.
    fn render_card(
        &self,
        step: &WorkflowPlanStep,
        stands_for: Option<String>,
        shown: &Shown,
        focus: FocusHandle,
        cx: &App,
    ) -> Stateful<Div> {
        let text = t(cx);
        let theme = cx.theme();
        let picked = shown.open.step() == Some(&step.name);
        let name = shown.names.step(&step.name).into_owned();
        let [may, who] = shown.lines(step, cx);
        let publishes = publishes(step, text);
        let kind = (page(cx).step_kind)(step.kind).to_owned();
        let mut said = vec![name.clone(), kind, may.clone(), who.clone()];
        said.dedup();
        said.extend(stands_for.clone());
        said.extend(publishes.filter(|words| *words != who).map(str::to_owned));
        said.retain(|line| !line.is_empty());
        let app = self.app.clone();
        // Picked again, it is let go of.
        let pick = (!picked).then(|| step.name.clone());
        let id = format!("workflow-step-{}", step.name);
        let card = flow::card()
            .id(SharedString::from(id.clone()))
            .debug_selector(move || id)
            .track_focus(&focus)
            .role(Role::ListItem)
            .aria_label(said.join(". "))
            .aria_selected(picked)
            .cursor_pointer()
            .on_click(move |_, _, cx| app.browse(Browsing::PickStep(pick.clone()), cx));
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

/// All there is to say of the step picked in the flow, with the whole of what
/// its agent is told and how many `workers` work through its list.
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
        div()
            .child(mode_label(id, cx))
            .children(known.map(|mode| div().text_color(muted).child(mode.description(locale))))
    });
    let place = access.filter(|_| is_agent).map(|access| {
        let place = match &access.worktree {
            Some(_) if step.fan_out.is_some() => text.own_worktrees.to_owned(),
            Some(name) => (text.worktree)(name),
            None => text.in_project.to_owned(),
        };
        div().child(look::with_code(&place, cx))
    });
    let question = step.question.as_ref();
    let asked = question.and_then(|question| question.title.as_deref());
    let asked = asked.map(|title| div().child(shown.names.question(title).into_owned()));
    let choices = question.map(|question| {
        v_flex()
            .gap_1()
            .children(question.choices.iter().map(|choice| {
                let means = shown.names.means(choice).map(|means| means.into_owned());
                div()
                    .child(shown.names.choice(&choice.value).into_owned())
                    .children(means.map(|means| div().text_color(muted).child(means)))
            }))
    });
    let ways = shown.ways(step, cx).into_iter();
    let ways = v_flex().children(ways.map(|way| div().child(way)));
    let prompt = shown.words(step, "prompt");
    let role = shown.words(step, "role");
    let line = |words: String| div().child(words);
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
            publishes(step, text).map(|words| div().text_color(theme.warning).child(words)),
        ),
        (text.question, asked),
        (text.choices, choices),
        (text.next, Some(ways)),
        (
            text.prompt,
            // Plain, so that nothing of it is drawn as something else.
            prompt.map(|prompt| line(prompt.to_owned())),
        ),
    ];
    let rows = rows.into_iter();
    v_flex()
        .debug_selector(|| "workflow-picked-step".into())
        .w_full()
        .px_3()
        .py(px(10.))
        .gap_2()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.border)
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
                .pl(px(INDENT))
                .gap_1()
                .text_xs()
                .children(rows.filter_map(|(name, value)| Some(fact(name, value?, cx)))),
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
    use super::{WorkflowPlanStep, publishes};

    #[test]
    fn a_step_says_whether_it_publishes_and_whether_a_person_confirms_it() {
        let step = |kind: &str, publishes: bool| -> WorkflowPlanStep {
            let access = json!({ "publishes": publishes });
            let step = json!({ "name": "open", "kind": kind, "access": access, "next": [] });
            serde_json::from_value(step).unwrap()
        };
        for text in [&EN, &KO] {
            assert_eq!(publishes(&step("step", false), text), None);
            assert_eq!(publishes(&step("agent", false), text), None);
            let confirmed = publishes(&step("step", true), text);
            assert_eq!(confirmed, Some(text.publishes_confirmed));
            let unasked = publishes(&step("agent", true), text);
            assert_eq!(unasked, Some(text.publishes));
        }
    }
}
