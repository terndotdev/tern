//! What agents do in the browser tabs (`tern_preview::automation`). The server
//! of the window's threads asks; the tab of the thread's own panel does it, in
//! front of the user when that thread is on screen. A thread that is not stays
//! off it: its tab opens in its panel, and shows once the user goes there.
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tern_core::panel::{PanelTab, owners::Owner};
use tern_preview::automation::{self, Ask};
use tern_preview::page::Theme;
use tern_preview_view::panel::{AgentUse, PreviewPanel};
use tern_preview_view::render::render;
use tern_protocol::attachments::CreateAssetUrlInput;
use tern_protocol::preview_automation::{
    ColorScheme, Operation, Readiness, ReportInput, ReportedTab, Request, RequestItem, Size,
    Status, Tab,
};

use super::*;

pub(super) const OTHER_SERVER: &str = "tern's window is on another server now, so this thread has no panel there. Ask the user to open the thread in tern.";
pub(super) const NO_THREAD: &str = "tern's window does not list this thread, so it has no panel to open a tab in. Ask the user to open the thread in tern.";
pub(super) const GONE: &str = "tern's window closed before this finished.";
const NO_TAB: &str = "This thread has no browser tab open. Open one with preview_open.";
const A_WINDOW: &str = "A page opened this window and may be waiting for it, so it goes only where its own page leads, and no script of yours runs in it. Read it with preview_snapshot and use preview_act in it, or go on in the tab it came from.";
const UNSUPPORTED: &str =
    "This platform has no web view tern can show, so there is no preview browser here.";

/// The tabs last told to a server.
#[derive(Default)]
pub(super) struct Reported(Option<(ServerKey, ReportInput)>);

/// What a request came to, before the tab's state is read for the answer.
pub(super) enum Done {
    /// The tab's state says it all.
    Seen,
    /// What is selected now, beside the state.
    Selected(Vec<String>),
    /// The page as it was read, to name the tab in.
    Page(Value),
    /// The whole answer.
    Value(Value),
}

pub(super) type Doing = Task<Result<Done, String>>;

/// A page an agent works in: a browser tab's, or that of a window the tab's page
/// opened, such as a sign-in's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct AgentsPage {
    tab: u64,
    /// The window's number in the tab.
    popup: Option<u64>,
}

impl AgentsPage {
    fn of_tab(tab: u64) -> Self {
        Self { tab, popup: None }
    }
}

/// Keep the browser through the final status read, including when another
/// request for the same tab finishes first.
pub(super) type Started = (Option<AgentsPage>, Doing, Option<AgentUse>);

/// The browser tab a request is about, and what it has to work with.
#[derive(Clone, Copy)]
pub(super) struct Asked<'a> {
    pub(super) thread: &'a ThreadId,
    /// The tab it names, or none for the one the agent works in.
    pub(super) tab: Option<&'a str>,
    /// The file the request opens, by its path on the server's computer, and
    /// where the server serves it, when that is another computer.
    pub(super) served: Option<(&'a str, &'a str)>,
    pub(super) deadline: Instant,
}

impl Workspace {
    /// Applies what `from`'s server sent about its agents' browser tabs.
    pub(super) fn receive_preview_request(
        &mut self,
        from: &ServerKey,
        item: RequestItem,
        cx: &mut Context<Self>,
    ) {
        let request = match item {
            RequestItem::Ready => {
                // The next frame tells the server of the tabs again.
                if self.servers.is_active(from) {
                    self.previews_reported = Reported::default();
                    cx.notify();
                }
                return;
            }
            RequestItem::Request(request) => request,
        };
        let Some(backend) = self.servers.get(from).map(|server| server.backend.clone()) else {
            return;
        };
        let (window, active) = (self.door.window(), self.servers.is_active(from));
        let from = from.clone();
        cx.spawn(async move |this, cx| {
            let id = request.request_id.clone();
            let outcome = if active {
                carry_out(this, window, (&from, &backend), request, cx).await
            } else {
                Err(OTHER_SERVER.to_owned())
            };
            automation::respond(&backend, id, outcome).await;
        })
        .detach();
    }

