//! The open run: where it stands over its steps, and for beside them what it
//! asks, the step that is picked and what happened in it.

use gpui_kit::component::*;
use gpui_kit::*;
use jiff::Timestamp;
use tern_core::timestamps::{self, Elapsed};
use tern_protocol::workflow::{WorkflowRunDetail, WorkflowRunStatus};
use tern_scheduled::coordination::{Coordination, Graph, goes_on, span};
use tern_scheduled::entries::EntryId;
use tern_scheduled::workflows::Listed;
use tern_scheduled::workflows::state::{OpenRun, Standing, Workflows};
use tern_scheduled::workflows::steps::{self, Step};
use tern_ui::look::{self, Lucide, SkeletonShape::*};
use tern_ui::one_line::{one_line, one_line_of};
use tern_ui::room::{in_room, in_room_settled};

use super::inspector::{self, Item, Part};
use super::link::Link;
use super::list::try_again;
use super::question::{aside, asks, cancel_button, pause_button};
use super::rows::Place;
use super::steps::Shown;
use super::text::t;
use super::{Leave, WorkflowsPage, activity, edits, flow, marks, names, open_pane, workflow_title};

/// The widest that lines about what is open go.
pub(super) const WIDTH: f32 = 720.;

/// `child` as wide as the lines of a page go.
pub(super) fn column(child: impl IntoElement) -> AnyElement {
    div()
        .w_full()
        .max_w(px(WIDTH))
        .mx_auto()
        .child(child)
        .into_any_element()
}

impl WorkflowsPage {
    /// The open run, with the way back to the list when it takes the list's
    /// place.
    pub(super) fn render_run(&self, back: bool, cx: &Context<Self>) -> AnyElement {
        let body = in_room(cx.processor(Self::render_open));
        self.in_pane(inspector::under(self.render_heading(cx), body), back, cx)
    }

    /// The `content` of what is open of the list, with the way back to the list
    /// when it takes the list's place.
    pub(super) fn in_pane(
        &self,
        content: impl IntoElement,
        back: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let back = back.then(|| {
            let (app, focus) = (self.app.clone(), self.focus.clone());
            let leave: Leave = Box::new(move |window, cx| {
                focus.focus(window, cx);
                app.open_run(None, cx);
            });
            ("workflow-run-back", t(cx).back, leave)
        });
        open_pane(content, back, cx)
    }

    /// Takes in what there is to say of the `open` run, which is the `entry` of
    /// the list, and whether that has a place beside its steps.
    pub(super) fn follow_run(
        &mut self,
        workflows: &Workflows,
        open: &OpenRun,
        entry: EntryId,
    ) -> inspector::Open {
        let steps = open.detail().is_some_and(has_steps);
        let asks = asks(workflows);
        self.inspector.follow(asks, steps, open.step());
        // Of a run that is not in the list, nothing is known until it came.
        let known = open.detail().is_some() || workflows.listed(open.id()).is_some();
        let failed = open.failure().is_some();
        inspector::Open {
            item: Item::Entry(entry),
            beside: known && (steps || waits(workflows, open)),
            calls: asks.open > 0 || (steps && failed),
        }
    }

    /// The steps of the open run under its heading, in the `room` there, or
    /// what there is to say of it instead.
    fn render_open(
        &mut self,
        room: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let app = self.app.clone();
        // It may have been picked before the server sent the run.
        if self.reveal
            && let Some(open) = app.workflows(cx).and_then(Workflows::open_run)
            && open.detail().is_some()
        {
            let picked = open.step().map(str::to_owned);
            // The keys go there once it is drawn.
            cx.defer_in(window, move |page, window, cx| {
                page.end_reveal(picked, window, cx)
            });
        }
        let workflows = app.workflows(cx);
        let Some((workflows, open)) = workflows.and_then(|it| Some((it, it.open_run()?))) else {
            return div().into_any_element();
        };
        if let Some(detail) = open.detail().filter(|detail| has_steps(detail)) {
            return self.render_flow(
                detail,
                &shown(&self.app, open, detail, cx),
                room.size,
                window,
                cx,
            );
        }
        // None of another run's are left for the keys to go to.
        self.steps.draw(Vec::new(), Place::Flow, None, window, cx);
        if !waits(workflows, open) {
            return self.render_beside(cx);
        }
        let wait = match self.render_failure(open, cx) {
            Some(failure) => failure.max_w(px(WIDTH)).into_any_element(),
            None => skeleton(t(cx).loading_run, cx).into_any_element(),
        };
        let surface = flow::surface(room.size, cx);
        surface.px_4().py_3().child(wait).into_any_element()
    }

