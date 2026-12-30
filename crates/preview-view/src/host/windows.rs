//! WebView2 hosted as a child HWND. Only the tab's own commands can grant
//! files. Native navigation and script callbacks publish data to the tab.

#![allow(unsafe_code)] // WebView2 interfaces are UI-thread-only and COM owns their callbacks.

mod access;
mod files;
pub(crate) mod inline;
mod keyboard;
mod opening;
mod overlay;
mod scripts;
mod viewport;

use std::cell::{Cell, OnceCell, RefCell};
use std::rc::Rc;

use gpui_kit::{App, BackgroundExecutor, Task, Window};
use tern_preview::address::Target;
use tern_preview::automation::World;
use tern_preview::failure::Failure;
use tern_preview::find::{self, Find, Marks};
use tern_preview::host::{
    Answer, Detail, Edit, Frame, HostEvent, HostEvents, Navigation, Pointer, Still, WebView,
};
use tern_preview::navigation::{self, Decision};
use tern_preview::opening::From;
use tern_preview::wheel::SharedWheel;
use tern_protocol::preview_automation::{Dialog, DialogKind, Screenshot};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    CoTaskMemPWSTR, ContentLoadingEventHandler, FocusChangedEventHandler,
    HistoryChangedEventHandler, NavigationCompletedEventHandler, NavigationStartingEventHandler,
    ProcessFailedEventHandler, ScriptDialogOpeningEventHandler, SourceChangedEventHandler,
    WebResourceRequestedEventHandler,
};
use wry::raw_window_handle::{HasWindowHandle, RawWindowHandle, WindowHandle};
use wry::{WebViewBuilderExtWindows as _, WebViewExtWindows as _};

use super::{Profile, Shows, webview_folder::Folder};
use windows::core::Interface as _;

thread_local! {
    static PRIVATE: RefCell<Option<(String, BackgroundExecutor)>> = const { RefCell::new(None) };
}

fn owned(key: &str) -> Option<Folder> {
    Folder::new(tern_core_dir()?.parent()?, key)
}

fn exited(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
    };
    // SAFETY: request only the right to observe exit. No wait blocks a
    // thread and we close the returned handle exactly once.
    unsafe {
        match OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            Err(error) => error.code() == ERROR_INVALID_PARAMETER.to_hresult(),
            Ok(process) => {
                let done = WaitForSingleObject(process, 0) == WAIT_OBJECT_0;
                let _ = CloseHandle(process);
                done
            }
        }
    }
}

fn reclaim(folder: Folder, executor: &BackgroundExecutor) -> Task<bool> {
    let timer = executor.clone();
    executor.spawn(async move {
        for _ in 0..50 {
            if folder.remove(exited).is_ok() {
                return true;
            }
            timer.timer(std::time::Duration::from_millis(100)).await;
        }
        false
    })
}

pub(super) fn forget_private() {
    if let Some((key, executor)) = PRIVATE.take()
        && let Some(folder) = owned(&key)
    {
        reclaim(folder, &executor).detach();
    }
}

// Quit can interrupt a cleanup. Never sweep named profiles, even if the
// profile list cannot be read. Active private sessions hold a shared lock.
pub(crate) fn retry_private(cx: &App) {
    let Some(original) = tern_core_dir() else {
        return;
    };
    let executor = cx.background_executor().clone();
    cx.background_executor()
        .spawn(async move {
            if let Some(parent) = original.parent() {
                for folder in Folder::abandoned(parent) {
                    reclaim(folder, &executor).await;
                }
            }
        })
        .detach();
}

fn profile_name(shows: Shows, cx: &App) -> Option<String> {
    match shows {
        Shows::Tab(Profile::Named(bytes)) => {
            Some(format!("tern-{}", uuid::Uuid::from_bytes(bytes).simple()))
        }
        Shows::Tab(Profile::Incognito) => Some(PRIVATE.with_borrow_mut(|name| {
            name.get_or_insert_with(|| {
                (
                    format!("private-{}", uuid::Uuid::new_v4().simple()),
                    cx.background_executor().clone(),
                )
            })
            .0
            .clone()
        })),
        _ => None,
    }
}

const WEBVIEW2_NOT_FOUND: u32 = 0x8007_0002;

