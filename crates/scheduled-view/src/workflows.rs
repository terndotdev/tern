//! The Workflows page, in place of the conversation: a server's workflow
//! runs, as upstream's `WorkflowRunsView`, and the steps of the one that is
//! open. The workspace shows it and puts its functions in a [`Host`].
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
//! The list and what is open of it stand side by side. Where there is no room
//! for both, what is open takes the list's place until the user goes back.
//!
//! What is open is as large as the page and does not scroll: it is a flow under
//! its heading. The rest of what there is to know, [`inspector`] has for the
//! app's right panel ([`WorkflowsPage::render_inspector`]).
//!
//! [`sidebar`] lists the runs outside the page, in the app's sidebar.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_core::Shell;
use tern_protocol::ids::{
    ProjectId, ThreadId, WorkflowQuestionId, WorkflowRunId, WorkflowTriggerId,
};
use tern_protocol::server::WorkflowAutonomy;
use tern_protocol::workflow::WorkflowThread;
use tern_scheduled::coordination::Coordination;
use tern_scheduled::entries::{self, EntryId};
use tern_scheduled::workflows::launch::{Startable, Unready};
use tern_scheduled::workflows::layout::Flow;
use tern_scheduled::workflows::names::Names;
use tern_scheduled::workflows::state::agents::AgentEditing;
use tern_scheduled::workflows::state::library::{Browsing, Library};
use tern_scheduled::workflows::state::{CommandId, OpenRun, Standing, Workflows};
use tern_scheduled::workflows::{Command, Done, Failure, Filter};
use tern_ui::look::{self, Lucide};
use tern_ui::room::in_room;

pub use edits::rename;
use inspector::{Inspector, Panel};
use library::LibraryPane;
use question::Decisions;
pub use question::failure_note;
use rows::{Move, Rows};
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
mod list;
pub(crate) mod marks;
pub(crate) mod menus;
mod question;
mod rows;
mod run;
mod said;
mod schedules;
pub mod setting;
pub mod sidebar;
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

/// How high the header is, and the inspector's beside it.
const HEADER: f32 = 48.;

gpui_kit::actions!(
    tern,
    [
        /// Leaves the workflows for the view they replaced.
        CloseWorkflows
    ]
);

/// A server tern follows, as the page's menu names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerChoice {
    /// Names it to [`Host::show_server`].
    pub key: String,
    pub name: SharedString,
    /// Whether the page shows its workflows.
    pub active: bool,
}