    /// What there is to say of the open run or coordinator beside its flow.
    pub(super) fn render_beside(&self, cx: &Context<Self>) -> AnyElement {
        let page = cx.entity();
        let parts = cx.processor(|page: &mut Self, _: Bounds<Pixels>, _, cx| {
            page.follow_result(cx);
            let app = page.app.clone();
            let workflows = app.workflows(cx);
            let Some(open) = workflows.and_then(|it| Some((it, it.open_run()?))) else {
                return page.render_graph_parts(cx);
            };
            page.render_parts(open.0, open.1, cx)
        });
        in_room_settled(parts, move |cx| page.read(cx).is_settled(cx)).into_any_element()
    }

    fn render_parts(
        &self,
        workflows: &Workflows,
        open: &OpenRun,
        cx: &Context<Self>,
    ) -> AnyElement {
        let detail = open.detail();
        let mut content = Vec::new();
        // Without the run, it stands in place of the flow.
        if detail.is_some() {
            let failure = self.render_failure(open, cx);
            content.extend(failure.map(|failure| div().pb_3().child(failure).into_any_element()));
        }
        content.push(match (self.inspector.part(), detail) {
            (Part::Asks, _) => self.decisions.clone().into_any_element(),
            (Part::Step, Some(detail)) => {
                let steps = steps::steps(detail);
                match steps.iter().find(|step| Some(step.name) == open.step()) {
                    Some(step) => self.render_picked(step, &shown(&self.app, open, detail, cx), cx),
                    None => aside(t(cx).pick_step, cx).into_any_element(),
                }
            }
            _ => self.render_overview(workflows, open, cx),
        });
        let page = cx.entity();
        let choose = move |part, _: &mut Window, cx: &mut App| {
            page.update(cx, |page, cx| {
                page.inspector.show(part);
                cx.notify();
            });
        };
        let tabs = self.inspector.tabs(&self.fixed, choose, cx);
        self.inspector.render(Some(tabs), content, cx)
    }

    /// Shows what there is to say of `step`, whose card was pressed, or lets go
    /// of it where that shows already or the press was beside the cards.
    pub(super) fn press_step(&mut self, step: Option<String>, cx: &mut Context<Self>) {
        let pick = self.inspector.press(step, &self.panel);
        self.flow.show_picked();
        // The app reaches the page, which is busy with this.
        let app = self.app.clone();
        app.pick_step(pick, cx);
        cx.notify();
    }

    /// Shows what there is to say of `step`, also where that shows already.
    pub(super) fn show_step(&mut self, step: String, cx: &mut Context<Self>) {
        self.inspector.show(Part::Step);
        self.panel.set(true);
        self.flow.show_picked();
        // The app reaches the page, which is busy with this.
        let app = self.app.clone();
        app.pick_step(Some(step), cx);
        cx.notify();
    }

    /// Whether all that can be cut was last drawn with a button for the rest.
    fn is_settled(&self, cx: &App) -> bool {
        match self.inspector.part() {
            Part::Asks => self.decisions.read(cx).is_settled(cx),
            Part::Step => {
                let mut result = self.result.iter();
                result.all(|(_, said)| said.is_settled(cx))
            }
            Part::Overview => true,
        }
    }