/// Start a hidden, unnavigated tab so the same profile is available even
/// before the first tab opens. Keep its controller alive until WebView2 replies.
pub(super) fn clear(
    id: Profile,
    data: super::BrowserData,
    window: &mut Window,
    cx: &mut App,
) -> Option<Task<Result<(), super::ClearError>>> {
    if data == super::BrowserData::Remove {
        let Profile::Named(_) = id else { return None };
        let folder = owned(&profile_name(Shows::Tab(id), cx)?)?;
        // Opening a controller here would keep the very process we must
        // wait for alive. Delete the dedicated UDF, not just one profile.
        let removed = reclaim(folder, cx.background_executor());
        let decisions = super::Decisions::for_profile(id);
        return Some(cx.spawn(async move |cx| {
            let cleared = removed.await;
            cx.update(|cx| super::after_clear(id, &decisions, data, cleared, cx))
                .await
        }));
    }
    let (sender, mut events) = tokio::sync::mpsc::unbounded_channel();
    let view = WindowsWebView::open(window, cx, sender, Shows::Tab(id), None).ok()?;
    let decisions = super::Decisions::for_profile(id);
    Some(cx.spawn(async move |cx| {
        while let Some(event) = events.recv().await {
            match event {
                HostEvent::Ready => {
                    let (done, result) = tokio::sync::oneshot::channel();
                    if clear_profile(&view.page(), data, done).is_err() {
                        return Err(super::ClearError::Data);
                    }
                    let cleared = result.await.unwrap_or(false);
                    cx.update(|cx| super::after_clear(id, &decisions, data, cleared, cx))
                        .await?;
                    if data == super::BrowserData::Sites
                        && !access::clear_certificate_actions(&view.page()).await
                    {
                        return Err(super::ClearError::Restart);
                    }
                    return Ok(());
                }
                HostEvent::Unavailable | HostEvent::WebView2Missing => break,
                _ => {}
            }
        }
        Err(super::ClearError::Data)
    }))
}

fn clear_profile(
    page: &ICoreWebView2,
    data: super::BrowserData,
    done: tokio::sync::oneshot::Sender<bool>,
) -> windows::core::Result<()> {
    use webview2_com::ClearBrowsingDataCompletedHandler;
    let kinds = match data {
        super::BrowserData::Remove => {
            return Err(windows::core::Error::from(
                windows::Win32::Foundation::E_INVALIDARG,
            ));
        }
        super::BrowserData::Sites => {
            COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_SITE
                | COREWEBVIEW2_BROWSING_DATA_KINDS_SERVICE_WORKERS
        }
        super::BrowserData::Cache => COREWEBVIEW2_BROWSING_DATA_KINDS_DISK_CACHE,
    };
    let finished = ClearBrowsingDataCompletedHandler::create(Box::new(move |status| {
        let _ = done.send(status.is_ok());
        Ok(())
    }));
    // SAFETY: The tab and its profile live on this UI thread. WebView2
    // retains the callback until it reports the operation's HRESULT.
    unsafe {
        let profile = page.cast::<ICoreWebView2_13>()?.Profile()?;
        profile
            .cast::<ICoreWebView2Profile2>()?
            .ClearBrowsingData(kinds, &finished)
    }
}

pub(super) enum OpenError {
    MissingRuntime,
    Unavailable,
}

pub(super) struct WindowsWebView {
    pub(super) raster: Option<inline::PendingPage>,
    native: Rc<OnceCell<gpui_webview::WebView>>,
    _startup: Task<()>,
    state: Rc<State>,
    frame: Frame,
    visible: bool,
    clip: overlay::Clip,
    viewport: Rc<viewport::Viewport>,
}

struct ParentWindow(RawWindowHandle);

impl HasWindowHandle for ParentWindow {
    fn window_handle(&self) -> Result<WindowHandle<'_>, wry::raw_window_handle::HandleError> {
        // SAFETY: The HWND was obtained from GPUI's live window immediately
        // before Wry creates its child, on the same UI thread.
        Ok(unsafe { WindowHandle::borrow_raw(self.0) })
    }
}

#[derive(Default)]
struct PendingDialog(
    RefCell<
        Option<(
            ICoreWebView2ScriptDialogOpeningEventArgs,
            ICoreWebView2Deferral,
        )>,
    >,
);

impl PendingDialog {
    fn answer(&self, accept: bool, text: Option<&str>) {
        if let Some((args, deferral)) = self.0.borrow_mut().take() {
            // SAFETY: The event args and its outstanding deferral stay on
            // the same UI thread until the panel answers or drops.
            unsafe {
                if accept {
                    if let Some(text) = text {
                        let text = CoTaskMemPWSTR::from(text);
                        let _ = args.SetResultText(*text.as_ref().as_pcwstr());
                    }
                    let _ = args.Accept();
                }
                let _ = deferral.Complete();
            }
        }
    }
}