    /// Tells the server on screen which browser tabs its threads have, when
    /// that changed, so agents' requests come to the window that has them.
    pub(super) fn report_previews(&mut self, window: &Window, cx: &mut Context<Self>) {
        let now = self.servers.active_key().cloned().map(|key| {
            let tabs = self
                .panels_by_owner()
                .filter_map(|(owner, panel)| match owner {
                    Owner::Thread(thread) => Some((thread, panel)),
                    _ => None,
                })
                .flat_map(|(thread, panel)| {
                    pages(panel, cx).map(|(page, _)| ReportedTab {
                        thread_id: thread.clone(),
                        tab_id: self.preview_tab_id(page),
                    })
                })
                .collect();
            let report = ReportInput {
                active: window.is_window_active(),
                thread_id: self.selected.clone(),
                tabs,
            };
            (key, report)
        });
        if self.previews_reported.0 == now {
            return;
        }
        let before = std::mem::replace(&mut self.previews_reported.0, now.clone());
        // The server the window left has none of its tabs any more.
        let left = before
            .filter(|(key, _)| now.as_ref().is_none_or(|(now, _)| now != key))
            .map(|(key, _)| (key, ReportInput::default()));
        for (key, report) in left.into_iter().chain(now) {
            if let Some(server) = self.servers.get(&key) {
                let told = automation::report(&server.backend, report);
                cx.background_spawn(told).detach();
            }
        }
    }

    /// The panel on screen and those put away, with whose each is.
    pub(super) fn panels_by_owner(
        &self,
    ) -> impl Iterator<Item = (&Owner, &own_panel::ThreadPanel)> {
        std::iter::once((self.panels.on_screen(), &self.panel)).chain(self.panels.put_away())
    }

    pub(super) fn panel_of(&self, owner: &Owner) -> Option<&own_panel::ThreadPanel> {
        self.panels_by_owner()
            .find(|(of, _)| *of == owner)
            .map(|(_, panel)| panel)
    }

    /// What agents call the browser tab or window `page`: its number, and which
    /// window of tern's it is in, since two windows' tabs may have the same
    /// number.
    fn preview_tab_id(&self, page: AgentsPage) -> String {
        let run = self.door.window().window_id().as_u64() ^ *RUN;
        let tab = format!("preview-{run:x}-{}", page.tab);
        match page.popup {
            Some(popup) => format!("{tab}-window-{popup}"),
            None => tab,
        }
    }

    /// The page of `thread` that `asked` names, else the one its agent worked in
    /// last, the tab that shows in its panel, or the last it opened. A window
    /// that closed leaves its agent on the tab it came from.
    pub(super) fn agents_tab(
        &self,
        thread: &ThreadId,
        asked: Option<&str>,
        cx: &App,
    ) -> Result<Option<AgentsPage>, String> {
        let panel = self.panel_of(&Owner::Thread(thread.clone()));
        let open = || panel.into_iter().flat_map(|panel| pages(panel, cx));
        if let Some(asked) = asked {
            return open()
                .map(|(page, _)| page)
                .find(|page| self.preview_tab_id(*page) == asked)
                .map(Some)
                .ok_or_else(|| {
                    format!("This thread has no browser tab {asked}. Call preview_status to see its tabs.")
                });
        }
        let Some(panel) = panel else {
            return Ok(None);
        };
        let shown = match panel.tabs.active() {
            Some(PanelTab::Preview(id)) => Some(AgentsPage::of_tab(*id)),
            _ => None,
        };
        let there = |page: &AgentsPage| open().any(|(open, _)| open == *page);
        let worked = panel.agent_preview.and_then(|worked| {
            [worked, AgentsPage::of_tab(worked.tab)]
                .into_iter()
                .find(there)
        });
        let last = || {
            panel
                .previews
                .last()
                .map(|(id, ..)| AgentsPage::of_tab(*id))
        };
        Ok(worked.or(shown).or_else(last))
    }

    fn thread_preview(
        &self,
        thread: &ThreadId,
        page: AgentsPage,
        cx: &App,
    ) -> Option<Entity<PreviewPanel>> {
        let panel = self.panel_of(&Owner::Thread(thread.clone()))?;
        let (_, open) = pages(panel, cx).find(|(open, _)| *open == page)?;
        Some(open.clone())
    }

