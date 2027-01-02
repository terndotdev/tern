//! A browser tab in the panel beside the conversation, as upstream's
//! `PreviewPanel` and `PreviewView`: the address bar and its controls
//! (`chrome`), the find bar (`find_bar`), the page, the local servers an
//! empty tab offers (`servers`), and the page that says why a load failed
//! (`unreachable`). A window the page opens, such as a sign-in's, has a panel of
//! its own (`popup`).
//!
//! The page is the platform's web view, drawn where the tab paints
//! [`surface`]. On macOS the window draws it beneath tern's own content, so
//! menus and dialogs show over it. A web view that sits over the window
//! instead would cover them, so there the workspace tells the tab when
//! something is open over it ([`PreviewPanel::set_visibility`]). A picture
//! stands in for the child under a menu. A script dialog clips it instead.

mod access;
mod automation;
mod chrome;
mod dialog;
mod files;
mod find_bar;
mod first_page;
mod idle;
mod overlay;
mod popup;
mod servers;
mod surface;
mod unreachable;
mod viewport;

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use tern_backend::Backend;
use tern_l10n::Locale;
use tern_preview::address::{self, Place, Target};
use tern_preview::find::{MAX_QUERY, Marks};
use tern_preview::host::{Edit, HostEvent};
use tern_preview::reopen::Reopen;
use tern_preview::session::{Readiness, Session};
use tern_preview::{discovery, servers as listing};
use tern_protocol::ids::ThreadId;
use tern_protocol::preview::DiscoveredLocalServer;
use tern_protocol::preview_automation::{ColorScheme, Dialog, Viewport};
use tern_ui::look::{self, Lucide};
use tern_ui::text;

use crate::profiles::{self, Life};
use crate::text::t;
use tern_preview::profiles::Profile;

pub use automation::TabState;
pub use idle::AgentUse;
#[cfg(target_os = "linux")]
pub use popup::LinuxAppId;

/// The key context of a browser tab, which keeps Cmd-F, Cmd-L, Cmd-R and
/// Cmd-[ and Cmd-] for its page.
pub const CONTEXT: &str = "PreviewPanel";

/// The key context of the page while it has the keys.
pub const PAGE_CONTEXT: &str = "PreviewPage";

/// The browser controls that take precedence over input to the page.
pub(crate) fn is_browser_chord(key: &Keystroke) -> bool {
    tern_ui::shortcut::primary_only(key.modifiers)
        && !key.modifiers.alt
        && !key.modifiers.shift
        && matches!(key.key.as_str(), "f" | "l" | "r" | "[" | "]")
}

/// Closes a window a page opened, as it closes a browser's.
pub(crate) fn is_close_chord(key: &Keystroke) -> bool {
    tern_ui::shortcut::primary_only(key.modifiers)
        && !key.modifiers.alt
        && !key.modifiers.shift
        && key.key == "w"
}

const WEBVIEW2_DOWNLOAD: &str =
    "https://developer.microsoft.com/microsoft-edge/webview2/#download-section";

gpui_kit::actions!(
    preview,
    [
        /// Undoes the typing in the page's field.
        PageUndo,
        /// Redoes what Undo took back in the page.
        PageRedo,
        PageCut,
        PageCopy,
        PagePaste,
        PageSelectAll,
    ]
);

/// Binds the editing keys the page left, which a browser then runs in the
/// page as its Edit menu would. They are not tern's commands, as a text
/// field's are not, so the keyboard settings leave them, and they come
/// ahead of the window's own, such as Cmd-Z for undoing a thread action.
pub fn init(cx: &mut App) {
    let [undo, redo, cut, copy, paste, select_all] = if cfg!(target_os = "linux") {
        [
            "ctrl-z",
            "ctrl-shift-z",
            "ctrl-x",
            "ctrl-c",
            "ctrl-v",
            "ctrl-a",
        ]
    } else {
        ["cmd-z", "cmd-shift-z", "cmd-x", "cmd-c", "cmd-v", "cmd-a"]
    };
    cx.bind_keys([
        KeyBinding::new(undo, PageUndo, Some(PAGE_CONTEXT)),
        KeyBinding::new(redo, PageRedo, Some(PAGE_CONTEXT)),
        KeyBinding::new(cut, PageCut, Some(PAGE_CONTEXT)),
        KeyBinding::new(copy, PageCopy, Some(PAGE_CONTEXT)),
        KeyBinding::new(paste, PagePaste, Some(PAGE_CONTEXT)),
        KeyBinding::new(select_all, PageSelectAll, Some(PAGE_CONTEXT)),
    ]);
}