impl Drop for PendingDialog {
    fn drop(&mut self) {
        self.answer(false, None);
    }
}

struct State {
    shows: Shows,
    profile: Option<String>,
    _lease: Option<std::fs::File>,
    events: HostEvents,
    inline: Option<Rc<inline::Surface>>,
    files: files::Files,
    /// Whether it is a tab's page or that of a window a page opened.
    from: From,
    loading: Cell<Option<u64>>,
    requested: RefCell<Option<String>>,
    document: Rc<Cell<u64>>,
    covered: Cell<bool>,
    dialog: PendingDialog,
    site: access::Site,
}

impl State {
    // WebView2 caches certificate decisions across an environment. Keep
    // the original folder, and give each other session its own process.
    fn folder(&self) -> Result<std::path::PathBuf, OpenError> {
        let original = tern_core_dir().ok_or(OpenError::Unavailable)?;
        Ok(match (&self.profile, &self.inline) {
            (Some(name), _) => owned(name).ok_or(OpenError::Unavailable)?.data(),
            (_, Some(_)) => original.with_file_name("preview-inline"),
            _ => original,
        })
    }

    fn send(&self, event: HostEvent) {
        let _ = self.events.send(event);
    }

    fn address(&self, uri: &str) -> String {
        self.files.address(uri).unwrap_or_else(|| uri.to_owned())
    }

    fn decision(&self, uri: &str, main: bool) -> Decision {
        if self.inline.is_some() {
            return navigation::decide_staying(uri, main);
        }
        if files::Files::private(uri) {
            return if self.files.address(uri).is_some() {
                Decision::Allow
            } else {
                Decision::Block
            };
        }
        // Native file URLs are always refused. The custom protocol makes
        // OS path checks for every file it serves.
        navigation::decide(uri, None, main)
    }

    fn report(&self, page: &ICoreWebView2, provisional: Option<String>) {
        let mut uri = Default::default();
        let mut title = Default::default();
        let mut back = Default::default();
        let mut forward = Default::default();
        // SAFETY: Output values live through the UI-thread calls. The two
        // strings returned by WebView2 are freed by the guards below.
        unsafe {
            let _ = page.Source(&mut uri);
            let _ = page.DocumentTitle(&mut title);
            let _ = page.CanGoBack(&mut back);
            let _ = page.CanGoForward(&mut forward);
        }
        let uri = CoTaskMemPWSTR::from(uri).to_string();
        let title = CoTaskMemPWSTR::from(title).to_string();
        let url = provisional
            .or_else(|| self.requested.borrow().clone())
            .or((!uri.is_empty() && uri != "about:blank").then_some(uri));
        let loading = self.loading.get().is_some();
        self.send(HostEvent::Navigation(Navigation {
            url: url.map(|url| self.address(&url)),
            title,
            loading,
            progress: if loading { 0.25 } else { 1. },
            can_go_back: back.as_bool(),
            can_go_forward: forward.as_bool(),
        }));
    }

    fn failed(&self, uri: &str, failure: Failure) {
        self.send(HostEvent::Failed {
            url: self.address(uri),
            failure,
        });
    }
}

