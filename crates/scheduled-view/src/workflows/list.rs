//! The list of what there is on the page, in the shape of the thread list: the
//! runs and the coordinators that go on under their projects, then the schedules
//! and what ended, each on a shelf that folds. What stands in its place while
//! there is nothing to show is here too.
//!
//! It is in the app's sidebar in place of the threads, whether the page is open
//! or a conversation that it led to, and is hidden with the sidebar. It is on the
//! page where the sidebar has no place for it.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_core::matches_query;
use tern_protocol::ids::{ProjectId, ThreadId, WorkflowTriggerId};
use tern_protocol::workflow::WorkflowTrigger;
use tern_scheduled::coordination::Coordination;
use tern_scheduled::entries::{self, Entry, EntryId, Listing};
use tern_scheduled::workflows::older::Older;
use tern_scheduled::workflows::sidebar::{Fold, Folds, StepThread};
use tern_scheduled::workflows::state::{Standing, Workflows};
use tern_scheduled::workflows::{Failure, Filter};
use tern_ui::look::{self, Lucide, SkeletonShape::*};
use tern_ui::room::in_room;

use super::menus::{self, Press};
use super::rows::Place;
use super::text::t;
use super::{
    CONTEXT, CloseWorkflows, Go, Host, LIST_WIDTH, Section, WorkflowsPage, coordination, names,
    schedules, workflow_title,
};
use line::{Heading, Spot};

pub(super) mod line;

/// How often the times on the list are drawn again.
const TICK: Duration = Duration::from_secs(60);

/// How far a row's second line starts in, under its title: the icon and the
/// gap after it.
pub(super) const INDENT: f32 = 22.;

/// Whether something may still come on this connection that the list has none
/// of yet. It shows once all came, so that nothing on it moves.
pub(super) fn is_on_its_way(workflows: &Workflows, coordination: Option<&Coordination>) -> bool {
    let runs = *workflows.standing() == Standing::Loading && !workflows.has_runs();
    runs || coordination.is_some_and(Coordination::is_on_its_way)
}

/// What to say instead of the list. `None` when there is something on it.
pub(super) fn state(
    workflows: &Workflows,
    app: &Rc<dyn Host>,
    cx: &Context<WorkflowsPage>,
) -> Option<AnyElement> {
    let text = t(cx);
    let graphs = app.coordination(cx);
    let loading = || Some(skeleton(text.loading, cx).into_any_element());
    if is_on_its_way(workflows, graphs) {
        return loading();
    }
    if !entries::is_empty(workflows, graphs) {
        return None;
    }
    let words = coordination::text::t(cx);
    let unread = graphs.and_then(unread);
    // What it says of runs, and that threads show here too where they do.
    let to_come = match graphs.map(Coordination::standing) {
        Some(Standing::Loaded) => words.no_runs_hint.into(),
        _ => text.no_runs_hint.into(),
    };
    let (title, hint) = match (workflows.standing(), unread) {
        (Standing::Loading, _) => return loading(),
        (Standing::Unsupported, _) => (text.unsupported, text.unsupported_hint.into()),
        (Standing::Disconnected, _) => (text.offline, text.offline_hint.into()),
        (Standing::Failed(failure), _) => (text.unread, text.failure(failure)),
        (Standing::Loaded, Some(failure)) => (words.unread, text.failure(failure)),
        (Standing::Loaded, _) if !app.is_on(cx) => (text.off, text.off_hint.into()),
        (Standing::Loaded, _) if workflows.templates().is_empty() => (text.no_templates, to_come),
        (Standing::Loaded, _) => (text.no_runs, to_come),
    };
    let next = match workflows.standing() {
        Standing::Failed(_) => Some(reload(app, cx)),
        Standing::Loaded if unread.is_some() => Some(reload(app, cx)),
        Standing::Loaded if !app.is_on(cx) => Some(open_setting(app, cx)),
        _ => None,
    };
    Some(
        look::empty_state(Lucide::Workflow, title, Some(hint.into()), cx)
            .debug_selector(|| "workflows-state".into())
            .children(next)
            .into_any_element(),
    )
}

