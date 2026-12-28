//! The threads agents started, which the page shows beside the workflow runs: a
//! row of the list for each coordinator, and the open one with its workers.
//!
//! The open one is a flow of cards as a run's steps are ([`super::flow`]): the
//! coordinator's first, and each worker's right of the thread that started it,
//! whatever threads the server says there are. A card opens its thread. What the
//! threads ask of the user is in the app's right panel in full, and is answered
//! in the thread, where all that led to it is.

use gpui_kit::component::button::Button;
use gpui_kit::component::*;
use gpui_kit::*;
use jiff::Timestamp;
use tern_core::timestamps::{self, Elapsed};
use tern_protocol::coordination::{CoordinationAsk, CoordinationIssue, CoordinationThread};
use tern_protocol::ids::ThreadId;
use tern_protocol::issue_list::IssueStateCategory;
use tern_protocol::pull_request::{ChecksState, PullRequestState, ThreadPullRequestLink};
use tern_protocol::workflow::WorkflowThread;
use tern_scheduled::coordination::{Coordination, Graph, goes_on, span, state};
use tern_scheduled::entries::EntryId;
use tern_scheduled::workflows::layout::Metrics;
use tern_scheduled::workflows::steps::StepState;
use tern_ui::look::Lucide;
use tern_ui::one_line::one_line;
use tern_ui::room::in_room;

use super::inspector::{self, Asks, Item};
use super::list::Row;
use super::question::{complaint, tinted};
use super::rows::Place;
use super::run::{facts_line, heading};
use super::stops::Stops;
use super::text::t as page;
use super::{WorkflowsPage, flow, marks};
use crate::host::{self, TaskChoices};
use crate::pickers;

use text::t;

pub(super) mod text;

/// A flow of threads at its full size, with 16px text. A card has a line more
/// than a step's, for where the thread works.
pub(super) const METRICS: Metrics = Metrics {
    step_width: 220.,
    step_height: 106.,
    column_gap: 40.,
    row_gap: 28.,
};

/// How many pull requests and issues a card shows. Its tooltip names them all.
const LINKS: usize = 2;

/// The row of `graph` in the list.
pub(super) fn row(graph: &Graph, cx: &App) -> Row {
    let (text, page) = (t(cx), page(cx));
    let state = graph.state();
    let asks = graph.asks().len();
    let project = project(&host::task_choices(cx), graph.coordinator);
    Row {
        id: format!("workflow-graph-{}", graph.id()),
        icon: marks::step_icon(state, cx),
        title: graph.coordinator.title.clone(),
        pinned: false,
        ago: page.ago(graph.changed_at()),
        state: ((page.step_state)(state), marks::step_color(state, cx)),
        at: match asks {
            0 => (text.workers)(graph.worker_count(), graph.workers_at_work()),
            // Beside the requests there is no room for more.
            _ => (text.workers)(graph.worker_count(), 0),
        },
        waiting: (asks > 0).then(|| (text.requests_waiting)(asks)),
        about: project
            .map(|title| (Lucide::FolderOpen, title))
            .into_iter()
            .chain([(role_icon(graph.coordinator), text.coordinator.to_owned())])
            .collect(),
    }
}

/// The title of the project `thread` is in, once the server said it.
fn project(choices: &TaskChoices, thread: &CoordinationThread) -> Option<String> {
    let mut projects = choices.projects.iter();
    let project = projects.find(|project| project.id == thread.project_id)?;
    Some(project.title.clone())
}

fn role_icon(thread: &CoordinationThread) -> Lucide {
    use tern_protocol::coordination::CoordinationOrigin::Delegated;
    match thread.origin {
        None => Lucide::Network,
        Some(Delegated) => Lucide::Bot,
        Some(_) => Lucide::MessageCircle,
    }
}

/// What the cards are drawn from besides their threads.
struct Shown {
    choices: TaskChoices,
    /// Whether the threads may have gone on since the server sent them.
    stale: bool,
    now: Timestamp,
}