    /// Why the run could not be read, with the button that reads it again.
    fn render_failure(&self, open: &OpenRun, cx: &App) -> Option<Div> {
        let (text, theme) = (t(cx), cx.theme());
        let failure = open.failure()?;
        if failure.is_not_found() {
            let gone = note(theme.muted_foreground, edits::text::t(cx).gone.into());
            return Some(gone.debug_selector(|| "workflow-run-gone".into()));
        }
        let failure = text.failure(failure);
        let id = open.id().clone();
        let again = try_again(
            "workflow-run-retry",
            &self.app,
            move |app, cx| app.open_run(Some(id.clone()), cx),
            cx,
        );
        let failure = note(theme.danger, (text.run_unread)(&failure))
            .debug_selector(|| "workflow-run-failure".into())
            .child(again);
        Some(failure)
    }

    /// What is known of the run, then what happened in it.
    fn render_overview(&self, workflows: &Workflows, open: &OpenRun, cx: &App) -> AnyElement {
        let detail = open.detail();
        let unplanned = detail.is_some_and(|detail| detail.plan.is_none());
        let listed = workflows.listed(open.id());
        v_flex()
            .w_full()
            .children(listed.map(|listed| render_known(workflows, &listed, cx)))
            .children(unplanned.then(|| div().pt_3().child(aside(t(cx).no_plan, cx))))
            .children(detail.map(|detail| activity::render(detail, cx)))
            .into_any_element()
    }

    /// What the run is called and where it stands, with the buttons that pause
    /// and end it.
    fn render_heading(&self, cx: &App) -> Option<Div> {
        let workflows = self.app.workflows(cx)?;
        let listed = workflows.listed(workflows.open_run()?.id())?;
        let pause = pause_button(self.app.clone(), cx);
        let pause = pause.map(|pause| self.fixed.button("workflow-pause", pause, cx));
        let cancel = cancel_button(self.app.clone(), cx);
        let cancel = cancel.map(|cancel| self.fixed.button("workflow-cancel", cancel, cx));
        let text = t(cx);
        let (run, state) = (listed.run, listed.state());
        let names = names(&run.workflow, cx);
        let word = (
            marks::run_icon(state, cx),
            (text.state)(state),
            marks::run_color(state, cx),
        );
        // As the run's card in the list has it.
        let workflow = workflow_title(workflows, &run.workflow, cx).to_owned();
        let workflow = h_flex()
            .debug_selector(|| "workflow-run-workflow".into())
            .min_w_0()
            .gap_1()
            .text_color(cx.theme().muted_foreground)
            .child(Icon::new(Lucide::Workflow).size_3().flex_none())
            .child(one_line("workflow-run-workflow", workflow));
        Some(heading(
            ("workflow-run-title", names.title(run).to_owned()),
            pause.into_iter().chain(cancel).collect(),
            word,
            Some(workflow.into_any_element()),
            None,
            cx,
        ))
    }

    /// Draws the page again as soon as a step of the `run` that is open, or a
    /// thread of the coordinator that is, reads as taking longer.
    pub(super) fn keep_time(
        &mut self,
        run: Option<&OpenRun>,
        coordination: Option<&Coordination>,
        cx: &Context<Self>,
    ) {
        let now = Timestamp::now();
        let detail = run
            .filter(|open| !open.is_stale())
            .and_then(OpenRun::detail);
        let steps = detail.into_iter().flat_map(|detail| {
            let steps = steps::steps(detail).into_iter();
            steps
                .filter(Step::is_under_way)
                .filter_map(|step| step.span(&detail.run, now))
        });
        let graph = coordination
            .filter(|coordination| !coordination.is_stale())
            .and_then(Coordination::open_graph);
        let threads = graph.iter().flat_map(Graph::threads);
        let threads = threads
            .filter(|thread| goes_on(thread))
            .filter_map(|thread| span(thread, now));
        let next = steps
            .chain(threads)
            .map(|(since, _)| Elapsed::until_next(since, now))
            .min();
        self.clock = next.map(|wait| {
            cx.spawn(async move |page, cx| {
                cx.background_executor().timer(wait).await;
                // The page may be gone by then.
                let _ = page.update(cx, |_, cx| cx.notify());
            })
        });
    }

    /// Starts what is `open` at its top when it is another than the one before.
    pub(super) fn turn_to(&mut self, open: Option<EntryId>) {
        if self.shown != open {
            self.shown = open;
            self.inspector.open();
            self.flow.turn();
        }
    }