/// Where the tab is: what it may open and whose local servers it lists.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Surroundings {
    /// The server the window works on, by its origin, so the tab follows
    /// its local servers.
    pub server: Option<String>,
    /// That server's host, when it runs on another machine, which reaches
    /// that machine's loopback servers.
    pub server_host: Option<String>,
    /// The server runs on this Mac, so files open.
    pub this_mac: bool,
    /// The thread's folder, whose files an HTML file in it may read.
    pub folder: Option<PathBuf>,
    /// The thread on screen, whose servers come first.
    pub thread: Option<ThreadId>,
}

/// What the tab tells the workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreviewPanelEvent {
    /// The page's title or address changed, which names the tab.
    Renamed,
    /// The page asked for `target` in a tab of its own, behind this one when
    /// `background` says so.
    NewTab { target: Target, background: bool },
    /// Only the tab menu emits this, never a page or an automation call.
    InProfile {
        target: Option<Target>,
        profile: Profile,
    },
    /// The windows its page opened changed, or what they show did.
    Popups,
    /// The page closed the window this is in.
    Closed,
}

impl EventEmitter<PreviewPanelEvent> for PreviewPanel {}

pub struct PreviewPanel {
    life: Rc<Life>,
    session: Rc<RefCell<Session>>,
    focus: FocusHandle,
    address: Entity<InputState>,
    address_focused: bool,
    /// Why what was typed or the page asked for did not open: an address, a
    /// window, a tab, or the system's panel for files.
    address_error: Option<String>,
    find_input: Entity<InputState>,
    /// The page's dialog as last drawn, and what a prompt of it is answered.
    dialog: Option<Dialog>,
    dialog_input: Entity<InputState>,
    surroundings: Surroundings,
    backend: Option<Backend>,
    /// The last file on the server's computer the tab opened, by its path
    /// there, and the page the server served it as.
    served: Option<(String, Target)>,
    /// The backend the tab follows the local servers on, while it shows
    /// them.
    watching: Option<Backend>,
    servers: Vec<DiscoveredLocalServer>,
    /// Servers a stop was sent to, by pid and port.
    stopping: HashSet<(u32, u16)>,
    stop_error: Option<String>,
    /// The failure page shows what to check.
    details_open: bool,
    /// The page, where the window holds it.
    page: Option<NativeView>,
    #[cfg(target_os = "linux")]
    raster: Option<(crate::host::linux::Page, FocusHandle, Task<()>)>,
    /// The tab shows, with nothing of tern's over it.
    shown: bool,
    overlay: Option<overlay::Overlay>,
    restore_child: bool,
    dark: Option<bool>,
    /// The size and appearance an agent gave the page.
    viewport: Viewport,
    color_scheme: ColorScheme,
    /// The pending task owns the token. Reset invalidates its reply, and
    /// dropping the task releases the tab for the next request.
    appearance_request: std::rc::Weak<()>,
    /// The room the page had when it was last drawn at a size of its own.
    pane: Rc<Cell<gpui_kit::Size<Pixels>>>,
    locale: Locale,
    events: Option<Task<()>>,
    idle: idle::Idle,
    /// When an agent last pressed something on the page.
    agent_pressed: Option<std::time::Instant>,
    /// The windows its page opened, and the number the last of them took.
    popups: Vec<popup::Popup>,
    last_popup: u64,
    /// What it keeps when it is itself in such a window, not a tab.
    inside: Option<popup::Inside>,
    /// Waits for the first page to show what it drew.
    first_paint: Option<Task<()>>,
    #[cfg(target_os = "linux")]
    raster_subscriptions: Vec<Subscription>,
    _subscriptions: Vec<Subscription>,
}