    /// Starts `operation` on the browser tab `asked` names. Answers the tab it
    /// is on, and the work, which answers something only for a snapshot.
    pub(super) fn start_preview_request(
        &mut self,
        asked: Asked<'_>,
        operation: Operation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<Started, String> {
        let Asked {
            thread,
            tab: asked,
            served,
            deadline,
        } = asked;
        let found = self.agents_tab(thread, asked, cx)?;
        let served_at = served.map(|(_, url)| url);
        let done = || Task::ready(Ok(Done::Seen));
        let (address, readiness, tab) = match operation {
            Operation::Status => {
                let activity = found
                    .and_then(|tab| self.thread_preview(thread, tab, cx))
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
                // Nothing opens for an address that will not.
                let address = address
                    .map(|address| self.reachable(thread, &address, served_at))
                    .transpose()?;
                // A window keeps the page that opened it, so a page asked for
                // goes in the tab.
                let kept = found.filter(|_| reuse).map(|page| page.tab);
                let tab = self.open_agents_preview(thread, kept, show, window, cx)?;
                (address, Readiness::Load, AgentsPage::of_tab(tab))
            }
            Operation::Navigate { address, readiness } => {
                let tab = found.ok_or(NO_TAB)?;
                if tab.popup.is_some() {
                    return Err(A_WINDOW.to_owned());
                }
                (
                    Some(self.reachable(thread, &address, served_at)?),
                    readiness,
                    tab,
                )
            }
            Operation::Close => {
                let page = found.ok_or(NO_TAB)?;
                if let Some(popup) = page.popup {
                    let opener = self
                        .thread_preview(thread, AgentsPage::of_tab(page.tab), cx)
                        .ok_or(NO_TAB)?;
                    opener.update(cx, |opener, cx| opener.close_popup(popup, cx));
                } else {
                    let closed = PanelTab::Preview(page.tab);
                    self.on_panel_of(Owner::Thread(thread.clone()), cx, |this, cx| {
                        this.close_panel_tab(&closed, cx);
                    });
                }
                cx.notify();
                return Ok((None, done(), None));
            }
            operation => {
                let tab = found.ok_or(NO_TAB)?;
                // A script could type a password there, or lead it elsewhere.
                if tab.popup.is_some() && matches!(operation, Operation::Evaluate { .. }) {
                    return Err(A_WINDOW.to_owned());
                }
                self.note_agents_tab(thread, Some(tab));
                let panel = self.thread_preview(thread, tab, cx).ok_or(NO_TAB)?;
                let (doing, activity) = panel.update(cx, |panel, cx| {
                    let activity = panel.agent_use(window, cx);
                    (in_tab(panel, operation, deadline, cx), activity)
                });
                return Ok((Some(tab), doing, Some(activity)));
            }
        };
        self.note_agents_tab(thread, Some(tab));
        let panel = self.thread_preview(thread, tab, cx).ok_or(NO_TAB)?;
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
        Ok((Some(tab), doing, Some(activity)))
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

    fn note_agents_tab(&mut self, thread: &ThreadId, tab: Option<AgentsPage>) {
        let owner = Owner::Thread(thread.clone());
        if *self.panels.on_screen() == owner {
            self.panel.agent_preview = tab;
        } else if let Some(panel) = self.panels.put_away_mut(&owner) {
            panel.agent_preview = tab;
        }
    }

    /// Opens a browser tab in `thread`'s panel, or brings `kept` back, and shows
    /// it there when `show` says so. The keys stay where the user has them.
    fn open_agents_preview(
        &mut self,
        thread: &ThreadId,
        kept: Option<u64>,
        show: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<u64, String> {
        let mut opened = None;
        self.on_agents_panel(thread, cx, |this, cx| {
            let selected = this
                .panel
                .previews
                .iter()
                .find(|(id, ..)| this.state.picked_profile(*id))
                .map(|(_, panel, _)| panel.read(cx).profile())
                .unwrap_or_else(|| tern_preview_view::settings::chosen(cx));
            let tab = kept
                .filter(|id| {
                    this.preview(&PanelTab::Preview(*id))
                        .is_some_and(|panel| panel.read(cx).profile() == selected)
                })
                .unwrap_or_else(|| this.add_in_profile(selected, window, cx));
            let in_panel = PanelTab::Preview(tab);
            if show {
                this.panel.tabs.open(in_panel, &prefs::get(cx).panel_tools);
            } else {
                this.panel.tabs.open_behind(in_panel);
            }
            opened = Some(tab);
        });
        cx.notify();
        opened.ok_or_else(|| NO_THREAD.to_owned())
    }

    /// What `thread`'s tabs are now, about `tab`.
    pub(super) fn preview_status(
        &self,
        thread: &ThreadId,
        tab: Option<AgentsPage>,
        cx: &App,
    ) -> Status {
        let owner = Owner::Thread(thread.clone());
        let mut status = Status {
            available: tern_preview_view::host::SUPPORTED,
            ..Status::default()
        };
        let Some(panel) = self.panel_of(&owner) else {
            return status;
        };
        for (page, preview) in pages(panel, cx) {
            let state = preview.read(cx).state();
            let tab_id = self.preview_tab_id(page);
            status.tabs.push(Tab {
                tab_id: tab_id.clone(),
                url: state.url.clone(),
                title: state.title.clone(),
                visible: state.visible,
                opened_by: page
                    .popup
                    .map(|_| self.preview_tab_id(AgentsPage::of_tab(page.tab))),
            });
            if Some(page) == tab {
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

/// The browser tabs of `panel`, each before the windows its page opened.
fn pages<'a>(
    panel: &'a own_panel::ThreadPanel,
    cx: &'a App,
) -> impl Iterator<Item = (AgentsPage, &'a Entity<PreviewPanel>)> {
    panel.previews.iter().flat_map(|(tab, preview, _)| {
        let windows = preview.read(cx).popups().map(|(number, window)| {
            let page = AgentsPage {
                tab: *tab,
                popup: Some(number),
            };
            (page, window)
        });
        std::iter::once((AgentsPage::of_tab(*tab), preview)).chain(windows)
    })
}

/// A number of this run's own, so a tab an agent remembers from before tern
/// started again is not taken for another.
static RUN: std::sync::LazyLock<u64> = std::sync::LazyLock::new(|| {
    use std::hash::{BuildHasher, Hasher};
    std::hash::RandomState::new().build_hasher().finish() >> 32
});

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

/// Asks the server of `thread` where it serves the file at `path` on its own
/// computer. Nothing when it serves no files.
async fn ask_served(
    backend: &Backend,
    thread: &ThreadId,
    path: &str,
    deadline: Instant,
    cx: &AsyncApp,
) -> Result<Option<String>, String> {
    let asset = CreateAssetUrlInput::workspace_file(thread.as_str(), path);
    let answer = backend.asset_url(asset);
    let left = deadline.saturating_duration_since(Instant::now());
    let timer = cx.background_executor().timer(left);
    tokio::select! {
        answer = answer => automation::served(path, answer.map_err(|_| GONE)?),
        () = timer => Err(format!(
            "This thread's server did not say in time where it serves {path}. Try again."
        )),
    }
}

/// Does `request` of the server `from` and answers what the tabs are then, or
/// the page it read.
async fn carry_out(
    this: WeakEntity<Workspace>,
    window: AnyWindowHandle,
    (from, backend): (&ServerKey, &Backend),
    request: Request,
    cx: &mut AsyncApp,
) -> Result<Value, String> {
    let Request {
        thread_id: thread,
        tab_id: asked,
        operation,
        timeout_ms,
        ..
    } = request;
    let operation = match operation {
        // The panel's other tabs need no web view.
        Operation::OpenPanel { panel } => {
            return panel_agents::carry_out(this, window, thread, panel, timeout_ms, cx).await;
        }
        operation => operation,
    };
    if !tern_preview_view::host::SUPPORTED && operation != Operation::Status {
        return Err(UNSUPPORTED.to_owned());
    }
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let elsewhere = match &operation {
        Operation::Open {
            address: Some(address),
            ..
        }
        | Operation::Navigate { address, .. } => this
            .read_with(cx, |this, _| {
                let place = tern_preview::address::Place {
                    folder: None,
                    this_mac: this.on_this_mac(),
                };
                automation::file_elsewhere(address, place)
            })
            .map_err(|_| GONE)?,
        _ => None,
    };
    let served = match elsewhere {
        Some(path) => ask_served(backend, &thread, &path, deadline, cx)
            .await?
            .map(|url| (path, url)),
        None => None,
    };
    let (tab, doing, _activity) = window
        .update(cx, |_, window, cx| {
            this.update(cx, |this, cx| {
                // The window may have gone to another server while this one answered.
                if !this.servers.is_active(from) {
                    return Err(OTHER_SERVER.to_owned());
                }
                let asked = Asked {
                    thread: &thread,
                    tab: asked.as_deref(),
                    served: served
                        .as_ref()
                        .map(|(path, url)| (path.as_str(), url.as_str())),
                    deadline,
                };
                this.start_preview_request(asked, operation, window, cx)
            })
        })
        .and_then(|started| started)
        .map_err(|_| GONE)??;
    let selected = match doing.await? {
        Done::Seen => None,
        Done::Selected(selected) => Some(selected),
        Done::Value(value) => return Ok(value),
        Done::Page(mut page) => {
            let id = this
                .update(cx, |this, _| tab.map(|tab| this.preview_tab_id(tab)))
                .map_err(|_| GONE)?;
            page["tabId"] = id.into();
            return Ok(page);
        }
    };
    let (tab, size) = this
        .update(cx, |this, cx| {
            // A close leaves the thread on another of its tabs.
            let tab = tab.or_else(|| this.agents_tab(&thread, None, cx).ok().flatten());
            let panel = tab.and_then(|tab| this.thread_preview(&thread, tab, cx));
            let size = panel.map(|panel| panel.update(cx, |panel, cx| panel.agent_size(cx)));
            (tab, size)
        })
        .map_err(|_| GONE)?;
    let size = match size {
        Some(size) => size.await,
        None => None,
    };
    let mut status = this
        .read_with(cx, |this, cx| this.preview_status(&thread, tab, cx))
        .map_err(|_| GONE)?;
    status.selected = selected;
    status.viewport = size.map(|(width, height)| Size { width, height });
    serde_json::to_value(status).map_err(|error| error.to_string())
}
