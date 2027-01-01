//! What agents do in the browser tabs (`tern_preview::automation`). The server
//! of the window's threads asks; the tab of the thread's own panel does it, in
//! front of the user when that thread is on screen. A thread that is not stays
//! off it: its tab opens in its panel, and shows once the user goes there.

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tern_core::Unique;
use tern_core::panel::{PanelTab, owners::Owner};
use tern_preview::automation::{self, Ask};
use tern_preview::page::Theme;
use tern_preview_view::panel::{AgentUse, PreviewPanel};
use tern_preview_view::render::render;
use tern_protocol::attachments::CreateAssetUrlInput;
use tern_protocol::preview_automation::{
    ColorScheme, Operation, Readiness, Request, Size, Status, Tab,
};

use super::*;
use crate::state::{AgentRefusal, BrowserChange, BrowserPage, BrowserUse, TabChange};

pub(super) const OTHER_SERVER: &str = "tern's window is on another server now, so this thread has no panel there. Ask the user to open the thread in tern.";
pub(super) const NO_THREAD: &str = "tern's window does not list this thread, so it has no panel to open a tab in. Ask the user to open the thread in tern.";
pub(super) const GONE: &str = "tern's window closed before this finished.";
const PAIRED_AGAIN: &str = "tern was connected to this thread's server anew before it could do this, so nothing was done. Try again.";
const TOO_LATE: &str = "The time for this was up before tern's window was free to do it, so nothing was done. Try again.";
const NO_TAB: &str = "This thread has no browser tab open. Open one with preview_open.";
const A_WINDOW: &str = "A page opened this window and may be waiting for it, so it goes only where its own page leads, and no script of yours runs in it. Read it with preview_snapshot and use preview_act in it, or go on in the tab it came from.";
const UNSUPPORTED: &str =
    "This platform has no web view tern can show, so there is no preview browser here.";

/// What a request came to, before the tab's state is read for the answer.
enum Done {
    /// The tab's state says it all.
    Seen,
    /// What is selected now, beside the state.
    Selected(Vec<String>),
    /// The page as it was read, to name the tab in.
    Page(Value),
    /// The whole answer.
    Value(Value),
}

type Doing = Task<Result<Done, String>>;

/// Keep the browser through the final status read, including when another
/// request for the same tab finishes first.
type Started = (Option<BrowserPage>, Doing, Option<AgentUse>);

/// What an agent asked for, until something begins that can be answered.
struct Asked {
    by: Asker,
    on: Subject,
    operation: Operation,
}

/// Who hears what came of a request.
struct Asker {
    /// The server that asked. It gets the answer wherever the window is by then.
    server: ServerId,
    backend: Backend,
    /// What the server calls the request.
    request: String,
}

/// What a request is about.
struct Subject {
    thread: ThreadId,
    /// The tab it names, or none for the one the agent works in.
    tab: Option<String>,
    /// When the agent is told that it took too long. It counts from when the request came,
    /// also where the window took it in only later.
    deadline: Instant,
    served: Served,
}

/// Where the server of a request serves the file that it opens.
enum Served {
    /// It was not asked. It is only where the file is on another computer.
    Unasked,
    /// It serves no such files.
    Nowhere,
    At {
        /// On the server's computer.
        path: String,
        url: String,
    },
}

impl Workspace {
    /// Has the window do what an agent of `server` asks, which `came` then.
    pub(super) fn receive_preview_request(
        &mut self,
        server: ServerId,
        request: Request,
        came: Instant,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = self.runs.backend(server).cloned() else {
            return;
        };
        let Request {
            request_id,
            thread_id,
            tab_id,
            operation,
            timeout_ms,
        } = request;
        let asked = Asked {
            by: Asker {
                server,
                backend,
                request: request_id,
            },
            on: Subject {
                thread: thread_id,
                tab: tab_id,
                deadline: came + Duration::from_millis(timeout_ms),
                served: Served::Unasked,
            },
            operation,
        };
        self.begin_in_turn(asked, cx);
    }

    /// Has `asked` begin once the update is over, after those that came before it. It
    /// needs the window, which is under update while an event is taken in.
    fn begin_in_turn(&self, asked: Asked, cx: &mut Context<Self>) {
        self.sending(|asked| asked, Self::begin_request, cx)
            .send(asked, cx);
    }