impl WindowsWebView {
    /// `waiting` is the page that opened this window, if it is one.
    pub(super) fn open(
        window: &mut Window,
        cx: &mut App,
        events: HostEvents,
        shows: super::Shows,
        waiting: Option<opening::Waiting>,
    ) -> Result<Self, OpenError> {
        if let Err(error) = wry::webview_version() {
            return Err(open_error(error));
        }
        let native = Rc::new(OnceCell::new());
        let (inline, raster) = inline::Surface::new(shows, &native, events.clone(), cx);
        let profile = profile_name(shows, cx);
        let lease = profile
            .as_deref()
            .map(|key| {
                owned(key)
                    .ok_or(OpenError::Unavailable)?
                    .acquire()
                    .map_err(|_| OpenError::Unavailable)
            })
            .transpose()?;
        let state = Rc::new(State {
            shows,
            profile,
            _lease: lease,
            inline,
            events,
            files: files::Files::default(),
            from: if waiting.is_some() {
                From::Window
            } else {
                From::Tab
            },
            loading: Cell::new(None),
            requested: RefCell::new(None),
            document: Rc::new(Cell::new(0)),
            covered: Cell::new(false),
            dialog: PendingDialog::default(),
            site: access::Site {
                access: shows.access(),
                ..Default::default()
            },
        });
        let pending = Rc::downgrade(&native);
        let ready = state.clone();
        let mut window = window.to_async(cx);
        let startup = cx.spawn(async move |_| {
            let result = window
                .update(|window, _| {
                    HasWindowHandle::window_handle(window)
                        .map(|handle| ParentWindow(handle.as_raw()))
                })
                .ok()
                .and_then(Result::ok)
                .ok_or(OpenError::Unavailable)
                // Wry pumps Windows messages while creating the controller.
                // It must do that without a GPUI window or app borrow.
                .and_then(|parent| {
                    let environment = waiting.as_ref().map(|page| page.environment.clone());
                    Self::build(&parent, &ready, environment)
                });
            let Some(native) = pending.upgrade() else {
                return;
            };
            let result = result.and_then(|view| {
                let view = window
                    .update(|window, cx| Self::attach(view, window, cx, &ready))
                    .map_err(|_| OpenError::Unavailable)??;
                if let Some(page) = waiting {
                    page.give(&view.raw().webview())
                        .map_err(|_| OpenError::Unavailable)?;
                }
                Ok(view)
            });
            let event = match result {
                Ok(view) => {
                    let _ = native.set(view);
                    if let Some(surface) = &ready.inline
                        && let Some(view) = native.get()
                    {
                        surface.start(&view.raw().webview());
                        return;
                    }
                    HostEvent::Ready
                }
                Err(OpenError::MissingRuntime) => HostEvent::WebView2Missing,
                Err(OpenError::Unavailable) => HostEvent::Unavailable,
            };
            ready.send(event);
        });
        Ok(Self {
            raster,
            native,
            _startup: startup,
            state,
            frame: Frame::default(),
            visible: false,
            clip: overlay::Clip::default(),
            viewport: Rc::default(),
        })
    }

    fn build(
        parent: &ParentWindow,
        state: &Rc<State>,
        environment: Option<ICoreWebView2Environment>,
    ) -> Result<wry::WebView, OpenError> {
        // WebView2 defaults to the executable's folder, which can be
        // read-only. Keep its profile under tern's Windows data directory.
        let data = state.folder()?;
        if state.inline.is_some() {
            use std::os::windows::fs::MetadataExt as _;
            const REPARSE_POINT: u32 = 0x400;
            for dir in [data.parent().ok_or(OpenError::Unavailable)?, data.as_path()] {
                std::fs::create_dir_all(dir).map_err(|_| OpenError::Unavailable)?;
                let meta = dir.symlink_metadata().map_err(|_| OpenError::Unavailable)?;
                if !meta.is_dir() || meta.file_attributes() & REPARSE_POINT != 0 {
                    return Err(OpenError::Unavailable);
                }
            }
        }
        let mut context = wry::WebContext::new(Some(data));
        let builder = wry::WebViewBuilder::new_with_web_context(&mut context)
            .with_visible(false)
            .with_focused(false)
            .with_devtools(false)
            .with_clipboard(false)
            .with_hotkeys_zoom(false)
            .with_general_autofill_enabled(false)
            .with_drag_drop_handler(|_| true)
            .with_download_started_handler(|_, _| false);
        let builder = match environment {
            Some(environment) => builder.with_environment(environment),
            None => builder,
        };
        let builder = match &state.profile {
            Some(name) => builder
                .with_profile_name(name.clone())
                .with_incognito(state.shows == Shows::Tab(Profile::Incognito)),
            None => builder,
        };
        let builder = match &state.inline {
            Some(surface) => surface.register(builder),
            None => state
                .files
                .register(builder)
                .map_err(|_| OpenError::Unavailable)?,
        };
        builder.build_as_child(parent).map_err(open_error)
    }