impl Shown {
    /// How long `thread` worked, or has worked so far. `None` for one that goes
    /// on and may have ended since.
    fn elapsed(&self, thread: &CoordinationThread) -> Option<Elapsed> {
        if self.stale && goes_on(thread) {
            return None;
        }
        let (since, until) = span(thread, self.now)?;
        Some(Elapsed::between(since, until))
    }

    /// All there is to say of `thread`, each part of it for itself.
    fn said_of(&self, thread: &CoordinationThread, cx: &App) -> Vec<String> {
        let (text, page) = (t(cx), page(cx));
        let named = |name: &str, value: &Option<String>| {
            let value = value.as_ref()?;
            Some(format!("{name}: {value}"))
        };
        let model = pickers::agent_name(&self.choices.models, &thread.model_selection);
        let worked = self.elapsed(thread).map(page.elapsed);
        let first = [
            Some(thread.title.clone()),
            Some((page.step_state)(state(thread)).to_owned()),
            held_up(thread, cx).map(str::to_owned),
            worked.map(|worked| format!("{}: {worked}", page.took)),
            Some(text.role(thread.origin).to_owned()),
            model,
            named(text.project, &project(&self.choices, thread)),
            named(text.branch, &thread.branch),
            named(text.worktree, &thread.worktree_path),
        ];
        let pull_requests = thread.pull_requests.iter();
        let pull_requests = pull_requests.map(|link| text.pull_request(link));
        let issues = thread.issues.iter().map(|issue| text.issue(issue));
        first
            .into_iter()
            .flatten()
            .chain(pull_requests)
            .chain(issues)
            .chain(thread.error.clone())
            .collect()
    }
}

/// What `thread` asks of the user or waits on, if it does.
fn held_up(thread: &CoordinationThread, cx: &App) -> Option<&'static str> {
    match (state(thread), thread.asks.first(), thread.waits_on) {
        (StepState::NeedsYou, Some(ask), _) => Some((t(cx).ask)(ask.kind)),
        (StepState::Waiting, _, Some(wait)) => (t(cx).waits_on)(wait),
        _ => None,
    }
}

impl WorkflowsPage {
    /// The open coordinator, with the way back to the list when it takes the
    /// list's place.
    pub(super) fn render_graph(&self, graph: &Graph, back: bool, cx: &Context<Self>) -> AnyElement {
        let heading = self.render_graph_heading(graph, cx);
        let body = in_room(cx.processor(Self::render_open_graph));
        self.in_pane(inspector::under(Some(heading), body), back, cx)
    }

    /// Takes in what the open coordinator, the `entry` of the list, has beside
    /// its threads: what they ask, and what went wrong with it.
    pub(super) fn follow_graph(&mut self, graph: &Graph, entry: EntryId) -> inspector::Open {
        let open = graph.asks().len();
        self.inspector.follow(Asks { open, closed: 0 }, false, None);
        let beside = open > 0 || graph.coordinator.error.is_some();
        inspector::Open {
            item: Item::Entry(entry),
            beside,
            calls: beside,
        }
    }

    /// The threads of the open coordinator under its heading, in the `room`
    /// there.
    fn render_open_graph(
        &mut self,
        room: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let app = self.app.clone();
        let coordination = app.coordination(cx);
        let Some((coordination, graph)) = coordination.and_then(|it| Some((it, it.open_graph()?)))
        else {
            return div().into_any_element();
        };
        let shown = Shown {
            choices: host::task_choices(cx),
            stale: coordination.is_stale(),
            now: Timestamp::now(),
        };
        self.render_threads(&graph, &shown, room.size, window, cx)
    }

    /// What the open coordinator has beside its threads.
    pub(super) fn render_graph_parts(&self, cx: &Context<Self>) -> AnyElement {
        let coordination = self.app.coordination(cx);
        let Some(graph) = coordination.and_then(Coordination::open_graph) else {
            return div().into_any_element();
        };
        let error = graph.coordinator.error.clone();
        let error = error.map(|error| complaint(error, cx).pb_3().into_any_element());
        let asks = graph.asks();
        let head = (!asks.is_empty()).then(|| render_requests(asks.len(), cx));
        let asks = asks.iter().map(|(thread, ask)| {
            let ask = self.render_ask(thread, ask, cx);
            div().pb_2().child(ask).into_any_element()
        });
        let content = error.into_iter().chain(asks).collect();
        self.inspector.render(head, content, cx)
    }

