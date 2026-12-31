//! The Workflows page, in place of the conversation: a server's workflow
//! runs, as upstream's `WorkflowRunsView`, and the steps of the one that is
//! open. The app shows it, gives it its [`Content`] and does what it asks for ([`PageAsk`]).
//!
//! The workflows there are to start runs from are in [`library`], and the
//! schedules that start them by themselves in [`schedules`], on a server that
//! keeps definitions. [`launcher`] asks what either starts with.
//!
//! What the open run asks of the user is in [`question`]: its questions, why it
//! is paused, and the button that ends it. What a person makes of a run itself,
//! such as another title, is in [`edits`].
//!
//! The threads whose agents started other threads are listed among the runs, and
//! [`coordination`] draws the one that is open with its workers.
//!
//! What there is to open is in [`list`], which has the shape of the thread list.
//! It is in the app's sidebar where that has a place for it, and the page has what
//! is open of it, also while the sidebar is hidden. Else the two stand side by side
//! here ([`ListPlace`]), and where there is no room for both, what is open takes the
//! list's place until the user goes back.
//!
//! What is open is as large as the page and does not scroll: it is a flow under
//! its heading. The rest of what there is to know, [`inspector`] has for the
//! app's right panel ([`WorkflowsPage::render_inspector`]).

use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::InputState;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::ids::{ThreadId, WorkflowRunId, WorkflowTriggerId};
use tern_protocol::shell::WorkflowOrigin;
use tern_scheduled::coordination::Coordination;
use tern_scheduled::entries::EntryId;
use tern_scheduled::workflows::layout::Flow;
use tern_scheduled::workflows::names::Names;
use tern_scheduled::workflows::state::agents::AgentEditing;
use tern_scheduled::workflows::state::library::{Browsing, Library};
use tern_scheduled::workflows::state::{OpenRun, Standing, Workflows};
use tern_scheduled::workflows::{Command, Done};
use tern_ui::look::{self, Lucide};
use tern_ui::room::in_room;

pub use edits::rename;
use inspector::{Inspector, Panel};
use library::LibraryPane;
pub use link::{Around, Content, Drawn, Link, ListPlace, PageAsk, Project, ServerChoice};
use list::{Branch, Cover, LineId};
use question::Decisions;
pub use question::failure_note;
use rows::{Move, Place, Rows};
use said::Said;
use schedules::SchedulesPane;
use stops::Stops;
use text::t;

mod activity;
mod agents;
mod coordination;
mod edits;
mod flow;
mod inspector;
mod launcher;
mod library;
mod link;
mod list;
pub(crate) mod marks;
pub(crate) mod menus;
mod question;
mod rows;
mod run;
mod said;
mod schedules;
pub mod setting;
mod steps;
mod stops;
mod tabs;
#[cfg(test)]
mod tests;
pub mod text;

/// The page's key context, where Esc goes back.
pub const CONTEXT: &str = "WorkflowsPage";

/// The page's widest without room for the list beside the open run.
const NARROW: f32 = 720.;
const LIST_WIDTH: f32 = 320.;

/// How high the inspector's header is.
const HEADER: f32 = 48.;

gpui_kit::actions!(
    tern,
    [
        /// Leaves the workflows for the view they replaced.
        CloseWorkflows
    ]
);

/// Where a part of the page leads to.
#[derive(Debug, Clone)]
enum Go {
    Run(WorkflowRunId),
    /// A coordinator with its workers.
    Graph(ThreadId),
    /// The workflows there are, and what a person approves of them.
    Library,
    /// A workflow of the library, by what a start names it by.
    Workflow(String),
    Schedule(WorkflowTriggerId),
}

impl Go {
    /// To what came of a form.
    fn to(done: Done) -> Option<Self> {
        match done {
            Done::Started(run) => Some(Self::Run(run.run_id)),
            Done::Scheduled(trigger) => Some(Self::Schedule(trigger.trigger_id)),
            _ => None,
        }
    }
}

/// What the page shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Runs,
    Library,
    Schedules,
}