    fn attach(
        view: wry::WebView,
        window: &mut Window,
        cx: &mut App,
        state: &Rc<State>,
    ) -> Result<gpui_webview::WebView, OpenError> {
        let native = gpui_webview::WebView::new(view, window, cx);
        let page = native.raw().webview();
        // SAFETY: The controller was built for this window on this thread.
        unsafe {
            // Policy can override a requested data folder. Refuse a shared
            // environment before the first navigation, even in inline views.
            let mut folder = Default::default();
            page.cast::<ICoreWebView2_2>()
                .and_then(|page| page.Environment())
                .and_then(|env| env.cast::<ICoreWebView2Environment7>())
                .and_then(|env| env.UserDataFolder(&mut folder))
                .map_err(|_| OpenError::Unavailable)?;
            let actual = std::path::PathBuf::from(CoTaskMemPWSTR::from(folder).to_string());
            if actual.canonicalize().map_err(|_| OpenError::Unavailable)?
                != state
                    .folder()?
                    .canonicalize()
                    .map_err(|_| OpenError::Unavailable)?
            {
                return Err(OpenError::Unavailable);
            }
            // Older runtimes can silently ignore controller options. Never
            // navigate, hand off a popup or clear data in a fallback profile.
            if let Some(expected) = &state.profile {
                let mut pid = 0;
                page.BrowserProcessId(&mut pid)
                    .map_err(|_| OpenError::Unavailable)?;
                if pid == 0 {
                    return Err(OpenError::Unavailable);
                }
                owned(expected)
                    .ok_or(OpenError::Unavailable)?
                    .record(pid)
                    .map_err(|_| OpenError::Unavailable)?;
                let profile = page
                    .cast::<ICoreWebView2_13>()
                    .and_then(|page| page.Profile())
                    .map_err(|_| OpenError::Unavailable)?;
                let mut private = Default::default();
                profile
                    .IsInPrivateModeEnabled(&mut private)
                    .map_err(|_| OpenError::Unavailable)?;
                let mut name = Default::default();
                profile
                    .ProfileName(&mut name)
                    .map_err(|_| OpenError::Unavailable)?;
                if !CoTaskMemPWSTR::from(name)
                    .to_string()
                    .eq_ignore_ascii_case(expected)
                    || private.as_bool() != (state.shows == Shows::Tab(Profile::Incognito))
                {
                    return Err(OpenError::Unavailable);
                }
            }
            let settings = page.Settings().map_err(|_| OpenError::Unavailable)?;
            settings
                .SetAreHostObjectsAllowed(false)
                .map_err(|_| OpenError::Unavailable)?;
            settings
                .SetAreDefaultScriptDialogsEnabled(false)
                .map_err(|_| OpenError::Unavailable)?;
            settings
                .SetIsWebMessageEnabled(false)
                .map_err(|_| OpenError::Unavailable)?;
        }
        connect(&page, state.clone()).map_err(|_| OpenError::Unavailable)?;
        access::connect(&page, state).map_err(|_| OpenError::Unavailable)?;
        opening::connect(&page, state).map_err(|_| OpenError::Unavailable)?;
        if let Some(surface) = &state.inline {
            surface.prepare(&page).map_err(|_| OpenError::Unavailable)?;
            return Ok(native);
        }
        let popup = state.from == From::Window;
        keyboard::attach(&native.raw().controller(), popup, window, cx)
            .map_err(|_| OpenError::Unavailable)?;
        let focused = state.clone();
        // SAFETY: The controller owns the callback until the view closes.
        unsafe {
            native
                .raw()
                .controller()
                .add_GotFocus(
                    &FocusChangedEventHandler::create(Box::new(move |_, _| {
                        if !focused.covered.get() {
                            focused.send(HostEvent::Focused);
                        }
                        Ok(())
                    })),
                    &mut 0,
                )
                .map_err(|_| OpenError::Unavailable)?;
        }
        Ok(native)
    }

    #[expect(
        clippy::expect_used,
        reason = "Session calls the view only after Ready"
    )]
    fn native(&self) -> &gpui_webview::WebView {
        self.native.get().expect("WebView2 is ready")
    }

    fn place(&self) {
        let frame = self.frame;
        if let Some(surface) = &self.state.inline {
            surface.place(frame, self.visible);
            return;
        }
        self.viewport
            .place(&self.native, frame, self.visible && !frame.is_empty());
    }

    fn page(&self) -> ICoreWebView2 {
        self.native().raw().webview()
    }

    fn yield_input(&self, covered: bool) {
        if self.state.covered.replace(covered) == covered {
            return;
        }
        let child = self.native().raw();
        if covered {
            self.viewport.defer_focus(false);
            let _ = child.focus_parent();
        }
        // SAFETY: Wry owns this child HWND on the calling UI thread.
        // The return value describes its previous disabled state.
        unsafe {
            let _ =
                windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow(child.hwnd(), !covered);
        }
    }

    fn script(
        &self,
        body: &str,
        world: World,
        finish: impl FnOnce(Result<String, String>) + 'static,
    ) {
        let Some(view) = self.native.get() else {
            finish(Err("WebView2 is not ready.".into()));
            return;
        };
        scripts::evaluate(
            view.raw().webview(),
            body,
            world,
            self.state.document.clone(),
            finish,
        );
    }
}

