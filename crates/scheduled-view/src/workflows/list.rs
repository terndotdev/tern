//! The list of runs and of coordinators, its filters, and what stands in its
//! place while there are none to show.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_scheduled::coordination::Coordination;
use tern_scheduled::entries::{self, Entry, EntryId};
use tern_scheduled::workflows::older::Older;
use tern_scheduled::workflows::sidebar::SidebarRun;
use tern_scheduled::workflows::state::{Standing, Workflows};
use tern_scheduled::workflows::{Failure, Filter};
use tern_ui::look::{self, Lucide, SkeletonShape::*};

use super::menus::{self, Press};
use super::rows::Place;
use super::text::t;
use super::{
    Host, LIST_WIDTH, WorkflowsPage, coordination, edits, marks, names, tabs, workflow_title,
};

const FILTERS: [Filter; 3] = [Filter::NeedsYou, Filter::Running, Filter::All];

/// How far a row's second line starts in, under its title: the icon and the
/// gap after it.
pub(super) const INDENT: f32 = 22.;

/// The filter an arrow leads to from `filter`.
pub(super) fn beside(filter: Filter, key: &str) -> Option<Filter> {
    let at = FILTERS.iter().position(|each| *each == filter)?;
    match key {
        "left" => FILTERS.get(at.checked_sub(1)?),
        "right" => FILTERS.get(at + 1),
        _ => None,
    }
    .copied()
}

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

/// What a row of the list says, of a run or of a coordinator.
pub(super) struct Row {
    /// In the page, after what it stands for.
    pub id: String,
    pub icon: AnyElement,
    pub title: String,
    pub pinned: bool,
    pub ago: Option<String>,
    pub state: (&'static str, Hsla),
    /// What it is at.
    pub at: String,
    /// What waits for the user.
    pub waiting: Option<String>,
    /// What it is about, and what it is.
    pub about: Vec<(Lucide, String)>,
}

impl Row {
    /// The title and the last change, then the state, what it is at and what
    /// waits, then what it is about.
    fn render(self, picked: bool, focus: &FocusHandle, cx: &App) -> Stateful<Div> {
        let theme = cx.theme();
        let ring = theme.ring;
        let (word, color) = self.state;
        let beside = self.waiting.as_ref().unwrap_or(&self.at);
        let pinned = self.pinned.then(|| edits::text::t(cx).pinned);
        let label = format!("{}. {word}. {beside}", self.title);
        let label = match pinned {
            Some(pinned) => format!("{label}. {pinned}"),
            None => label,
        };
        let selector = self.id.clone();
        let row = v_flex()
            .id(SharedString::from(self.id))
            .debug_selector(move || selector)
            .track_focus(focus)
            .role(Role::ListItem)
            .aria_label(label)
            .aria_selected(picked)
            .w_full()
            .px(px(7.))
            .py(px(7.))
            .mb_0p5()
            .gap_1()
            .cursor_pointer();
        look::picked(row, picked, cx)
            .focus_visible(move |style| style.border_color(ring))
            .child(
                h_flex()
                    .gap_2()
                    .child(self.icon)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .child(self.title),
                    )
                    .children(pinned.map(|_| edits::pin(cx)))
                    .children(self.ago.map(|ago| {
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(ago)
                    })),
            )
            .child(
                h_flex()
                    .pl(px(INDENT))
                    .gap_2()
                    .text_xs()
                    .child(div().flex_none().text_color(color).child(word))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .child(self.at),
                    )
                    .children(
                        self.waiting.map(|waiting| {
                            div().flex_none().text_color(theme.warning).child(waiting)
                        }),
                    ),
            )
            .child(
                h_flex()
                    .pl(px(INDENT))
                    .gap_3()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .children(self.about.into_iter().map(|(icon, name)| {
                        h_flex()
                            .min_w_0()
                            .gap_1()
                            .child(Icon::new(icon).size_3().flex_none())
                            .child(div().min_w_0().truncate().child(name))
                    })),
            )
    }
}

/// The row of a run.
fn run_row(workflows: &Workflows, of: &SidebarRun, cx: &App) -> Row {
    let text = t(cx);
    let (listed, state) = (&of.listed, of.state());
    let run = listed.run;
    let names = names(&run.workflow, cx);
    let at = match run.current_steps.is_empty() {
        // Once it ended it says why, in as many lines as it takes.
        true => {
            let detail = run.detail.as_deref().map(|detail| names.detail(detail));
            let first = detail.as_deref().and_then(|detail| detail.lines().next());
            first.unwrap_or_default().to_owned()
        }
        false => names.steps(run.current_steps.iter().map(String::as_str)),
    };
    let waiting = listed.questions.len();
    let subject = run.subject.as_ref().map(|subject| subject.title.clone());
    let subject = subject.filter(|title| !title.is_empty());
    let workflow = workflow_title(workflows, &run.workflow, cx).to_owned();
    Row {
        id: format!("workflow-run-{}", run.run_id),
        icon: marks::run_icon(state, cx),
        title: names.title(run).to_owned(),
        pinned: run.pinned_at.is_some(),
        ago: text.ago(&run.updated_at),
        state: ((text.state)(state), marks::run_color(state, cx)),
        at,
        waiting: (waiting > 0).then(|| (text.questions_waiting)(waiting)),
        about: subject
            .map(|title| (Lucide::FolderOpen, title))
            .into_iter()
            .chain([(Lucide::Workflow, workflow)])
            .collect(),
    }
}

