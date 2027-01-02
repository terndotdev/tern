//! The sidebar on fake servers' threads, without a server:
//! `cargo run -p tern-sidebar-view --example sidebar`. The first server has
//! threads in every state a card shows, and the second cannot be reached.
//!
//! The search narrows the list, the groups and shelves fold, and a click
//! opens a thread, or with Command or Control picks it with others. The menus
//! offer what the app's do. Copying, showing a folder and grouping a project
//! work, and the rest only says in the footer what the app would do. The
//! footer's buttons do too, and the archive, the pull requests and the issues
//! trade them for the way back. Settling a thread gives it something to undo.
//! The tabs change what is listed. The shortcuts, the message search and the
//! workflow runs are not here.

use std::collections::BTreeSet;
use std::rc::Rc;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Theme, h_flex, v_flex};
use gpui_kit::*;
use jiff::Timestamp;
use tern_core::shell::Shelves;
use tern_core::{Shared, Shell};
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::shell::{ProjectShell, ThreadShell};
use tern_protocol::thread_links::ThreadLink;
use tern_sidebar::hover_card::{Branch, Checkout};
use tern_sidebar::menus::{ProjectMenu, ThreadAction, ThreadMenu, bulk, offers};
use tern_sidebar::order::Arrangement;
use tern_sidebar::rows::{List, Row, ServerList};
use tern_sidebar::shown::AroundThread;
use tern_sidebar::spot::{Around, Spots};
use tern_sidebar::undo::Action;
use tern_sidebar::{Entry, SidebarSettings};
use tern_sidebar_view::footer::{self, Footer, Page, Shown};
use tern_sidebar_view::hover_card::{ThreadHover, thread_hover_card};
use tern_sidebar_view::list::{self, At, Frame, Reads, ShownRow, SidebarList, ThreadRow};
use tern_sidebar_view::menus::{self, OfThread};
use tern_sidebar_view::prefs;
use tern_sidebar_view::tabs::{self, Live, Tab};
use tern_ui::{Sends, text};

/// The workflow runs that go on, on a server that has none.
const LIVE: Live = Live {
    needs_review: 1,
    running: 2,
};

/// The servers by their places in [`Example::servers`].
type Server = usize;

/// Their addresses.
const ORIGINS: [&str; 2] = ["this-computer", "studio"];

struct FakeServer {
    name: &'static str,
    connected: bool,
    shell: Shell,
}

/// The window's content: the sidebar, as wide as the window.
struct Example {
    servers: [FakeServer; 2],
    active: Server,
    list: SidebarList<Server>,
    search: Entity<InputState>,
    focus: FocusHandle,
    shelves: Shelves,
    /// The keys of the folded groups, which the app keeps in its settings.
    folded: BTreeSet<String>,
    open: Option<ThreadId>,
    picked: Vec<ThreadId>,
    muted: Vec<ThreadId>,
    shown: Shown,
    tab: Tab,
    /// What the footer can undo.
    undo: Option<(Action, usize)>,
    /// What the last click would do in the app, until it is dismissed.
    said: Option<SharedString>,
    error: Option<String>,
    _search_changed: Subscription,
}

impl FakeServer {
    fn thread(&self, id: &ThreadId) -> Option<&ThreadShell> {
        self.shell.threads.iter().find(|thread| thread.id == *id)
    }

    fn project(&self, id: &ProjectId) -> Option<&ProjectShell> {
        let mut projects = self.shell.projects.iter();
        projects.find(|project| project.id == *id)
    }
}