/// What the page reads from the app and asks of it. The app draws the page
/// again after each change. None of it runs while the page updates, so the
/// app may reach the page.
pub trait Host {
    /// The active server's workflows. `None` without a server.
    fn workflows<'a>(&self, cx: &'a App) -> Option<&'a Workflows>;
    /// The active server's threads and their projects. `None` without a server.
    fn shell<'a>(&self, cx: &'a App) -> Option<&'a Shell>;
    /// Whether that server runs on this computer, which has its folders.
    fn is_local(&self, cx: &App) -> bool;
    /// Whether the active server starts runs and goes on with them, which is
    /// its setting ([`setting`]).
    fn is_on(&self, cx: &App) -> bool;
    /// What the active server's workflows do without a person, which are its
    /// settings too. As little as there is where the server does not say.
    fn autonomy(&self, cx: &App) -> WorkflowAutonomy;
    /// Opens the settings where that is turned on.
    fn open_setting(&self, window: &mut Window, cx: &mut App);
    /// The servers tern follows, in their order.
    fn servers(&self, cx: &App) -> Vec<ServerChoice>;
    /// Makes a server the active one.
    fn show_server(&self, key: &str, window: &mut Window, cx: &mut App);
    /// The active server's coordinators with their workers. `None` without a
    /// server.
    fn coordination<'a>(&self, cx: &'a App) -> Option<&'a Coordination>;
    /// Opens a run and follows its steps, or leaves the run or the coordinator
    /// that is open. The open run is asked for again.
    fn open_run(&self, run: Option<WorkflowRunId>, cx: &mut App);
    /// Opens a coordinator (`Coordination::open`) in place of what is open.
    fn open_graph(&self, coordinator: ThreadId, cx: &mut App);
    /// Picks a step of the open run, or none.
    fn pick_step(&self, step: Option<String>, cx: &mut App);
    /// Asks for the runs again after they failed to come, and for the
    /// coordinators after these did.
    fn reload(&self, cx: &mut App);
    /// Asks for the next page of older runs.
    fn load_older(&self, cx: &mut App);
    /// Leaves the page for the thread a step works in, or one that a coordinator
    /// has.
    fn open_thread(&self, thread: WorkflowThread, window: &mut Window, cx: &mut App);
    /// Goes back to the view the page replaced.
    fn close(&self, window: &mut Window, cx: &mut App);
    /// Keeps what the user writes for a question
    /// (`Workflows::write_reason`).
    fn write_reason(&self, question: &WorkflowQuestionId, reason: String, cx: &mut App);
    /// Sends an answer, unless it still needs a reason (`Workflows::answer`).
    fn answer(&self, question: &WorkflowQuestionId, choice: &str, cx: &mut App);
    /// Has `run` go on (`Workflows::resume`).
    fn resume(&self, run: &WorkflowRunId, cx: &mut App);
    /// Has `run` start no further step (`Workflows::pause`).
    fn pause(&self, run: &WorkflowRunId, cx: &mut App);
    /// Ends `run` (`Workflows::cancel`).
    fn cancel(&self, run: &WorkflowRunId, cx: &mut App);
    /// Pins `run` or unpins it (`Workflows::pin`).
    fn pin(&self, run: &WorkflowRunId, pinned: bool, cx: &mut App);
    /// Calls `run` by `title` (`Workflows::rename`).
    fn rename(&self, run: &WorkflowRunId, title: &str, cx: &mut App);
    /// Deletes `run` (`Workflows::delete`), and `threads` of its steps once it
    /// is gone.
    fn delete(&self, run: &WorkflowRunId, threads: Vec<ThreadId>, cx: &mut App);
    /// Whether the app tells nothing of `run`.
    fn is_muted(&self, run: &WorkflowRunId, cx: &App) -> bool;
    /// Has the app tell nothing of `run`, or again.
    fn toggle_mute(&self, run: &WorkflowRunId, cx: &mut App);
    /// Takes in what the user does about the agent of the picked step
    /// (`Workflows::edit_agent`).
    fn edit_agent(&self, editing: AgentEditing, cx: &mut App);
    /// Gives the steps the agent the user picked (`Workflows::change_agents`).
    fn change_agents(&self, cx: &mut App);
    /// The app's model picker, as the button that opens it. It is on
    /// `Workflows::picked_agent`, and disabled unless
    /// `Workflows::can_pick_agent`.
    fn agent_picker(&self, cx: &App) -> Option<AnyElement>;
    /// Opens the model picker, or closes it.
    fn open_agent_picker(&self, open: bool, window: &mut Window, cx: &mut App);
    /// Puts a command that failed away.
    fn dismiss(&self, command: CommandId, cx: &mut App);
    /// Takes in what the user does in the library (`Workflows::browse`).
    fn browse(&self, browsing: Browsing, cx: &mut App);
    /// Asks for the definitions again.
    fn follow_definitions(&self, cx: &mut App);
    /// Approves the open definition, whose `hash` is on screen
    /// (`Workflows::approve`).
    fn approve(&self, hash: &str, cx: &mut App);
    /// Deletes the definition `name` (`Workflows::remove_definition`).
    fn remove_definition(&self, name: &str, cx: &mut App);
    /// The project the user came to the page from, if one was open.
    fn current_project(&self, cx: &App) -> Option<ProjectId>;
    /// What `workflow` takes (`server::startable`).
    fn startable(&self, workflow: &str, cx: &mut App) -> Task<Result<Startable, Unready>>;
    /// Turns the schedule `trigger` on or off (`Workflows::switch_schedule`).
    fn switch_schedule(&self, trigger: &WorkflowTriggerId, on: bool, cx: &mut App);
    /// Deletes the schedule `trigger` (`Workflows::delete_schedule`).
    fn delete_schedule(&self, trigger: &WorkflowTriggerId, cx: &mut App);
    /// Asks for the schedules again after they failed to come.
    fn follow_schedules(&self, cx: &mut App);
    /// Sends `command` for a form, which shows what came of it
    /// (`Workflows::finish_asked`).
    fn carry_out(&self, command: Command, cx: &mut App) -> Task<Result<Done, Failure>>;
}