    /// Begins what `asked` says, or goes on with it now that the server said where its file
    /// is. Whatever was waited for until now, the server, the time and the tab are looked at
    /// here again, right before something is done.
    fn begin_request(&mut self, asked: Asked, window: &mut Window, cx: &mut Context<Self>) {
        let Asked { by, on, operation } = asked;
        let now = cx.background_executor().now();
        if let Some(refusal) = self.state.refuses_agent(by.server, on.deadline, now) {
            return by.answer(Err(why(refusal)), cx);
        }
        let operation = match operation {
            // The panel's other tabs need no web view.
            Operation::OpenPanel { panel } => {
                let doing = self.open_agents_panel(&on.thread, panel, window, cx);
                return cx
                    .spawn(async move |this, cx| {
                        let outcome = match doing {
                            Ok(doing) => {
                                panel_agents::finish(&this, &on.thread, doing, on.deadline, cx)
                                    .await
                            }
                            Err(why) => Err(why),
                        };
                        by.respond(outcome).await;
                    })
                    .detach();
            }
            operation => operation,
        };
        if !tern_preview_view::host::SUPPORTED && operation != Operation::Status {
            return by.answer(Err(UNSUPPORTED.to_owned()), cx);
        }
        if matches!(on.served, Served::Unasked)
            && let Some(path) = self.file_elsewhere(&operation)
        {
            return self.ask_where_served(Asked { by, on, operation }, path, cx);
        }
        let started = match self.start_preview_request(&on, operation, window, cx) {
            Ok(started) => started,
            Err(why) => return by.answer(Err(why), cx),
        };
        cx.spawn(async move |this, cx| {
            let outcome = finish(&this, &on.thread, started, cx).await;
            by.respond(outcome).await;
        })
        .detach();
    }

    /// The file that `operation` opens, by its path on the computer of the server on
    /// screen, where that is another one.
    fn file_elsewhere(&self, operation: &Operation) -> Option<String> {
        let (Operation::Open {
            address: Some(address),
            ..
        }
        | Operation::Navigate { address, .. }) = operation
        else {
            return None;
        };
        let place = tern_preview::address::Place {
            folder: None,
            this_mac: self.on_this_mac(),
        };
        automation::file_elsewhere(address, place)
    }

    /// Asks the server where it serves the file at `path` that `asked` opens, and goes on
    /// with that once it said.
    fn ask_where_served(&self, asked: Asked, path: String, cx: &mut Context<Self>) {
        let Asked {
            by,
            mut on,
            operation,
        } = asked;
        let door = self.door.clone();
        cx.spawn(async move |this, cx| {
            on.served = match where_served(&by.backend, &on, &path, cx).await {
                Ok(Some(url)) => Served::At { path, url },
                Ok(None) => Served::Nowhere,
                Err(why) => return by.respond(Err(why)).await,
            };
            let (backend, request) = (by.backend.clone(), by.request.clone());
            let asked = Asked { by, on, operation };
            let begins = door.enter(&this, cx, |this, cx| this.begin_in_turn(asked, cx));
            if begins.await.is_none() {
                automation::respond(&backend, request, Err(GONE.to_owned())).await;
            }
        })
        .detach();
    }

    /// What draws `page` of `thread`, while it is open.
    fn thread_preview(
        &self,
        thread: &ThreadId,
        page: BrowserPage,
        cx: &App,
    ) -> Option<Entity<PreviewPanel>> {
        let slot = self.state.panel_of(&Owner::Thread(thread.clone()))?.slot();
        let tab = self.preview(slot, &PanelTab::Preview(page.tab))?;
        let Some(window) = page.window else {
            return Some(tab);
        };
        let mut windows = tab.read(cx).popups();
        let (_, window) = windows.find(|(number, _)| *number == window)?;
        Some(window.clone())
    }