impl Example {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let words = tern_sidebar_view::text::t(cx);
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(words.search_placeholder));
        let shell = tern_sidebar::testing::shell(Timestamp::now());
        Self {
            _search_changed: cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            servers: [
                FakeServer {
                    name: "This computer",
                    connected: true,
                    shell,
                },
                FakeServer {
                    name: "studio",
                    connected: false,
                    shell: Shell::default(),
                },
            ],
            active: 0,
            list: SidebarList::default(),
            search,
            focus: cx.focus_handle(),
            shelves: Shelves::default(),
            folded: BTreeSet::new(),
            open: Some(ThreadId("approval".into())),
            picked: Vec::new(),
            muted: Vec::new(),
            shown: Shown::Thread,
            tab: Tab::default(),
            undo: None,
            said: Some("Click something.".into()),
            error: Some("Could not reach studio.".into()),
        }
    }

    fn say(&mut self, said: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.said = Some(said.into());
        cx.notify();
    }

    /// Works the rows out again. The app does that only where they may be others.
    fn sync(&mut self, cx: &App) {
        let query = self.search.read(cx).value();
        let settings = &prefs::get(cx).sidebar;
        let arrangement = Arrangement {
            orders: settings.orders().cloned(),
            collapsed: self.folded.clone(),
            shelves: self.shelves,
            searching: !query.trim().is_empty(),
            layout: settings.row_layout.clone(),
        };
        let servers = self.servers.iter().enumerate().map(|(place, server)| {
            let has_branch =
                |thread: &ThreadShell| Branch::of(thread, Checkout::RecordedOnly).is_some();
            let around = Around {
                origin: ORIGINS[place],
                settings,
                query: &query,
                now: Timestamp::now(),
                has_branch: &has_branch,
            };
            let rows = Spots::of(&server.shell, &around).rows(&arrangement);
            let is_whole = server.connected && server.shell.synchronized;
            ServerList::new(&place, true, is_whole, Shared::new(rows))
        });
        let list = List {
            active: Some(self.active),
            servers: servers.collect(),
            found: Shared::default(),
        };
        self.list.show(list);
    }
}

/// Takes `thread` out of `threads`, or adds it.
fn toggle(threads: &mut Vec<ThreadId>, thread: &ThreadId) {
    match threads.iter().position(|row| row == thread) {
        Some(place) => drop(threads.remove(place)),
        None => threads.push(thread.clone()),
    }
}

/// What the list shows.
impl Example {
    fn reads(cx: &Context<Self>) -> Reads<Server> {
        let example = cx.weak_entity();
        let (hovers, threads, projects) = (example.clone(), example.clone(), example.clone());
        Reads {
            row: Rc::new(move |place, cx| {
                let row = example.update(cx, |example, cx| example.row(place, cx));
                row.ok().flatten()
            }),
            hover_card: Rc::new(move |server, thread, cx| {
                let example = hovers.upgrade()?;
                let server = &example.read(cx).servers[*server];
                let thread = server.thread(thread)?;
                let hover = ThreadHover {
                    thread,
                    project: server.project(&thread.project_id),
                    no_project: false,
                    machine: Some(server.name.into()),
                    checkout: Checkout::RecordedOnly,
                    agent: None,
                    handed_off_from: Vec::new(),
                    terminals: 0,
                };
                Some(thread_hover_card(hover, cx).into_any_element())
            }),
            thread_menu: Rc::new(move |server, thread, cx| {
                let example = threads.upgrade()?;
                example.read(cx).thread_menu(*server, thread)
            }),
            project_menu: Rc::new(move |server, project, cx| {
                let example = projects.upgrade()?;
                let project = example.read(cx).servers[*server].project(project)?;
                Some(ProjectMenu {
                    server: *server,
                    id: project.id.clone(),
                    title: project.title.clone(),
                    folder: project.workspace_root.clone(),
                    local: true,
                    movable: true,
                })
            }),
        }
    }

    fn row(&self, place: usize, cx: &App) -> Option<ShownRow<Server>> {
        let at = |server: Server| At {
            server,
            origin: ORIGINS[server].into(),
        };
        let row = self.list.row(place)?.clone();
        Some(match row {
            Row::Server(server) => {
                let theme = cx.theme();
                let FakeServer {
                    name, connected, ..
                } = self.servers[server];
                ShownRow::Server {
                    at: at(server),
                    name: name.into(),
                    color: if connected {
                        theme.success
                    } else {
                        theme.danger
                    },
                }
            }
            Row::ServerNote(_) => ShownRow::Note("Disconnected. Trying again…".into()),
            Row::FoundHeading => ShownRow::FoundHeading,
            // The messages are not searched here.
            Row::Found { lines, .. } => ShownRow::Gone { lines },
            Row::Entry {
                server,
                entry,
                lines,
            } => match entry {
                Entry::Working(id) => self.thread_row(at(server), id, lines, false, true, cx),
                Entry::Thread { id, grouped } => {
                    self.thread_row(at(server), id, lines, grouped, false, cx)
                }
                Entry::Heading(heading) => ShownRow::Shelf {
                    at: at(server),
                    heading,
                },
                Entry::Group(group) => ShownRow::Group {
                    at: at(server),
                    group,
                    no_project: false,
                    has_menu: server == self.active,
                },
            },
        })
    }