impl WorkflowsPage {
    pub(super) fn render_list(
        &mut self,
        workflows: &Workflows,
        narrow: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let app = self.app.clone();
        let graphs = app.coordination(cx);
        let filter = self.filter.unwrap_or(Filter::All);
        let entries = entries::list(workflows, graphs, &[], filter);
        let open = open_entry(workflows, graphs);
        let keys = entries.iter().map(Entry::id).collect();
        let place = Place::At((0..entries.len()).collect());
        let focuses = self.entries.draw(keys, place, open.as_ref(), window, cx);
        let rows: Vec<AnyElement> = entries
            .iter()
            .zip(focuses)
            .map(|(entry, focus)| {
                let row = match entry {
                    Entry::Run(run) => run_row(workflows, run, cx),
                    Entry::Graph(graph) => coordination::row(graph, cx),
                };
                let id = entry.id();
                let title = row.title.clone();
                let row = row.render(open.as_ref() == Some(&id), &focus, cx);
                let (app, open) = (app.clone(), self.opens(id.clone(), narrow));
                row.on_click(menus::press(&open))
                    .context_menu(move |menu, window, cx| match &id {
                        EntryId::Run(run) => menus::of_run(menu, &app, run, &open, window, cx),
                        EntryId::Graph(id) => {
                            let of = (id, &*title);
                            menus::of_coordinator(menu, &app, of, &open, window, cx)
                        }
                    })
                    .into_any_element()
            })
            .collect();
        let older = (filter == Filter::All && *workflows.standing() == Standing::Loaded)
            .then(|| self.render_older(workflows.older(), cx))
            .flatten();
        let nothing = entries.is_empty().then(|| {
            div()
                .py_8()
                .text_xs()
                .text_center()
                .text_color(cx.theme().muted_foreground)
                .child((t(cx).nothing)(filter))
        });
        v_flex()
            .size_full()
            .child(self.render_filters(filter, cx))
            .child(
                div()
                    .id("workflow-runs")
                    .role(Role::List)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.entries.scroll)
                    .px_2()
                    .pb_2()
                    .children(rows)
                    .children(nothing)
                    .children(older),
            )
            .into_any_element()
    }

    /// Upstream's tabs over the list.
    fn render_filters(&self, current: Filter, cx: &Context<Self>) -> impl IntoElement {
        let text = t(cx);
        let tab = |filter| {
            (
                filter,
                (text.filter)(filter),
                format!("workflow-filter-{filter:?}"),
            )
        };
        let page = cx.entity();
        let tabs = tabs::tabs(
            "workflow-filters",
            text.filters,
            FILTERS.map(tab),
            current,
            true,
            move |filter, _, cx| page.update(cx, |page, cx| page.show(filter, cx)),
            cx,
        );
        div().flex_none().p_2().child(tabs.w_full())
    }

    /// What a press on the row of `entry` does.
    fn opens(&self, entry: EntryId, narrow: bool) -> Press {
        let (app, focus) = (self.app.clone(), self.focus.clone());
        Rc::new(move |_, window, cx| {
            if narrow {
                // What is opened takes the list's place.
                focus.focus(window, cx);
            }
            match entry.clone() {
                EntryId::Run(run) => app.open_run(Some(run), cx),
                EntryId::Graph(coordinator) => app.open_graph(coordinator, cx),
            }
        })
    }

    /// The end of the whole list while the server has older runs: a button,
    /// the spinner in its place, or why they did not come.
    fn render_older(&self, older: &Older, cx: &App) -> Option<AnyElement> {
        if !older.has_more() {
            return None;
        }
        let text = t(cx);
        let failure = older
            .failure()
            .map(|failure| (text.more_unread)(&text.failure(failure)));
        let app = self.app.clone();
        let footer = h_flex().id("workflows-older").h_6().justify_center();
        let footer = match older.is_loading() {
            true => footer
                .role(Role::ProgressIndicator)
                .aria_label(text.loading_more)
                .text_color(cx.theme().muted_foreground)
                .child(look::Spinner::new().small()),
            false => footer.child(
                Button::new("workflows-load-older")
                    .ghost()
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
                .items_center()
                .children(failure.map(|failure| {
                    div()
                        .px_2()
                        .text_xs()
                        .text_center()
                        .text_color(cx.theme().danger)
                        .child(failure)
                }))
                .child(footer)
                .into_any_element(),
        )
    }
}