    /// Focuses the `step` that the page opened at, unless the user went
    /// elsewhere in the meantime.
    fn end_reveal(&mut self, step: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.reveal)
            && let Some(step) = step
            && self.focus.contains_focused(window, cx)
        {
            self.steps.focus(&step, window, cx);
            cx.notify();
        }
    }
}

/// What the steps of the `open` run are drawn from, which the server sent in
/// `detail`.
fn shown<'a>(app: &Link, open: &'a OpenRun, detail: &'a WorkflowRunDetail, cx: &App) -> Shown<'a> {
    Shown {
        run: &detail.run,
        plan: detail.plan.as_ref(),
        picked: open.step(),
        stale: open.is_stale(),
        now: Timestamp::now(),
        models: app.choices(cx).models.clone(),
    }
}

fn has_steps(detail: &WorkflowRunDetail) -> bool {
    !steps::steps(detail).is_empty()
}

/// Whether something stands in place of the steps until they came: why they did
/// not, or that they are on their way.
fn waits(workflows: &Workflows, open: &OpenRun) -> bool {
    let comes = open.failure().is_some() || *workflows.standing() != Standing::Disconnected;
    open.detail().is_none() && comes
}

fn render_known(workflows: &Workflows, listed: &Listed, cx: &App) -> Div {
    let text = t(cx);
    let run = listed.run;
    let names = names(&run.workflow, cx);
    let when = |at: &str| timestamps::day_aware_now(at, tern_ui::text::locale(cx));
    let subject = run.subject.as_ref().map(|subject| subject.title.clone());
    let current = run.current_steps.iter().map(String::as_str);
    let current = (!run.current_steps.is_empty()).then(|| names.steps(current));
    v_flex()
        // How it ended, or why it cannot go on, comes first.
        .children(render_notes(listed, cx))
        .child(facts(
            [
                (
                    text.workflow,
                    Some(workflow_title(workflows, &run.workflow, cx).to_owned()),
                ),
                (text.subject, subject.filter(|title| !title.is_empty())),
                (text.current_step, current),
                (text.started, when(&run.started_at)),
                match &run.ended_at {
                    Some(ended) => (text.ended, when(ended)),
                    None => (text.updated, when(&run.updated_at)),
                },
            ],
            cx,
        ))
}