    fn thread_row(
        &self,
        at: At<Server>,
        id: ThreadId,
        lines: usize,
        grouped: bool,
        working: bool,
        cx: &App,
    ) -> ShownRow<Server> {
        let server = &self.servers[at.server];
        let Some(thread) = server.thread(&id) else {
            return ShownRow::Gone { lines };
        };
        let on_screen = at.server == self.active;
        let selected = match self.picked.as_slice() {
            [] => self.open.as_ref() == Some(&id),
            picked => picked.contains(&id),
        };
        let around = AroundThread {
            thread,
            project: server.project(&thread.project_id),
            settings: &prefs::get(cx).sidebar,
            no_project: false,
            grouped,
            machine: server.name.into(),
            checkout: Checkout::RecordedOnly,
            driver: None,
            pressure: (id.0 == "working").then(|| "Codex (2.1 GB, 180%)".into()),
            selected: on_screen && selected,
            unseen: false,
        };
        ShownRow::Thread(Box::new(ThreadRow {
            shown: around.shown(),
            at,
            thread: id,
            agent: div().size_3().into_any_element(),
            lines,
            grouped,
            working,
            on_screen,
        }))
    }

    fn thread_menu(&self, server: Server, thread: &ThreadId) -> Option<OfThread<Server>> {
        let shell = &self.servers[server].shell;
        if self.picked.contains(thread) {
            let threads = shell.threads.iter();
            return Some(OfThread::Picked {
                count: self.picked.len(),
                bulk: bulk(threads.filter(|row| self.picked.contains(&row.id))),
            });
        }
        let thread = self.servers[server].thread(thread)?;
        Some(OfThread::Thread {
            server,
            menu: ThreadMenu {
                id: thread.id.clone(),
                title: thread.title.clone(),
                offers: offers(shell, thread, Timestamp::now()),
                regenerating: false,
                link: ThreadLink {
                    environment: None,
                    thread: thread.id.clone(),
                },
                session: None,
                local: true,
                turn_into_project: None,
            },
            muted: self.muted.contains(&thread.id),
        })
    }
}

/// What the user asks for.
impl Example {
    fn answer_list(&mut self, ask: list::Ask<Server>, _: &mut Window, cx: &mut Context<Self>) {
        use list::Ask;
        match ask {
            Ask::AddProject => self.say("Add a project", cx),
            Ask::NewThread => self.say("Start a thread", cx),
            Ask::NewThreadIn { project, .. } => {
                self.say(format!("Start a thread in {project}"), cx)
            }
            Ask::ToggleShelf(shelf) => {
                let open = shelf.of(&mut self.shelves);
                *open = !*open;
                cx.notify();
            }
            Ask::ToggleGroup(key) => {
                let folded = &mut self.folded;
                if !folded.remove(&key) {
                    folded.insert(key);
                }
                cx.notify();
            }
            Ask::OpenServer(server) => {
                self.active = server;
                self.say("Switched servers", cx);
            }
            Ask::RemoveServer { name, .. } => self.say(format!("Ask before removing {name}"), cx),
            Ask::Open {
                server,
                thread,
                modifiers,
            } => {
                if modifiers.secondary(cx) && server == self.active {
                    toggle(&mut self.picked, &thread);
                    return self.say(format!("{} picked", self.picked.len()), cx);
                }
                self.active = server;
                self.picked.clear();
                self.say(format!("Opened {thread}"), cx);
                self.open = Some(thread);
            }
            Ask::Rest(_) => {}
            Ask::Reorder {
                thread,
                beside,
                after,
                ..
            } => {
                let place = if after { "after" } else { "before" };
                self.say(format!("Put {thread} {place} {beside}"), cx);
            }
            Ask::OfMenu(ask) => self.answer_menu(ask, cx),
        }
    }