    /// Starts `operation` on what the request is about. Answers the page it is on, and
    /// the work, which answers something only for a snapshot.
    fn start_preview_request(
        &mut self,
        on: &Subject,
        operation: Operation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Started, String> {
        let Subject {
            thread,
            tab,
            deadline,
            served,
        } = on;
        let (name, deadline) = (tab.as_deref(), *deadline);
        let served = match served {
            Served::At { path, url } => Some((path.as_str(), url.as_str())),
            Served::Unasked | Served::Nowhere => None,
        };
        // A page may have opened or closed a window since.
        self.note_browser_windows(cx);
        let page_for = |this: &Self, wanted| {
            let page = this.state.browser_page_for(thread, name, wanted);
            page.map_err(why)
        };
        let served_at = served.map(|(_, url)| url);
        let done = || Task::ready(Ok(Done::Seen));
        let (address, readiness, page) = match operation {
            Operation::Status => {
                let found = self.state.browser_page(thread, name).map_err(why)?;
                let activity = found
                    .and_then(|page| self.thread_preview(thread, page, cx))
                    .map(|panel| panel.update(cx, |panel, cx| panel.agent_use(window, cx)));
                return Ok((found, done(), activity));
            }
            Operation::Render {
                html,
                width,
                color_scheme,
            } => {
                let dark = match color_scheme {
                    ColorScheme::Dark => true,
                    ColorScheme::Light => false,
                    ColorScheme::System => cx.theme().is_dark(),
                };
                let theme = Theme {
                    dark,
                    variables: tern_ui::theme::page_variables(dark, cx),
                };
                let drawn = render(&html, width, &theme, deadline, window, cx);
                let doing = cx.background_spawn(async move {
                    serde_json::to_value(drawn.await?)
                        .map(Done::Value)
                        .map_err(|error| error.to_string())
                });
                return Ok((None, doing, None));
            }
            Operation::Open {
                address,
                show,
                reuse,
            } => {
                let found = self.state.browser_page(thread, name).map_err(why)?;
                // Nothing opens for an address that will not.
                let address = address
                    .map(|address| self.reachable(thread, &address, served_at))
                    .transpose()?;
                // A window keeps the page that opened it, so a page asked for
                // goes in the tab.
                let kept = found.filter(|_| reuse).map(|page| page.tab);
                let page = self.open_agents_preview(thread, kept, show, window, cx)?;
                (address, Readiness::Load, page)
            }
            Operation::Navigate { address, readiness } => {
                let page = page_for(self, BrowserUse::Lead)?;
                let address = self.reachable(thread, &address, served_at)?;
                self.note_agents_page(thread, page, cx);
                (Some(address), readiness, page)
            }
            Operation::Close => {
                let page = page_for(self, BrowserUse::Act)?;
                if let Some(popup) = page.window {
                    let opener = self
                        .thread_preview(thread, BrowserPage::of_tab(page.tab), cx)
                        .ok_or(NO_TAB)?;
                    opener.update(cx, |opener, cx| opener.close_popup(popup, cx));
                } else {
                    self.on_panel_of(Owner::Thread(thread.clone()), cx, |this, slot, cx| {
                        let closed = TabChange::Close(PanelTab::Preview(page.tab));
                        this.change_tabs(slot, closed, cx);
                    });
                }
                cx.notify();
                return Ok((None, done(), None));
            }
            operation => {
                let wanted = match operation {
                    // A script could type a password there, or lead it elsewhere.
                    Operation::Evaluate { .. } => BrowserUse::Lead,
                    _ => BrowserUse::Act,
                };
                let page = page_for(self, wanted)?;
                self.note_agents_page(thread, page, cx);
                let panel = self.thread_preview(thread, page, cx).ok_or(NO_TAB)?;
                let (doing, activity) = panel.update(cx, |panel, cx| {
                    let activity = panel.agent_use(window, cx);
                    (in_tab(panel, operation, deadline, cx), activity)
                });
                return Ok((Some(page), doing, Some(activity)));
            }
        };
        let panel = self.thread_preview(thread, page, cx).ok_or(NO_TAB)?;
        let backend = self.backend().cloned();
        let (loaded, activity) = panel.update(cx, |panel, cx| {
            if let Some((path, url)) = served {
                let input = CreateAssetUrlInput::workspace_file(thread.as_str(), path);
                panel.set_served(path, url, backend.map(|backend| (backend, input)));
            }
            let load = panel.agent_navigate(address, readiness, deadline, window, cx);
            (load, panel.agent_use(window, cx))
        });
        let doing = cx.background_spawn(async move { loaded.await.map(|()| Done::Seen) });
        Ok((Some(page), doing, Some(activity)))
    }

    /// What `address` opens here, for `thread` of the server on screen. A
    /// file is read inside that thread's folder, which need not be the one
    /// on screen, or comes from where the server `served` it.
    fn reachable(
        &self,
        thread: &ThreadId,
        address: &tern_protocol::preview_automation::Address,
        served: Option<&str>,
    ) -> Result<tern_preview::address::Target, String> {
        let surroundings = self.preview_surroundings();
        let folder = self
            .shell()
            .threads
            .iter()
            .find(|shell| shell.id == *thread)
            .and_then(|shell| tern_core::menus::thread_folder(shell, &self.shell().projects))
            .map(std::path::Path::new);
        let reach = automation::Reach {
            server_host: surroundings.server_host.as_deref(),
            place: tern_preview::address::Place {
                folder,
                this_mac: surroundings.this_mac,
            },
            served,
        };
        automation::target(address, reach)
    }

    /// Has the agent of `thread` work in `page` from now on.
    fn note_agents_page(&mut self, thread: &ThreadId, page: BrowserPage, cx: &mut Context<Self>) {
        let panel = self.state.panel_of(&Owner::Thread(thread.clone()));
        if let Some(slot) = panel.map(state::Panel::slot) {
            let worked = TabChange::Browser(BrowserChange::Worked(page));
            self.change_tabs(slot, worked, cx);
        }
    }

    /// Opens a browser tab in `thread`'s panel, or brings `kept` back, and shows
    /// it there when `show` says so. The keys stay where the user has them.
    fn open_agents_preview(
        &mut self,
        thread: &ThreadId,
        kept: Option<Unique>,
        show: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<BrowserPage, String> {
        let mut opened = None;
        self.on_agents_panel(thread, cx, |this, slot, cx| {
            let open = BrowserChange::OpenForAgent {
                kept,
                chosen: tern_preview_view::settings::chosen(cx),
                in_front: show,
            };
            this.open_browser(slot, open, window, cx);
            // It works in the one that this opened.
            opened = this.state.browser_page(thread, None).ok().flatten();
        });
        opened.ok_or_else(|| NO_THREAD.to_owned())
    }

    /// What `thread`'s tabs are now, about the one with `page`.
    fn preview_status(
        &mut self,
        thread: &ThreadId,
        page: Option<BrowserPage>,
        cx: &mut Context<Self>,
    ) -> Status {
        let mut status = Status {
            available: tern_preview_view::host::SUPPORTED,
            ..Status::default()
        };
        self.note_browser_windows(cx);
        let Some(panel) = self.state.panel_of(&Owner::Thread(thread.clone())) else {
            return status;
        };
        for open in panel.browser_pages() {
            let Some(preview) = self.thread_preview(thread, open, cx) else {
                continue;
            };
            let state = preview.read(cx).state();
            let tab_id = open.name();
            status.tabs.push(Tab {
                tab_id: tab_id.clone(),
                url: state.url.clone(),
                title: state.title.clone(),
                visible: state.visible,
                opened_by: open.window.map(|_| BrowserPage::of_tab(open.tab).name()),
            });
            if Some(open) == page {
                status.tab_id = Some(tab_id);
                status.visible = state.visible;
                status.url = state.url;
                status.title = state.title;
                status.loading = state.loading;
                status.load_error = state.load_error;
                status.viewport_setting = state.viewport;
                status.color_scheme = state.color_scheme;
                status.dialog = state.dialog;
            }
        }
        status
    }
}

/// Why an agent cannot do what it asks of the browser tabs, for the agent.
fn why(refusal: AgentRefusal) -> String {
    match refusal {
        AgentRefusal::OtherServer => OTHER_SERVER.to_owned(),
        AgentRefusal::NewConnection => PAIRED_AGAIN.to_owned(),
        AgentRefusal::TooLate => TOO_LATE.to_owned(),
        AgentRefusal::NoTab => NO_TAB.to_owned(),
        AgentRefusal::NoSuchTab(name) => {
            format!("This thread has no browser tab {name}. Call preview_status to see its tabs.")
        }
        AgentRefusal::InWindow => A_WINDOW.to_owned(),
    }
}

/// Starts what an agent does in a tab that is open.
fn in_tab(
    panel: &mut PreviewPanel,
    operation: Operation,
    deadline: Instant,
    cx: &mut Context<PreviewPanel>,
) -> Doing {
    let done = match operation {
        Operation::Snapshot { picture } => {
            let page = panel.agent_snapshot(picture, deadline, cx);
            return cx.background_spawn(async move {
                serde_json::to_value(page.await?)
                    .map(Done::Page)
                    .map_err(|error| error.to_string())
            });
        }
        Operation::WaitFor {
            locator,
            text,
            url_includes,
        } => {
            let wanted = Ask::Matches {
                locator,
                text,
                url_includes,
            };
            panel.agent_wait(wanted, deadline, cx)
        }
        Operation::Resize { viewport } => match viewport.check() {
            Some(why) => Task::ready(Err(why)),
            None => panel.agent_resize(viewport, deadline, cx),
        },
        Operation::SetColorScheme { color_scheme } => {
            panel.agent_set_color_scheme(color_scheme, deadline, cx)
        }
        Operation::Act { action } => {
            let acted = panel.agent_act(action, deadline, cx);
            return cx.background_spawn(async move {
                Ok(acted.await?.map_or(Done::Seen, Done::Selected))
            });
        }
        Operation::Evaluate {
            expression,
            await_promise,
        } => {
            let value = panel.agent_evaluate(expression, await_promise, deadline, cx);
            return cx.background_spawn(async move {
                Ok(Done::Value(json!({ "value": value.await? })))
            });
        }
        Operation::Dialog { accept, text } => Task::ready(
            panel
                .answer_dialog(accept, text, cx)
                .then_some(())
                .ok_or_else(|| "The page has no dialog open.".to_owned()),
        ),
        // The workspace does these itself.
        Operation::Status
        | Operation::Render { .. }
        | Operation::Open { .. }
        | Operation::Navigate { .. }
        | Operation::OpenPanel { .. }
        | Operation::Close => Task::ready(Ok(())),
    };
    cx.background_spawn(async move { done.await.map(|()| Done::Seen) })
}

impl Asker {
    /// Tells the server what came of what it asked.
    fn respond(self, outcome: Result<Value, String>) -> impl Future<Output = ()> {
        automation::respond(&self.backend, self.request, outcome)
    }

    fn answer(self, outcome: Result<Value, String>, cx: &App) {
        cx.background_spawn(self.respond(outcome)).detach();
    }
}

/// Asks the server behind `backend` where it serves the file at `path` on its own
/// computer. Nothing when it serves no files.
async fn where_served(
    backend: &Backend,
    on: &Subject,
    path: &str,
    cx: &AsyncApp,
) -> Result<Option<String>, String> {
    let asset = CreateAssetUrlInput::workspace_file(on.thread.as_str(), path);
    let answer = backend.asset_url(asset);
    let executor = cx.background_executor();
    let left = on.deadline.saturating_duration_since(executor.now());
    tokio::select! {
        answer = answer => automation::served(path, answer.map_err(|_| GONE)?),
        () = executor.timer(left) => Err(format!(
            "This thread's server did not say in time where it serves {path}. Try again."
        )),
    }
}

/// Waits for what was `started` for an agent of `thread` and answers what the
/// tabs are then, or the page it read.
async fn finish(
    this: &WeakEntity<Workspace>,
    thread: &ThreadId,
    (page, doing, _activity): Started,
    cx: &mut AsyncApp,
) -> Result<Value, String> {
    let selected = match doing.await? {
        Done::Seen => None,
        Done::Selected(selected) => Some(selected),
        Done::Value(value) => return Ok(value),
        Done::Page(mut read) => {
            read["tabId"] = page.map(BrowserPage::name).into();
            return Ok(read);
        }
    };
    let (page, size) = this
        .update(cx, |this, cx| {
            this.note_browser_windows(cx);
            // A close leaves the thread on another of its tabs.
            let page = page.or_else(|| this.state.browser_page(thread, None).ok().flatten());
            let panel = page.and_then(|page| this.thread_preview(thread, page, cx));
            let size = panel.map(|panel| panel.update(cx, |panel, cx| panel.agent_size(cx)));
            (page, size)
        })
        .map_err(|_| GONE)?;
    let size = match size {
        Some(size) => size.await,
        None => None,
    };
    let mut status = this
        .update(cx, |this, cx| this.preview_status(thread, page, cx))
        .map_err(|_| GONE)?;
    status.selected = selected;
    status.viewport = size.map(|(width, height)| Size { width, height });
    serde_json::to_value(status).map_err(|error| error.to_string())
}