fn tern_core_dir() -> Option<std::path::PathBuf> {
    // The profile is shared by tabs but never uses Edge's own profile.
    std::env::var_os("LOCALAPPDATA")
        .map(|local| std::path::PathBuf::from(local).join("tern").join("preview"))
}

fn open_error(error: wry::Error) -> OpenError {
    if matches!(
        error, wry::Error::WebView2Error(webview2_com::Error::WindowsError(error))
            if error.code().0 as u32 == WEBVIEW2_NOT_FOUND
    ) {
        OpenError::MissingRuntime
    } else {
        OpenError::Unavailable
    }
}

fn connect(page: &ICoreWebView2, state: Rc<State>) -> webview2_com::Result<()> {
    let start = state.clone();
    let documents = state.clone();
    let frames = state.clone();
    let loading = state.clone();
    let finished = state.clone();
    let reporting = state.clone();
    let changed = move |page: Option<ICoreWebView2>| {
        if let Some(page) = page {
            reporting.report(&page, None);
        }
        Ok(())
    };
    let history = changed.clone();
    let address = changed.clone();
    let dialog = state.clone();
    // SAFETY: All events run on the UI thread, and the view owns their
    // callable COM objects. Callbacks never read GPUI through a raw pointer.
    unsafe {
        // NavigationStarting has no method. Observe document requests only,
        // including subframes, without reading or changing their bodies.
        page.AddWebResourceRequestedFilter(
            windows::core::w!("*"),
            COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT,
        )?;
        page.add_WebResourceRequested(
            &WebResourceRequestedEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let mut context = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL;
                    args.ResourceContext(&mut context)?;
                    if context != COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT {
                        return Ok(());
                    }
                    let mut method = Default::default();
                    args.Request()?.Method(&mut method)?;
                    let method = CoTaskMemPWSTR::from(method).to_string();
                    if method != "GET" {
                        documents.send(HostEvent::NonGet);
                    }
                }
                Ok(())
            })),
            &mut 0,
        )?;
        page.add_NavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |page, args| {
                if let (Some(page), Some(args)) = (page, args) {
                    let mut uri = Default::default();
                    args.Uri(&mut uri)?;
                    let uri = CoTaskMemPWSTR::from(uri).to_string();
                    match start.decision(&uri, true) {
                        Decision::Allow => {
                            let mut id = 0;
                            args.NavigationId(&mut id)?;
                            if start.loading.get() != Some(id) {
                                start.document.set(start.document.get().wrapping_add(1));
                            }
                            start.site.leave();
                            start.loading.set(Some(id));
                            start.requested.replace(Some(uri));
                            start.report(&page, None);
                        }
                        decision => {
                            args.SetCancel(true)?;
                            if decision == Decision::OpenElsewhere {
                                start.send(HostEvent::OpenElsewhere(uri));
                            }
                        }
                    }
                }
                Ok(())
            })),
            &mut 0,
        )?;
        page.add_FrameNavigationStarting(
            &NavigationStartingEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let mut uri = Default::default();
                    args.Uri(&mut uri)?;
                    let uri = CoTaskMemPWSTR::from(uri).to_string();
                    if frames.decision(&uri, false) != Decision::Allow {
                        args.SetCancel(true)?;
                    }
                }
                Ok(())
            })),
            &mut 0,
        )?;
        page.add_ContentLoading(
            &ContentLoadingEventHandler::create(Box::new(move |_, args| {
                if let Some(args) = args {
                    let mut id = 0;
                    let mut error_page = Default::default();
                    args.NavigationId(&mut id)?;
                    args.IsErrorPage(&mut error_page)?;
                    if !error_page.as_bool() && loading.loading.get() == Some(id) {
                        if let Some(uri) = loading.requested.borrow().as_deref() {
                            loading.site.access.commit(uri);
                        }
                        loading.send(HostEvent::Committed);
                    }
                }
                Ok(())
            })),
            &mut 0,
        )?;
        page.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |page, args| {
                if let (Some(page), Some(args)) = (page, args) {
                    let mut id = 0;
                    args.NavigationId(&mut id)?;
                    if finished.loading.get() != Some(id) {
                        return Ok(());
                    }
                    finished.loading.set(None);
                    let requested = finished.requested.take();
                    let mut success = Default::default();
                    args.IsSuccess(&mut success)?;
                    finished.report(
                        &page,
                        if success.as_bool() {
                            None
                        } else {
                            requested.clone()
                        },
                    );
                    if !success.as_bool() {
                        let mut status = Default::default();
                        args.WebErrorStatus(&mut status)?;
                        if let Some(failure) = failure(status)
                            && let Some(uri) = requested
                        {
                            finished.site.leave();
                            if failure == Failure::Certificate
                                && status != COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED
                            {
                                finished.site.failed.replace(Some((id, uri.clone())));
                            }
                            finished.failed(&uri, failure);
                        }
                    }
                }
                Ok(())
            })),
            &mut 0,
        )?;
        page.add_HistoryChanged(
            &HistoryChangedEventHandler::create(Box::new(move |page, _| history(page))),
            &mut 0,
        )?;
        page.add_SourceChanged(
            &SourceChangedEventHandler::create(Box::new(move |page, _| address(page))),
            &mut 0,
        )?;
        page.add_DocumentTitleChanged(
            &webview2_com::DocumentTitleChangedEventHandler::create(Box::new(move |page, _| {
                changed(page)
            })),
            &mut 0,
        )?;
        page.add_ScriptDialogOpening(
            &ScriptDialogOpeningEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                if dialog.inline.is_some() {
                    // Returning without Accept or a deferral dismisses the dialog.
                    return Ok(());
                }
                let mut kind = Default::default();
                args.Kind(&mut kind)?;
                let kind = match kind {
                    COREWEBVIEW2_SCRIPT_DIALOG_KIND_ALERT => DialogKind::Alert,
                    COREWEBVIEW2_SCRIPT_DIALOG_KIND_CONFIRM => DialogKind::Confirm,
                    COREWEBVIEW2_SCRIPT_DIALOG_KIND_PROMPT => DialogKind::Prompt,
                    _ => return Ok(()),
                };
                let mut message = Default::default();
                let mut value = Default::default();
                args.Message(&mut message)?;
                let message = CoTaskMemPWSTR::from(message).to_string();
                args.DefaultText(&mut value)?;
                let default_value = CoTaskMemPWSTR::from(value).to_string();
                let deferral = args.GetDeferral()?;
                dialog.dialog.answer(false, None);
                dialog.dialog.0.replace(Some((args, deferral)));
                dialog.send(HostEvent::Dialog(Dialog {
                    kind,
                    message,
                    default_value,
                }));
                Ok(())
            })),
            &mut 0,
        )?;
        page.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |page, _| {
                if let Some(page) = page {
                    let mut uri = Default::default();
                    page.Source(&mut uri)?;
                    state.site.leave();
                    state.failed(&CoTaskMemPWSTR::from(uri).to_string(), Failure::Crashed);
                }
                Ok(())
            })),
            &mut 0,
        )?;
    }
    Ok(())
}