/// What is open, over its flow: the title, which tests know by its name, with
/// the `buttons`, over the icon, the word and the color of its state, what there
/// is to say `about` it and what stands at the `end`.
///
/// It has the same height whatever is in it and however narrow it is, so that
/// nothing under it moves from one to the next: either line is as high as the
/// highest that it can hold, and cuts what there is no room for.
pub(super) fn heading(
    (selector, title): (&'static str, String),
    buttons: Vec<Div>,
    (icon, word, color): (AnyElement, &'static str, Hsla),
    about: Option<AnyElement>,
    end: Option<AnyElement>,
    cx: &App,
) -> Div {
    let title = one_line(selector, title)
        .debug_selector(move || selector.into())
        .text_base()
        .font_semibold();
    let title = h_flex()
        .w_full()
        .h_6()
        .gap_3()
        .child(h_flex().flex_1().min_w_0().child(title))
        .children((!buttons.is_empty()).then(|| h_flex().flex_none().gap_2().children(buttons)));
    let state = h_flex()
        .min_w_0()
        .gap_1p5()
        .text_sm()
        .child(icon)
        .child(div().min_w_0().truncate().text_color(color).child(word));
    v_flex()
        .debug_selector(|| "workflow-heading".into())
        .flex_none()
        .w_full()
        .px_4()
        .pt_3()
        .pb_2()
        .gap_1()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(title)
        .child(
            // High enough for tabs at its end.
            h_flex()
                .w_full()
                .h_8()
                .gap_4()
                .text_xs()
                .child(state)
                .child(h_flex().flex_1().min_w_0().children(about))
                .children(end),
        )
}

/// Those of `facts` that are known on one line of a [`heading`], each after its
/// name. The tooltip of a cut one has each on a line of its own.
pub(super) fn facts_line<const N: usize>(
    id: &'static str,
    facts: [(&'static str, Option<String>); N],
    cx: &App,
) -> Stateful<Div> {
    let muted = HighlightStyle::color(cx.theme().muted_foreground);
    let (mut line, mut names, mut whole) = (String::new(), Vec::new(), Vec::new());
    for (name, value) in facts {
        let Some(value) = value else { continue };
        let value = value.replace(char::is_control, " ");
        names.push((line.len()..line.len() + name.len(), muted));
        line += &format!("{name} {value}\u{2003}");
        whole.push(format!("{name}: {value}"));
    }
    let line = StyledText::new(line).with_highlights(names);
    one_line_of(id, line, whole.join("\n")).debug_selector(move || id.into())
}

/// How the run ended, or why it cannot go on. Why it is paused stands with the
/// button that has it go on.
fn render_notes(listed: &Listed, cx: &App) -> Vec<AnyElement> {
    let theme = cx.theme();
    let run = listed.run;
    if run.status == WorkflowRunStatus::Paused {
        return Vec::new();
    }
    let detail = run.detail.as_deref().map(|detail| {
        let detail = names(&run.workflow, cx).detail(detail);
        note(theme.muted_foreground, detail.into_owned())
    });
    let retired = run
        .retired
        .then(|| note(theme.warning, t(cx).retired.to_owned()));
    detail
        .into_iter()
        .chain(retired)
        .map(|note| div().pb_3().child(note).into_any_element())
        .collect()
}

/// What is known, each on one line after its name.
pub(super) fn facts<const N: usize>(facts: [(&'static str, Option<String>); N], cx: &App) -> Div {
    v_flex()
        .w_full()
        .gap_1()
        .text_xs()
        .children(known(facts, cx))
}

/// More of [`facts`], as far as they are known.
pub(super) fn known<const N: usize>(
    facts: [(&'static str, Option<String>); N],
    cx: &App,
) -> impl Iterator<Item = Div> {
    let facts = facts.into_iter();
    facts.filter_map(|(name, value)| Some(fact(name, div().child(one_line(name, value?)), cx)))
}

/// One more of [`facts`], whose value takes as many lines as it needs.
pub(super) fn fact(name: &'static str, value: Div, cx: &App) -> Div {
    let muted = cx.theme().muted_foreground;
    h_flex()
        .items_start()
        .gap_3()
        .child(div().flex_none().w(px(96.)).text_color(muted).child(name))
        .child(value.flex_1().min_w_0())
}

/// One more of [`facts`] whose value takes all of the width, for controls or
/// long words.
pub(super) fn fact_over(name: &'static str, value: impl IntoElement, cx: &App) -> Div {
    let muted = cx.theme().muted_foreground;
    v_flex()
        .w_full()
        .pt_1()
        .gap_1()
        .child(div().text_color(muted).child(name))
        .child(div().w_full().min_w_0().child(value))
}

pub(super) fn section(title: &'static str, cx: &App) -> Div {
    v_flex().w_full().gap_1().child(
        div()
            .text_xs()
            .font_medium()
            .text_color(cx.theme().muted_foreground)
            .child(title),
    )
}

/// A line about a run or a workflow in a box of `color`.
pub(super) fn note(color: Hsla, line: String) -> Div {
    v_flex()
        .w_full()
        .items_start()
        .px_3()
        .py_2()
        .gap_2()
        .rounded(px(look::RADIUS_LG))
        .border_1()
        .border_color(color.opacity(0.3))
        .bg(color.opacity(0.08))
        .text_xs()
        .child(line)
}

/// Stands for a run or a workflow while it loads.
pub(super) fn skeleton(label: &'static str, cx: &App) -> Stateful<Div> {
    v_flex()
        .id("workflow-run-loading")
        .role(Role::ProgressIndicator)
        .aria_label(label)
        .gap_3()
        .child(look::skeleton(Line, cx).w_16().h_2())
        .children([0.36, 0.44, 0.3].map(|width| {
            h_flex()
                .h_6()
                .gap_2()
                .child(look::skeleton(Pill, cx).size_3p5().flex_none())
                .child(look::skeleton(Line, cx).w(relative(width)).h_3())
        }))
}