/// Why the server does not say which threads agents started.
fn unread(coordination: &Coordination) -> Option<&Failure> {
    match coordination.standing() {
        Standing::Failed(failure) => Some(failure),
        _ => None,
    }
}

/// A button that asks for what did not come to the list.
fn reload(app: &Rc<dyn Host>, cx: &App) -> Button {
    try_again("workflows-reload", app, |app, cx| app.reload(cx), cx)
}

/// A button to the switch that turns workflows on.
fn open_setting(app: &Rc<dyn Host>, cx: &App) -> Button {
    let app = app.clone();
    Button::new("workflows-setting")
        .debug_selector(|| "workflows-setting".into())
        .outline()
        .small()
        .label(t(cx).open_setting)
        .on_click(move |_, window, cx| app.open_setting(window, cx))
}

/// A button that asks the server again.
pub(super) fn try_again(
    id: &'static str,
    app: &Rc<dyn Host>,
    ask: impl Fn(&dyn Host, &mut App) + 'static,
    cx: &App,
) -> Button {
    let app = app.clone();
    Button::new(id)
        .debug_selector(move || id.into())
        .outline()
        .small()
        .label(t(cx).try_again)
        .on_click(move |_, _, cx| ask(&*app, cx))
}

/// Stands for the rows of a list while they load.
pub(super) fn skeleton(label: &'static str, cx: &App) -> Stateful<Div> {
    v_flex()
        .id("workflows-loading")
        .role(Role::ProgressIndicator)
        .aria_label(label)
        .w_full()
        .max_w(px(LIST_WIDTH))
        .p_3()
        .gap_4()
        .children([0.62, 0.48, 0.7].map(|width| {
            h_flex()
                .items_start()
                .gap_2()
                .child(look::skeleton(Pill, cx).size_3p5().flex_none())
                .child(
                    v_flex()
                        .flex_1()
                        .gap_2()
                        .child(look::skeleton(Line, cx).w(relative(width)).h_3())
                        .child(look::skeleton(Line, cx).w(relative(0.4)).h_2()),
                )
        }))
}

/// A line over the page's lists.
pub(super) fn notice_line(cx: &App) -> Div {
    h_flex()
        .debug_selector(|| "workflows-notice".into())
        .flex_none()
        .w_full()
        .min_h(px(36.))
        .px_3()
        .py_1()
        .gap_2()
        .border_b_1()
        .border_color(cx.theme().border)
        .text_xs()
}

/// What a list that the server sends whole says when it did not.
pub(super) struct Words {
    pub loading: &'static str,
    pub offline_hint: &'static str,
    pub unread: &'static str,
    /// Over those from before.
    pub stale: &'static str,
    pub updating: &'static str,
    pub stale_unread: fn(&str) -> String,
}

impl Words {
    /// What stands in the place of a list that never came, with the button that
    /// asks `again`.
    pub(super) fn missing(
        &self,
        standing: &Standing,
        icon: Lucide,
        again: Button,
        cx: &App,
    ) -> AnyElement {
        let page = t(cx);
        let (title, hint, next) = match standing {
            Standing::Disconnected => (page.offline, self.offline_hint.to_owned(), None),
            Standing::Failed(failure) => (self.unread, page.failure(failure), Some(again)),
            _ => return skeleton(self.loading, cx).into_any_element(),
        };
        look::empty_state(icon, title, Some(hint.into()), cx)
            .debug_selector(|| "workflows-list-state".into())
            .children(next)
            .into_any_element()
    }

    /// The line over a list that may have changed since, which says why it is
    /// not up to date.
    pub(super) fn outdated(&self, standing: &Standing, again: Button, cx: &App) -> Div {
        let theme = cx.theme();
        let line = notice_line(cx);
        let warning = |line: Div, message: String| {
            line.bg(theme.warning.opacity(0.08))
                .child(div().min_w_0().child(message))
        };
        match standing {
            Standing::Failed(failure) => {
                let reason = t(cx).failure(failure);
                warning(line, (self.stale_unread)(&reason)).child(again)
            }
            Standing::Disconnected => warning(line, self.stale.into()),
            _ => line
                .text_color(theme.muted_foreground)
                .child(look::Spinner::new().small())
                .child(self.updating),
        }
    }
}

