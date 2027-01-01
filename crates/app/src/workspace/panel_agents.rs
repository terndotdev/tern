//! The tabs agents open in the panel with `tern_panel_open`, other than
//! browser tabs (`preview_agents`). A tab opens in the thread's own panel, and
//! the keys stay where the user has them. A thread that is not on screen stays
//! off it: its tab waits in its panel, and takes in what it shows as the
//! thread comes on screen, as every tab put away does.
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use std::time::{Duration, Instant};

use serde_json::Value;
use tern_connections::servers::ServerThread;
use tern_conversation::side_chat::{self, Blocked};
use tern_core::RpcError;
use tern_core::panel::launcher::{self, Surface, Unavailable};
use tern_core::panel::owners::{Keep as _, Owner};
use tern_core::panel::{PanelTab, ToolTab};
use tern_core::paths;
use tern_devices::DeviceKey;
use tern_devices::mini_player::Source;
use tern_devices_view::mini_player::Apart;
use tern_protocol::preview_automation::{PanelOpened, PanelTarget};
use tern_protocol::project::{
    READ_FILE, ReadFileError, ReadFileFailure, ReadFileInput, ReadFileResult,
};
use tokio::sync::oneshot;

use super::preview_agents::{GONE, NO_THREAD, OTHER_SERVER};
use super::*;
use crate::state::{Slot, TerminalAct, TerminalChange};

#[cfg(test)]
mod tests;

/// A request under way.
enum Doing {
    Done(PanelOpened),
    /// The server reads the file.
    File(Reading),
    /// The server forks the side chat.
    SideChat(oneshot::Receiver<Result<(), String>>),
}

/// A file on its way to the panel.
struct Reading {
    from: ServerKey,
    cwd: String,
    /// Its absolute path, which names its tab.
    path: String,
    line: Option<u32>,
    answer: oneshot::Receiver<Result<ReadFileResult, RpcError>>,
}

/// Shows `panel` in `thread`'s panel and answers a [`PanelOpened`].
pub(super) async fn carry_out(
    this: WeakEntity<Workspace>,
    window: AnyWindowHandle,
    thread: ThreadId,
    panel: PanelTarget,
    timeout_ms: u64,
    cx: &mut AsyncApp,
) -> Result<Value, String> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let doing = window
        .update(cx, |_, window, cx| {
            this.update(cx, |this, cx| {
                this.open_agents_panel(&thread, panel, window, cx)
            })
        })
        .and_then(|started| started)
        .map_err(|_| GONE)??;
    let opened = match doing {
        Doing::Done(opened) => opened,
        Doing::File(reading) => {
            let Reading {
                from,
                cwd,
                path,
                line,
                answer,
            } = reading;
            let read = answer
                .await
                .unwrap_or(Err(RpcError::Interrupted))
                .map_err(|error| unread(&path, &error))?;
            if Instant::now() > deadline {
                // The agent was told so already; nothing opens behind its back.
                return Err("The file took too long to read.".to_owned());
            }
            this.update(cx, |this, cx| {
                this.show_agents_file(&thread, &from, &cwd, path, line, &read, cx)
            })
            .map_err(|_| GONE)??
        }
        Doing::SideChat(opening) => {
            opening
                .await
                .map_err(|_| OTHER_SERVER)?
                .map_err(|why| format!("The side chat did not start: {why}"))?;
            this.update(cx, |this, cx| this.show_agents_side_chat(&thread, cx))
                .map_err(|_| GONE)?
                .ok_or("The side chat was closed as it opened.")?
        }
    };
    serde_json::to_value(opened).map_err(|error| error.to_string())
}

/// What an agent hears when an older server asks for the work board, which
/// tern removed.
const WORK_BOARD_GONE: &str = "There is no work board any more: tern removed it. The sidebar lists the threads, and the Pull Requests and Issues pages, which the user opens from the sidebar's footer, list the project's pull requests and issues with the agent state of the threads on them.";

