//! The Mac app tab of the panel beside the conversation: it mirrors one
//! window of another Mac app and drives it with clicks and keys, as the
//! device tab does a simulator, without moving the user's pointer or taking
//! focus.
//!
//! With nothing mirrored it lists the windows to pick from, the apps to
//! launch, and the Mac apps the thread's Xcode project builds (`picker`,
//! `build`). A mirrored window has the controls rail beside it (`rail`), as
//! a device does. Without Screen Recording the tab asks for it instead.

mod build;
mod picker;
mod rail;

pub(crate) use rail::remote_menu;

use std::cell::Cell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::{ScrollableElement as _, ScrollbarAxis};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_devices::device::fit;
use tern_devices::mac_app::agent::{self, Plan};
use tern_devices::mac_app::apps::{self, LAUNCH_WAIT, RecentApps};
use tern_devices::mac_app::permissions::{self as access, Gate, Permission, Permissions};
use tern_devices::mac_app::windows::{self, AppGroup, AppWindow, Lost};
use tern_devices::mac_app::zoom::{self, Zoom};
use tern_devices::mac_app::{Picture, capture_size, key_press};
use tern_devices::mini_player;
use tern_protocol::mac_app::{MacAppAction, SharedWindow};
use tern_ui::banner::{self, Banner, Tone};
use tern_ui::look::Lucide;

use crate::corners;
use crate::mac_app::{self, Button as MouseKind, Capture, Modifiers, Mouse, RunningApp, Target};
use crate::place::{Float, OpenWindow, Place};

gpui_kit::actions!(
    tern,
    [
        /// Shows the Mac app tab, or hides it.
        ToggleMacApp
    ]
);

/// Asks the workspace to close the tab.
pub struct CloseMacApp;

/// The window agents may see and drive changed: the one mirrored now, with
/// what macOS allows, or none. The workspace tells this Mac's server.
pub struct ShareWindow(pub Option<SharedWindow>);

/// The panel has something to say of what the user did to the window beside it, which only
/// its tab shows. Where that does not show, the workspace says it ([`MacAppPanel::take_note`]).
pub struct NoteCame;

impl EventEmitter<NoteCame> for MacAppPanel {}
impl EventEmitter<Float> for MacAppPanel {}
impl EventEmitter<OpenWindow> for MacAppPanel {}
impl EventEmitter<CloseMacApp> for MacAppPanel {}
impl EventEmitter<ShareWindow> for MacAppPanel {}

/// The space kept around the picture in the panel.
const MARGIN: f32 = 16.;
/// How often the window's frame is read again, to follow a move or resize,
/// and a launched app's windows looked for.
const FOLLOW: Duration = Duration::from_millis(500);
/// How long the note of a saved screenshot stays.
const SAVED_NOTE: Duration = Duration::from_secs(4);
/// How long tern waits for an app it asked to quit, to launch it again.
const QUIT_WAIT: Duration = Duration::from_secs(10);
/// An app's icon in the picker, in points.
const ICON: f32 = 16.;

