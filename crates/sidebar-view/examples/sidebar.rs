//! The sidebar on fake servers' threads, without a server:
//! `cargo run -p tern-sidebar-view --example sidebar`. The first server has
//! threads in every state a card shows, and the second cannot be reached.
//!
//! The search narrows the list, the groups and shelves fold, and a click
//! opens a thread, or with Command or Control picks it with others. The other
//! buttons and the menus only say in the footer what the app would do. The
//! shortcuts, the message search and the app's own footer are not here.

use std::collections::BTreeSet;
use std::rc::Rc;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::*;
use jiff::Timestamp;
use tern_core::Shell;
use tern_core::shell::Shelves;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::shell::{ProjectShell, ThreadShell};
use tern_sidebar::SidebarSettings;
use tern_sidebar::hover_card::Checkout;
use tern_sidebar::rows::{Key, Listed};
use tern_sidebar_view::card::card_lines;
use tern_sidebar_view::hover_card::branch_label;
use tern_sidebar_view::list::{self, Frame, Host, HoverFacts, Menu, SidebarList};
use tern_ui::text;

/// The servers by their places in [`Example::servers`].
type Server = usize;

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
    settings: SidebarSettings,
    open: Option<ThreadId>,
    picked: Vec<ThreadId>,
    /// What the last click would do in the app.
    said: SharedString,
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
            settings: SidebarSettings::default(),
            open: Some(ThreadId("approval".into())),
            picked: Vec::new(),
            said: "Click something.".into(),
        }
    }

    fn say(&mut self, said: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.said = said.into();
        cx.notify();
    }

    /// A menu of one item, which says that it was picked.
    fn menu(item: String, cx: &Context<Self>) -> Menu {
        let example = cx.weak_entity();
        Rc::new(move |menu, _, _| {
            let (item, example) = (item.clone(), example.clone());
            menu.item(PopupMenuItem::new(item.clone()).on_click(move |_, _, cx| {
                // The example outlives its menus.
                let _ = example.update(cx, |this, cx| this.say(item.clone(), cx));
            }))
        })
    }

    /// Works the rows out again when what they depend on changed.
    fn sync(&mut self, cx: &App) {
        let now = Timestamp::now();
        let key = Key {
            epoch: 0,
            active: Some(self.active),
            query: self.search.read(cx).value().to_string(),
            shelves: self.shelves,
            settings: self.settings.clone(),
            collapsed: cx.global::<Folded>().0.clone(),
            found: Vec::new(),
            minute: now.as_second() / 60,
        };
        if self.list.is_of(&key) {
            return;
        }
        let places = [0, 1];
        let servers: Vec<_> = places
            .iter()
            .zip(&self.servers)
            .map(|(place, server)| Listed {
                server: place,
                shell: &server.shell,
                connected: server.connected,
            })
            .collect();
        let rows = key.rows(&servers, now, |server, thread, grouped| {
            let branch = branch_label(thread, self.checkout_of(server, thread), cx);
            card_lines(&key.settings, thread, branch.is_some(), grouped)
        });
        self.list.show(key, rows);
    }
}

impl Host for Example {
    type Server = Server;

    fn origin(server: &Server) -> &str {
        ["this-computer", "studio"][*server]
    }

    fn sidebar_list(&self) -> &SidebarList<Server> {
        &self.list
    }

    fn search_input(&self) -> &Entity<InputState> {
        &self.search
    }

    fn open_shelves(&mut self) -> &mut Shelves {
        &mut self.shelves
    }

    fn shell_of(&self, server: &Server) -> Option<&Shell> {
        self.servers.get(*server).map(|server| &server.shell)
    }

    fn is_active(&self, server: &Server) -> bool {
        self.active == *server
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

    fn is_selected(&self, thread: &ThreadId) -> bool {
        if self.picked.is_empty() {
            self.open.as_ref() == Some(thread)
        } else {
            self.picked.contains(thread)
        }
    }

    fn pressure_of(&self, thread: &ThreadId) -> Option<SharedString> {
        (thread.0 == "working").then(|| "Codex (2.1 GB, 180%)".into())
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

    fn menu_of_thread(&self, thread: &ThreadShell, cx: &Context<Self>) -> Menu {
        Self::menu(format!("Rename “{}”", thread.title), cx)
    }

    fn menu_of_project(&self, _: &Server, project: &ProjectShell, cx: &Context<Self>) -> Menu {
        Self::menu(format!("Rename “{}”", project.title), cx)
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
            match self.picked.iter().position(|picked| picked == thread) {
                Some(place) => drop(self.picked.remove(place)),
                None => self.picked.push(thread.clone()),
            }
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

impl Render for Example {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync(cx);
        let frame = Frame {
            width: window.viewport_size().width,
            focus: self.focus.clone(),
            key_context: "Sidebar",
            connected: true,
            banner: None,
            footer: div()
                .p_3()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(self.said.clone())
                .into_any_element(),
        };
        list::sidebar(self, frame, cx)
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