    /// The threads of `graph` as a flow in the `room` for it.
    fn render_threads(
        &mut self,
        graph: &Graph,
        shown: &Shown,
        room: gpui_kit::Size<Pixels>,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let flow = graph.flow(&METRICS);
        let threads = flow.nodes.iter().map(|node| node.step);
        let ids = threads.clone().map(|thread| thread.thread_id.to_string());
        let focuses = self
            .steps
            .draw(ids.collect(), Place::Flow, None, window, cx);
        let cards = threads.zip(focuses);
        let cards: Vec<_> = cards
            .map(|(thread, focus)| self.render_thread(thread, shown, focus, cx))
            .collect();
        let states = flow.nodes.iter().map(|node| state(node.step));
        let colors = states.map(|state| marks::step_color(state, cx)).collect();
        let around = flow::Around {
            label: t(cx).threads,
            room,
            steps: &self.steps,
            view: &self.flow,
            stops: &self.fixed,
            picked: None,
            opens_at: None,
            colors,
            press_beside: Box::new(cx.listener(|page, _, _, cx| page.press_step(None, cx))),
        };
        flow::render(&flow, cards, around, window, cx)
    }

    /// Where all of `graph` stands, and how many of its workers are left out.
    /// What there is to say of the coordinator itself is on its card.
    fn render_graph_heading(&self, graph: &Graph, cx: &App) -> Div {
        let (text, page) = (t(cx), page(cx));
        let coordinator = graph.coordinator;
        let state = graph.state();
        let when = |at: &str| timestamps::day_aware_now(at, tern_ui::text::locale(cx));
        let at_work = graph.workers_at_work();
        let open = self.open_button(
            "workflow-graph-thread",
            page.open_thread,
            None,
            coordinator,
            &self.fixed,
            cx,
        );
        let facts = facts_line(
            "workflow-graph-facts",
            [
                (text.project, project(&host::task_choices(cx), coordinator)),
                (
                    page.workers,
                    Some((text.workers_at_work)(graph.worker_count(), at_work)),
                ),
                (page.started, when(&coordinator.created_at)),
                (page.updated, when(graph.changed_at())),
            ],
            cx,
        );
        let older = (graph.older > 0).then(|| {
            one_line("workflow-graph-older", (text.older)(graph.older))
                .debug_selector(|| "workflow-graph-older".into())
                // The facts keep room of their own.
                .max_w(relative(0.5))
                .text_color(cx.theme().muted_foreground)
                .into_any_element()
        });
        heading(
            ("workflow-graph-title", coordinator.title.clone()),
            vec![open],
            (
                marks::step_icon(state, cx),
                (page.step_state)(state),
                marks::step_color(state, cx),
            ),
            Some(facts.into_any_element()),
            older,
            cx,
        )
    }

    /// A button of the `stops` that opens `thread`, which `said` says to a
    /// screen reader where its `label` alone does not.
    fn open_button(
        &self,
        id: impl Into<SharedString>,
        label: &'static str,
        said: Option<String>,
        thread: &CoordinationThread,
        stops: &Stops,
        cx: &App,
    ) -> Div {
        let id = id.into();
        let (app, thread) = (self.app.clone(), link(&thread.thread_id));
        let button = Button::new(id.clone())
            .outline()
            .small()
            .label(label)
            .accessibility_label(said.unwrap_or_else(|| label.into()))
            .on_click(move |_, window, cx| app.open_thread(thread.clone(), window, cx));
        stops.button(id, button, cx)
    }

