//! What the sidebar's list shows, which is read as it draws, and what the user asks for
//! there. Its menus are in [`menus`](super::super::menus).

use std::rc::Rc;

use tern_core::shell::Shelves;
use tern_providers_view::{effort, usage::provider_icon};
use tern_sidebar::rows::Row;
use tern_sidebar::{Entry, View, hover_card as facts};
use tern_sidebar_view::hover_card::{AgentModel, ThreadHover, thread_hover_card};
use tern_sidebar_view::list::{Ask, At, Reads, ShownRow, ThreadRow};

use super::*;

/// How large the mark of an agent is on a card.
const AGENT_MARK: f32 = 12.;

impl Workspace {
    /// Lets the list read what it shows. It does so outside every update, as the window
    /// draws it or a menu opens.
    pub(super) fn list_reads(cx: &Context<Self>) -> Reads<ServerKey> {
        #[expect(
            clippy::disallowed_methods,
            reason = "the list reads the window outside every update"
        )]
        let workspace = cx.weak_entity();
        let (hovers, threads, projects) = (workspace.clone(), workspace.clone(), workspace.clone());
        // The workspace outlives its sidebar.
        Reads {
            row: Rc::new(move |at, cx| {
                let row = workspace.update(cx, |this, cx| this.sidebar_row(at, cx));
                row.ok().flatten()
            }),
            hover_card: Rc::new(move |server, thread, cx| {
                let this = hovers.upgrade()?;
                this.read(cx).thread_hover(server, thread, cx)
            }),
            thread_menu: Rc::new(move |server, thread, cx| {
                let this = threads.upgrade()?;
                this.read(cx).thread_menu(server, thread, cx)
            }),
            project_menu: Rc::new(move |server, project, cx| {
                let this = projects.upgrade()?;
                this.read(cx).state.project_menu(server, project)
            }),
        }
    }

    /// What the row of the list at this place shows.
    fn sidebar_row(&mut self, at: usize, cx: &App) -> Option<ShownRow<ServerKey>> {
        let row = self.stage.chrome.sidebar.list.row(at)?.clone();
        let place = |server: &ServerKey| At {
            server: server.clone(),
            origin: server.origin().to_owned().into(),
        };
        Some(match row {
            Row::Server(server) => {
                let status = self.servers().get(&server)?.status();
                ShownRow::Server {
                    name: self.state.server_name(&server).unwrap_or_default().into(),
                    color: status_color(status, cx),
                    at: place(&server),
                }
            }
            Row::ServerNote(server) => {
                let status = self.servers().get(&server)?.status();
                ShownRow::Note(status_text(status, cx))
            }
            Row::FoundHeading => ShownRow::FoundHeading,
            Row::Found { id, lines } => {
                let server = self.stage.chrome.sidebar.list.active()?.clone();
                self.thread_row(place(&server), id, lines, false, false, cx)
            }
            Row::Entry {
                server,
                entry,
                lines,
            } => match entry {
                Entry::Working(id) => self.thread_row(place(&server), id, lines, false, true, cx),
                Entry::Thread { id, grouped } => {
                    self.thread_row(place(&server), id, lines, grouped, false, cx)
                }
                Entry::Heading(heading) => ShownRow::Shelf {
                    at: place(&server),
                    heading,
                },
                Entry::Group(group) => {
                    let followed = self.servers().get(&server);
                    let project = followed.and_then(|followed| {
                        let project = followed.project(&group.project)?;
                        Some(followed.is_no_project(project))
                    });
                    ShownRow::Group {
                        at: place(&server),
                        group,
                        no_project: project.unwrap_or(false),
                        has_menu: project.is_some() && self.servers().is_active(&server),
                    }
                }
            },
        })
    }

    fn thread_row(
        &mut self,
        at: At<ServerKey>,
        thread: ThreadId,
        lines: usize,
        grouped: bool,
        working: bool,
        cx: &App,
    ) -> ShownRow<ServerKey> {
        let server = &at.server;
        let Some(shown) = self.state.sidebar_card(server, &thread, grouped) else {
            return ShownRow::Gone { lines };
        };
        let alert = ServerThread::new(server.clone(), thread.clone()).key();
        let row = ThreadRow {
            agent: provider_icon(shown.driver.as_deref(), AGENT_MARK, cx),
            unseen: notify::unseen(&alert, cx),
            on_screen: self.servers().is_active(server),
            at,
            thread,
            shown,
            lines,
            grouped,
            working,
        };
        ShownRow::Thread(Box::new(row))
    }

    /// The hover card of a thread.
    fn thread_hover(&self, server: &ServerKey, thread: &ThreadId, cx: &App) -> Option<AnyElement> {
        let followed = self.servers().get(server)?;
        let mut threads = followed.shell().threads.iter();
        let thread = threads.find(|row| row.id == *thread)?;
        let project = followed.project(&thread.project_id);
        let providers = followed
            .config()
            .map_or(&[][..], |config| config.providers.as_slice());
        let provider = facts::provider(thread, providers);
        let agent = provider.and_then(|provider| {
            let driver = provider.driver.as_deref()?;
            let slug = thread
                .model_selection
                .0
                .get("model")
                .and_then(|model| model.as_str())
                .unwrap_or_default();
            let model = provider.models.iter().find(|model| model.slug == slug);
            let name = model.map_or_else(
                || slug.to_owned(),
                |model| models::short_name(&model.name, model.short_name.as_deref(), Some(driver)),
            );
            let options = model
                .and_then(|model| model.capabilities.as_ref())
                .map_or(&[][..], |capabilities| {
                    capabilities.option_descriptors.as_slice()
                });
            let effort = effort::chosen(&thread.model_selection, options, text::locale(cx));
            let instance = provider
                .display_name
                .as_ref()
                .filter(|_| facts::names_instance(provider, providers))
                .cloned();
            Some(AgentModel {
                mark: provider_icon(Some(driver), AGENT_MARK, cx),
                model: name,
                instance,
                effort,
            })
        });
        let hover = ThreadHover {
            thread,
            project,
            no_project: project.is_some_and(|project| followed.is_no_project(project)),
            machine: self.state.server_name(server),
            checkout: self.state.checkout_on(server, thread),
            agent,
            handed_off_from: facts::handed_off_from(thread, providers),
            terminals: followed.terminals().running(&thread.id),
        };
        Some(thread_hover_card(hover, cx).into_any_element())
    }

    pub(super) fn list_asks(&self, cx: &Context<Self>) -> Sends<Ask<ServerKey>> {
        self.sending(|ask| ask, Self::answer_list, cx)
    }

    fn answer_list(&mut self, ask: Ask<ServerKey>, window: &mut Window, cx: &mut Context<Self>) {
        match ask {
            Ask::AddProject => self.pick_project(window, cx),
            Ask::NewThread => self.new_thread_here(cx),
            Ask::NewThreadIn { server, project } => {
                self.new_thread_on(ServerProject::new(server, project), cx)
            }
            Ask::ToggleShelf(shelf) => self.change_sidebar(SidebarChange::ToggleShelf(shelf), cx),
            Ask::ToggleGroup(key) => prefs::toggle_group(&key, cx),
            Ask::OpenServer(server) => self.switch_server(server, |_, _| {}, cx),
            Ask::RemoveServer { server, name } => self.ask_remove_server(server, name, window, cx),
            Ask::Open {
                server,
                thread,
                modifiers,
            } => {
                if self.servers().is_active(&server) {
                    self.click_thread(thread, modifiers, window, cx);
                } else {
                    self.select_on(ServerThread::new(server, thread), cx);
                }
            }
            Ask::Rest(thread) => {
                self.ask_folder_branch(&thread, cx);
                cx.notify();
            }
            Ask::Reorder {
                server,
                group,
                thread,
                beside,
                after,
            } => self.reorder_thread(&server, &group, &thread, &beside, after, cx),
            Ask::OfMenu(ask) => self.answer_menu(ask, window, cx),
        }
    }

    /// Puts `thread` before `beside` in their group, or after it.
    fn reorder_thread(
        &mut self,
        server: &ServerKey,
        group: &str,
        thread: &ThreadId,
        beside: &ThreadId,
        after: bool,
        cx: &mut App,
    ) {
        let Some(followed) = self.servers().get(server) else {
            return;
        };
        let mut settings = prefs::get(cx).sidebar;
        // The group as it is now. A refresh during the drag may have moved either
        // thread to another group or a shelf.
        let listing = followed.shell().sidebar(&View {
            origin: server.origin(),
            settings: &settings,
            query: "",
            shelves: Shelves::default(),
            collapsed: &Default::default(),
            now: Timestamp::now(),
        });
        if settings.move_thread(server.origin(), &listing, group, thread, beside, after) {
            tern_sidebar_view::prefs::update_sidebar(cx, |sidebar| *sidebar = settings);
        }
    }
}