fn page_dark(scheme: ColorScheme, cx: &App) -> bool {
    match scheme {
        ColorScheme::System => cx.theme().mode.is_dark(),
        ColorScheme::Light => false,
        ColorScheme::Dark => true,
    }
}

impl Focusable for PreviewPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl PreviewPanel {
    /// A blank tab over the platform's web view.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::in_profile(profiles::list(cx).chosen(), window, cx)
    }

    pub fn profile(&self) -> Profile {
        self.life.0
    }

    pub fn in_profile(id: Profile, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let life = Life::tab(id);
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        let host = if profiles::available(id, cx) {
            crate::host::open(window, cx, sender, crate::host::Shows::Tab(id))
        } else {
            crate::host::Host::over(Box::new(crate::host::Unavailable::new(sender)))
        };
        let panel = Self::build(life, host.web_view, host.page, receiver, None, window, cx);
        #[cfg(target_os = "linux")]
        let panel = {
            let mut panel = panel;
            panel.attach_raster(host.raster, window, cx);
            panel
        };
        panel
    }

    /// A blank tab over `view`, such as a fake one, which reports to the
    /// channel `receiver` reads. `page` shows it, where the window holds it.
    pub fn with_view(
        view: Box<dyn tern_preview::host::WebView>,
        page: Option<NativeView>,
        receiver: tokio::sync::mpsc::UnboundedReceiver<HostEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(
            Life::tab(Profile::Original),
            view,
            page,
            receiver,
            None,
            window,
            cx,
        )
    }

    /// `inside` makes it the page of a window rather than of a tab.
    fn build(
        life: Rc<Life>,
        view: Box<dyn tern_preview::host::WebView>,
        page: Option<NativeView>,
        receiver: tokio::sync::mpsc::UnboundedReceiver<HostEvent>,
        inside: Option<popup::Inside>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let locale = text::locale(cx);
        let strings = crate::text::text(locale);
        let address = cx.new(|cx| InputState::new(window, cx).placeholder(strings.address));
        let find_input = cx.new(|cx| InputState::new(window, cx).placeholder(strings.find_in_page));
        let focus = cx.focus_handle();
        let subscriptions = vec![
            cx.subscribe_in(&address, window, Self::address_event),
            cx.subscribe_in(&find_input, window, Self::find_event),
            // The panel holds the focus while the page has the keys. A click
            // on anything of tern's moves only tern's focus, so the page
            // gives the keys back with it, or they would still go to it.
            cx.on_blur(&focus, window, |this, _, _| {
                this.session.borrow_mut().blur()
            }),
            cx.observe_global_in::<crate::data::SitesCleared>(
                window,
                Self::reload_after_site_clear,
            ),
            cx.observe_global::<crate::prefs::Prefs>(Self::follow_idle_time),
            #[cfg(target_os = "linux")]
            cx.observe_global_in::<crate::host::linux::reset::ReleaseViews>(
                window,
                Self::release_for_reset,
            ),
            cx.on_release(Self::close_popups),
        ];
        let mut session = Session::new(view);
        if inside.is_some() {
            session.adopt_page();
        }
        let mut panel = Self {
            life,
            session: Rc::new(RefCell::new(session)),
            focus,
            address,
            address_focused: false,
            address_error: None,
            find_input,
            dialog: None,
            dialog_input: cx.new(|cx| InputState::new(window, cx)),
            surroundings: Surroundings::default(),
            backend: None,
            served: None,
            watching: None,
            servers: Vec::new(),
            stopping: HashSet::new(),
            stop_error: None,
            details_open: false,
            page,
            #[cfg(target_os = "linux")]
            raster: None,
            shown: false,
            overlay: None,
            restore_child: false,
            dark: None,
            viewport: Viewport::default(),
            color_scheme: ColorScheme::default(),
            appearance_request: std::rc::Weak::new(),
            pane: Rc::default(),
            locale,
            events: None,
            idle: idle::Idle::default(),
            agent_pressed: None,
            popups: Vec::new(),
            last_popup: 0,
            inside,
            first_paint: None,
            #[cfg(target_os = "linux")]
            raster_subscriptions: Vec::new(),
            _subscriptions: subscriptions,
        };
        panel.listen(receiver, window, cx);
        panel.schedule_discard(cx);
        panel
    }

    fn listen(
        &mut self,
        mut receiver: tokio::sync::mpsc::UnboundedReceiver<HostEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A host can already know it is unavailable when it is constructed.
        // Apply those initial events before the tab can accept an agent call.
        let initial: Vec<_> = std::iter::from_fn(|| receiver.try_recv().ok()).collect();
        let events = cx.spawn_in(window, async move |this, cx| {
            while let Some(event) = receiver.recv().await {
                let applied =
                    this.update_in(cx, |this, window, cx| this.receive(event, window, cx));
                if applied.is_err() {
                    break;
                }
            }
        });
        self.events = Some(events);
        for event in initial {
            self.receive(event, window, cx);
        }
    }

    /// What the tab is called: the page's title, else its host or file,
    /// else "Browser".
    pub fn title(&self, cx: &App) -> SharedString {
        let title = self
            .session
            .borrow()
            .title()
            .unwrap_or_else(|| t(cx).browser.into());
        let id = self.profile();
        if id != profiles::list(cx).chosen() || id == Profile::Incognito {
            format!("[{}] {title}", profiles::label(id, cx)).into()
        } else {
            title.into()
        }
    }

    /// Tells the tab where it is, and the backend of the server the window
    /// works on.
    pub fn set_surroundings(
        &mut self,
        surroundings: Surroundings,
        backend: Option<Backend>,
        cx: &mut Context<Self>,
    ) {
        if surroundings == self.surroundings {
            return;
        }
        if surroundings.server != self.surroundings.server {
            // The old server's list goes with it.
            if let Some(old) = self.watching.take() {
                discovery::unwatch(&old);
            }
            self.servers.clear();
            self.stopping.clear();
            self.stop_error = None;
            self.backend = backend;
        }
        self.surroundings = surroundings;
        self.sync_watch();
        cx.notify();
    }

    /// Whether the tab shows with nothing of tern's over it. The page hides
    /// while it does not.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.set_visibility(shown, false, cx);
    }

    /// A menu can hide a native surface without putting away its tab.
    pub fn set_visibility(&mut self, selected: bool, covered: bool, cx: &mut Context<Self>) {
        let shown = selected && !covered;
        if selected == self.idle.selected && shown == self.shown {
            return;
        }
        self.idle.selected = selected;
        self.shown = shown;
        self.schedule_discard(cx);
        self.sync_overlay(cx);
        self.sync_watch();
        cx.notify();
    }

    /// The local servers listening on `server`'s machine now.
    pub fn set_servers(
        &mut self,
        server: &str,
        servers: Vec<DiscoveredLocalServer>,
        cx: &mut Context<Self>,
    ) {
        if self.surroundings.server.as_deref() != Some(server) {
            return;
        }
        self.stopping.retain(|(pid, port)| {
            servers
                .iter()
                .any(|s| s.pid == Some(*pid) && s.port == *port)
        });
        self.servers = servers;
        cx.notify();
    }

    /// Opens what `input` names, as if typed in the address bar.
    pub fn open_address(&mut self, input: &str, window: &mut Window, cx: &mut Context<Self>) {
        let place = Place {
            folder: self.surroundings.folder.as_deref(),
            this_mac: self.surroundings.this_mac,
        };
        match address::resolve(input, place) {
            Ok(target) => {
                self.open(target, window, cx);
            }
            Err(error) => {
                self.address_error = t(cx).address_error(&error);
                cx.notify();
            }
        }
    }

    /// Loads `target`, as from a local server's card or a file's menu.
    pub fn open(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        self.wake(false, window, cx);
        self.idle.cancel_restore();
        self.address_error = None;
        self.details_open = false;
        let shown = target.address();
        self.session.borrow_mut().load(target);
        self.address
            .update(cx, |input, cx| input.set_value(shown, window, cx));
        if self.address.focus_handle(cx).is_focused(window) {
            // The keys go to the page, as a browser's do after Enter.
            self.focus_page(window, cx);
        }
        self.sync_watch();
        cx.emit(PreviewPanelEvent::Renamed);
        cx.notify();
    }

    /// How the tab shows `target` again, or none when it has another page
    /// ([`Session::reopens`]).
    pub fn reopens(&self, target: &Target) -> Option<Reopen> {
        self.session.borrow().reopens(target)
    }

    /// How the tab shows again the file at `path` on the server's computer,
    /// or none when it has another page. It always loads: tern does not see
    /// whether the file was written since, and the address it was served at
    /// expires.
    pub fn reopens_served(&self, path: &str) -> Option<Reopen> {
        let (_, page) = self.served.as_ref().filter(|(file, _)| file == path)?;
        self.reopens(page).map(|_| Reopen::Load)
    }

    /// Notes that the page at `url`, which the tab is about to load, is the
    /// file at `path` on the server's computer. The server signs another
    /// address each time it is asked for one, so the path tells the page.
    /// Keep the original server and resource kind to renew the URL.
    pub fn set_served(
        &mut self,
        path: &str,
        url: &str,
        source: Option<(Backend, tern_protocol::attachments::CreateAssetUrlInput)>,
    ) {
        self.idle.source = source;
        self.served = Some((path.to_owned(), Target::Web(url.to_owned())));
    }

    /// Shows `target` in the tab, with a load when `how` says so, and gives
    /// the page the keys.
    pub fn show(
        &mut self,
        target: Target,
        how: Reopen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if how == Reopen::Load {
            self.open(target, window, cx);
        } else {
            self.wake(true, window, cx);
        }
        self.focus_page(window, cx);
    }

    fn focus_page(&self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(target_os = "linux")]
        if let Some((_, focus, _)) = &self.raster {
            window.focus(focus, cx);
            self.session.borrow_mut().focus();
            return;
        }
        match &self.page {
            Some(page) => window.focus(&page.focus_handle(cx), cx),
            None => {
                window.focus(&self.focus, cx);
                self.session.borrow_mut().focus();
            }
        }
    }

    fn receive(&mut self, event: HostEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event == HostEvent::Focused {
            if self.overlay.is_some() || !self.idle.selected {
                return;
            }
            // The page has the keyboard; the tab takes the window's focus so
            // its shortcuts and Cmd-F reach it.
            window.focus(&self.focus, cx);
            return;
        }
        if matches!(event, HostEvent::Committed | HostEvent::Failed { .. })
            && let Some(overlay) = &mut self.overlay
        {
            // An old document's picture must never cover its successor.
            *overlay = overlay::Overlay::default();
            self.session.borrow_mut().hide_for_overlay();
        }
        if event == HostEvent::Committed {
            self.watch_edits();
            // It was about the page before, unless it is about what is typed.
            if !self.address_focused {
                self.address_error = None;
            }
        }
        match &event {
            HostEvent::Question(question) => self.expire_question(question, cx),
            HostEvent::Files(request) => self.pick_files(request, cx),
            HostEvent::Opened(asked) => self.open_popup(asked, window, cx),
            HostEvent::NewTab { url, background } => {
                let target = self.session.borrow().linked(url);
                if let Some(target) = target {
                    let background = *background || self.agent_presses(cx);
                    cx.emit(PreviewPanelEvent::NewTab { target, background });
                } else {
                    self.address_error = Some(t(cx).window_failed.into());
                }
            }
            // No page may close the tab a person opened.
            HostEvent::Closed if self.is_popup() => cx.emit(PreviewPanelEvent::Closed),
            _ => {}
        }
        // The address of a window changes only as its page comes.
        let renamed = matches!(event, HostEvent::Navigation(_) | HostEvent::Failed { .. })
            || self.is_popup() && event == HostEvent::Committed;
        let first = event == HostEvent::Committed && self.session.borrow().awaits_page();
        let elsewhere = self.session.borrow_mut().apply(event, &self.marks(cx));
        if first {
            self.wait_for_first_paint(cx);
        }
        self.finish_restore();
        self.start_idle_timer(cx);
        if let Some(url) = elsewhere {
            cx.open_url(&url);
        }
        if renamed && !self.address_focused {
            let shown = self.session.borrow().address();
            self.address
                .update(cx, |input, cx| input.set_value(shown, window, cx));
        }
        if renamed {
            if self.is_popup() {
                self.name_popup(window);
            }
            cx.emit(PreviewPanelEvent::Renamed);
        }
        cx.notify();
    }

    fn address_event(
        &mut self,
        input: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Focus => {
                self.address_focused = true;
                input.update(cx, |input, cx| input.select_all(window, cx));
            }
            InputEvent::Blur => {
                self.address_focused = false;
                let shown = self.session.borrow().address();
                input.update(cx, |input, cx| input.set_value(shown, window, cx));
            }
            InputEvent::PressEnter { .. } => {
                let typed = input.read(cx).value().to_string();
                self.open_address(&typed, window, cx);
            }
            InputEvent::Change => {
                if self.address_error.take().is_some() {
                    cx.notify();
                }
            }
        }
        cx.notify();
    }

    fn find_event(
        &mut self,
        input: &Entity<InputState>,
        event: &InputEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let marks = self.marks(cx);
        match event {
            InputEvent::Change => {
                let query: String = input.read(cx).value().chars().take(MAX_QUERY).collect();
                self.session.borrow_mut().search(&query, &marks);
            }
            InputEvent::PressEnter { shift, .. } => {
                self.session.borrow_mut().step(!shift, &marks);
            }
            InputEvent::Focus | InputEvent::Blur => return,
        }
        cx.notify();
    }

    /// Opens the find bar with its query selected, as Cmd-F does.
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.borrow().is_blank() {
            return;
        }
        let mut session = self.session.borrow_mut();
        session.open_find();
        session.blur();
        drop(session);
        let focus = self.find_input.focus_handle(cx);
        window.focus(&focus, cx);
        self.find_input
            .update(cx, |input, cx| input.select_all(window, cx));
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let marks = self.marks(cx);
        self.session.borrow_mut().close_find(&marks);
        self.focus_page(window, cx);
        cx.notify();
    }

    /// Gives the address bar the keys, its address selected, as Cmd-L does.
    pub fn focus_address_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.session.borrow_mut().blur();
        let focus = self.address.focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    fn edit(&mut self, edit: Edit) {
        self.session.borrow_mut().edit(edit);
    }

    fn travel(&mut self, forward: bool) {
        let mut session = self.session.borrow_mut();
        let nav = session.navigation();
        let can_move = if forward {
            nav.can_go_forward
        } else {
            nav.can_go_back
        };
        if can_move {
            self.idle.cancel_restore();
            if forward {
                session.go_forward();
            } else {
                session.go_back();
            }
        }
    }

    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.details_open = false;
        let restoring = self.idle.restoring;
        self.idle.cancel_restore();
        let retry = self.served.as_ref().filter(|(_, page)| {
            self.idle.source.is_some()
                && (restoring || self.session.borrow().failure().is_some())
                && self.reopens(page).is_some()
        });
        if let Some((_, page)) = retry {
            self.resume_page(page.clone(), window, cx);
        } else {
            self.session.borrow_mut().reload();
        }
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        if is_browser_chord(keystroke) {
            match keystroke.key.as_str() {
                "f" => self.open_find(window, cx),
                // A window's address is not there to type in.
                "l" if self.is_popup() => return,
                "l" => self.focus_address_bar(window, cx),
                "r" => self.reload(window, cx),
                "[" => self.travel(false),
                "]" => self.travel(true),
                _ => return,
            }
            cx.stop_propagation();
            return;
        }
        if self.is_popup() && is_close_chord(keystroke) {
            cx.stop_propagation();
            cx.emit(PreviewPanelEvent::Closed);
            return;
        }
        if !modifiers.modified()
            && keystroke.key == "escape"
            && let Some(question) = self.session.borrow().question().cloned()
        {
            question.cancel();
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if !modifiers.modified() && keystroke.key == "escape" && self.session.borrow().find().open {
            cx.stop_propagation();
            self.close_find(window, cx);
        }
    }

    /// Follows the local servers while the tab shows them: shown and
    /// blank, on the server the window works on.
    fn sync_watch(&mut self) {
        let wanted = self.shown && self.session.borrow().is_blank();
        match (wanted, self.watching.is_some(), &self.backend) {
            (true, false, Some(backend)) => {
                discovery::watch(backend);
                self.watching = Some(backend.clone());
            }
            (false, true, _) => {
                if let Some(old) = self.watching.take() {
                    discovery::unwatch(&old);
                }
            }
            _ => {}
        }
    }

    fn stop_server(&mut self, server: &DiscoveredLocalServer, cx: &mut Context<Self>) {
        let (Some(pid), Some(backend)) = (server.pid, self.backend.clone()) else {
            return;
        };
        let port = server.port;
        if !self.stopping.insert((pid, port)) {
            return;
        }
        self.stop_error = None;
        let answer = discovery::stop(&backend, pid, port);
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(Ok(())) => {}
                    Ok(Err(failure)) => {
                        this.stopping.remove(&(pid, port));
                        this.stop_error = Some(t(cx).stop_failure(&failure));
                    }
                    // The backend went away with the server.
                    Err(_) => {
                        this.stopping.remove(&(pid, port));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The colors find marks matches with, from the theme.
    fn marks(&self, cx: &App) -> Marks {
        let colors = look::find_match(cx);
        Marks {
            all: css(colors.fill),
            current: css(colors.active_fill),
        }
    }

    fn relocalize(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let locale = text::locale(cx);
        if locale == self.locale {
            return;
        }
        self.locale = locale;
        let strings = crate::text::text(locale);
        self.address.update(cx, |input, cx| {
            input.set_placeholder(strings.address, window, cx)
        });
        self.find_input.update(cx, |input, cx| {
            input.set_placeholder(strings.find_in_page, window, cx)
        });
    }

    /// Gives the page the appearance an agent chose for it, else tern's own.
    /// Drawing the tab does, and so does all that reads the page, since a tab
    /// that does not show is not drawn.
    fn sync_appearance(&mut self, cx: &mut Context<Self>) {
        if self.appearance_request.upgrade().is_some() {
            return;
        }
        let dark = page_dark(self.color_scheme, cx);
        if self.dark == Some(dark) {
            return;
        }
        self.dark = Some(dark);
        self.session.borrow_mut().set_dark(dark);
        // What shows where the page has not caught up with a resize yet.
        if let Some(page) = &self.page {
            page.set_background(cx.theme().background, cx);
        }
    }

    fn render_body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let t = t(cx);
        let session = self.session.borrow();
        #[cfg(target_os = "linux")]
        if let Some(restart) = crate::host::linux::reset::restart_required(self.profile()) {
            let message = if restart {
                t.restart_after_clear
            } else {
                t.resetting_certificates
            };
            return look::empty_state(Lucide::Globe, t.browser, Some(message.into()), cx)
                .into_any_element();
        }
        if session.readiness() == Readiness::WebView2Missing {
            return look::empty_state(
                Lucide::Globe,
                t.unavailable,
                Some(t.webview2_missing.into()),
                cx,
            )
            .child(
                Button::new("webview2-download")
                    .label(t.webview2_install)
                    .on_click(|_, _, cx| cx.open_url(WEBVIEW2_DOWNLOAD)),
            )
            .into_any_element();
        }
        if session.readiness() == Readiness::Unavailable {
            return look::empty_state(
                Lucide::Globe,
                t.unavailable,
                Some(t.unavailable_hint.into()),
                cx,
            )
            .into_any_element();
        }
        if session.is_blank() {
            drop(session);
            return self.render_servers(cx);
        }
        if let Some((url, failure)) = session.failure() {
            let (url, failure) = (url.to_owned(), failure.clone());
            drop(session);
            return self.render_unreachable(&url, &failure, cx);
        }
        drop(session);
        #[cfg(target_os = "linux")]
        if let Some((page, focus, _)) = &self.raster {
            let session = self.session.clone();
            let place = move |frame| session.borrow_mut().set_frame(Some(frame));
            let page = page.element(place, focus.clone());
            return self.framed(page, cx);
        }
        self.framed(surface::surface(self, cx), cx)
    }
}