/// The workflows page, which shows in place of the conversation.
pub struct WorkflowsPage {
    app: Rc<Link>,
    /// Holds focus on the page, so Esc and the arrows reach it.
    focus: FocusHandle,
    section: Section,
    library: Entity<LibraryPane>,
    schedules: Entity<SchedulesPane>,
    /// Whether the app opened something since the page was last drawn.
    arrived: bool,
    /// Whether the step that is picked is yet to take the keys, once the server
    /// sent the open run.
    reveal: bool,
    /// Whether what is open is yet to come into view in the list.
    bring: bool,
    /// What the model picker is there for.
    agent: agents::Followed,
    /// The run or the coordinator that was last drawn.
    shown: Option<EntryId>,
    /// The field over the list, and what it says it is for.
    search: Entity<InputState>,
    search_name: &'static str,
    entries: Rows<LineId>,
    branches: HashMap<LineId, Branch>,
    /// What hides what is yet to come into view in the list.
    hidden: Option<Cover>,
    /// Whether the list was drawn, here or in the sidebar.
    lists: bool,
    /// The steps of the open run by their names, or the threads of the open
    /// coordinator by their ids.
    steps: Rows<String>,
    /// What of their flow shows.
    flow: Rc<flow::FlowView>,
    /// What there is to know beside it, and whether that shows.
    inspector: Inspector,
    panel: Rc<Panel>,
    /// Hold focus in the panel and in the sidebar's list, so Esc and the arrows
    /// reach the page.
    beside: FocusHandle,
    aside: FocusHandle,
    /// What the open run asks of the user.
    decisions: Entity<Decisions>,
    /// What the picked step came to in words, and which step that is.
    result: Option<((WorkflowRunId, String), Said)>,
    /// The buttons and fields in the inspector, which scrolls to them.
    stops: Rc<Stops>,
    /// The buttons that stay: over the flow, under it, and the inspector's tabs.
    fixed: Rc<Stops>,
    /// Draws the page again when a time on it changes, and the list when one of
    /// its may have.
    clock: Option<Task<()>>,
    list_clock: Option<Task<()>>,
    /// Where the page is drawn. Empty before the first frame.
    bounds: Bounds<Pixels>,
    _subscriptions: [Subscription; 5],
}

impl WorkflowsPage {
    pub fn new(app: Rc<Link>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // A row or a button that goes while it has focus would leave the
        // keys nowhere to go.
        let focus_lost = cx.on_focus_lost(window, |page, window, cx| {
            let target = window.focus_lost_restore_target(cx);
            let held = [&page.focus, &page.beside, &page.aside];
            let mine = |target: &FocusHandle| held.iter().any(|it| it.contains(target, window));
            if let Some(target) = target.filter(mine) {
                target.focus(window, cx);
            }
        });
        let stops = Stops::new(cx.entity_id());
        let decisions = cx.new(|_| Decisions::new(app.clone(), stops.clone()));
        let focus = cx.focus_handle();
        let panel = Rc::<Panel>::default();
        let library = cx.new(|cx| LibraryPane::new(app.clone(), focus.clone(), panel.clone(), cx));
        let schedules = cx.new(|cx| SchedulesPane::new(app.clone(), cx));
        let (search, typed) = Self::search_field(window, cx);
        let subscriptions = [
            cx.observe(app.content(), |_, _, cx| cx.notify()),
            focus_lost,
            typed,
            cx.subscribe_in(&library, window, |page, _, go, window, cx| {
                page.go(go, window, cx)
            }),
            cx.subscribe_in(&schedules, window, |page, _, go, window, cx| {
                page.go(go, window, cx)
            }),
        ];
        Self {
            app,
            focus,
            section: Section::Runs,
            library,
            schedules,
            arrived: false,
            reveal: true,
            bring: true,
            agent: agents::Followed::default(),
            shown: None,
            search,
            search_name: t(cx).search,
            entries: Rows::default(),
            branches: HashMap::new(),
            hidden: None,
            lists: false,
            steps: Rows::default(),
            flow: flow::FlowView::new(cx.entity_id()),
            inspector: Inspector::default(),
            panel,
            beside: cx.focus_handle(),
            aside: cx.focus_handle(),
            decisions,
            result: None,
            stops,
            fixed: Stops::new(cx.entity_id()),
            clock: None,
            list_clock: None,
            bounds: Bounds::default(),
            _subscriptions: subscriptions,
        }
    }