    /// What `thread` asks of the user, with the way to where it is answered.
    fn render_ask(&self, thread: &CoordinationThread, ask: &CoordinationAsk, cx: &App) -> Div {
        let text = t(cx);
        let theme = cx.theme();
        let id = &ask.id;
        let answer = self.open_button(
            format!("workflow-ask-answer-{id}"),
            text.answer,
            Some((text.answer_in)(&thread.title)),
            thread,
            &self.stops,
            cx,
        );
        let choices = ask.choices.iter().map(|choice| {
            h_flex()
                .items_start()
                .gap_1p5()
                .child(div().flex_none().child("-"))
                .child(div().flex_1().min_w_0().child(choice.clone()))
        });
        tinted(theme.warning)
            .debug_selector(|| format!("workflow-ask-{id}"))
            .child(
                h_flex()
                    .gap_1p5()
                    .text_xs()
                    .child(marks::step_icon(StepState::NeedsYou, cx))
                    .child(
                        div()
                            .font_medium()
                            .text_color(theme.warning)
                            .child((text.ask)(ask.kind)),
                    )
                    .children(
                        page(cx)
                            .ago(&ask.asked_at)
                            .map(|ago| div().text_color(theme.muted_foreground).child(ago)),
                    ),
            )
            .child(div().text_sm().font_semibold().child(thread.title.clone()))
            .children(
                ask.text
                    .as_ref()
                    .map(|asked| div().text_sm().child(asked.clone())),
            )
            .children((!ask.choices.is_empty()).then(|| {
                v_flex()
                    .gap_0p5()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .children(choices)
            }))
            .child(h_flex().child(answer))
    }

    /// A thread: its title, then how far it is and what there is to say of
    /// that, then the model it works on with its pull requests and issues, then
    /// where it works. It opens the thread.
    fn render_thread(
        &self,
        thread: &CoordinationThread,
        shown: &Shown,
        focus: FocusHandle,
        cx: &App,
    ) -> Stateful<Div> {
        let theme = cx.theme();
        let state = state(thread);
        let border = match state {
            StepState::NeedsYou => Some(theme.warning.opacity(0.6)),
            StepState::Failed => Some(theme.danger.opacity(0.6)),
            _ => None,
        };
        let said = shown.said_of(thread, cx);
        let id = format!("workflow-thread-{}", thread.thread_id);
        let (app, opened) = (self.app.clone(), link(&thread.thread_id));
        let card = flow::card()
            .id(SharedString::from(id.clone()))
            .debug_selector(move || id)
            .track_focus(&focus)
            .role(Role::ListItem)
            .aria_label(said.join(". "))
            .cursor_pointer()
            .on_click(move |_, window, cx| app.open_thread(opened.clone(), window, cx));
        let detail = |icon: Lucide, name: String| {
            flow::line(cx)
                .gap_1p5()
                .child(Icon::new(icon).size_3().flex_none())
                .child(div().flex_1().min_w_0().truncate().child(name))
        };
        // The provider is in the tooltip, which leaves room for the links.
        let model = pickers::model_name(&shown.choices.models, &thread.model_selection);
        let place = match (&thread.branch, &thread.worktree_path) {
            (Some(branch), Some(_)) => Some((Lucide::FolderGit2, branch.clone())),
            (Some(branch), None) => Some((Lucide::GitBranch, branch.clone())),
            (None, _) => project(&shown.choices, thread).map(|title| (Lucide::FolderOpen, title)),
        };
        let worked = || shown.elapsed(thread).map(page(cx).elapsed);
        let beside = held_up(thread, cx).map(str::to_owned).or_else(worked);
        flow::frame(card, false, border, said.join("\n").into(), cx)
            .child(flow::headline(
                marks::step_icon(state, cx),
                thread.title.clone(),
                theme.foreground,
            ))
            .child(
                flow::line(cx)
                    .child(
                        div()
                            .flex_none()
                            .text_color(marks::step_color(state, cx))
                            .child((page(cx).step_state)(state)),
                    )
                    .children(beside.map(|beside| {
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_right()
                            .child(beside)
                    })),
            )
            .child(detail(role_icon(thread), model).children(links(thread, cx)))
            .children(place.map(|(icon, name)| detail(icon, name)))
    }
}