/// The line over what does not start while workflows are off, as `why` says,
/// with the way to their switch.
pub(super) fn off(why: &'static str, app: &Rc<dyn Host>, cx: &App) -> Div {
    notice_line(cx)
        .child(div().min_w_0().child(why))
        .child(open_setting(app, cx).xsmall())
}

/// A line over a list that may have changed since, which says why it is not up
/// to date, or over runs that wait for the server's switch.
pub(super) fn notice(
    workflows: &Workflows,
    app: &Rc<dyn Host>,
    cx: &Context<WorkflowsPage>,
) -> Option<AnyElement> {
    let graphs = app.coordination(cx);
    let lists = !entries::is_empty(workflows, graphs);
    let is_stale = workflows.is_stale() || (lists && *workflows.standing() != Standing::Loaded);
    let graphs = graphs.filter(|graphs| lists && !graphs.is_on_its_way());
    let text = t(cx);
    let theme = cx.theme();
    let line = notice_line(cx);
    let warning = |line: Div, message: String| {
        line.bg(theme.warning.opacity(0.08))
            .child(div().min_w_0().child(message))
    };
    let unread = graphs.and_then(unread);
    let updates = |graphs: &Coordination| *graphs.standing() == Standing::Loading;
    Some(match (workflows.standing(), unread) {
        (Standing::Failed(failure), _) if is_stale => {
            warning(line, (text.stale_unread)(&text.failure(failure)))
                .child(reload(app, cx))
                .into_any_element()
        }
        (Standing::Disconnected, _) if is_stale => {
            warning(line, text.stale.into()).into_any_element()
        }
        (_, Some(failure)) => {
            let words = coordination::text::t(cx);
            warning(line, (words.stale_unread)(&text.failure(failure)))
                .child(reload(app, cx))
                .into_any_element()
        }
        _ if is_stale || graphs.is_some_and(updates) => line
            .text_color(theme.muted_foreground)
            .child(look::Spinner::new().small())
            .child(text.updating)
            .into_any_element(),
        _ if !app.is_on(cx) && !workflows.list(Filter::All).is_empty() => {
            off(text.off_runs, app, cx).into_any_element()
        }
        _ => return None,
    })
}

/// What is open of the list.
pub(super) fn open_entry(
    workflows: &Workflows,
    coordination: Option<&Coordination>,
) -> Option<EntryId> {
    let run = workflows.open_run();
    let run = run.map(|open| EntryId::Run(open.id().clone()));
    run.or_else(|| {
        let graph = coordination?.open_graph()?;
        Some(EntryId::Graph(graph.id().clone()))
    })
}

/// Names a line of the list that the keys come to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum LineId {
    /// Over what is in it, which it shows or hides.
    Heading(Fold),
    Entry(EntryId),
    /// A thread that a step of the run over it works in.
    Thread(ThreadId),
    Schedule(WorkflowTriggerId),
}

/// What of the list hides something that is to come into view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Cover {
    Fold(Fold),
    /// It is not what the user searches for.
    Search,
}

/// Where Left and Right lead from a line.
#[derive(Default)]
pub(super) struct Branch {
    /// What the line shows or hides, and whether it shows.
    fold: Option<(Fold, bool)>,
    /// The line that this one is under.
    under: Option<LineId>,
}

enum Line<'a> {
    Heading(Heading),
    /// With whether the threads under it show, if it has some.
    Entry(&'a Entry<'a>, Option<bool>, Spot),
    Thread(&'a StepThread<'a>, bool),
    Schedule(&'a WorkflowTrigger),
}

/// What the list draws, from its top.
enum Child<'a> {
    Line(LineId, Line<'a>),
    /// What says why there are no lines, or what else there is to know.
    Note(AnyElement),
}

/// The list as it comes together.
struct Lines<'a> {
    folds: &'a Folds,
    /// Whether the user searches, which shows what is folded.
    searching: bool,
    /// The thread on screen, or under the page.
    thread: Option<&'a ThreadId>,
    children: Vec<Child<'a>>,
    branches: HashMap<LineId, Branch>,
}