    fn answer_menu(&mut self, ask: menus::Ask<Server>, cx: &mut Context<Self>) {
        use menus::Ask;
        match ask {
            Ask::Thread {
                thread,
                title,
                action,
                ..
            } => {
                match action {
                    ThreadAction::ToggleMute => toggle(&mut self.muted, &thread),
                    ThreadAction::Settle => self.undo = Some((Action::Settled, 1)),
                    _ => {}
                }
                self.say(format!("{action:?} “{title}”"), cx);
            }
            Ask::Picked(action) => {
                self.say(format!("{action:?} {} threads", self.picked.len()), cx);
                self.picked.clear();
            }
            Ask::ClearPicked => {
                self.picked.clear();
                cx.notify();
            }
            Ask::Project { title, action, .. } => self.say(format!("{action:?} “{title}”"), cx),
        }
    }

    fn answer_footer(&mut self, ask: footer::Ask<Server>, _: &mut Window, cx: &mut Context<Self>) {
        use footer::Ask;
        match ask {
            Ask::Open(page) => {
                self.shown = match page {
                    Page::Archive => Shown::Archive,
                    Page::PullRequests => Shown::PullRequests,
                    Page::Issues => Shown::Issues,
                    Page::Settings | Page::Usage => self.shown,
                };
                self.say(format!("Open {page:?}"), cx);
            }
            Ask::GoBack => {
                self.shown = Shown::Thread;
                self.say("Back to the thread", cx);
            }
            Ask::AddServer => self.say("Add a server", cx),
            Ask::RemoveServer { name, .. } => self.say(format!("Ask before removing {name}"), cx),
            Ask::Undo => {
                self.undo = None;
                self.say("Undone", cx);
            }
            Ask::DismissNotice => {
                self.said = None;
                cx.notify();
            }
            Ask::DismissError => {
                self.error = None;
                cx.notify();
            }
            Ask::ChangeFolder => self.say("Change the project's folder", cx),
        }
    }
}

/// Sends what the user asks for to `take`.
fn asks<T: 'static>(
    take: fn(&mut Example, T, &mut Window, &mut Context<Example>),
    window: &Window,
    cx: &Context<Example>,
) -> Sends<T> {
    Sends::new(cx.weak_entity(), window.window_handle(), |ask| ask, take)
}

impl Render for Example {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync(cx);
        let shown = Footer {
            shown: self.shown,
            connected: true,
            locked: false,
            servers: footer::Servers {
                // The list says how each of the two servers is.
                connection: None,
                any: true,
                active: Some((self.active, self.servers[self.active].name.into())),
            },
            undo: self.undo,
            undo_shortcut: None,
            notice: self
                .said
                .clone()
                .map(|said| div().child(said).into_any_element()),
            error: self.error.clone().map(|says| footer::Failure {
                says,
                folder_missing: false,
            }),
            update: None,
        };
        let frame = Frame {
            width: window.viewport_size().width,
            focus: self.focus.clone(),
            key_context: "Sidebar",
            // The app lists the workflows, which are another feature's.
            instead: (self.tab == Tab::Workflows).then(|| {
                div()
                    .p_2()
                    .child("The app lists the workflows here.")
                    .into_any_element()
            }),
            banner: None,
            footer: footer::footer(shown, &asks(Self::answer_footer, window, cx), cx)
                .into_any_element(),
        };
        let example = cx.weak_entity();
        let show = move |tab, _: &mut Window, cx: &mut App| {
            let _ = example.update(cx, |example, cx| {
                example.tab = tab;
                cx.notify();
            });
        };
        let threads = list::Threads {
            list: &self.list,
            search: &self.search,
            connected: true,
            locked: false,
            reads: Self::reads(cx),
            asks: asks(Self::answer_list, window, cx),
        };
        let sidebar = list::sidebar(threads, frame, cx);
        // The app has them in the window's top bar.
        let tabs = tabs::tabs(self.tab, LIVE, false, show, cx);
        v_flex()
            .size_full()
            .child(h_flex().flex_none().p_2().child(tabs))
            .child(div().flex_1().min_h_0().child(sidebar))
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            cx.set_global(prefs::Prefs {
                sidebar: SidebarSettings::default(),
                save_sidebar: |sidebar, cx| {
                    cx.global_mut::<prefs::Prefs>().sidebar = sidebar;
                    cx.refresh_windows();
                },
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(300.), px(760.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|cx| Example::new(window, cx))
            })
            .unwrap_or_else(|error| {
                eprintln!(
                    "Could not open the example window. Check your display and try again. {error}"
                );
                std::process::exit(1);
            });
            cx.activate(true);
        });
}