impl Drop for PreviewPanel {
    fn drop(&mut self) {
        if let Some(backend) = self.watching.take() {
            discovery::unwatch(&backend);
        }
    }
}

impl Render for PreviewPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.shown {
            self.wake(true, window, cx);
        }
        self.relocalize(window, cx);
        self.sync_appearance(cx);
        let find_open = self.session.borrow().find().open;
        let chrome = if self.is_popup() {
            self.render_popup_bar(cx)
        } else {
            self.render_chrome(window, cx)
        };
        let find_bar = find_open.then(|| self.render_find_bar(cx)).flatten();
        let floating_find_bar = find_open.then(|| self.floating_find_bar(cx)).flatten();
        let overrides = self.render_overrides(cx);
        let dialog = self.render_dialog(window, cx);
        self.restore_child_focus(window, cx);
        let body = self.render_body(cx);
        let first_page = self.render_first_page(cx);
        v_flex()
            .id("preview-panel")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .bg(cx.theme().background)
            .when(cfg!(target_os = "linux"), |panel| {
                panel.capture_key_down(
                    cx.listener(|this, event, window, cx| this.key_down(event, window, cx)),
                )
            })
            .when(!cfg!(target_os = "linux"), |panel| {
                panel.on_key_down(
                    cx.listener(|this, event, window, cx| this.key_down(event, window, cx)),
                )
            })
            .on_action(cx.listener(|this, _: &PageUndo, _, _| this.edit(Edit::Undo)))
            .on_action(cx.listener(|this, _: &PageRedo, _, _| this.edit(Edit::Redo)))
            .on_action(cx.listener(|this, _: &PageCut, _, _| this.edit(Edit::Cut)))
            .on_action(cx.listener(|this, _: &PageCopy, _, _| this.edit(Edit::Copy)))
            .on_action(cx.listener(|this, _: &PagePaste, _, _| this.edit(Edit::Paste)))
            .on_action(cx.listener(|this, _: &PageSelectAll, _, _| this.edit(Edit::SelectAll)))
            .child(chrome)
            .children(self.render_permission(cx))
            .children(overrides)
            .children(find_bar)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(body)
                    .children(first_page)
                    .children(floating_find_bar)
                    .children(dialog),
            )
    }
}

/// `color` as CSS writes it.
fn css(color: Hsla) -> String {
    let rgba = Rgba::from(color);
    format!(
        "rgba({}, {}, {}, {:.3})",
        (rgba.r * 255.).round(),
        (rgba.g * 255.).round(),
        (rgba.b * 255.).round(),
        rgba.a
    )
}

/// The servers the tab lists, in order, for the thread on screen.
fn listed(
    servers: &[DiscoveredLocalServer],
    thread: Option<&ThreadId>,
) -> Vec<DiscoveredLocalServer> {
    listing::ordered(servers, thread)
}

// Not on macOS, Windows: it drives a page of WebKitGTK by hand.
#[cfg(all(test, target_os = "linux"))]
mod linux_tests;

#[cfg(test)]
mod tests;