pub struct MacAppPanel {
    focus: FocusHandle,
    /// Reads what macOS allows tern.
    check: fn() -> Permissions,
    permissions: Permissions,
    /// The windows to pick from, by app.
    groups: Vec<AppGroup>,
    /// App icons by process, and of the recent apps by path.
    icons: HashMap<IconKey, Option<Arc<Image>>>,
    recent: RecentApps,
    mirror: Option<Mirror>,
    /// What the tab says with no window mirrored.
    status: Option<Status>,
    /// A banner over the top of the picture.
    note: Option<Note>,
    /// Whether the user put away the banner that clicks and keys need
    /// Accessibility, for the window mirrored now.
    access_note_hidden: bool,
    /// Text an input method is composing, shown until it is sent.
    marked: Option<String>,
    /// The button held down on the picture.
    pressed: Option<MouseKind>,
    /// Where the panel draws the picture.
    place: Place,
    /// The part of the panel the picture shows in, which a picture bigger
    /// than it scrolls in.
    viewport: Rc<Cell<Bounds<Pixels>>>,
    /// How wide the picture was last drawn, in any place, to capture at.
    drawn: Rc<Cell<Pixels>>,
    /// Pixels a point on the display tern draws on.
    scale: f32,
    zoom: Zoom,
    scroll: ScrollHandle,
    /// The mirrored window's shape, kept after its app quits so a floating
    /// player stays to say so.
    aspect: Option<f32>,
    /// Whether the screen shows in a window of its own too.
    in_window: bool,
    screenshot_pending: bool,
    /// The window last told to this Mac's server for agents.
    shared: Option<SharedWindow>,
    /// The thread's folder, where an Xcode project is looked for.
    folder: Option<PathBuf>,
    xcode: build::Xcode,
    build: Option<build::Build>,
    /// Whether the picker's build log is open.
    log_open: bool,
    log_scroll: ScrollHandle,
    _follow: Task<()>,
    /// Hands the capture's pictures to the panel.
    _pictures: Option<Task<()>>,
    /// Launching an app, or quitting one to launch it again.
    _launch: Option<Task<()>>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum IconKey {
    App(i32),
    File(PathBuf),
}

struct Mirror {
    window: AppWindow,
    app: RunningApp,
    capture: Capture,
    picture: Option<mac_app::Picture>,
    /// The pixel size the capture was asked for.
    pixels: (usize, usize),
    /// Whether the app's defaults keep it light, once read.
    kept_light: Option<bool>,
}

/// What the tab says in place of a mirror.
#[derive(Clone)]
enum Status {
    /// An app is launching, and tern waits for its first window.
    Opening {
        name: String,
        /// Its process, once AppKit started it.
        pid: Option<i32>,
        since: Instant,
    },
    /// The mirrored app quit.
    Quit(RunningApp),
    /// The mirrored window closed, and its app shows no other.
    Closed(RunningApp),
    /// An app did not open, or opened no window.
    Failed(SharedString),
}

#[derive(Clone)]
enum Note {
    Error(SharedString),
    Saved(SharedString),
}

enum Update {
    Picture(mac_app::Picture),
    Error(String),
}

impl MacAppPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self::with_permissions(mac_app::permissions, cx)
    }

    /// The tab, with `check` reading what macOS allows, as an example shows
    /// it before Screen Recording is allowed.
    pub fn with_permissions(check: fn() -> Permissions, cx: &mut Context<Self>) -> Self {
        let follow = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(FOLLOW).await;
                let followed = this.update(cx, |this, cx| {
                    this.follow(cx);
                    this.announce(cx);
                });
                if followed.is_err() {
                    break;
                }
            }
        });
        let mut panel = Self {
            focus: cx.focus_handle(),
            check,
            permissions: check(),
            groups: Vec::new(),
            icons: HashMap::new(),
            recent: RecentApps::load(),
            mirror: None,
            status: None,
            note: None,
            access_note_hidden: false,
            marked: None,
            pressed: None,
            place: Place::default(),
            viewport: Rc::default(),
            drawn: Rc::default(),
            scale: 2.,
            zoom: Zoom::default(),
            scroll: ScrollHandle::new(),
            aspect: None,
            in_window: false,
            screenshot_pending: false,
            shared: None,
            folder: None,
            xcode: build::Xcode::default(),
            build: None,
            log_open: false,
            log_scroll: ScrollHandle::new(),
            _follow: follow,
            _pictures: None,
            _launch: None,
        };
        panel.refresh(cx);
        panel
    }

    /// The name the tab shows: the mirrored app's, else the tab's own.
    pub fn name(&self, cx: &App) -> SharedString {
        match &self.mirror {
            Some(mirror) => mirror.app.name.clone().into(),
            None => crate::text::t(cx).mac_app.tab.into(),
        }
    }

    /// The window mirrored now, which agents see and drive through
    /// [`Self::agent_request`].
    pub fn mirrored(&self) -> Option<&AppWindow> {
        self.mirror.as_ref().map(|mirror| &mirror.window)
    }

    /// What the tab shares with this Mac's server for agents: the window
    /// mirrored now, with what macOS allows.
    pub fn shared(&self) -> Option<SharedWindow> {
        self.mirrored()
            .map(|window| agent::shared(window, self.permissions))
    }

    /// Tells the workspace when what the tab shares changed. The tab reads
    /// the window again every [`FOLLOW`], so a change reaches agents within
    /// that.
    fn announce(&mut self, cx: &mut Context<Self>) {
        let shared = self.shared();
        if shared != self.shared {
            self.shared.clone_from(&shared);
            cx.emit(ShareWindow(shared));
        }
    }

    /// Does an agent's `action` on window `window_id`, which must be the one
    /// mirrored now, as it is now. The task answers what it did, or why it
    /// did not, and never claims what macOS refused.
    pub fn agent_request(
        &self,
        window_id: u32,
        action: MacAppAction,
        cx: &mut Context<Self>,
    ) -> Task<Result<serde_json::Value, String>> {
        let permissions = (self.check)();
        let prepared = agent::window_for(window_id, self.mirrored(), permissions, &action)
            .and_then(|_| {
                let window = mac_app::window(window_id).ok_or_else(|| {
                    "The mirrored window closed. Call mac_app_status to see what is shared now."
                        .to_owned()
                })?;
                let plan = agent::plan(&action, window.frame.size())?;
                Ok((window, plan))
            });
        let (window, plan) = match prepared {
            Ok(prepared) => prepared,
            Err(why) => return Task::ready(Err(why)),
        };
        let (width, height) = window.frame.size();
        let about = serde_json::json!({
            "app": window.app, "title": window.title, "width": width, "height": height,
        });
        let target = Target {
            pid: window.pid,
            window: window.id,
            frame: window.frame,
        };
        cx.background_spawn(async move {
            match plan {
                Plan::Screenshot => {
                    let png = agent_screenshot(window.id)?;
                    Ok(serde_json::json!({ "png": png, "window": about }))
                }
                Plan::Input(steps) => {
                    mac_app::perform(&target, &steps)?;
                    Ok(serde_json::json!({ "done": true, "window": about }))
                }
            }
        })
    }

    /// Where input to the mirrored window goes.
    pub fn target(&self) -> Option<Target> {
        let window = &self.mirror.as_ref()?.window;
        Some(Target {
            pid: window.pid,
            window: window.id,
            frame: window.frame,
        })
    }

    /// Tells the tab the folder of the thread on screen, where it looks for
    /// an Xcode project to build.
    pub fn set_folder(&mut self, folder: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.folder != folder {
            self.folder = folder;
            self.read_xcode(cx);
        }
    }

    pub fn set_in_window(&mut self, in_window: bool, cx: &mut Context<Self>) {
        if self.in_window != in_window {
            self.in_window = in_window;
            cx.notify();
        }
    }

    fn gate(&self) -> Gate {
        access::gate(self.permissions)
    }

    /// Reads the windows again, and what macOS allows.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.permissions = (self.check)();
        self.groups = windows::group(mac_app::windows(), own_pid());
        let shown: Vec<i32> = self.groups.iter().map(|group| group.pid).collect();
        self.icons.retain(|key, _| match key {
            IconKey::App(pid) => shown.contains(pid),
            IconKey::File(_) => true,
        });
        for pid in shown {
            self.icons
                .entry(IconKey::App(pid))
                .or_insert_with(|| icon(mac_app::app_icon(pid, f64::from(ICON))));
        }
        for app in self.recent.list() {
            self.icons
                .entry(IconKey::File(app.clone()))
                .or_insert_with(|| icon(mac_app::file_icon(app, f64::from(ICON))));
        }
        cx.notify();
    }

    fn icon(&self, key: &IconKey) -> Option<Arc<Image>> {
        self.icons.get(key).cloned().flatten()
    }

    /// Starts mirroring `window`, at the pixel density of this display.
    fn pick(&mut self, window: AppWindow, cx: &mut Context<Self>) {
        let app = mac_app::running_app(window.pid).unwrap_or_else(|| RunningApp {
            pid: window.pid,
            name: window.app.clone(),
            bundle: None,
            bundle_id: None,
        });
        let (updates, mut received) = tokio::sync::mpsc::unbounded_channel();
        let errors = updates.clone();
        let scale = f64::from(self.scale);
        let pixels = capture_size(window.frame.size(), 0., scale);
        let capture = Capture::start(
            window.id,
            pixels,
            move |picture| {
                let _ = updates.send(Update::Picture(picture));
            },
            move |error| {
                let _ = errors.send(Update::Error(error));
            },
        );
        // The same app keeps what was read of it.
        let kept_light = self
            .mirror
            .as_ref()
            .filter(|mirror| mirror.app.pid == app.pid)
            .and_then(|mirror| mirror.kept_light);
        let changed_app = kept_light.is_none();
        self.aspect = Some(aspect(&window));
        self.mirror = Some(Mirror {
            window,
            app,
            capture,
            picture: None,
            pixels,
            kept_light,
        });
        self.status = None;
        self.note = None;
        self.access_note_hidden = false;
        if changed_app {
            self.read_appearance(cx);
        }
        // Keeps only the latest picture of those waiting, so a slow redraw
        // never falls behind.
        self._pictures = Some(cx.spawn(async move |this, cx| {
            while let Some(mut update) = received.recv().await {
                while let Ok(next) = received.try_recv() {
                    update = next;
                }
                if this
                    .update(cx, |this, cx| this.receive(update, cx))
                    .is_err()
                {
                    break;
                }
            }
        }));
        cx.notify();
    }

    fn receive(&mut self, update: Update, cx: &mut Context<Self>) {
        match update {
            Update::Picture(picture) => {
                if let Some(mirror) = &mut self.mirror {
                    mirror.picture = Some(picture);
                }
            }
            Update::Error(error) => self.note = Some(Note::Error(error.into())),
        }
        cx.notify();
    }

    /// Goes back to the list of windows.
    fn stop(&mut self, cx: &mut Context<Self>) {
        self.mirror = None;
        self.status = None;
        self.note = None;
        self._pictures = None;
        self.refresh(cx);
    }

    /// Reads the mirrored window's frame again and captures at the size its
    /// picture is drawn; follows the window when it closes; mirrors a
    /// launched app's first window; and reads again what macOS allows
    /// while the tab waits for it.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let before = self.permissions;
        self.permissions = (self.check)();
        if self.permissions != before {
            self.refresh(cx);
        }
        if let Some(Status::Opening { pid, since, .. }) = &self.status {
            let (pid, since) = (*pid, *since);
            self.find_launched(pid, since, cx);
            return;
        }
        let drawn = f32::from(self.drawn.get());
        let Some(mirror) = &mut self.mirror else {
            return;
        };
        let Some(window) = mac_app::window(mirror.window.id) else {
            let pid = mirror.app.pid;
            let all = mac_app::windows();
            match windows::lost(pid, mac_app::is_running(pid), &all, own_pid()) {
                Lost::Next(window) => self.pick(window, cx),
                Lost::Quit => self.end(Status::Quit, cx),
                Lost::Closed => self.end(Status::Closed, cx),
            }
            return;
        };
        let pixels = capture_size(window.frame.size(), drawn, f64::from(self.scale));
        if pixels != mirror.pixels {
            mirror.capture.resize(pixels);
            mirror.pixels = pixels;
            cx.notify();
        }
        if window.frame != mirror.window.frame || window.title != mirror.window.title {
            self.aspect = Some(aspect(&window));
            mirror.window = window;
            cx.notify();
        }
    }

    /// Stops mirroring, as the app quit or the window closed.
    fn end(&mut self, status: fn(RunningApp) -> Status, cx: &mut Context<Self>) {
        let Some(mirror) = self.mirror.take() else {
            return;
        };
        self._pictures = None;
        self.pressed = None;
        self.status = Some(status(mirror.app));
        self.refresh(cx);
    }

    /// Mirrors the first window of the app launching, once it shows one.
    fn find_launched(&mut self, pid: Option<i32>, since: Instant, cx: &mut Context<Self>) {
        let first = pid.and_then(|pid| {
            windows::group(mac_app::windows(), own_pid())
                .into_iter()
                .find(|group| group.pid == pid)
                .and_then(|group| group.windows.into_iter().next())
        });
        match first {
            Some(window) => self.pick(window, cx),
            None if since.elapsed() > LAUNCH_WAIT => {
                let failed = crate::text::t(cx).mac_app.no_window_opened;
                self.status = Some(Status::Failed(failed.into()));
                cx.notify();
            }
            None => {}
        }
    }

    /// Asks for the app to launch, and remembers it.
    fn pick_app(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: false,
            prompt: Some(crate::text::t(cx).mac_app.open.into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let Some(app) = paths.into_iter().next().filter(|path| apps::is_app(path)) else {
                return;
            };
            let _ = this.update(cx, |this, cx| this.launch(app, Vec::new(), cx));
        })
        .detach();
    }

    /// Launches the app at `app` behind tern and mirrors its first window,
    /// once the apps in `quitting` quit, as an app launched again does.
    fn launch(&mut self, app: PathBuf, quitting: Vec<i32>, cx: &mut Context<Self>) {
        self.recent.launched(app.clone());
        self.icons
            .entry(IconKey::File(app.clone()))
            .or_insert_with(|| icon(mac_app::file_icon(&app, f64::from(ICON))));
        self.mirror = None;
        self._pictures = None;
        self.note = None;
        self.status = Some(Status::Opening {
            name: apps::app_name(&app),
            pid: None,
            since: Instant::now(),
        });
        for pid in &quitting {
            mac_app::quit(*pid);
        }
        let (started, mut done) = tokio::sync::oneshot::channel();
        self._launch = Some(cx.spawn(async move |this, cx| {
            let waited = Instant::now();
            while quitting.iter().any(|pid| mac_app::is_running(*pid)) {
                if waited.elapsed() > QUIT_WAIT {
                    let _ = this.update(cx, |this, cx| {
                        let failed = crate::text::t(cx).mac_app.open_failed;
                        this.status = Some(Status::Failed(failed.into()));
                        cx.notify();
                    });
                    return;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
            }
            mac_app::launch(&app, false, move |result| {
                let _ = started.send(result);
            });
            let result = loop {
                match done.try_recv() {
                    Ok(result) => break result,
                    Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {
                        cx.background_executor()
                            .timer(Duration::from_millis(100))
                            .await;
                    }
                    Err(_) => break Err(String::new()),
                }
            };
            let _ = this.update(cx, |this, cx| {
                let Some(Status::Opening { pid, since, .. }) = &mut this.status else {
                    return;
                };
                match result {
                    Ok(started) => {
                        *pid = Some(started);
                        let since = *since;
                        this.find_launched(Some(started), since, cx);
                    }
                    Err(error) => {
                        let failed = crate::text::t(cx).mac_app.open_failed;
                        let message = match error.is_empty() {
                            true => failed.to_owned(),
                            false => format!("{failed} {error}"),
                        };
                        this.status = Some(Status::Failed(message.into()));
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Launches the app that quit, or whose window closed, again.
    fn relaunch(&mut self, app: &RunningApp, cx: &mut Context<Self>) {
        let Some(bundle) = app.bundle.clone() else {
            return;
        };
        let quitting = Some(app.pid)
            .filter(|pid| mac_app::is_running(*pid))
            .into_iter()
            .collect();
        self.launch(bundle, quitting, cx);
    }

    /// Reads whether the mirrored app's defaults keep it light.
    fn read_appearance(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self
            .mirror
            .as_ref()
            .and_then(|mirror| mirror.app.bundle_id.clone())
        else {
            return;
        };
        let read = cx.background_executor().spawn({
            let id = id.clone();
            async move {
                std::process::Command::new("/usr/bin/defaults")
                    .args(["read", &id, apps::KEEP_LIGHT_KEY])
                    .output()
                    .map(|output| apps::keeps_light(&String::from_utf8_lossy(&output.stdout)))
                    .unwrap_or(false)
            }
        });
        cx.spawn(async move |this, cx| {
            let kept_light = read.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(mirror) = &mut this.mirror
                    && mirror.app.bundle_id.as_deref() == Some(id.as_str())
                {
                    mirror.kept_light = Some(kept_light);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Keeps the mirrored app light, or lets it follow macOS again, and
    /// launches it again so it reads that.
    fn change_appearance(&mut self, change: apps::AppearanceChange, cx: &mut Context<Self>) {
        let Some(mirror) = &self.mirror else {
            return;
        };
        let (Some(id), Some(_)) = (mirror.app.bundle_id.clone(), mirror.app.bundle.clone()) else {
            return;
        };
        let app = mirror.app.clone();
        let written = cx.background_executor().spawn(async move {
            std::process::Command::new("/usr/bin/defaults")
                .args(apps::appearance_defaults(&id, change))
                .status()
                .is_ok_and(|status| status.success())
        });
        cx.spawn(async move |this, cx| {
            // Deleting a key the app never had fails, and changes nothing.
            let _ = written.await;
            let _ = this.update(cx, |this, cx| this.relaunch(&app, cx));
        })
        .detach();
    }

    /// Takes a picture of the mirrored window at its full size, copies it
    /// and saves it to Downloads, as the device tab saves its screenshots.
    fn screenshot(&mut self, cx: &mut Context<Self>) {
        let Some(mirror) = &self.mirror else {
            return;
        };
        if self.screenshot_pending {
            return;
        }
        let id = mirror.window.id;
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis());
        let name = tern_devices::controls::screenshot_file_name(&mirror.app.name, millis);
        self.screenshot_pending = true;
        self.note = None;
        let shot = cx.background_executor().spawn(async move {
            let downloads = tern_core::dirs::home()
                .unwrap_or_default()
                .join("Downloads");
            std::fs::create_dir_all(&downloads).map_err(|error| error.to_string())?;
            let png = mac_app::screenshot(id, &downloads.join(&name))?;
            Ok::<_, String>((name, png))
        });
        cx.spawn(async move |this, cx| {
            let shot = shot.await;
            let saved = shot.is_ok();
            let shown = this.update(cx, |this, cx| {
                this.screenshot_pending = false;
                let strings = crate::text::t(cx).mac_app;
                this.note = Some(match shot {
                    Ok((name, png)) => {
                        let image = Image::from_bytes(ImageFormat::Png, png);
                        cx.write_to_clipboard(ClipboardItem::new_image(&image));
                        Note::Saved((strings.screenshot_saved)(&name).into())
                    }
                    Err(_) => Note::Error(strings.screenshot_failed.into()),
                });
                cx.emit(NoteCame);
                cx.notify();
            });
            if shown.is_ok() && saved {
                cx.background_executor().timer(SAVED_NOTE).await;
                let _ = this.update(cx, |this, cx| {
                    if matches!(this.note, Some(Note::Saved(_))) {
                        this.note = None;
                        cx.notify();
                    }
                });
            }
        })
        .detach();
        cx.notify();
    }

    /// Gives what the tab would say over the picture, for a place that says it instead, and
    /// whether that is a failure.
    pub fn take_note(&mut self, cx: &mut Context<Self>) -> Option<(SharedString, bool)> {
        let note = self.note.take()?;
        cx.notify();
        Some(match note {
            Note::Error(text) => (text, true),
            Note::Saved(text) => (text, false),
        })
    }

    fn set_zoom(&mut self, zoom: Zoom, cx: &mut Context<Self>) {
        self.zoom = zoom;
        self.scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }

    /// Fits the picture again, from the top left, and clears the note over
    /// it.
    fn reset_view(&mut self, cx: &mut Context<Self>) {
        self.note = None;
        self.set_zoom(Zoom::Fit, cx);
    }

    /// Where `position`, in window coordinates, falls in the mirrored window
    /// drawn at `bounds`.
    fn to_window(&self, position: Point<Pixels>, bounds: Bounds<Pixels>) -> Option<(f64, f64)> {
        let mirror = self.mirror.as_ref()?;
        picture(bounds).to_window(
            mirror.window.frame.size(),
            (f32::from(position.x), f32::from(position.y)),
        )
    }

    /// Whether `position` is on the picture, where it shows.
    fn on_picture(&self, position: Point<Pixels>, bounds: Bounds<Pixels>) -> bool {
        let viewport = self.viewport.get();
        picture(bounds).contains((f32::from(position.x), f32::from(position.y)))
            && (viewport.size.width <= px(0.) || viewport.contains(&position))
    }

    fn mouse(
        &mut self,
        kind: Mouse,
        position: Point<Pixels>,
        bounds: Bounds<Pixels>,
        clicks: usize,
        modifiers: &gpui_kit::Modifiers,
    ) {
        let (Some(target), Some(at)) = (self.target(), self.to_window(position, bounds)) else {
            return;
        };
        mac_app::mouse(&target, kind, at, clicks as i64, held(modifiers));
    }

    fn mouse_down(
        &mut self,
        event: &MouseDownEvent,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let button = match event.button {
            MouseButton::Left => MouseKind::Left,
            MouseButton::Right => MouseKind::Right,
            _ => return,
        };
        if !self.on_picture(event.position, bounds) {
            return;
        }
        window.focus(&self.focus, cx);
        self.pressed = Some(button);
        // The remote takes no part in a drag that goes on over it.
        cx.notify();
        self.mouse(
            Mouse::Down(button),
            event.position,
            bounds,
            event.click_count,
            &event.modifiers,
        );
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, bounds: Bounds<Pixels>) {
        match self.pressed {
            Some(button) => self.mouse(
                Mouse::Drag(button),
                event.position,
                bounds,
                1,
                &event.modifiers,
            ),
            None if self.on_picture(event.position, bounds) => {
                self.mouse(Mouse::Move, event.position, bounds, 1, &event.modifiers)
            }
            None => {}
        }
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, bounds: Bounds<Pixels>, cx: &mut Context<Self>) {
        let Some(button) = self.pressed.take() else {
            return;
        };
        cx.notify();
        self.mouse(
            Mouse::Up(button),
            event.position,
            bounds,
            event.click_count,
            &event.modifiers,
        );
    }

    fn scroll(&mut self, event: &ScrollEvent, bounds: Bounds<Pixels>, window: &Window) {
        let (Some(target), Some(at)) = (self.target(), self.to_window(event.position, bounds))
        else {
            return;
        };
        let delta = event.delta.pixel_delta(window.line_height());
        mac_app::scroll(
            &target,
            at,
            (f64::from(delta.x), f64::from(delta.y)),
            held(&event.modifiers),
        );
    }

    /// Sends a shortcut or a key that types nothing, such as an arrow, as
    /// it is. Other keys go on to the input method, which hands their text
    /// to [`EntityInputHandler::replace_text_in_range`].
    fn key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(target) = self.target() else {
            return;
        };
        let keystroke = &event.keystroke;
        let shortcut = keystroke.modifiers.platform || keystroke.modifiers.control;
        let Some(press) = key_press(&keystroke.key, keystroke.key_char.as_deref(), shortcut) else {
            return;
        };
        // Typed text, and any key while the input method composes, goes to
        // the input method.
        if press.text.is_some() || self.marked.is_some() {
            return;
        }
        mac_app::key(&target, press.code, None, held(&keystroke.modifiers));
        cx.stop_propagation();
    }

    fn type_text(&mut self, text: &str) {
        let Some(target) = self.target() else {
            return;
        };
        // One key per character, with the key that types it when there is
        // one, so an app that reads key codes sees the usual key.
        for character in text.chars() {
            let (code, character) = agent::typed_key(character);
            mac_app::key(&target, code, Some(&character), Modifiers::default());
        }
    }

    /// How many times as wide as it is tall the mirrored window is, while
    /// one is mirrored or its app has just quit.
    pub fn aspect(&self) -> Option<f32> {
        self.aspect
            .filter(|_| self.mirror.is_some() || self.status.is_some())
    }

    /// The mirrored window alone, filling `place` and taking its clicks and
    /// keys, for a place other than the panel; or what became of it. None
    /// while nothing is mirrored. The floating player's `card` has round
    /// corners.
    pub fn screen(
        &mut self,
        place: &Place,
        card: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let entity = cx.entity_id();
        let content = match &self.mirror {
            Some(mirror) => {
                let area = place.area.get();
                let size = fit(
                    aspect(&mirror.window),
                    f32::from(area.width),
                    f32::from(area.height),
                );
                let radii = card.then(|| mini_player::corner_radii([0.; 4]));
                self.render_picture(mirror, place, size, radii, cx)
            }
            // The player and the window go back to the panel to pick another.
            None => self.render_status(false, cx)?.into_any_element(),
        };
        let area = div()
            .id("mac-app-screen")
            .relative()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(place.measure(entity))
            .child(content);
        Some(self.take_input(area, place, cx).into_any_element())
    }

    /// Sends the clicks, drags and keys on `element` to the mirrored window,
    /// placed by the picture drawn in `place`. A drag that leaves the
    /// picture follows on to the window's edge.
    fn take_input(
        &self,
        element: Stateful<Div>,
        place: &Place,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let bounds = place.bounds.clone();
        let at = move || bounds.get();
        let (down_left, down_right, moved, up_left, up_right, out_left, out_right) = (
            at.clone(),
            at.clone(),
            at.clone(),
            at.clone(),
            at.clone(),
            at.clone(),
            at,
        );
        element
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event, _, cx| this.key_down(event, cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event, window, cx| {
                    this.mouse_down(event, down_left(), window, cx)
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event, window, cx| {
                    this.mouse_down(event, down_right(), window, cx)
                }),
            )
            .on_mouse_move(cx.listener(move |this, event, _, _| this.mouse_move(event, moved())))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, event, _, cx| this.mouse_up(event, up_left(), cx)),
            )
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(move |this, event, _, cx| this.mouse_up(event, up_right(), cx)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(move |this, event, _, cx| this.mouse_up(event, out_left(), cx)),
            )
            .on_mouse_up_out(
                MouseButton::Right,
                cx.listener(move |this, event, _, cx| this.mouse_up(event, out_right(), cx)),
            )
    }

    /// The window's picture at `size`, with corners of `radii` if any, taking
    /// scrolls and the input method's text.
    fn render_picture(
        &self,
        mirror: &Mirror,
        place: &Place,
        (width, height): (f32, f32),
        radii: Option<[f32; 4]>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (bounds, drawn) = (place.bounds.clone(), self.drawn.clone());
        let scrolled = place.bounds.clone();
        let entity = cx.entity();
        let focus = self.focus.clone();
        div()
            .id("mac-app-picture")
            .relative()
            .flex_none()
            .w(px(width))
            .h(px(height))
            .map(|this| match (mirror.picture.clone(), radii) {
                (Some(picture), Some(radii)) => {
                    this.child(corners::rounded_video(picture.0, radii))
                }
                (Some(picture), None) => this
                    .bg(cx.theme().muted)
                    .child(surface(picture.0).size_full().object_fit(ObjectFit::Fill)),
                (None, radii) => {
                    corners::round(this, radii.unwrap_or_default()).bg(cx.theme().muted)
                }
            })
            // A scroll on the picture is the app's, not the panel's.
            .on_scroll(cx.listener(move |this, event, window, cx| {
                cx.stop_propagation();
                this.scroll(event, scrolled.get(), window);
            }))
            .child(
                canvas(
                    move |area, _, _| {
                        bounds.set(area);
                        drawn.set(area.size.width);
                    },
                    move |area, _, window, cx| {
                        window.handle_input(
                            &focus,
                            ElementInputHandler::new(area, entity.clone()),
                            cx,
                        );
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .into_any_element()
    }

    /// The mirrored window in the panel with the rail beside it: fitted, or
    /// point for point and scrolled when it does not fit.
    fn render_mirror(&self, mirror: &Mirror, cx: &mut Context<Self>) -> AnyElement {
        let area = self.place.area.get();
        let beside = rail::RAIL_PILL + 2. * rail::RAIL_GAP;
        let space = (
            f32::from(area.width) - beside - 2. * MARGIN,
            f32::from(area.height) - 2. * MARGIN,
        );
        let size = if area.width > px(0.) {
            zoom::picture_size(self.zoom, mirror.window.frame.size(), space)
        } else {
            (0., 0.)
        };
        let overflows = size.0 > space.0 + 0.5 || size.1 > space.1 + 0.5;
        let picture = self.render_picture(mirror, &self.place, size, None, cx);
        let rail = self.render_rail(mirror, cx);
        let viewport = self.viewport.clone();
        let track = canvas(move |bounds, _, _| viewport.set(bounds), |_, _, _, _| {})
            .absolute()
            .top_0()
            .left_0()
            .size_full();
        if !overflows {
            return div()
                .relative()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(track)
                .child(
                    h_flex()
                        .items_center()
                        .gap(px(rail::RAIL_GAP))
                        .child(picture)
                        .child(rail),
                )
                .into_any_element();
        }
        h_flex()
            .size_full()
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(track)
                    .child(
                        div()
                            .id("mac-app-scroll")
                            .size_full()
                            .overflow_scroll()
                            .track_scroll(&self.scroll)
                            .child(div().p(px(MARGIN)).child(picture))
                            .scrollbar(&self.scroll, ScrollbarAxis::Both),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .h_full()
                    .flex()
                    .items_center()
                    .px(px(rail::RAIL_GAP))
                    .child(rail),
            )
            .into_any_element()
    }

    /// The banner over the top of the mirrored window: why a screenshot or
    /// the mirror failed, where a screenshot was saved, or that clicks and
    /// keys need Accessibility. It lies over the picture rather than pushing
    /// it down; the note of a saved screenshot goes on its own, and the rest
    /// stay until they are put away.
    fn render_note(&self, cx: &mut Context<Self>) -> Option<Banner> {
        let t = crate::text::t(cx);
        let strings = t.mac_app;
        if let Some(note) = &self.note {
            let banner = match note.clone() {
                Note::Error(text) => Banner::new("mac-app-note", Tone::Danger, text),
                Note::Saved(text) => {
                    Banner::new("mac-app-note", Tone::Info, text).icon(Lucide::Camera)
                }
            };
            return Some(banner.on_dismiss(
                t.dismiss,
                cx.listener(|this, _, _, cx| {
                    this.note = None;
                    cx.notify();
                }),
            ));
        }
        if self.access_note_hidden || self.gate() != (Gate::Open { input: false }) {
            return None;
        }
        Some(
            Banner::new(
                "mac-app-accessibility-note",
                Tone::Warning,
                strings.accessibility_note,
            )
            .icon(Lucide::ShieldAlert)
            .action(
                Button::new("mac-app-accessibility")
                    .outline()
                    .xsmall()
                    .label(strings.open_settings)
                    .on_click(|_, _, _| mac_app::ask_for(Permission::Accessibility)),
            )
            .on_dismiss(
                t.dismiss,
                cx.listener(|this, _, _, cx| {
                    this.access_note_hidden = true;
                    cx.notify();
                }),
            ),
        )
    }

    /// What became of an app with no window mirrored: it is opening, it
    /// quit, its window closed, or it did not open. In the panel it offers
    /// to pick another window.
    fn render_status(&self, in_panel: bool, cx: &mut Context<Self>) -> Option<Div> {
        let status = self.status.clone()?;
        let strings = crate::text::t(cx).mac_app;
        let (icon, title, detail, action): (Lucide, SharedString, Option<SharedString>, _) =
            match &status {
                Status::Opening { name, .. } => (
                    Lucide::LoaderCircle,
                    (strings.opening)(name).into(),
                    None,
                    None,
                ),
                Status::Quit(app) => (
                    Lucide::Power,
                    strings.app_quit.into(),
                    Some(app.name.clone().into()),
                    app.bundle
                        .is_some()
                        .then_some((strings.relaunch, app.clone())),
                ),
                Status::Closed(app) => (
                    Lucide::AppWindowMac,
                    strings.window_closed.into(),
                    Some(app.name.clone().into()),
                    None,
                ),
                Status::Failed(message) => (Lucide::CircleAlert, message.clone(), None, None),
            };
        let theme = cx.theme();
        let opening = matches!(status, Status::Opening { .. });
        Some(
            v_flex()
                .items_center()
                .gap_3()
                .max_w(px(280.))
                .px_4()
                .text_center()
                .child(match opening {
                    true => tern_ui::look::Spinner::new().large().into_any_element(),
                    false => Icon::new(icon)
                        .size_6()
                        .text_color(theme.muted_foreground)
                        .into_any_element(),
                })
                .child(
                    v_flex()
                        .gap_1()
                        .child(div().text_sm().font_medium().child(title))
                        .children(detail.map(|detail| {
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(detail)
                        })),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .children(action.map(|(label, app)| {
                            Button::new("mac-app-relaunch")
                                .primary()
                                .small()
                                .label(label)
                                .on_click(
                                    cx.listener(move |this, _, _, cx| this.relaunch(&app, cx)),
                                )
                        }))
                        .when(in_panel && !opening, |row| {
                            row.child(
                                Button::new("mac-app-choose")
                                    .outline()
                                    .small()
                                    .label(strings.choose_window)
                                    .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                            )
                        }),
                ),
        )
    }

    /// Asks for Screen Recording in place of a picture it cannot take.
    fn render_permission(&self, permission: Permission, cx: &mut Context<Self>) -> AnyElement {
        let strings = crate::text::t(cx).mac_app;
        let theme = cx.theme();
        let (title, body) = match permission {
            Permission::ScreenRecording => (
                strings.screen_recording_title,
                strings.screen_recording_body,
            ),
            Permission::Accessibility => (strings.accessibility_note, ""),
        };
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .p_6()
            .child(
                v_flex()
                    .max_w(px(320.))
                    .items_center()
                    .gap_3()
                    .text_center()
                    .child(
                        div()
                            .size_10()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(theme.muted)
                            .child(
                                Icon::new(Lucide::ShieldAlert)
                                    .size_5()
                                    .text_color(theme.muted_foreground),
                            ),
                    )
                    .child(div().text_sm().font_medium().child(title))
                    .when(!body.is_empty(), |this| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(body),
                        )
                    })
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("mac-app-open-settings")
                                    .primary()
                                    .small()
                                    .label(strings.open_settings)
                                    .on_click(move |_, _, _| mac_app::ask_for(permission)),
                            )
                            .child(
                                Button::new("mac-app-check-again")
                                    .outline()
                                    .small()
                                    .label(strings.check_again)
                                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(strings.restart_hint),
                    ),
            )
            .into_any_element()
    }
}

fn own_pid() -> i32 {
    std::process::id() as i32
}

/// A picture of window `id` for an agent, as base64 PNG. It goes through a
/// file of tern's own in the temporary folder, removed after.
fn agent_screenshot(id: u32) -> Result<String, String> {
    use base64::Engine as _;
    static TAKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let taken = TAKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("tern-mac-app-{}-{taken}.png", own_pid()));
    let png = mac_app::screenshot(id, &path);
    let _ = std::fs::remove_file(&path);
    let png = png.map_err(|why| format!("The screenshot failed: {why}."))?;
    Ok(base64::engine::general_purpose::STANDARD.encode(png))
}

/// How many times as wide as it is tall `window` is.
fn aspect(window: &AppWindow) -> f32 {
    (window.frame.width / window.frame.height.max(1.)) as f32
}

fn icon(png: Option<Vec<u8>>) -> Option<Arc<Image>> {
    png.map(|png| Arc::new(Image::from_bytes(ImageFormat::Png, png)))
}

/// The picture's place, from where it was drawn.
fn picture(bounds: Bounds<Pixels>) -> Picture {
    Picture {
        x: f32::from(bounds.origin.x),
        y: f32::from(bounds.origin.y),
        width: f32::from(bounds.size.width),
        height: f32::from(bounds.size.height),
    }
}

fn held(modifiers: &gpui_kit::Modifiers) -> Modifiers {
    Modifiers {
        command: modifiers.platform,
        shift: modifiers.shift,
        option: modifiers.alt,
        control: modifiers.control,
    }
}

/// The path of an app tern can launch again, as a recent app.
fn is_launchable(path: &Path) -> bool {
    apps::is_app(path) && path.exists()
}

impl EntityInputHandler for MacAppPanel {
    fn text_for_range(
        &mut self,
        _range: Range<usize>,
        _adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self
            .marked
            .as_ref()
            .map_or(0, |marked| marked.encode_utf16().count());
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked
            .as_ref()
            .map(|marked| 0..marked.encode_utf16().count())
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        // The input method gave up the composition without committing it.
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = None;
        self.type_text(text);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = (!new_text.is_empty()).then(|| new_text.to_owned());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // The candidate window opens at the picture's top left.
        Some(Bounds::new(element_bounds.origin, size(px(1.), px(16.))))
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Focusable for MacAppPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for MacAppPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.scale = window.scale_factor();
        let theme_background = cx.theme().background;
        let place = self.place.clone();
        let panel = cx.entity_id();
        let body = match (self.gate(), &self.mirror) {
            (Gate::Blocked(permission), _) => self.render_permission(permission, cx),
            (Gate::Open { .. }, Some(mirror)) => self.render_mirror(mirror, cx),
            (Gate::Open { .. }, None) => match self.render_status(true, cx) {
                Some(status) => div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(status)
                    .into_any_element(),
                None => self.render_picker(cx),
            },
        };
        let note = match self.gate() {
            Gate::Blocked(_) => None,
            Gate::Open { .. } if self.mirror.is_some() => self.render_note(cx),
            Gate::Open { .. } => None,
        };
        self.take_input(v_flex().id("mac-app-panel").size_full(), &place, cx)
            .bg(theme_background)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    // Measures the space so the picture fits it.
                    .child(place.measure(panel))
                    .child(body)
                    // Over the top of the picture, so it stays where it is.
                    .children(note.map(|note| banner::layer().child(note))),
            )
    }
}