    /// Asks the app through `link` from here on, as another server is on screen.
    pub fn ask_by(&mut self, link: &Rc<Link>, cx: &mut Context<Self>) {
        self.app = link.clone();
        self.library
            .update(cx, |library, _| library.ask_by(link.clone()));
        self.schedules
            .update(cx, |schedules, _| schedules.ask_by(link.clone()));
        self.decisions
            .update(cx, |decisions, _| decisions.ask_by(link.clone()));
        cx.notify();
    }

    /// Shows what the app opened anew: another server's runs, or a run from
    /// elsewhere. The list then has that run in view, its picked step comes into
    /// view and takes the keys, and the app's right panel has what there is to
    /// say of that step.
    pub fn arrive(&mut self, cx: &mut Context<Self>) {
        self.bring = true;
        self.reveal = true;
        self.flow.open();
        self.inspector.open();
        self.arrived = true;
        cx.notify();
    }

    /// What there is to know of what is open beside its flow, while the app's
    /// right panel shows that. The app asks each time before it draws the page: the
    /// panel takes its room from the page.
    pub fn render_inspector(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let app = self.app.clone();
        let held = app.held(cx);
        let workflows = held.as_ref().map(|(workflows, _)| &**workflows);
        let open = held
            .as_ref()
            .and_then(|(workflows, coordination)| self.follow(workflows, Some(coordination), cx));
        self.panel.follow(open);
        if !self.panel.shows() {
            if self.beside.contains_focused(window, cx) {
                self.focus.focus(window, cx);
            }
            return None;
        }
        let inspector = match self.section(workflows) {
            Section::Library => self
                .library
                .update(cx, |library, cx| library.render_beside(cx)),
            _ => self.render_beside(cx),
        };
        let panel = div()
            .key_context(CONTEXT)
            .track_focus(&self.beside)
            .on_action(cx.listener(|page, _: &CloseWorkflows, window, cx| page.go_back(window, cx)))
            .on_key_down(cx.listener(Self::scroll_beside))
            .size_full()
            .child(inspector);
        Some(panel.into_any_element())
    }