impl Workspace {
    fn open_agents_panel(
        &mut self,
        thread: &ThreadId,
        panel: PanelTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Doing, String> {
        let row = self
            .shell()
            .threads
            .iter()
            .find(|row| row.id == *thread)
            .cloned()
            .ok_or(NO_THREAD)?;
        let surface = match &panel {
            PanelTarget::File { path, line } => {
                return self.read_agents_file(&row, path, *line).map(Doing::File);
            }
            PanelTarget::SideChat => return self.open_agents_side_chat(&row, cx),
            PanelTarget::Terminal { .. } => Surface::Terminal,
            PanelTarget::MacApp => Surface::MacApp,
            PanelTarget::Explorer => Surface::Tool(ToolTab::Explorer),
            PanelTarget::Search => Surface::Tool(ToolTab::Search),
            PanelTarget::SourceControl => Surface::Tool(ToolTab::SourceControl),
            PanelTarget::Changes => Surface::Tool(ToolTab::Changes),
            PanelTarget::PullRequest => Surface::Tool(ToolTab::PullRequest),
            PanelTarget::Device => Surface::Tool(ToolTab::Device),
            PanelTarget::Docker => Surface::Tool(ToolTab::Docker),
            // An older server may still ask for the board tern removed.
            PanelTarget::WorkBoard => return Err(WORK_BOARD_GONE.to_owned()),
        };
        // Only what the user could open there themselves.
        launcher::offers(&self.place_of(&row), &prefs::get(cx).panel_tools)
            .into_iter()
            .find(|offer| offer.surface == surface)
            .ok_or_else(|| not_offered(surface))?
            .unavailable
            .map_or(Ok(()), |reason| Err(why(reason).to_owned()))?;
        let mut opened = self.agents_panel_opened(thread);
        if let Some(apart) = self.shows_apart(thread, surface) {
            opened.note = Some(stays_apart(surface, apart));
            return Ok(Doing::Done(opened));
        }
        match (surface, panel) {
            (_, PanelTarget::Terminal { terminal_id, fresh }) => {
                let id = self.show_agents_terminal(thread, terminal_id.as_deref(), fresh, cx)?;
                opened.terminal_id = Some(id);
            }
            (Surface::Tool(tool), _) => self.show_agents_tool(thread, tool, window, cx)?,
            _ => {
                #[cfg(target_os = "macos")]
                self.on_agents_panel(thread, cx, |this, slot, cx| {
                    this.place_mac_app(slot, cx);
                });
            }
        }
        cx.notify();
        Ok(Doing::Done(opened))
    }

    /// Where the user has `surface`, a screen, apart from `thread`'s panel.
    /// It stays there whatever an agent asks for. `None` for one the panel
    /// shows, and where the panel has another device to show.
    fn shows_apart(&self, thread: &ThreadId, surface: Surface) -> Option<Apart> {
        let key = ServerThread::new(self.servers().active_key()?.clone(), thread.clone());
        let card = self.floating.players.get(&key).map(|card| &card.source);
        let panel = self.panels.of(&Owner::Thread(thread.clone()));
        let (tab, source) = match surface {
            Surface::MacApp => (PanelTab::MacApp, Source::MacApp),
            Surface::Tool(ToolTab::Device) => {
                let device = match card {
                    Some(Source::Device(device)) => device,
                    // The window has what the thread on screen shows.
                    _ if self.is_on_screen(thread) => self.floating.window_device()?,
                    _ => return None,
                };
                let none = own_panel::Panel::new();
                let own = self.agents_device(&key, panel.unwrap_or(&none));
                if own.is_some_and(|own| own != *device) {
                    return None;
                }
                (device.tab(), Source::Device(device.clone()))
            }
            Surface::Tool(_) | Surface::Browser | Surface::Terminal | Surface::Subagent => {
                return None;
            }
        };
        if card == Some(&source) {
            // The card hides while the panel shows the same screen.
            let in_panel = panel.is_some_and(|panel| panel.tabs.is_active(&tab));
            (!in_panel).then_some(Apart::Card)
        } else {
            self.in_window(&source).then_some(Apart::Window)
        }
    }

    /// Runs `change`, by an agent, on the panel of `thread` as
    /// [`Self::on_panel_of`] does. A tab the panel keeps for the device on the
    /// card goes first. It is there for when the user brings the panel back,
    /// and would come forward, off the card, as a tab beside it closes.
    pub(super) fn on_agents_panel(
        &mut self,
        thread: &ThreadId,
        cx: &mut Context<Self>,
        change: impl FnOnce(&mut Self, Slot, &mut Context<Self>),
    ) {
        self.on_panel_of(Owner::Thread(thread.clone()), cx, |this, slot, cx| {
            let kept = this.panel_at(slot).and_then(|panel| {
                let tab = panel.device_tabs.kept().map(DeviceKey::tab)?;
                (!panel.tabs.is_active(&tab)).then_some(tab)
            });
            if let Some(tab) = kept {
                let floats = this.floats_on(thread, &tab);
                if let Some(panel) = this.panel_at_mut(slot) {
                    panel.device_tabs.stop_keeping();
                    if floats {
                        panel.tabs.close(&tab);
                    }
                }
            }
            change(this, slot, cx);
        });
    }

    /// Whether the device of `tab` is on the card of the active server's
    /// `thread`.
    fn floats_on(&self, thread: &ThreadId, tab: &PanelTab) -> bool {
        let device = DeviceKey::of_tab(tab).map(Source::Device);
        let server = self.servers().active_key().cloned();
        server.zip(device).is_some_and(|(server, device)| {
            let thread = ServerThread::new(server, thread.clone());
            self.floating.players.floats(&thread, &device)
        })
    }

    fn is_on_screen(&self, thread: &ThreadId) -> bool {
        matches!(self.panels.on_screen(), Owner::Thread(shown) if shown == thread)
    }

    /// What is said of a tab opened in `thread`'s panel.
    fn agents_panel_opened(&self, thread: &ThreadId) -> PanelOpened {
        PanelOpened {
            // Settings and the pages take the conversation's and the panel's place.
            visible: self.is_on_screen(thread) && self.settings.is_none() && !self.page_shows(),
            ..PanelOpened::default()
        }
    }

    fn show_agents_tool(
        &mut self,
        thread: &ThreadId,
        tool: ToolTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let on_screen = self.is_on_screen(thread);
        self.on_agents_panel(thread, cx, |this, slot, cx| match tool {
            ToolTab::Changes if on_screen => this.open_changes(None, cx),
            ToolTab::Changes => this.place_changes(slot, cx),
            ToolTab::PullRequest if on_screen => this.open_pull_request(window, cx),
            ToolTab::PullRequest => this.place_pull_request(slot, window, cx),
            ToolTab::SourceControl if on_screen => this.open_source_control(cx),
            ToolTab::Device => {
                if let Some(server) = this.servers().active_key().cloned() {
                    let thread = ServerThread::new(server, thread.clone());
                    this.show_agents_device(slot, &thread, cx);
                }
            }
            ToolTab::SourceControl => {
                this.open_tab(slot, PanelTab::Tool(tool), cx);
            }
            ToolTab::Docker => this.place_docker(slot, cx),
            ToolTab::Explorer => {
                this.place_files_tab(slot, window, cx);
            }
            ToolTab::Search => {
                this.place_project_search(slot, window, cx);
            }
        });
        if on_screen {
            match tool {
                ToolTab::Docker => self.sync_docker(cx),
                ToolTab::Explorer => self.sync_files_tabs(cx),
                ToolTab::Search => self.sync_project_search(cx),
                _ => {}
            }
        }
        Ok(())
    }

    /// Shows a terminal of `thread` in its panel. A new one starts its shell
    /// as it is first drawn.
    fn show_agents_terminal(
        &mut self,
        thread: &ThreadId,
        asked: Option<&str>,
        fresh: bool,
        cx: &mut Context<Self>,
    ) -> Result<String, String> {
        // The one that shows in the panel stays when none is named.
        let panel = self.panels.of(&Owner::Thread(thread.clone()));
        let shows = match panel.and_then(|panel| panel.tabs.active()) {
            Some(PanelTab::Terminal(id)) if !fresh => Some(id.clone()),
            _ => None,
        };
        let wanted = asked.map(str::to_owned).or(shows);
        let on_screen = self.is_on_screen(thread);
        let tabs = self.terminals().ok_or(OTHER_SERVER)?.tabs(thread);
        if let Some(wanted) = &wanted
            && !tabs.iter().any(|tab| tab.id == *wanted)
        {
            let have: Vec<&str> = tabs.iter().map(|tab| tab.id.as_str()).collect();
            return Err(match have.as_slice() {
                [] => {
                    "This thread has no terminal yet. Leave terminalId out to start one.".to_owned()
                }
                have => format!(
                    "This thread has no such terminal. It has {}. Leave terminalId out for a new or the current one.",
                    have.join(", ")
                ),
            });
        }
        let act = TerminalChange::Act {
            thread: thread.clone(),
            act: TerminalAct::ToPanel {
                terminal: wanted.clone(),
                fresh,
            },
        };
        self.take(Input::Terminals(act), cx);
        if on_screen {
            self.sync_panel_terminals();
        }
        // The last one there, when none is named.
        let last = || self.terminals()?.panel(thread).last().cloned();
        let id = wanted.or_else(last).ok_or(OTHER_SERVER)?;
        let tab = PanelTab::Terminal(id.clone());
        self.on_agents_panel(thread, cx, |this, slot, cx| {
            this.open_tab(slot, tab, cx);
        });
        Ok(id)
    }

    /// Asks the server for the file at `path` in the thread's folder. The
    /// server checked the path; this checks it again, since the app reads
    /// files elsewhere too, for links the user clicks.
    fn read_agents_file(
        &self,
        row: &ThreadShell,
        path: &str,
        line: Option<u32>,
    ) -> Result<Reading, String> {
        let cwd = tern_core::menus::thread_folder(row, &self.shell().projects)
            .ok_or_else(|| why(Unavailable::NoProject).to_owned())?
            .to_owned();
        let absolute = paths::join(&cwd, path);
        if paths::is_absolute(path)
            || path.split('/').any(|part| part == "..")
            || !paths::is_inside(&absolute, &cwd)
        {
            return Err(outside(path));
        }
        let (Some(backend), Some(from)) = (self.backend(), self.servers().active_key()) else {
            return Err(OTHER_SERVER.to_owned());
        };
        let input = ReadFileInput {
            cwd: cwd.clone(),
            relative_path: absolute.clone(),
        };
        Ok(Reading {
            from: from.clone(),
            answer: backend.call(READ_FILE, input),
            cwd,
            path: absolute,
            line,
        })
    }

    #[expect(clippy::too_many_arguments, reason = "what a read is made of")]
    fn show_agents_file(
        &mut self,
        thread: &ThreadId,
        from: &ServerKey,
        cwd: &str,
        path: String,
        line: Option<u32>,
        read: &ReadFileResult,
        cx: &mut Context<Self>,
    ) -> Result<PanelOpened, String> {
        if read.read_only {
            // It became a link out of the folder since the server checked.
            return Err(outside(&path));
        }
        if !self.servers().is_active(from) {
            return Err(OTHER_SERVER.to_owned());
        }
        let mut shown = false;
        self.on_agents_panel(thread, cx, |this, slot, cx| {
            let read = (cwd, path.clone(), line, read);
            let file = this.read_file_panel(slot, from, read, cx);
            this.open_file(slot, path, file, cx);
            shown = true;
        });
        cx.notify();
        shown
            .then(|| self.agents_panel_opened(thread))
            .ok_or_else(|| NO_THREAD.to_owned())
    }

    /// Shows the side chat open beside the thread, or forks one.
    fn open_agents_side_chat(
        &mut self,
        row: &ThreadShell,
        cx: &mut Context<Self>,
    ) -> Result<Doing, String> {
        if let Some(opened) = self.show_agents_side_chat(&row.id, cx) {
            return Ok(Doing::Done(opened));
        }
        let server = self.servers().active();
        let forks = server.and_then(state::Server::forks_side_chats);
        if let Some(blocked) = side_chat::blocked(Some(row), forks) {
            return Err(match blocked {
                Blocked::SideChat => "This thread is a side chat itself, so it has none.",
                Blocked::Subagent => "A subagent's thread has no side chat.",
                Blocked::NotReady => "tern is still connecting to the server. Try again shortly.",
                Blocked::Unsupported => "This server does not fork side chats.",
                Blocked::NotStarted => NO_THREAD,
            }
            .to_owned());
        }
        if self.side_chats.is_starting() {
            return Err("Another side chat is starting. Try again once it opened.".to_owned());
        }
        Ok(Doing::SideChat(
            self.start_agents_side_chat(row.id.clone(), cx),
        ))
    }

    /// Brings the side chat open beside `thread` forward, if it has one.
    fn show_agents_side_chat(
        &mut self,
        thread: &ThreadId,
        cx: &mut Context<Self>,
    ) -> Option<PanelOpened> {
        let side = self.side_chats.shown(Some(thread))?.clone();
        let tab = PanelTab::SideChat(side.clone());
        self.on_agents_panel(thread, cx, |this, slot, cx| {
            this.open_tab(slot, tab, cx);
        });
        cx.notify();
        Some(PanelOpened {
            side_chat_thread_id: Some(side),
            ..self.agents_panel_opened(thread)
        })
    }
}

fn outside(path: &str) -> String {
    format!("{path} is not in this thread's folder, and only files from there open in the panel.")
}

/// What the agent hears of a screen the user has apart from the panel.
fn stays_apart(surface: Surface, apart: Apart) -> String {
    let screen = if surface == Surface::MacApp {
        "The Mac app's window"
    } else {
        "The device"
    };
    match apart {
        Apart::Card => format!(
            "{screen} shows over the conversation already, where the user put it, so nothing opened in the panel. Only the user can move it there, with the panel button on it. Asking again changes nothing."
        ),
        Apart::Window => format!(
            "{screen} shows in a window of its own already, where the user put it, so nothing opened in the panel. Only the user can close that window. Asking again changes nothing."
        ),
    }
}

/// Why the server's answer for `path` shows no file, for the agent.
fn unread(path: &str, error: &RpcError) -> String {
    let message = error.to_string();
    let failure = match error {
        RpcError::Failed(value) => ReadFileError::from_server(value, message.clone()).failure,
        _ => None,
    };
    match failure {
        Some(ReadFileFailure::BinaryFile) => {
            format!("{path} is not text, and the file tab shows only text files.")
        }
        Some(ReadFileFailure::PathNotFile) => format!("{path} is not a file."),
        _ => format!("{path} could not be read: {message}"),
    }
}

/// Why the panel does not list `surface` at all.
fn not_offered(surface: Surface) -> String {
    match surface {
        Surface::Tool(tool) => format!(
            "The {} tab is hidden: the user listed it under panelToolsHidden in tern's settings file. Ask them to take it out there.",
            tool.key()
        ),
        Surface::MacApp => "tern shows other apps' windows only on macOS.".to_owned(),
        Surface::Browser | Surface::Terminal | Surface::Subagent => {
            "This tab is not available here.".to_owned()
        }
    }
}

/// Why a tab cannot open for the thread, for its agent.
fn why(reason: Unavailable) -> &'static str {
    match reason {
        Unavailable::NoThread => NO_THREAD,
        Unavailable::NoProject => "This thread has no project folder, which this tab works in.",
        Unavailable::NotGit => {
            "This thread's folder is not a Git repository, so it has no changes to show."
        }
        Unavailable::NoPullRequest => {
            "This thread has no pull request. Link one with link_pull_request first."
        }
        Unavailable::NotThisMac => {
            "This thread's server runs on another machine, whose containers tern cannot show."
        }
        Unavailable::SideChat => "This thread is a side chat, which starts no subagents.",
    }
}
