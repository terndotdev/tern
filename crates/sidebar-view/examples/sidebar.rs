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
use tern_sidebar::rows::{List, ServerList};
use tern_sidebar::shown::{AroundThread, ShownThread};
use tern_sidebar::spot::{Around, Spots};
use tern_sidebar::undo::Action;
use tern_sidebar::{Shelf, SidebarSettings};
use tern_sidebar_view::footer::{self, Footer, Page, Shown};
use tern_sidebar_view::list::{self, Frame, Host as _, HoverFacts, SidebarList};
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

struct FakeServer {
    name: &'static str,
    connected: bool,
    shell: Shell,
}

/// The window's content: the sidebar, as wide as the window.
struct Example {
    window: AnyWindowHandle,
    servers: [FakeServer; 2],
    active: Server,
    list: SidebarList<Server>,
    search: Entity<InputState>,
    focus: FocusHandle,
    shelves: Shelves,
    open: Option<ThreadId>,
    picked: Vec<ThreadId>,
    muted: Vec<ThreadId>,
    shown: Shown,
    tab: Tab,
    /// The settings that the list was worked out by.
    settings: SidebarSettings,
    /// What the footer can undo.
    undo: Option<(Action, usize)>,
    /// What the last click would do in the app, until it is dismissed.
    said: Option<SharedString>,
    error: Option<String>,
    _search_changed: Subscription,
}

/// The keys of the folded groups, which the app keeps in its settings.
#[derive(Default)]
struct Folded(BTreeSet<String>);

impl Global for Folded {}