/// What stands over the requests: how many of them wait for the user.
fn render_requests(open: usize, cx: &App) -> Div {
    h_flex()
        .gap_1p5()
        .text_xs()
        .font_medium()
        .text_color(cx.theme().warning)
        .child(Icon::new(Lucide::CircleAlert).size_3p5().flex_none())
        .child((t(cx).requests_waiting)(open))
}

/// The thread `id` of the server the page shows.
fn link(id: &ThreadId) -> WorkflowThread {
    WorkflowThread {
        thread_id: id.clone(),
        environment_id: None,
    }
}

/// The first pull requests and issues of `thread`, and how many more it has.
fn links(thread: &CoordinationThread, cx: &App) -> Option<Div> {
    let count = thread.pull_requests.len() + thread.issues.len();
    let pull_requests = thread.pull_requests.iter();
    let pull_requests = pull_requests.map(|link| pull_request_mark(link, cx));
    let issues = thread.issues.iter().map(|issue| issue_mark(issue, cx));
    let more = count.checked_sub(LINKS).filter(|more| *more > 0);
    (count > 0).then(|| {
        h_flex()
            .flex_none()
            .gap_1p5()
            .children(pull_requests.chain(issues).take(LINKS))
            .children(more.map(|more| format!("+{more}")))
    })
}

fn mark(icon: Lucide, color: Hsla, name: String) -> Div {
    h_flex()
        .gap_0p5()
        .child(Icon::new(icon).size_3().flex_none().text_color(color))
        .child(name)
}

/// A pull request's number under its state's icon, as the sidebar colors it,
/// and how its checks are while it is open.
fn pull_request_mark(link: &ThreadPullRequestLink, cx: &App) -> Div {
    let theme = cx.theme();
    let (icon, color) = match &link.snapshot {
        None => (Lucide::GitPullRequest, theme.muted_foreground),
        Some(snapshot) => match snapshot.state {
            PullRequestState::Merged => (Lucide::GitMerge, theme.magenta),
            PullRequestState::Closed => (Lucide::GitPullRequestClosed, theme.danger),
            _ if snapshot.is_draft => (Lucide::GitPullRequestDraft, theme.muted_foreground),
            PullRequestState::Open | PullRequestState::Unknown => {
                (Lucide::GitPullRequest, theme.success)
            }
        },
    };
    let checks = open_checks(link).and_then(|checks| match checks {
        ChecksState::Passing => Some((Lucide::CircleCheck, theme.success)),
        ChecksState::Failing => Some((Lucide::CircleX, theme.danger)),
        ChecksState::Pending => Some((Lucide::CircleDashed, theme.warning)),
        ChecksState::Unknown => None,
    });
    mark(icon, color, format!("#{}", link.number)).children(
        checks.map(|(icon, color)| Icon::new(icon).size_3().flex_none().text_color(color)),
    )
}

/// How the checks of a pull request are, while it is open. Those of one that is
/// not have nothing left to say.
fn open_checks(link: &ThreadPullRequestLink) -> Option<ChecksState> {
    let snapshot = link.snapshot.as_ref()?;
    let open = !matches!(
        snapshot.state,
        PullRequestState::Merged | PullRequestState::Closed
    );
    snapshot.checks_state.filter(|_| open)
}

/// An issue's key under its state's icon, as the issue list draws it.
fn issue_mark(issue: &CoordinationIssue, cx: &App) -> Div {
    let theme = cx.theme();
    let state = issue.state.as_ref();
    let reason = state.and_then(|state| state.close_reason.as_deref());
    let (icon, color) = match (state.map(|state| state.category), reason) {
        (None, _) => (Lucide::CircleDot, theme.muted_foreground),
        (Some(IssueStateCategory::Open), _) => (Lucide::CircleDot, theme.success),
        (Some(IssueStateCategory::Closed), None | Some("completed")) => {
            (Lucide::CircleCheck, theme.magenta)
        }
        (Some(IssueStateCategory::Closed), Some(_)) => {
            (Lucide::CircleSlash, theme.muted_foreground)
        }
    };
    mark(icon, color, issue.display_key.clone())
}