    /// Whether the keys are on the page, in its list in the sidebar or in what the app's
    /// right panel has of it.
    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        let mut parts = [&self.focus, &self.beside, &self.aside].into_iter();
        parts.any(|part| part.contains_focused(window, cx))
    }

    /// Whether there is anything for the app's right panel, as of the last
    /// [`Self::render_inspector`].
    pub fn has_inspector(&self) -> bool {
        self.panel.has()
    }

    pub fn shows_inspector(&self) -> bool {
        self.panel.shows()
    }

    /// Whether there is a list to search, on the page or in the sidebar.
    pub fn has_list(&self) -> bool {
        self.lists
    }

    /// Goes to the search over the list.
    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.focus_handle(cx).focus(window, cx);
    }

    /// Whether the page says of `command` what came of it, while it is on
    /// screen: it does with what is open where it is.
    pub fn tells_of(&self, command: &Command, workflows: &Workflows, cx: &App) -> bool {
        match self.section(Some(workflows)) {
            Section::Runs => {
                let open = workflows.open_run().map(OpenRun::id);
                open.is_some() && command.run() == open
            }
            Section::Library => {
                let open = workflows.library().and_then(Library::open);
                let open = open.and_then(|open| workflows.entry(open.workflow()));
                let open = open.as_ref().map(library::name);
                open.is_some() && command.definition() == open
            }
            Section::Schedules => {
                let open = self.schedules.read(cx).opened(workflows);
                let open = open.map(|trigger| &trigger.trigger_id);
                open.is_some() && command.trigger() == open
            }
        }
    }

    /// The run of `workflows` that the rename key is for: the open one, while
    /// the keys are on the page itself, on the sidebar's list or on its row there.
    pub fn selected_run(&self, workflows: &Workflows, window: &Window) -> Option<WorkflowRunId> {
        if self.section(Some(workflows)) != Section::Runs {
            return None;
        }
        let open = workflows.open_run()?.id();
        let row = self.entries.focused_key(window);
        let on_row = row == Some(&LineId::Entry(EntryId::Run(open.clone())));
        let mut on_page = [&self.focus, &self.aside].into_iter();
        let on_page = on_page.any(|page| page.is_focused(window));
        (on_row || on_page).then(|| open.clone())
    }

    /// Opens the inspector or puts it away, as the user asked.
    pub fn toggle_inspector(&mut self, cx: &mut Context<Self>) {
        self.panel.set(!self.panel.shows());
        self.flow.show_picked();
        self.library.read(cx).flow.show_picked();
        cx.notify();
    }

    /// Takes in what is open of `workflows`, and says how the panel goes by it.
    fn follow(
        &mut self,
        workflows: &Workflows,
        coordination: Option<&Coordination>,
        cx: &mut Context<Self>,
    ) -> Option<inspector::Open> {
        let entry = list::open_entry(workflows, coordination);
        if std::mem::take(&mut self.arrived) && entry.is_some() {
            // A run from elsewhere shows also where the library did.
            self.section = Section::Runs;
            let step = workflows.open_run().and_then(OpenRun::step);
            if step.is_some() {
                self.panel.set(true);
            }
        }
        self.turn_to(entry.clone());
        match self.section(Some(workflows)) {
            Section::Runs => match workflows.open_run() {
                Some(open) => Some(self.follow_run(workflows, open, entry?)),
                None => Some(self.follow_graph(&coordination?.open_graph()?, entry?)),
            },
            Section::Library => self
                .library
                .update(cx, |library, _| library.follow(workflows)),
            Section::Schedules => None,
        }
    }

    /// The arrows, Home and End scroll the inspector while the focus is in it.
    fn scroll_beside(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let to = Move::of(&keystroke.key).filter(|_| !keystroke.modifiers.modified());
        let Some(to) = to else {
            return;
        };
        match self.section(self.app.clone().workflows(cx)) {
            Section::Library => to.scroll(self.library.read(cx).inspector.scroll()),
            _ => to.scroll(self.inspector.scroll()),
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Follows a part of the page to where it leads, which comes into view in the
    /// list.
    fn go(&mut self, go: &Go, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        self.bring = true;
        self.open(go.clone(), cx);
    }

    /// Opens what `to` leads to. The page comes back for it where a thread has
    /// its place.
    fn open(&mut self, to: Go, cx: &mut Context<Self>) {
        self.section = match &to {
            Go::Run(_) | Go::Graph(_) => Section::Runs,
            Go::Library | Go::Workflow(_) => Section::Library,
            Go::Schedule(_) => Section::Schedules,
        };
        if let Go::Schedule(trigger) = &to {
            let trigger = Some(trigger.clone());
            self.schedules
                .update(cx, |schedules, cx| schedules.open(trigger, cx));
        }
        cx.notify();
        let app = self.app.clone();
        app.show_page(cx);
        match to {
            Go::Run(run) => app.open_run(Some(run), cx),
            Go::Graph(coordinator) => app.open_graph(coordinator, cx),
            // A file edited by hand shows no other way.
            Go::Library => app.follow_definitions(cx),
            Go::Workflow(workflow) => app.browse(Browsing::Open(workflow), cx),
            Go::Schedule(_) => {}
        }
    }

    /// Opens the run that a thread works for at its step.
    fn open_step(&mut self, step: WorkflowOrigin, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        self.open(Go::Run(step.run_id), cx);
        self.app.pick_step(Some(step.step), cx);
        // Once the app took the two, which it does after this.
        let page = cx.weak_entity();
        cx.defer(move |cx| {
            // The page can have gone.
            let _ = page.update(cx, Self::arrive);
        });
    }

    /// What shows of `workflows`: only the runs on a server that keeps no
    /// definitions.
    fn section(&self, workflows: Option<&Workflows>) -> Section {
        match workflows.and_then(Workflows::library) {
            Some(_) => self.section,
            None => Section::Runs,
        }
    }

    /// Whether there is no room for the page's list beside what is open of it. It
    /// needs none where that is the app's sidebar's, hidden or not.
    fn is_narrow(&self, cx: &App) -> bool {
        is_narrow(self.bounds) && self.app.list_place(cx) == ListPlace::Page
    }

    /// Whether the list is on screen, for the keys to go to.
    fn shows_list(&self, workflows: &Workflows, cx: &App) -> bool {
        match self.app.list_place(cx) {
            ListPlace::Page => !(self.is_narrow(cx) && self.has_open(workflows, cx)),
            ListPlace::Sidebar => true,
            ListPlace::Hidden => false,
        }
    }

    /// Up, down, Home and End move among the lines of the list, or among the
    /// steps once one of them has focus, and Left and Right fold what is under a
    /// line of the list, or go along the lines of the flow. With focus on anything
    /// else of what is open, they scroll what there is to know of it instead.
    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        // A menu that is open passes on the arrows it has no use for.
        let mut contexts = window.context_stack().into_iter();
        let in_menu = contexts.any(|context| context.contains("PopupMenu"));
        if in_menu || keystroke.modifiers.modified() {
            return;
        }
        let app = self.app.clone();
        let Some(workflows) = app.workflows(cx) else {
            return;
        };
        let key = &keystroke.key;
        if self.search.focus_handle(cx).contains_focused(window, cx) {
            // The field has its own use for the others.
            if key == "down"
                && let Some(first) = self.start(None)
            {
                self.entries.focus(&first, window, cx);
                cx.stop_propagation();
                cx.notify();
            }
            return;
        }
        let in_list = self.aside.contains_focused(window, cx) || self.entries.has_focus(window);
        let section = self.section(Some(workflows));
        if !in_list && section == Section::Library {
            return self
                .library
                .update(cx, |library, cx| library.key_down(key, window, cx));
        }
        let shows_list = self.shows_list(workflows, cx);
        if !in_list && section == Section::Schedules {
            let held = self.schedules.read(cx).has_focus(window, cx);
            if !shows_list || held {
                return self
                    .schedules
                    .update(cx, |schedules, cx| schedules.key_down(key, cx));
            }
        }
        let held = |stops: &Stops| stops.focused(window, cx).is_some();
        if held(&self.fixed) || held(&self.stops) {
            if let Some(to) = Move::of(key) {
                to.scroll(self.inspector.scroll());
                cx.stop_propagation();
                cx.notify();
            }
            return;
        }
        let coordination = app.coordination(cx);
        let open = workflows.open_run();
        let graph = coordination.and_then(Coordination::open_graph);
        let on_list = in_list || (!self.steps.has_focus(window) && shows_list);
        let step = open.and_then(|open| open.step().map(str::to_owned));
        if let Some(to) = Move::of(key) {
            if on_list {
                let current = self.start(self.current(workflows, coordination, cx));
                self.entries.go(to, current.as_ref(), window, cx);
            } else {
                self.steps.go(to, step.as_ref(), window, cx);
            }
        } else if on_list {
            if !self.turn(key, window, cx) {
                return;
            }
        } else {
            let from = self.steps.focused_key(window).or(step.as_ref());
            let to = from.and_then(|from| match open {
                Some(open) => {
                    let flow = Flow::new(open.detail()?, &flow::METRICS);
                    flow::beside(&flow, |step| step.name, from, key)
                }
                None => {
                    let flow = graph?.flow(&coordination::METRICS);
                    flow::beside(&flow, |thread| &thread.thread_id.0, from, key)
                }
            });
            let Some(step) = to else {
                return;
            };
            self.steps.focus(&step, window, cx);
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Whether something is open that has the list's place where there is no room
    /// for both.
    fn has_open(&self, workflows: &Workflows, cx: &App) -> bool {
        match self.section(Some(workflows)) {
            Section::Runs => list::open_entry(workflows, self.app.coordination(cx)).is_some(),
            Section::Library => true,
            Section::Schedules => self.schedules.read(cx).opened(workflows).is_some(),
        }
    }

    /// Puts away the agent the user is picking, if they are, or what they search
    /// for while they are in its field. Else goes from the
    /// open workflow back to the library's list where only one of them shows, from
    /// the library to the runs, or from what is open back to the list where that
    /// has its place. Else leaves the page.
    fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let app = self.app.clone();
        if self.panel.shows() && self.is_picking_agent(cx) {
            app.edit_agent(AgentEditing::Leave, cx);
            return;
        }
        if self.is_searching(cx) && self.search.focus_handle(cx).contains_focused(window, cx) {
            self.clear_search(window, cx);
            return;
        }
        let section = self.section(app.workflows(cx));
        let is_open = |workflows| self.has_open(workflows, cx);
        let covers_list = self.is_narrow(cx) && app.workflows(cx).is_some_and(is_open);
        match section {
            Section::Library if self.library.read(cx).covers_list(cx) => {
                self.focus.focus(window, cx);
                app.browse(Browsing::Leave, cx);
            }
            Section::Library => self.leave_section(window, cx),
            Section::Schedules if covers_list => {
                self.schedules
                    .update(cx, |schedules, cx| schedules.open(None, cx));
                self.leave_section(window, cx);
            }
            Section::Runs if covers_list => {
                self.focus.focus(window, cx);
                app.open_run(None, cx);
            }
            _ => app.close(cx),
        }
    }

    /// Goes from the library or a schedule to the runs.
    fn leave_section(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.section = Section::Runs;
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// What the page shows in its `room`: what is open, with the list beside it
    /// where the sidebar has no place for that.
    fn render_body(
        &mut self,
        room: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        self.bounds = room;
        let app = self.app.clone();
        self.lists = false;
        let Some(workflows) = app.workflows(cx) else {
            let nothing = look::empty_state(Lucide::Workflow, t(cx).no_server, None, cx);
            return div().size_full().child(nothing);
        };
        let narrow = self.is_narrow(cx);
        let open = match self.section(Some(workflows)) {
            Section::Runs => self.render_opened(workflows, narrow, cx),
            Section::Library => {
                // It has a way of its own back to its list.
                let covers_list = self.library.read(cx).covers_list(cx);
                let back = (narrow && !covers_list).then(|| self.way_back(cx));
                Some(open_pane(self.library.clone(), back, cx))
            }
            Section::Schedules => {
                let open = self.schedules.read(cx).opened(workflows).is_some();
                let back = narrow.then(|| self.way_back(cx));
                open.then(|| open_pane(self.schedules.clone(), back, cx))
            }
        };
        if open.is_none() {
            // None of what was open are left for the keys to go to.
            self.steps.draw(Vec::new(), Place::Flow, None, window, cx);
        }
        let place = app.list_place(cx);
        let has_list = place == ListPlace::Page && !(narrow && open.is_some());
        self.lists = has_list || place == ListPlace::Sidebar;
        let list = has_list.then(|| self.render_list(workflows, window, cx));
        // The list says why there is nothing to pick, or why it is not up to date.
        // While it is hidden the page does, with nothing open that says so itself.
        let instead = place == ListPlace::Hidden && open.is_none();
        let notice = instead.then(|| list::notice(workflows, &app, cx)).flatten();
        let state = list::state(workflows, &app, cx);
        let pick = state.is_none().then(|| {
            let graphs = app.coordination(cx);
            let text = match graphs.is_some_and(|graphs| graphs.graphs().next().is_some()) {
                true => coordination::text::t(cx).pick,
                false => t(cx).pick_run,
            };
            (Lucide::Workflow, text)
        });
        let open = open.or(state.filter(|_| instead));
        self.show_hidden(window, cx);
        v_flex()
            .size_full()
            .children(notice)
            .child(side_by_side(list, open, pick, narrow, cx))
    }

    /// The run or the coordinator that is open.
    fn render_opened(
        &mut self,
        workflows: &Workflows,
        narrow: bool,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let app = self.app.clone();
        let Some(open) = workflows.open_run() else {
            let graph = app.coordination(cx).and_then(Coordination::open_graph)?;
            return Some(self.render_graph(&graph, narrow, cx));
        };
        // The run says nothing the list does not when neither can come.
        let nothing_to_come = matches!(
            workflows.standing(),
            Standing::Unsupported | Standing::Disconnected
        );
        if open.detail().is_none() && nothing_to_come {
            let in_sidebar = app.list_place(cx) == ListPlace::Sidebar;
            return list::state(workflows, &app, cx).filter(|_| in_sidebar);
        }
        Some(self.render_run(narrow, cx))
    }

    /// The way from the library or a schedule to the list whose place it took.
    fn way_back(&self, cx: &Context<Self>) -> (&'static str, &'static str, Leave) {
        let page = cx.weak_entity();
        let leave: Leave = Box::new(move |window, cx| {
            let _ = page.update(cx, |page, cx| page.go_back(window, cx));
        });
        ("workflow-back", t(cx).back, leave)
    }
}

/// Whether there is no room in `bounds` for the list beside what is open of it.
fn is_narrow(bounds: Bounds<Pixels>) -> bool {
    !bounds.is_empty() && bounds.size.width < px(NARROW)
}

/// A `list` beside what is `open` of it, or beside the hint to `pick` one. On a
/// `narrow` page either has the whole of it.
fn side_by_side(
    list: Option<AnyElement>,
    open: Option<AnyElement>,
    pick: Option<(Lucide, &'static str)>,
    narrow: bool,
    cx: &App,
) -> Div {
    let border = cx.theme().border;
    let hint = pick.filter(|_| open.is_none() && !narrow);
    let hint = hint.map(|(icon, pick)| {
        look::empty_state(icon, pick, None, cx)
            .debug_selector(|| "workflows-pick".into())
            .flex_1()
            .into_any_element()
    });
    let list = list.map(|list| {
        let pane = v_flex().h_full().min_w_0().child(list);
        match narrow {
            true => pane.flex_1(),
            false => pane
                .flex_none()
                .w(px(LIST_WIDTH))
                .border_r_1()
                .border_color(border),
        }
    });
    h_flex()
        .flex_1()
        .min_h_0()
        .w_full()
        .items_stretch()
        .children(list)
        .children(open.or(hint))
}

/// What is open of a list, under the way `back` to the list whose place it took:
/// the button's id and label, and what leaves for the list.
fn open_pane(
    content: impl IntoElement,
    back: Option<(&'static str, &'static str, Leave)>,
    cx: &App,
) -> AnyElement {
    let back = back.map(|(id, label, leave)| {
        let button = Button::new(id)
            .debug_selector(move || id.into())
            .ghost()
            .small()
            .icon(IconName::ArrowLeft)
            .label(label)
            .on_click(move |_, window, cx| leave(window, cx));
        h_flex()
            .flex_none()
            .h(px(40.))
            .px_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(button)
    });
    v_flex()
        .flex_1()
        .min_w_0()
        .h_full()
        .children(back)
        .child(div().flex_1().min_h_0().w_full().child(content))
        .into_any_element()
}

type Leave = Box<dyn Fn(&mut Window, &mut App)>;

/// What the model picker says of a step that the user gives back the agent of
/// its run's plan, which only the server knows.
pub fn planned_agent(cx: &App) -> &'static str {
    agents::text::t(cx).planned
}

/// What `workflow` is called: as its definition says, or in the user's language
/// when it is one of tern's own.
pub(crate) fn workflow_title<'a>(workflows: &'a Workflows, workflow: &'a str, cx: &App) -> &'a str {
    let offered = workflows.offered(workflow);
    let title = offered.and_then(|template| template.title.as_deref());
    title.unwrap_or_else(|| names(workflow, cx).workflow())
}

/// The machine of the server on screen, which a link to one of its threads
/// names.
fn environment_of(app: &Link, cx: &App) -> Option<String> {
    let environment = app.workflows(cx).and_then(Workflows::environment);
    environment.map(str::to_owned)
}

/// `act` for a question that asks about something of the server on screen: it
/// does nothing once another server is there.
fn on_this_server(app: Rc<Link>, act: impl Fn(&Link, &mut App) + 'static) -> Rc<dyn Fn(&mut App)> {
    Rc::new(move |cx| {
        if app.is_shown(cx) {
            act(&app, cx);
        }
    })
}

/// What the parts of `workflow` are called in the language the window shows.
pub(crate) fn names<'a>(workflow: &'a str, cx: &App) -> Names<'a> {
    Names::of(workflow, tern_ui::text::locale(cx))
}

impl Focusable for WorkflowsPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for WorkflowsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let app = self.app.clone();
        self.name_search(window, cx);
        self.fixed.start_frame();
        self.stops.start_frame();
        let scroll = self.inspector.scroll();
        self.stops.follow_focus(scroll, scroll.bounds(), window, cx);
        let in_sidebar = app.list_place(cx) == ListPlace::Sidebar;
        if self.aside.contains_focused(window, cx) && !in_sidebar {
            // The list went from the sidebar, or with it, with the focus in it.
            self.focus.focus(window, cx);
        }
        if let Some(workflows) = app.workflows(cx) {
            let coordination = app.coordination(cx);
            self.keep_time(workflows.open_run(), coordination, cx);
        }
        let turns = self.follow_agent(app.workflows(cx));
        if !turns.is_empty() {
            for open in turns {
                app.open_agent_picker(open, cx);
            }
        }
        let body = cx.processor(Self::render_body);
        v_flex()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|page, _: &CloseWorkflows, window, cx| page.go_back(window, cx)))
            .on_key_down(cx.listener(Self::key_down))
            .size_full()
            .min_w_0()
            .bg(cx.theme().background)
            .child(in_room(body))
    }
}