impl Example {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let words = tern_sidebar_view::text::t(cx);
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(words.search_placeholder));
        let shell = tern_sidebar::testing::shell(Timestamp::now());
        Self {
            window: window.window_handle(),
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
            open: Some(ThreadId("approval".into())),
            picked: Vec::new(),
            muted: Vec::new(),
            shown: Shown::Thread,
            tab: Tab::default(),
            settings: SidebarSettings::default(),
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
            collapsed: cx.global::<Folded>().0.clone(),
            shelves: self.shelves,
            searching: !query.trim().is_empty(),
            layout: settings.row_layout.clone(),
        };
        let servers = self.servers.iter().enumerate().map(|(place, server)| {
            let has_branch = |thread: &ThreadShell| {
                let checkout = self.checkout_of(&place, thread);
                Branch::of(thread, checkout).is_some()
            };
            let around = Around {
                origin: <Self as list::Host>::origin(&place),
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
        self.settings = settings.clone();
    }
}

/// Takes `thread` out of `threads`, or adds it.
fn toggle(threads: &mut Vec<ThreadId>, thread: &ThreadId) {
    match threads.iter().position(|row| row == thread) {
        Some(place) => drop(threads.remove(place)),
        None => threads.push(thread.clone()),
    }
}

impl Example {
    fn answer_menu(&mut self, ask: menus::Ask<Server>, _: &mut Window, cx: &mut Context<Self>) {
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
}

impl list::Host for Example {
    type Server = Server;

    fn thread_menu(&self, server: &Server, thread: &ThreadId, _: &App) -> Option<OfThread<Server>> {
        let shell = &self.servers[*server].shell;
        if self.picked.contains(thread) {
            let threads = shell.threads.iter();
            return Some(OfThread::Picked {
                count: self.picked.len(),
                bulk: bulk(threads.filter(|row| self.picked.contains(&row.id))),
            });
        }
        let thread = shell.threads.iter().find(|row| row.id == *thread)?;
        Some(OfThread::Thread {
            server: *server,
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
            },
            muted: self.muted.contains(&thread.id),
        })
    }

    fn project_menu(&self, server: &Server, project: &ProjectId) -> Option<ProjectMenu<Server>> {
        let mut projects = self.servers[*server].shell.projects.iter();
        let project = projects.find(|row| row.id == *project)?;
        Some(ProjectMenu {
            server: *server,
            id: project.id.clone(),
            title: project.title.clone(),
            folder: project.workspace_root.clone(),
            local: true,
            movable: true,
        })
    }

    fn menu_asks(&self, cx: &Context<Self>) -> Sends<menus::Ask<Server>> {
        asks(Self::answer_menu, self.window, cx)
    }

    fn origin(server: &Server) -> &str {
        ["this-computer", "studio"][*server]
    }

    fn is_locked(&self) -> bool {
        false
    }

    fn sidebar_list(&self) -> &SidebarList<Server> {
        &self.list
    }

    fn search_input(&self) -> &Entity<InputState> {
        &self.search
    }

    fn toggle_shelf(&mut self, shelf: Shelf, cx: &mut Context<Self>) {
        let open = shelf.of(&mut self.shelves);
        *open = !*open;
        cx.notify();
    }

    fn shell_of(&self, server: &Server) -> Option<&Shell> {
        self.servers.get(*server).map(|server| &server.shell)
    }

    fn is_active(&self, server: &Server) -> bool {
        self.active == *server
    }

    fn is_no_project(&self, _: &Server, _: &ProjectShell) -> bool {
        false
    }

    fn name_of(&self, server: &Server) -> Option<String> {
        self.servers.get(*server).map(|server| server.name.into())
    }

    fn status_of(&self, server: &Server, _: &App) -> Option<SharedString> {
        self.servers.get(*server).map(|server| {
            if server.connected {
                "Connected".into()
            } else {
                "Disconnected. Trying again…".into()
            }
        })
    }

    fn status_color_of(&self, server: &Server, cx: &App) -> Option<Hsla> {
        self.servers.get(*server).map(|server| {
            if server.connected {
                cx.theme().success
            } else {
                cx.theme().danger
            }
        })
    }

    fn has_alert(&self, _: &Self::Server, _: &ThreadId, _: &App) -> bool {
        false
    }

    fn card_of(&self, server: &Server, thread: &ThreadId, grouped: bool) -> Option<ShownThread> {
        let FakeServer { name, shell, .. } = &self.servers[*server];
        let thread = shell.threads.iter().find(|row| row.id == *thread)?;
        let mut projects = shell.projects.iter();
        let selected = match self.picked.as_slice() {
            [] => self.open.as_ref() == Some(&thread.id),
            picked => picked.contains(&thread.id),
        };
        let around = AroundThread {
            thread,
            project: projects.find(|project| project.id == thread.project_id),
            no_project: false,
            settings: &self.settings,
            grouped,
            machine: (*name).into(),
            checkout: Checkout::RecordedOnly,
            driver: None,
            pressure: (thread.id.0 == "working").then(|| "Codex (2.1 GB, 180%)".into()),
            selected: *server == self.active && selected,
        };
        Some(around.shown())
    }

    fn checkout_of(&self, _: &Server, _: &ThreadShell) -> Checkout<'_> {
        Checkout::RecordedOnly
    }

    fn agent_mark(&self, _: &Server, _: &ThreadShell, _: &App) -> AnyElement {
        div().size_3().into_any_element()
    }

    fn hover_facts(&self, _: &Server, _: &ThreadShell, _: &App) -> HoverFacts {
        HoverFacts::default()
    }

    fn add_project(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.say("Add a project", cx);
    }

    fn add_thread(&mut self, cx: &mut Context<Self>) {
        self.say("Start a thread", cx);
    }

    fn add_thread_in(&mut self, _: &Server, project: &ProjectId, cx: &mut Context<Self>) {
        self.say(format!("Start a thread in {project}"), cx);
    }

    fn open_server(&mut self, server: &Server, cx: &mut Context<Self>) {
        self.active = *server;
        self.say("Switched servers", cx);
    }

    fn ask_remove_server(
        &mut self,
        _: &Server,
        name: SharedString,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.say(format!("Ask before removing {name}"), cx);
    }

    fn open_thread_on(&mut self, server: &Server, thread: &ThreadId, cx: &mut Context<Self>) {
        self.active = *server;
        self.open = Some(thread.clone());
        self.say(format!("Opened {thread} on another server"), cx);
    }

    fn press_thread(
        &mut self,
        thread: &ThreadId,
        modifiers: Modifiers,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if modifiers.secondary(cx) {
            toggle(&mut self.picked, thread);
            self.say(format!("{} picked", self.picked.len()), cx);
        } else {
            self.picked.clear();
            self.open = Some(thread.clone());
            self.say(format!("Opened {thread}"), cx);
        }
    }

    fn rest_on_thread(&mut self, _: &ThreadId, _: &mut Context<Self>) {}

    fn toggle_group(key: &str, cx: &mut App) {
        let folded = &mut cx.global_mut::<Folded>().0;
        if !folded.remove(key) {
            folded.insert(key.to_owned());
        }
        cx.refresh_windows();
    }
}

impl Example {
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
    window: AnyWindowHandle,
    cx: &Context<Example>,
) -> Sends<T> {
    Sends::new(cx.weak_entity(), window, |ask| ask, take)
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
                active: self
                    .name_of(&self.active)
                    .map(|name| (self.active, name.into())),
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
            connected: true,
            // The app lists the workflows, which are another feature's.
            instead: (self.tab == Tab::Workflows).then(|| {
                div()
                    .p_2()
                    .child("The app lists the workflows here.")
                    .into_any_element()
            }),
            banner: None,
            footer: footer::footer(shown, &asks(Self::answer_footer, self.window, cx), cx)
                .into_any_element(),
        };
        let example = cx.weak_entity();
        let show = move |tab, _: &mut Window, cx: &mut App| {
            let _ = example.update(cx, |example, cx| {
                example.tab = tab;
                cx.notify();
            });
        };
        let sidebar = list::sidebar(self, frame, cx);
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
            cx.set_global(Folded::default());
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