fn failure(status: COREWEBVIEW2_WEB_ERROR_STATUS) -> Option<Failure> {
    Some(match status {
        COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED => return None,
        COREWEBVIEW2_WEB_ERROR_STATUS_CANNOT_CONNECT
        | COREWEBVIEW2_WEB_ERROR_STATUS_SERVER_UNREACHABLE => Failure::Refused,
        COREWEBVIEW2_WEB_ERROR_STATUS_HOST_NAME_NOT_RESOLVED => Failure::HostNotFound,
        COREWEBVIEW2_WEB_ERROR_STATUS_TIMEOUT => Failure::TimedOut,
        COREWEBVIEW2_WEB_ERROR_STATUS_DISCONNECTED => Failure::Offline,
        COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_ABORTED
        | COREWEBVIEW2_WEB_ERROR_STATUS_CONNECTION_RESET => Failure::ConnectionLost,
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT
        | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED
        | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID
        | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED => Failure::Certificate,
        COREWEBVIEW2_WEB_ERROR_STATUS_REDIRECT_FAILED => Failure::TooManyRedirects,
        _ => Failure::Other(format!("WebView2 navigation error {}", status.0)),
    })
}

impl WebView for WindowsWebView {
    fn set_frame(&mut self, frame: Frame) {
        self.frame = frame;
        self.place();
    }

    fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
        self.place();
    }

    fn covers(&self) -> bool {
        self.state.inline.is_none()
    }

    fn cover(&mut self, picture: Option<Answer<Vec<u8>>>) {
        self.clip.clear(self.native().raw().hwnd());
        self.yield_input(picture.is_some());
        if let Some(answer) = picture {
            overlay::capture(&self.page(), answer);
        }
    }

    fn clip_dialog(&mut self, card: Frame, radius: f32, menu: Option<Frame>) -> bool {
        self.yield_input(true);
        self.clip
            .apply(self.native().raw().hwnd(), self.frame, card, radius, menu)
    }

    fn set_dark(&mut self, dark: bool) {
        if let Some(surface) = &self.state.inline {
            surface.set_dark(dark);
        } else {
            scripts::set_dark(&self.page(), dark, None);
        }
    }

    fn request_dark(&mut self, dark: bool, answer: Answer<()>) {
        scripts::set_dark(&self.page(), dark, Some(answer));
    }

    fn load(&mut self, target: &Target) {
        let uri = match target {
            Target::Web(uri) => Some(uri.clone()),
            Target::File { path, root } => self.state.files.grant(path, root),
        };
        let Some(uri) = uri else {
            self.state.failed(&target.address(), Failure::FileMissing);
            return;
        };
        if let Err(error) = self.native().raw().load_url(&uri) {
            self.state.failed(&uri, Failure::Other(error.to_string()));
        }
    }

    fn load_page(&mut self, html: &str) {
        if let Some(surface) = &self.state.inline {
            surface.load(html);
        }
    }

    fn go_back(&mut self) {
        // SAFETY: Calls go to the live, UI-thread-owned view.
        let _ = unsafe { self.page().GoBack() };
    }

    fn go_forward(&mut self) {
        // SAFETY: Calls go to the live, UI-thread-owned view.
        let _ = unsafe { self.page().GoForward() };
    }

    fn reload(&mut self) {
        // SAFETY: Calls go to the live, UI-thread-owned view.
        let _ = unsafe { self.page().Reload() };
    }

    fn stop(&mut self) {
        // SAFETY: Calls go to the live, UI-thread-owned view.
        let _ = unsafe { self.page().Stop() };
    }

    fn find(&mut self, find: &Find, marks: &Marks) {
        let events = self.state.events.clone();
        self.script(
            &format!("return {};", find::script(find, marks)),
            World::Tern,
            move |answer| {
                let found = answer.as_deref().ok().and_then(find::parse);
                let _ = events.send(HostEvent::Found(found));
            },
        );
    }

    fn focus(&mut self) {
        if !self.state.covered.get() && !self.viewport.defer_focus(true) {
            let _ = self.native().raw().focus();
        }
    }

    fn blur(&mut self) {
        self.viewport.defer_focus(false);
        let _ = self.native().raw().focus_parent();
    }

    fn set_viewport(&mut self, size: Option<(u32, u32)>, scale: f64) {
        if let Some(surface) = &self.state.inline {
            surface.zoom(scale);
        } else {
            let _ = self.native().set_zoom(scale);
            self.viewport.resize(&self.native, size);
        }
    }

    fn viewport_ready(&self) -> Result<bool, &'static str> {
        self.viewport.ready()
    }

    fn share_wheel(&mut self, wheel: Option<SharedWheel>) {
        if let Some(surface) = &self.state.inline {
            surface.wheel.replace(wheel);
        }
    }

    fn point(&mut self, pointer: Pointer) {
        if let Some(surface) = &self.state.inline {
            surface.point(pointer);
        }
    }

    fn evaluate(&mut self, script: &str, world: World, answer: Answer<String>) {
        self.script(script, world, move |result| {
            let _ = answer.send(result);
        });
    }

    fn picture(&mut self, detail: Detail, answer: Answer<Screenshot>) {
        if let Some(surface) = &self.state.inline {
            surface.picture(answer);
        } else {
            scripts::picture(self.page(), detail, self.native().zoom(), answer);
        }
    }

    fn still(&mut self, part: Frame, answer: Answer<Still>) {
        if let Some(surface) = &self.state.inline {
            surface.still(part, answer);
            return;
        }
        let _ = answer.send(Err(
            "Inline rendering is unavailable in the Windows browser preview.".into(),
        ));
    }

    fn answer_dialog(&mut self, accept: bool, text: Option<&str>) {
        self.state.dialog.answer(accept, text);
    }

    fn edit(&mut self, edit: Edit) {
        let command = match edit {
            Edit::Undo => "undo",
            Edit::Redo => "redo",
            Edit::Copy => "copy",
            Edit::Cut => "cut",
            Edit::Paste => "paste",
            Edit::SelectAll => "selectAll",
        };
        if let Some(view) = self.native.get() {
            let _ = view
                .raw()
                .evaluate_script(&format!("document.execCommand('{command}');"));
        }
    }
}

impl Drop for WindowsWebView {
    fn drop(&mut self) {
        self.state
            .document
            .set(self.state.document.get().wrapping_add(1));
        self.state.site.leave();
        self.state.dialog.answer(false, None);
        if let Some(surface) = &self.state.inline {
            surface.close();
        }
    }
}