/// Where a part of the page leads to.
#[derive(Debug, Clone)]
enum Go {
    Run(WorkflowRunId),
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

/// What the page shows under its header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Runs,
    Library,
    Schedules,
}

/// The workflows page, which shows in place of the conversation.
pub struct WorkflowsPage {
    app: Rc<dyn Host>,
    /// Holds focus on the page, so Esc and the arrows reach it.
    focus: FocusHandle,
    section: Section,
    library: Entity<LibraryPane>,
    schedules: Entity<SchedulesPane>,
    /// Whether the app opened something since the page was last drawn.
    arrived: bool,
    /// What the list shows. `None` until it came, when the list opens with what
    /// matters most.
    filter: Option<Filter>,
    /// Whether the step that is picked is yet to take the keys, once the server
    /// sent the open run.
    reveal: bool,
    /// What the model picker is there for.
    agent: agents::Followed,
    /// The run or the coordinator that was last drawn.
    shown: Option<EntryId>,
    entries: Rows<EntryId>,
    /// The steps of the open run by their names, or the threads of the open
    /// coordinator by their ids.
    steps: Rows<String>,
    /// What of their flow shows.
    flow: Rc<flow::FlowView>,
    /// What there is to know beside it, and whether that shows.
    inspector: Inspector,
    panel: Rc<Panel>,
    /// Holds focus in the panel, so Esc and the arrows reach the page.
    beside: FocusHandle,
    /// What the open run asks of the user.
    decisions: Entity<Decisions>,
    /// What the picked step came to in words, and which step that is.
    result: Option<((WorkflowRunId, String), Said)>,
    /// The buttons and fields in the inspector, which scrolls to them.
    stops: Rc<Stops>,
    /// The buttons that stay: over the flow, under it, and the inspector's tabs.
    fixed: Rc<Stops>,
    /// Draws the page again when a time on it changes.
    clock: Option<Task<()>>,
    /// Where what is under the header is drawn. Empty before the first frame.
    bounds: Bounds<Pixels>,
    _subscriptions: [Subscription; 3],
}