impl<'a> Lines<'a> {
    fn note(&mut self, note: impl IntoElement) {
        self.children.push(Child::Note(note.into_any_element()));
    }

    fn line(&mut self, id: LineId, line: Line<'a>, branch: Branch) {
        self.branches.insert(id.clone(), branch);
        self.children.push(Child::Line(id, line));
    }

    /// Adds a heading, and says whether what is in it shows.
    fn heading(
        &mut self,
        fold: &Fold,
        name: SharedString,
        badge: Option<AnyElement>,
        count: Option<String>,
        action: Option<AnyElement>,
    ) -> bool {
        let held = self.searching;
        let open = held || self.folds.is_open(fold);
        let heading = Heading {
            fold: fold.clone(),
            open,
            held,
            name,
            badge,
            count,
            action,
        };
        let branch = Branch {
            fold: (!held).then(|| (fold.clone(), open)),
            under: None,
        };
        let id = LineId::Heading(fold.clone());
        self.line(id, Line::Heading(heading), branch);
        open
    }

    /// Adds what is in `fold`, each where `spot` says and each run with the
    /// threads of its steps while they show.
    fn entries(
        &mut self,
        entries: &'a [Entry<'a>],
        fold: &Fold,
        spot: impl Fn(&Entry<'_>) -> Spot,
    ) {
        let in_project = *fold != Fold::Ended;
        for entry in entries {
            let id = LineId::Entry(entry.id());
            let (threads, folds) = match entry {
                Entry::Run(run) if !run.threads.is_empty() => {
                    let open = run.is_open(self.folds, self.thread);
                    let folds = Some((Fold::Run(run.id().clone()), open));
                    (if open { &run.threads[..] } else { &[] }, folds)
                }
                _ => (&[][..], None),
            };
            let unfolded = folds.as_ref().map(|(_, open)| *open);
            let branch = Branch {
                fold: folds,
                under: Some(LineId::Heading(fold.clone())),
            };
            let line = Line::Entry(entry, unfolded, spot(entry));
            self.line(id.clone(), line, branch);
            for row in threads {
                let branch = Branch {
                    fold: None,
                    under: Some(id.clone()),
                };
                let thread = LineId::Thread(row.thread.id.clone());
                self.line(thread, Line::Thread(row, in_project), branch);
            }
        }
    }
}

/// Whether every word of `query` is in the `title` of something or in the name of
/// its `workflow`.
fn found(title: &str, workflow: &str, query: &str) -> bool {
    matches_query(&format!("{title} {workflow}"), query)
}

/// What a list says in a line of its own.
pub(super) fn quiet(words: &'static str, cx: &App) -> Div {
    div()
        .px_2()
        .py_1p5()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(words)
}

impl WorkflowsPage {
    /// The list of `page`, for the app's sidebar. It is made once the page was
    /// drawn, so that both go by the same.
    pub fn aside(page: &Entity<Self>) -> AnyElement {
        let page = page.clone();
        let list = move |_, window: &mut Window, cx: &mut App| {
            page.update(cx, |page, cx| page.render_aside(window, cx))
        };
        in_room(list).into_any_element()
    }

    fn render_aside(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let app = self.app.clone();
        self.name_search(window, cx);
        let workflows = app.workflows(cx);
        let list = workflows.map(|workflows| self.render_list(workflows, window, cx));
        self.lists = list.is_some();
        self.show_hidden(window, cx);
        div()
            .key_context(CONTEXT)
            .track_focus(&self.aside)
            .on_action(cx.listener(|page, _: &CloseWorkflows, window, cx| page.go_back(window, cx)))
            .on_key_down(cx.listener(Self::key_down))
            .size_full()
            .children(list)
    }

    /// The field over the list, and what follows what is typed there.
    pub(super) fn search_field(
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Entity<InputState>, Subscription) {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t(cx).search));
        let typed = cx.subscribe(&search, |page, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                page.searched(cx);
            }
        });
        (search, typed)
    }

    /// Lists what the field says now, from its first.
    fn searched(&mut self, cx: &mut Context<Self>) {
        self.entries.scroll.set_offset(Point::default());
        cx.notify();
    }

    /// Has the field say what it is for in the language the window shows.
    pub(super) fn name_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = t(cx).search;
        if self.search_name != name {
            self.search_name = name;
            self.search
                .update(cx, |search, cx| search.set_placeholder(name, window, cx));
        }
    }

    /// Lists everything again.
    pub(super) fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        self.searched(cx);
    }

    pub(super) fn is_searching(&self, cx: &App) -> bool {
        !self.search.read(cx).value().trim().is_empty()
    }

    /// Where the keys come to the list: the line of what is open, else the first
    /// that opens something.
    pub(super) fn start(&self, current: Option<LineId>) -> Option<LineId> {
        let mut lines = self.entries.keys();
        current.filter(|line| self.entries.has(line)).or_else(|| {
            let first = lines.find(|line| !matches!(line, LineId::Heading(_)));
            first.cloned()
        })
    }

    /// Has what was opened from elsewhere show in the list, once the list found it
    /// in what the user folded or not among what they search for.
    pub(super) fn show_hidden(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(cover) = self.hidden.take() else {
            return;
        };
        // The app reaches the page, which is being drawn.
        let (app, page) = (self.app.clone(), cx.weak_entity());
        window.defer(cx, move |window, cx| match cover {
            Cover::Fold(fold) => app.fold(fold, true, cx),
            Cover::Search => {
                // The page can have gone.
                let _ = page.update(cx, |page, cx| page.clear_search(window, cx));
            }
        });
    }

    /// The line of what is open.
    pub(super) fn current(
        &self,
        workflows: &Workflows,
        coordination: Option<&Coordination>,
        cx: &App,
    ) -> Option<LineId> {
        match self.section(Some(workflows)) {
            Section::Runs => open_entry(workflows, coordination).map(LineId::Entry),
            Section::Schedules => {
                let open = self.schedules.read(cx).opened(workflows)?;
                Some(LineId::Schedule(open.trigger_id.clone()))
            }
            Section::Library => None,
        }
    }

    pub(super) fn render_list(
        &mut self,
        workflows: &Workflows,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let app = self.app.clone();
        let text = t(cx);
        let graphs = app.coordination(cx);
        let threads = app.shell(cx).map_or(&[][..], |shell| &shell.threads);
        let projects = app.projects(cx);
        let place = |id: &ProjectId| projects.iter().position(|project| project.ids.contains(id));
        let query = self.search.read(cx).value();
        let searching = self.is_searching(cx);
        let matches = |entry: &Entry| match entry {
            Entry::Run(run) => {
                let run = run.listed.run;
                let names = names(&run.workflow, cx);
                found(
                    names.title(run),
                    workflow_title(workflows, &run.workflow, cx),
                    &query,
                )
            }
            Entry::Graph(graph) => matches_query(&graph.coordinator.title, &query),
        };
        let listing = entries::listing(workflows, graphs, threads, matches, place);
        let untouched = Folds::default();
        let folds = app.folds(cx).unwrap_or(&untouched);
        let mut lines = Lines {
            folds,
            searching,
            thread: app.shown_thread(cx),
            children: Vec::new(),
            branches: HashMap::new(),
        };
        let mut kept = Vec::new();
        let state = state(workflows, &app, cx);
        let has_list = state.is_none();
        match state {
            Some(state) => lines.note(div().w_full().py_4().child(state)),
            None if listing.projects.is_empty() && !searching => {
                lines.note(quiet(text.nothing, cx));
            }
            None => {}
        }
        let on_its_way = is_on_its_way(workflows, graphs);
        // It shows once all came, so that nothing on it moves.
        let projects_shown = listing.projects.iter().filter(|_| !on_its_way);
        for project in projects_shown {
            let group = project.place.map(|place| &projects[place]);
            let fold = match &group {
                Some(group) => Fold::Project(group.key.clone()),
                None => Fold::NoProject,
            };
            kept.push((fold.clone(), &project.entries));
            let (name, badge, first) = match group {
                Some(group) => (
                    group.name.clone(),
                    group.badge.as_ref().map(|badge| badge(cx)),
                    group.ids.first().cloned(),
                ),
                None => (text.elsewhere.into(), None, None),
            };
            let action = first.and_then(|project| self.start_in(workflows, project, cx));
            let count = Some(project.entries.len().to_string());
            if lines.heading(&fold, name, badge, count, action) {
                lines.entries(&project.entries, &fold, |_| match fold {
                    Fold::NoProject => Spot::Elsewhere,
                    _ => Spot::Project,
                });
            }
        }
        if !on_its_way {
            self.list_schedules(&mut lines, workflows, &query, cx);
            let spot = |entry: &Entry| {
                let project = entry.project().and_then(|project| place(&project));
                Spot::Shelf(project.and_then(|place| {
                    let project = &projects[place];
                    let badge = project.badge.as_ref()?(cx);
                    Some((project.name.clone(), badge))
                }))
            };
            self.list_ended(&mut lines, workflows, &listing, spot, cx);
        }
        kept.push((Fold::Ended, &listing.ended));

        let current = self.current(workflows, graphs, cx);
        let is_line = |(at, child): (usize, &Child)| match child {
            Child::Line(id, _) => Some((id.clone(), at)),
            Child::Note(_) => None,
        };
        let (ids, places) = lines
            .children
            .iter()
            .enumerate()
            .filter_map(is_line)
            .unzip();
        let mut focuses = self
            .entries
            .draw(ids, Place::At(places), current.as_ref(), window, cx)
            .into_iter();
        self.branches = lines.branches;
        // How long ago and how far off things are.
        self.list_clock = Some(cx.spawn(async move |page, cx| {
            cx.background_executor().timer(TICK).await;
            // The page can be gone by then.
            let _ = page.update(cx, |_, cx| cx.notify());
        }));
        if self.bring && !on_its_way {
            let shows = current.as_ref().is_none_or(|it| self.entries.scroll_to(it));
            let folded = |id: &LineId| match id {
                LineId::Schedule(_) => Some(Fold::Schedules),
                LineId::Entry(id) => {
                    let mut kept = kept.iter();
                    let of = kept.find(|(_, entries)| entries.iter().any(|it| it.id() == *id));
                    of.map(|(fold, _)| fold.clone())
                }
                _ => None,
            };
            let hides = |id: &LineId| match searching {
                true => Some(Cover::Search),
                false => folded(id).map(Cover::Fold),
            };
            let hidden = current.as_ref().filter(|_| !shows).and_then(hides);
            // It is there once what it is in shows.
            self.bring = hidden.is_some();
            self.hidden = hidden;
        }
        let nothing_open = current.is_none() && self.section(Some(workflows)) == Section::Runs;
        let shown_thread = lines.thread.filter(|_| nothing_open);
        let children = lines.children.into_iter().map(|child| match child {
            Child::Note(note) => note,
            Child::Line(id, line) => {
                // There is one for each line.
                let focus = focuses.next().unwrap_or_else(|| cx.focus_handle());
                let picked = current.as_ref() == Some(&id);
                match line {
                    Line::Heading(heading) => heading.render(&app, &focus, cx),
                    Line::Entry(entry, threads, spot) => {
                        self.render_entry(workflows, entry, threads, spot, (picked, &focus), cx)
                    }
                    Line::Thread(row, in_project) => {
                        // The run that is open covers it, and is picked in its place.
                        let picked = shown_thread == Some(&row.thread.id);
                        self.render_step_thread(row, in_project, (picked, &focus), cx)
                    }
                    Line::Schedule(trigger) => {
                        let open = self.opens(Go::Schedule(trigger.trigger_id.clone()), cx);
                        let pane = self.schedules.downgrade();
                        schedules::row(&app, workflows, trigger, (picked, &focus), open, pane, cx)
                    }
                }
            }
        });
        let children: Vec<AnyElement> = children.collect();
        let none_match = searching && has_list && self.entries.keys().next().is_none();
        v_flex()
            .size_full()
            .child(self.render_top(workflows, none_match, cx))
            .children(notice(workflows, &app, cx))
            .child(
                div()
                    .id("workflow-list")
                    .debug_selector(|| "workflow-list".into())
                    .role(Role::List)
                    .aria_label(text.title)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.entries.scroll)
                    .px_2()
                    .pb_2()
                    .children(children),
            )
            .into_any_element()
    }

    /// The schedules that match the `query`, on a server that keeps some.
    fn list_schedules<'a>(
        &self,
        lines: &mut Lines<'a>,
        workflows: &'a Workflows,
        query: &str,
        cx: &App,
    ) {
        let Some(kept) = workflows.schedules() else {
            return;
        };
        let matches = |trigger: &&WorkflowTrigger| {
            let workflow = workflow_title(workflows, &trigger.workflow, cx);
            found(&trigger.title, workflow, query)
        };
        let triggers: Vec<_> = workflows.triggers().iter().filter(matches).collect();
        if lines.searching && triggers.is_empty() {
            return;
        }
        let count = kept.held().map(|_| triggers.len().to_string());
        let pane = self.schedules.downgrade();
        let add = schedules::add_button(&self.app, workflows, pane, cx);
        let name = t(cx).schedules.into();
        if !lines.heading(&Fold::Schedules, name, None, count, Some(add)) {
            return;
        }
        for note in schedules::notes(&self.app, workflows, cx) {
            lines.note(note);
        }
        for trigger in triggers {
            let branch = Branch {
                fold: None,
                under: Some(LineId::Heading(Fold::Schedules)),
            };
            let id = LineId::Schedule(trigger.trigger_id.clone());
            lines.line(id, Line::Schedule(trigger), branch);
        }
    }

    /// What ended, with the older runs that the server has besides.
    fn list_ended<'a>(
        &self,
        lines: &mut Lines<'a>,
        workflows: &Workflows,
        listing: &'a Listing<'a>,
        spot: impl Fn(&Entry<'_>) -> Spot,
        cx: &App,
    ) {
        let older = workflows.older();
        let more = older.has_more();
        if listing.ended.is_empty() && !more {
            return;
        }
        let count = match (listing.ended.len(), more) {
            (count, true) => format!("{count}+"),
            (count, false) => count.to_string(),
        };
        // A search without a match among them has only what else there may be.
        if !listing.ended.is_empty() || !lines.searching {
            let name = t(cx).past.into();
            if !lines.heading(&Fold::Ended, name, None, Some(count), None) {
                return;
            }
        }
        lines.entries(&listing.ended, &Fold::Ended, spot);
        // Under the heading, or else under what says that nothing matches.
        let left = if lines.branches.is_empty() { 0. } else { 8. };
        let left = lines.searching.then_some(px(left));
        if *workflows.standing() == Standing::Loaded
            && let Some(older) = self.render_older(older, left, cx)
        {
            lines.note(older);
        }
    }

    /// What a press on a line of the list does, which leads `to` what it stands
    /// for.
    fn opens(&self, to: Go, cx: &Context<Self>) -> Press {
        let page = cx.weak_entity();
        Rc::new(move |_, window, cx| {
            // The page can have gone.
            let _ = page.update(cx, |page, cx| {
                if page.is_narrow(cx) {
                    // What is opened takes the list's place.
                    page.focus.focus(window, cx);
                }
                page.open(to.clone(), window, cx);
            });
        })
    }

    /// Has Right show what is under the focused line, and Left hide it, or go to
    /// the line over it. Says whether the key did anything.
    pub(super) fn turn(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let line = self.entries.focused_key(window);
        let Some(Branch { fold, under }) = line.and_then(|line| self.branches.get(line)) else {
            return false;
        };
        let (fold, open) = match (key, fold, under) {
            ("right", Some((fold, false)), _) => (fold.clone(), true),
            ("left", Some((fold, true)), _) => (fold.clone(), false),
            ("left", _, Some(under)) => {
                self.entries.focus(under, window, cx);
                return true;
            }
            _ => return false,
        };
        let app = self.app.clone();
        cx.defer(move |cx| app.fold(fold, open, cx));
        true
    }

    /// The search with the button that starts a workflow, on a server that has a
    /// library of them, as the thread list has its own. Under it is which server
    /// this is, where tern follows several, and whether a search has no match.
    fn render_top(&self, workflows: &Workflows, none_match: bool, cx: &App) -> Div {
        let text = t(cx);
        let servers = self.app.servers(cx);
        let active = servers.iter().find(|server| server.active);
        let active = active.filter(|_| servers.len() > 1);
        let server = active.map(|active| active.name.clone()).map(|name| {
            let app = self.app.clone();
            Button::new("workflows-server")
                .debug_selector(|| "workflows-server".into())
                .ghost()
                .small()
                .min_w_0()
                .icon(Icon::new(Lucide::Server))
                .label(name)
                .dropdown_caret(true)
                .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, _| {
                    servers.iter().fold(menu, |menu, server| {
                        let (key, app) = (server.key.clone(), app.clone());
                        menu.item(
                            PopupMenuItem::new(server.name.clone())
                                .checked(server.active)
                                .on_click(move |_, window, cx| app.show_server(&key, window, cx)),
                        )
                    })
                })
        });
        let start = workflows.library().map(|_| {
            let (app, pane) = (self.app.clone(), self.library.downgrade());
            Button::new("workflow-launch")
                .debug_selector(|| "workflow-launch".into())
                .ghost()
                .small()
                .size(px(28.))
                .icon(Lucide::ListPlus)
                .tooltip(text.launch)
                .accessibility_label(text.launch)
                .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                    menus::to_start(menu, &app, None, &pane, cx)
                })
        });
        let search = div()
            .debug_selector(|| "workflow-search".into())
            .flex_1()
            .min_w_0()
            .child(look::search_input(&self.search, cx));
        v_flex()
            .flex_none()
            .w_full()
            .gap_2()
            .px_2()
            .pt_2()
            .pb_1()
            .child(h_flex().gap_1().child(search).children(start))
            .children(server.map(|server| h_flex().min_w_0().child(server)))
            .when(none_match, |top| {
                top.child(
                    div()
                        .debug_selector(|| "workflows-no-match".into())
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(text.no_match),
                )
            })
    }

    /// The button at the end of a project that starts a workflow in it.
    fn start_in(&self, workflows: &Workflows, project: ProjectId, cx: &App) -> Option<AnyElement> {
        workflows.library()?;
        let (app, pane) = (self.app.clone(), self.library.downgrade());
        let id = SharedString::from(format!("workflow-launch-{}", project.0));
        let selector = id.to_string();
        let button = look::row_icon_button(id, IconName::Plus, t(cx).start_here)
            .debug_selector(move || selector)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                menus::to_start(menu, &app, Some(&project), &pane, cx)
            });
        Some(button.into_any_element())
    }

    /// The end of the whole list while the server has older runs: a button,
    /// the spinner in its place, or why they did not come. The server finds none,
    /// so during a search it says which were searched, and starts at `left` as
    /// the rest does.
    fn render_older(&self, older: &Older, left: Option<Pixels>, cx: &App) -> Option<AnyElement> {
        if !older.has_more() {
            return None;
        }
        let text = t(cx);
        let failure = older
            .failure()
            .map(|failure| (text.more_unread)(&text.failure(failure)));
        let app = self.app.clone();
        let footer = h_flex().id("workflows-older").h_6();
        let footer = match older.is_loading() {
            true => footer
                .role(Role::ProgressIndicator)
                .aria_label(text.loading_more)
                .text_color(cx.theme().muted_foreground)
                .child(look::Spinner::new().small()),
            false => footer.child(
                Button::new("workflows-load-older")
                    // Its edge is to stand under the words over it.
                    .map(|button| match left {
                        Some(_) => button.outline(),
                        None => button.ghost(),
                    })
                    .small()
                    .label(match failure {
                        Some(_) => text.try_again,
                        None => text.load_more,
                    })
                    .on_click(move |_, _, cx| app.load_older(cx)),
            ),
        };
        Some(
            v_flex()
                .debug_selector(|| "workflows-older".into())
                .w_full()
                .py_3()
                .gap_2()
                .map(|end| match left {
                    Some(left) => end.items_start().pl(left).child(
                        div()
                            .debug_selector(|| "workflows-searched".into())
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(text.searched),
                    ),
                    None => end.items_center().px_2().text_center(),
                })
                .children(
                    failure.map(|failure| {
                        div().text_xs().text_color(cx.theme().danger).child(failure)
                    }),
                )
                .child(footer)
                .into_any_element(),
        )
    }
}