impl WorkflowsPage {
    pub fn new(app: Rc<dyn Host>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // A row or a button that goes while it has focus would leave the
        // keys nowhere to go.
        let focus_lost = cx.on_focus_lost(window, |page, window, cx| {
            let target = window.focus_lost_restore_target(cx);
            let held = [&page.focus, &page.beside];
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
        let schedules = cx.new(|cx| SchedulesPane::new(app.clone(), focus.clone(), cx));
        let subscriptions = [
            focus_lost,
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
            filter: None,
            reveal: true,
            agent: agents::Followed::default(),
            shown: None,
            entries: Rows::default(),
            steps: Rows::default(),
            flow: flow::FlowView::new(cx.entity_id()),
            inspector: Inspector::default(),
            panel,
            beside: cx.focus_handle(),
            decisions,
            result: None,
            stops,
            fixed: Stops::new(cx.entity_id()),
            clock: None,
            bounds: Bounds::default(),
            _subscriptions: subscriptions,
        }
    }

    /// Shows what the app opened anew: another server's runs, or a run from
    /// elsewhere. The list then holds that run, its picked step comes into view
    /// and takes the keys, and the app's right panel has what there is to say of
    /// that step.
    pub fn arrive(&mut self, cx: &mut Context<Self>) {
        self.filter = None;
        self.reveal = true;
        self.flow.open();
        self.inspector.open();
        self.arrived = true;
        cx.notify();
    }

    /// What there is to know of what is open beside its flow, while the app's
    /// right panel shows that. The app asks each time before it draws the page,
    /// with what [`Host::workflows`] and [`Host::coordination`] have then: the
    /// panel takes its room from the page.
    pub fn render_inspector(
        &mut self,
        workflows: Option<&Workflows>,
        coordination: Option<&Coordination>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let open = workflows.and_then(|workflows| self.follow(workflows, coordination, cx));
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

    /// Whether there is anything for the app's right panel, as of the last
    /// [`Self::render_inspector`].
    pub fn has_inspector(&self) -> bool {
        self.panel.has()
    }

    pub fn shows_inspector(&self) -> bool {
        self.panel.shows()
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
    /// the keys are on the page itself or on its row in the list.
    pub fn selected_run(&self, workflows: &Workflows, window: &Window) -> Option<WorkflowRunId> {
        if self.section(Some(workflows)) != Section::Runs {
            return None;
        }
        let open = workflows.open_run()?.id();
        let row = self.entries.focused_key(window);
        let on_row = row == Some(&EntryId::Run(open.clone()));
        (on_row || self.focus.is_focused(window)).then(|| open.clone())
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

    /// Follows a part of the page to where it leads.
    fn go(&mut self, go: &Go, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        // The app reaches the page, which is busy with this.
        let app = self.app.clone();
        match go.clone() {
            Go::Run(run) => {
                self.section = Section::Runs;
                self.filter = None;
                cx.defer(move |cx| app.open_run(Some(run), cx));
            }
            Go::Workflow(workflow) => {
                self.section = Section::Library;
                cx.defer(move |cx| app.browse(Browsing::Open(workflow), cx));
            }
            Go::Schedule(trigger) => {
                self.section = Section::Schedules;
                self.schedules
                    .update(cx, |schedules, cx| schedules.open(Some(trigger), cx));
            }
        }
        cx.notify();
    }

    /// What shows of `workflows`: only the runs on a server that keeps no
    /// definitions.
    fn section(&self, workflows: Option<&Workflows>) -> Section {
        match workflows.and_then(Workflows::library) {
            Some(_) => self.section,
            None => Section::Runs,
        }
    }

    fn is_narrow(&self) -> bool {
        !self.bounds.is_empty() && self.bounds.size.width < px(NARROW)
    }

    fn show(&mut self, filter: Filter, cx: &mut Context<Self>) {
        self.filter = Some(filter);
        self.entries.scroll.set_offset(Point::default());
        cx.notify();
    }

    /// Up, down, Home and End move among the rows that have focus, those of
    /// the list otherwise. Left and right go through the list's filters, or
    /// along the lines of the flow. With focus on anything else of what is open,
    /// they scroll what is beside the flow instead.
    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        if keystroke.modifiers.modified() {
            return;
        }
        let app = self.app.clone();
        let Some(workflows) = app.workflows(cx) else {
            return;
        };
        let key = &keystroke.key;
        match self.section(Some(workflows)) {
            Section::Runs => {}
            Section::Library => {
                return self
                    .library
                    .update(cx, |library, cx| library.key_down(key, window, cx));
            }
            Section::Schedules => {
                return self
                    .schedules
                    .update(cx, |schedules, cx| schedules.key_down(key, window, cx));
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
        let entry = list::open_entry(workflows, coordination);
        let open = workflows.open_run();
        let graph = coordination.and_then(Coordination::open_graph);
        let on_list = !self.steps.has_focus(window) && (entry.is_none() || !self.is_narrow());
        let step = open.and_then(|open| open.step().map(str::to_owned));
        if let Some(to) = Move::of(key) {
            if on_list {
                self.entries.go(to, entry.as_ref(), window, cx);
            } else {
                self.steps.go(to, step.as_ref(), window, cx);
            }
        } else if on_list {
            let Some(filter) = self.filter.and_then(|filter| list::beside(filter, key)) else {
                return;
            };
            self.show(filter, cx);
            self.focus.focus(window, cx);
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

    /// Puts away the agent the user is picking, if they are. Else goes from the
    /// open run, coordinator or workflow back to the list where only one of them
    /// shows, else leaves the page.
    fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let app = self.app.clone();
        if self.panel.shows() && self.is_picking_agent(cx) {
            cx.defer(move |cx| app.edit_agent(AgentEditing::Leave, cx));
            return;
        }
        let focus = self.focus.clone();
        match self.section(app.workflows(cx)) {
            Section::Runs => {}
            Section::Library => {
                let covers_list = self.library.read(cx).covers_list(cx);
                window.defer(cx, move |window, cx| match covers_list {
                    true => {
                        focus.focus(window, cx);
                        app.browse(Browsing::Leave, cx);
                    }
                    false => app.close(window, cx),
                });
                return;
            }
            Section::Schedules => {
                match self.schedules.read(cx).covers_list(cx) {
                    true => {
                        focus.focus(window, cx);
                        self.schedules
                            .update(cx, |schedules, cx| schedules.open(None, cx));
                    }
                    false => window.defer(cx, move |window, cx| app.close(window, cx)),
                }
                return;
            }
        }
        let open = app
            .workflows(cx)
            .and_then(|workflows| list::open_entry(workflows, app.coordination(cx)));
        let narrow = self.is_narrow();
        // The app reaches the page, which is busy with the key.
        window.defer(cx, move |window, cx| match open {
            Some(_) if narrow => {
                focus.focus(window, cx);
                app.open_run(None, cx);
            }
            _ => app.close(window, cx),
        });
    }

    fn render_header(&self, cx: &Context<Self>) -> Div {
        let theme = cx.theme();
        let servers = self.app.servers(cx);
        let active = servers.iter().find(|server| server.active);
        let menu = active.filter(|_| servers.len() > 1).map(|active| {
            let (servers, app) = (servers.clone(), self.app.clone());
            Button::new("workflows-server")
                .outline()
                .small()
                .icon(Icon::new(Lucide::Server))
                .label(active.name.clone())
                .dropdown_caret(true)
                .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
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
        h_flex()
            .flex_none()
            .h(px(HEADER))
            .px_3()
            .gap_3()
            .justify_between()
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .min_w_0()
                    .gap_3()
                    .child(div().text_sm().font_medium().child(t(cx).title))
                    .children(self.render_sections(cx)),
            )
            .children(menu)
    }

    /// The runs, the library and the schedules, on a server that has them all.
    fn render_sections(&self, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let workflows = self.app.workflows(cx);
        workflows.and_then(Workflows::library)?;
        let text = t(cx);
        let (app, page) = (self.app.clone(), cx.entity());
        Some(tabs::tabs(
            "workflow-sections",
            text.sections,
            [
                (Section::Runs, text.runs, "workflow-section-runs".into()),
                (
                    Section::Library,
                    text.library,
                    "workflow-section-library".into(),
                ),
                (
                    Section::Schedules,
                    text.schedules,
                    "workflow-section-schedules".into(),
                ),
            ],
            self.section(workflows),
            false,
            move |section, _, cx| {
                page.update(cx, |page, cx| {
                    page.section = section;
                    cx.notify();
                });
                if section == Section::Library {
                    // A file edited by hand shows no other way.
                    app.follow_definitions(cx);
                }
            },
            cx,
        ))
    }

    /// What the page shows under its header, in the `room` there.
    fn render_body(
        &mut self,
        room: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        self.bounds = room;
        let app = self.app.clone();
        let content = match app.workflows(cx) {
            Some(workflows) => match self.section(Some(workflows)) {
                Section::Runs => self.render_workflows(workflows, window, cx),
                Section::Library => self.library.clone().into_any_element(),
                Section::Schedules => self.schedules.clone().into_any_element(),
            },
            None => {
                look::empty_state(Lucide::Workflow, t(cx).no_server, None, cx).into_any_element()
            }
        };
        v_flex().size_full().child(content)
    }

    /// What the page shows of `workflows` under its header.
    fn render_workflows(
        &mut self,
        workflows: &Workflows,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let state = list::state(workflows, &self.app, cx);
        let open = workflows.open_run();
        // The run says nothing the list does not when neither can come.
        let nothing_to_come = matches!(
            workflows.standing(),
            Standing::Unsupported | Standing::Disconnected
        );
        let run_shows = open.is_some_and(|open| open.detail().is_some() || !nothing_to_come);
        let app = self.app.clone();
        let graphs = app.coordination(cx);
        let graph = graphs.and_then(Coordination::open_graph);
        let graph = graph.filter(|_| open.is_none());
        let state = match state {
            Some(state) if !run_shows && graph.is_none() => return state,
            state => state,
        };
        let pick = match graphs.is_some_and(|graphs| graphs.graphs().next().is_some()) {
            true => coordination::text::t(cx).pick,
            false => t(cx).pick_run,
        };
        let narrow = self.is_narrow();
        let covered = narrow && (open.is_some() || graph.is_some());
        let list = (!covered).then(|| match state {
            Some(state) => state,
            None => self.render_list(workflows, narrow, window, cx),
        });
        let run = open.map(|_| self.render_run(narrow, cx));
        let open = run.or_else(|| graph.map(|graph| self.render_graph(&graph, narrow, cx)));
        v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .children(list::notice(workflows, &self.app, cx))
            .child(side_by_side(
                list,
                open,
                (Lucide::Workflow, pick),
                narrow,
                cx,
            ))
            .into_any_element()
    }
}

/// A `list` beside what is `open` of it, or beside the hint to `pick` one. On a
/// `narrow` page either has the whole of it.
fn side_by_side(
    list: Option<AnyElement>,
    open: Option<AnyElement>,
    (icon, pick): (Lucide, &'static str),
    narrow: bool,
    cx: &App,
) -> Div {
    let border = cx.theme().border;
    let hint = (open.is_none() && !narrow).then(|| {
        look::empty_state(icon, pick, None, cx)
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
fn environment_of(app: &dyn Host, cx: &App) -> Option<String> {
    let environment = app.workflows(cx).and_then(Workflows::environment);
    environment.map(str::to_owned)
}

/// The server that was on screen as a menu or a question about something of it
/// opened, which both can outlast. Another one can have a workflow of the same
/// name, and a run or a schedule of the same id when one of the two took in a
/// backup of the other.
#[derive(Clone)]
pub(crate) struct ShownServer {
    app: Rc<dyn Host>,
    environment: Option<String>,
}

impl ShownServer {
    pub(crate) fn now(app: &Rc<dyn Host>, cx: &App) -> Self {
        Self {
            app: app.clone(),
            environment: environment_of(&**app, cx),
        }
    }

    /// The one that `workflows` are of, for what the app draws of them itself:
    /// it cannot be asked while it draws.
    pub(crate) fn of(app: &Rc<dyn Host>, workflows: &Workflows) -> Self {
        Self {
            app: app.clone(),
            environment: workflows.environment().map(str::to_owned),
        }
    }

    /// Whether it is still the one on screen.
    pub(crate) fn is_shown(&self, cx: &App) -> bool {
        environment_of(&*self.app, cx) == self.environment
    }
}

/// `act` for a question that asks about something of the server on screen: it
/// does nothing once another server is there.
fn on_this_server(
    app: Rc<dyn Host>,
    act: impl Fn(&dyn Host, &mut App) + 'static,
    cx: &App,
) -> Rc<dyn Fn(&mut App)> {
    let server = ShownServer::now(&app, cx);
    Rc::new(move |cx| {
        if server.is_shown(cx) {
            act(&*app, cx);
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
        self.fixed.start_frame();
        self.stops.start_frame();
        let scroll = self.inspector.scroll();
        self.stops.follow_focus(scroll, scroll.bounds(), window, cx);
        if let Some(workflows) = app.workflows(cx) {
            let coordination = app.coordination(cx);
            let came = !list::is_on_its_way(workflows, coordination)
                && (workflows.has_runs()
                    || !entries::list(workflows, coordination, Filter::All).is_empty());
            if came && self.filter.is_none() {
                self.filter = Some(entries::opening_filter(workflows, coordination));
            }
            self.keep_time(workflows.open_run(), coordination, cx);
        }
        let turns = self.follow_agent(app.workflows(cx));
        if !turns.is_empty() {
            // The app reaches the page, which is being drawn.
            window.defer(cx, move |window, cx| {
                for open in turns {
                    app.open_agent_picker(open, window, cx);
                }
            });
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
            .child(self.render_header(cx))
            .child(div().flex_1().min_h_0().w_full().child(in_room(body)))
    }
}
