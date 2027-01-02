//! The screen of the device a thread has open, in a tab of the panel beside
//! the conversation: it turns with the device's screen, follows a foldable as
//! it folds, and takes touches. The device's frame, read from Xcode or drawn by
//! tern ([`look`]), can be drawn around it.
//!
//! The controls rail against its right edge is upstream's `DeviceControlsRail`:
//! the device's buttons, its settings, its tools, a screenshot, the panel's
//! actions and the choice of view. The tools open beside the device. While it
//! floats, the remote beside its card has the same buttons ([`rail`]), and its
//! tools a tab of their own.

mod android;
mod ax;
mod look;
mod rail;
mod simulator;
// Not on Linux, Windows: only macOS draws the frame into pictures it keeps.
#[cfg(all(test, target_os = "macos"))]
mod tests;
mod tools;

#[cfg(target_os = "macos")]
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_backend::Backend;
use tern_devices::DeviceKey;
use tern_devices::controls::{HomePress, HomePresses, RailInput};
use tern_devices::device::{
    Orientation, ScreenConfig, TouchPhase, android_touch_message, fit, orientation_message,
    touch_message, turn_message, turned_from,
};
use tern_devices::device_frame::FrameLayout;
use tern_devices::hub::AxElement;
use tern_devices::mini_player;
use tern_devices::server::{self as device_server, DeviceCallError, ScreenshotError};
use tern_devices::tools::docked;
use tern_protocol::device::{
    DeviceAction, DeviceActionInput, DeviceDetail, DeviceDetailInput, DevicePlatform, HostKind,
};

use crate::corners;
#[cfg(target_os = "macos")]
use crate::device_art::{DeviceArt, Overlay, cache};
use crate::place::{Float, OpenWindow, Place, placed};
use crate::prefs::{self, Prefs};
use tern_ui::banner::{self, Banner, Tone};
use tern_ui::look::Lucide;

pub(crate) use rail::{rail_button, remote_menu, window_item};
#[cfg(target_os = "macos")]
pub(crate) use rail::{rail_divider, rail_pill};
pub use simulator::{forget_turned_off, init};
pub use tools::DeviceTools;

/// The width the picture takes before the panel has been measured.
const PICTURE_WIDTH: f32 = 320.;
/// The space kept around the picture in the device's frame. The screen
/// alone fills the height, as upstream's flat view.
const PICTURE_MARGIN: f32 = 16.;
/// A rail button, upstream's `icon-sm`.
pub(crate) const RAIL_BUTTON: f32 = 28.;
/// The rail's pill: a button in `p-2` and a border.
pub(crate) const RAIL_PILL: f32 = RAIL_BUTTON + 2. * 8. + 2.;
/// The space between the device and the rail, and the rail and the
/// panel's edge.
pub(crate) const RAIL_GAP: f32 = 8.;
/// How long the note of a saved screenshot stays.
const SAVED_NOTE: Duration = Duration::from_secs(4);
/// How many pictures of the frame are kept, one for each place the screen
/// shows in at a time, and a few sizes while one is resized.
#[cfg(target_os = "macos")]
const OVERLAYS_KEPT: usize = 4;

/// Asks the workspace to send a helper message to the simulator.
pub struct DeviceInput(pub Vec<u8>);

/// Asks the workspace to show every device in place of this one, which
/// stays open on the server.
pub struct ShowDevices;

/// Asks the workspace to close the device's tab.
pub struct CloseDevicePanel;

/// Asks the workspace to close the device and turn it off, or for a device
/// a Simlock host lends, to give it back.
pub struct PowerOffDevice;

/// The panel has something to say of what the user did to the device beside it, which only
/// the device's tab shows. Where that does not show, the workspace says it
/// ([`DevicePanel::take_note`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteCame {
    /// Of a screenshot, or of turning the device off.
    Note,
    /// Why a setting could not be read or changed.
    SettingFailed,
}

impl EventEmitter<DeviceInput> for DevicePanel {}
impl EventEmitter<ShowDevices> for DevicePanel {}
impl EventEmitter<CloseDevicePanel> for DevicePanel {}
impl EventEmitter<PowerOffDevice> for DevicePanel {}
impl EventEmitter<NoteCame> for DevicePanel {}
impl EventEmitter<Float> for DevicePanel {}
impl EventEmitter<OpenWindow> for DevicePanel {}

pub struct DevicePanel {
    name: SharedString,
    /// The simulator's UDID, or the emulator's name.
    device: String,
    platform: DevicePlatform,
    /// The host the device runs on, and its kind once the server said.
    host_id: String,
    host_kind: Option<HostKind>,
    backend: Option<Backend>,
    /// The device's settings, as last read or changed on its host.
    detail: Option<DeviceDetail>,
    /// Whether a change of the device's settings is on its way.
    pending: bool,
    /// Counts what makes a read of the settings that began before it old: a
    /// change, the answer to one, and a restart.
    revision: usize,
    /// The revision of the read on its way.
    reading: Option<usize>,
    settled: simulator::Settled,
    /// Keeps the simulator's keyboard language the computer's.
    language: simulator::Language,
    /// Why the device's settings could not be read or changed.
    settings_error: Option<SharedString>,
    screenshot_pending: bool,
    /// What the last screenshot came to, where it was saved or why it
    /// failed, or why the device could not be turned off.
    note: Option<Note>,
    home: HomePresses,
    tasks: Vec<Task<()>>,
    screen: Option<ScreenConfig>,
    status: Option<SharedString>,
    /// Whether the screen is drawn anywhere. One that is not takes no video.
    drawn: bool,
    /// Whether the device closed and tern waits for it to restart, with its
    /// last picture under a note.
    waiting: bool,
    /// The stream of a simulator, while it is drawn.
    simulator: Option<device_server::Following>,
    android: android::Android,
    /// Held by the screen of a simulator that types what the computer types.
    simulator_focus: FocusHandle,
    #[cfg(not(target_os = "macos"))]
    frame: Option<std::sync::Arc<RenderImage>>,
    #[cfg(target_os = "macos")]
    frame: Option<tern_devices::device_video::Frame>,
    /// How the device looks, from the Xcode on this Mac, or `None` until that
    /// is read the first time. Of an Android device Xcode says nothing.
    #[cfg(target_os = "macos")]
    art: Option<Arc<DeviceArt>>,
    /// The Xcode setting the art was read with.
    read_with: Option<Option<String>>,
    #[cfg(target_os = "macos")]
    _reading: Option<Task<()>>,
    /// The pictures of the frame over the screen, and what each shows, the
    /// latest last: one for each place the screen shows in, such as the
    /// panel and a window of its own, at its size.
    #[cfg(target_os = "macos")]
    overlays: Vec<(Overlay, Arc<RenderImage>)>,
    /// The pictures being drawn.
    #[cfg(target_os = "macos")]
    drawing: Vec<(Overlay, Task<()>)>,
    /// The frame and screen as last laid out, turned, to place touches.
    shown: FrameLayout,
    /// Where the panel draws the picture.
    place: Place,
    touching: bool,
    /// Whether the screen shows in a window of its own too.
    in_window: bool,
    /// The tools beside the device or in their own tab, while they show.
    tools: Option<tools::ToolsState>,
    /// Whether they have a tab of their own, as the device floats.
    tools_in_tab: bool,
    /// The size of the whole tab, which says whether the tools sit beside
    /// the device or over it.
    tab: Place,
    /// Whether the frames of the device's accessibility elements show over
    /// its screen, and the frames last read. It stays on when the tools
    /// close, as upstream's.
    ax_overlay: Option<ax::Overlay>,
    /// What the server says of the device's host, when it says anything.
    host_diagnostics: Option<String>,
    _prefs: Subscription,
    _computer_language: Subscription,
}

/// A banner over the top of the screen.
#[derive(Clone)]
enum Note {
    Error(SharedString),
    Saved(SharedString),
}

/// The device a panel shows, and where it runs.
pub struct PanelDevice {
    pub name: String,
    /// The simulator's UDID, or the emulator's name.
    pub id: String,
    pub platform: DevicePlatform,
    pub host_id: String,
    pub host_kind: Option<HostKind>,
    /// What the server says of the device's host, which the tools show.
    pub host_diagnostics: Option<String>,
}

impl DevicePanel {
    pub fn new(device: PanelDevice, backend: Option<Backend>, cx: &mut Context<Self>) -> Self {
        let PanelDevice {
            name,
            id: device,
            platform,
            host_id,
            host_kind,
            host_diagnostics,
        } = device;
        // The frame setting redraws the panel, and the Xcode setting reads
        // the device's art again.
        let prefs = cx.observe_global::<Prefs>(|this, cx| {
            this.read_art(cx);
            cx.notify();
        });
        let this = cx.weak_entity();
        let computer_language = cx.on_keyboard_layout_change(move |cx| {
            let _ = this.update(cx, |this, cx| this.computer_switched(cx));
        });
        let mut panel = Self {
            name: name.into(),
            device,
            platform,
            host_id,
            host_kind,
            backend,
            detail: None,
            pending: false,
            revision: 0,
            reading: None,
            settled: simulator::Settled::default(),
            language: simulator::Language::default(),
            settings_error: None,
            screenshot_pending: false,
            note: None,
            home: HomePresses::default(),
            tasks: Vec::new(),
            screen: None,
            status: None,
            drawn: false,
            waiting: false,
            simulator: None,
            android: android::Android::new(cx),
            simulator_focus: cx.focus_handle(),
            frame: None,
            #[cfg(target_os = "macos")]
            art: (platform == DevicePlatform::Android).then(Arc::default),
            read_with: None,
            #[cfg(target_os = "macos")]
            _reading: None,
            #[cfg(target_os = "macos")]
            overlays: Vec::new(),
            #[cfg(target_os = "macos")]
            drawing: Vec::new(),
            shown: FrameLayout::bare(9., 19.5),
            place: Place::default(),
            touching: false,
            in_window: false,
            tools: None,
            tools_in_tab: false,
            tab: Place::default(),
            ax_overlay: None,
            host_diagnostics,
            _prefs: prefs,
            _computer_language: computer_language,
        };
        panel.read_art(cx);
        panel.read_settings(cx);
        panel
    }

    /// Says whether the screen is drawn anywhere. Its video comes only then,
    /// and the last picture stays meanwhile.
    pub fn set_drawn(&mut self, drawn: bool, cx: &mut Context<Self>) {
        if self.drawn != drawn {
            self.drawn = drawn;
            self.follow(cx);
            // An agent or another thread can have switched the keyboard
            // meanwhile.
            if drawn && self.platform == DevicePlatform::Ios {
                self.read_settings(cx);
            }
        }
    }

    /// Says whether the device closed and may restart, which a note over the
    /// last picture tells.
    pub fn set_waiting(&mut self, waiting: bool, cx: &mut Context<Self>) {
        if self.waiting != waiting {
            self.waiting = waiting;
            self.follow(cx);
            self.forget_language(cx);
            // A simulator that restarted forgot its keyboard.
            if !waiting && self.platform == DevicePlatform::Ios {
                self.settled = simulator::Settled::default();
                self.detail = None;
                self.revision += 1;
                self.read_settings(cx);
            }
            cx.notify();
        }
    }

    /// Whether the screen is drawn anywhere, so its video comes.
    pub fn is_drawn(&self) -> bool {
        self.drawn
    }

    /// Takes the device's video while its screen is drawn and the device is
    /// there, and lets go of it otherwise. The backend can reconnect
    /// meanwhile, which starts an Android device's stream again.
    pub fn follow(&mut self, cx: &mut Context<Self>) {
        let wanted = self.drawn && !self.waiting;
        self.follow_ax(wanted, cx);
        match (self.platform, &self.backend) {
            (DevicePlatform::Android, _) if wanted => self.follow_android(cx),
            (DevicePlatform::Android, _) => self.rest_android(),
            (DevicePlatform::Ios, Some(backend)) if wanted => {
                let device = &self.device;
                self.simulator.get_or_insert_with(|| {
                    device_server::follow_simulator(backend, device.clone())
                });
            }
            (DevicePlatform::Ios, _) => {
                self.touching = false;
                self.simulator = None;
            }
        }
    }

    /// The name its tab shows.
    pub fn name(&self) -> SharedString {
        self.name.clone()
    }

    /// The device it shows.
    pub fn device(&self) -> DeviceKey {
        DeviceKey {
            host_id: self.host_id.clone(),
            device_id: self.device.clone(),
        }
    }

    pub fn set_screen(&mut self, screen: ScreenConfig, cx: &mut Context<Self>) {
        // A fold shows the other screen: the last picture of this one would
        // be stale there.
        #[cfg(target_os = "macos")]
        if self
            .frame
            .as_ref()
            .is_some_and(|frame| frame.feed != screen.feed())
        {
            self.frame = None;
        }
        self.screen = Some(screen);
        if self.platform == DevicePlatform::Ios {
            self.keyboard_connected(cx);
        }
        cx.notify();
    }

    /// Says whether the screen shows in a window of its own, which the
    /// overflow menu offers to close.
    pub fn set_in_window(&mut self, in_window: bool, cx: &mut Context<Self>) {
        if self.in_window != in_window {
            self.in_window = in_window;
            cx.notify();
        }
    }

    /// Says what the server says of the device's host now.
    pub fn set_host_diagnostics(&mut self, diagnostics: Option<String>, cx: &mut Context<Self>) {
        if self.host_diagnostics != diagnostics {
            self.host_diagnostics = diagnostics;
            cx.notify();
        }
    }

    /// Says why closing or turning off the device failed.
    pub fn set_error(&mut self, error: &DeviceCallError, cx: &mut Context<Self>) {
        self.set_note(Note::Error(self.call_error(error, cx)), cx);
    }

    fn set_note(&mut self, note: Note, cx: &mut Context<Self>) {
        self.note = Some(note);
        cx.emit(NoteCame::Note);
        cx.notify();
    }

    fn set_settings_error(&mut self, error: &DeviceCallError, cx: &mut Context<Self>) {
        self.settings_error = Some(self.call_error(error, cx));
        cx.emit(NoteCame::SettingFailed);
    }

    /// Gives the note that `came`, which the tab of the device would say over its screen, for
    /// a place that says it instead, and whether that is a failure. Why a setting failed the
    /// tools say themselves, if the user `sees_tools`.
    pub fn take_note(
        &mut self,
        came: NoteCame,
        sees_tools: bool,
        cx: &mut Context<Self>,
    ) -> Option<(SharedString, bool)> {
        let note = match came {
            NoteCame::Note => self.note.take()?,
            NoteCame::SettingFailed if sees_tools => return None,
            NoteCame::SettingFailed => Note::Error(self.settings_error.take()?),
        };
        cx.notify();
        Some(match note {
            Note::Error(text) => (text, true),
            Note::Saved(text) => (text, false),
        })
    }

    pub fn set_status(&mut self, status: String, cx: &mut Context<Self>) {
        self.status = Some(status.into());
        cx.notify();
    }

    pub fn set_frame(&mut self, frame: tern_devices::android::Frame, cx: &mut Context<Self>) {
        // An Android stream has no helper to report its screen: its frames
        // come upright, at the size the screen shows.
        if self.platform == DevicePlatform::Android {
            #[cfg(target_os = "macos")]
            let (width, height) = frame.size();
            #[cfg(not(target_os = "macos"))]
            let (width, height) = (frame.width as f32, frame.height as f32);
            if self
                .screen
                .as_ref()
                .is_none_or(|screen| (screen.width, screen.height) != (width, height))
            {
                self.touching = false;
                self.screen = Some(ScreenConfig {
                    width,
                    height,
                    ..ScreenConfig::default()
                });
            }
        }
        #[cfg(not(target_os = "macos"))]
        let frame = {
            let Some(pixels) = image::RgbaImage::from_raw(frame.width, frame.height, frame.pixels)
            else {
                self.android_offline(tern_devices::android::Problem::Decoder, cx);
                return;
            };
            std::sync::Arc::new(RenderImage::new(vec![image::Frame::new(pixels)]))
        };
        // A frame sent before a fold is from the screen that went dark.
        #[cfg(target_os = "macos")]
        if self
            .screen
            .as_ref()
            .is_some_and(|screen| screen.feed() != frame.feed)
        {
            return;
        }
        self.frame = Some(frame);
        self.status = None;
        cx.notify();
    }

    /// Reads how the device looks from the Xcode the settings name, unless
    /// it was read with that setting already. What was read of it before shows
    /// at once, and what shows now stays until there is something to show
    /// instead.
    fn read_art(&mut self, cx: &mut Context<Self>) {
        // Only a simulator's frame comes from Xcode.
        if self.platform != DevicePlatform::Ios {
            return;
        }
        let chosen = prefs::get(cx).xcode_path;
        if self.read_with.as_ref() == Some(&chosen) {
            return;
        }
        self.read_with = Some(chosen.clone());
        #[cfg(target_os = "macos")]
        {
            if let Some(kept) = cache::kept(&self.device, &chosen, cx) {
                self.art = Some(kept);
            }
            let device = self.device.clone();
            self._reading = Some(cx.spawn(async move |this, cx| {
                let art = cache::read(device, chosen, cx).await;
                let _ = this.update(cx, |this, cx| {
                    this.art = Some(art);
                    cx.notify();
                });
            }));
        }
        #[cfg(not(target_os = "macos"))]
        let _ = &self.device;
    }

    /// The picture to lay over the screen for `overlay`. One drawn for it
    /// already is kept; else it is drawn off the UI thread, and the picture
    /// drawn last for the same look stands in, stretched, until it is ready.
    #[cfg(target_os = "macos")]
    fn overlay_for(
        &mut self,
        overlay: Option<Overlay>,
        cx: &mut Context<Self>,
    ) -> Option<Arc<RenderImage>> {
        let overlay = overlay?;
        if let Some((_, image)) = self.overlays.iter().find(|(drawn, _)| *drawn == overlay) {
            return Some(image.clone());
        }
        if !self.drawing.iter().any(|(asked, _)| *asked == overlay) {
            let drawn = cx.background_executor().spawn({
                let overlay = overlay.clone();
                async move { crate::device_art::render(&overlay) }
            });
            let task = cx.spawn({
                let overlay = overlay.clone();
                async move |this, cx| {
                    let image = drawn.await;
                    let _ = this.update(cx, |this, cx| {
                        let Some(at) = this.drawing.iter().position(|(asked, _)| *asked == overlay)
                        else {
                            return;
                        };
                        // This task is the one running; let it finish.
                        this.drawing.remove(at).1.detach();
                        if let Some(image) = image {
                            this.overlays.push((overlay, image));
                        }
                        if this.overlays.len() > OVERLAYS_KEPT {
                            this.overlays.remove(0);
                        }
                        cx.notify();
                    });
                }
            });
            self.drawing.push((overlay.clone(), task));
            if self.drawing.len() > OVERLAYS_KEPT {
                // Dropping a task stops it: a size passed in a resize.
                drop(self.drawing.remove(0));
            }
        }
        let any_size = |overlay: &Overlay| Overlay {
            width: 0,
            height: 0,
            ..overlay.clone()
        };
        let look = any_size(&overlay);
        self.overlays
            .iter()
            .rev()
            .find(|(drawn, _)| any_size(drawn) == look)
            .map(|(_, image)| image.clone())
    }

    /// Sends a touch at `position`, in window coordinates, when it falls on
    /// the screen of the frame drawn at `bounds`, or ends one that left it.
    /// A touch on the frame is not the device's.
    fn touch(
        &mut self,
        phase: TouchPhase,
        position: Point<Pixels>,
        bounds: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if self.waiting || (self.platform == DevicePlatform::Android && !self.android.live()) {
            return;
        }
        let Some(screen) = &self.screen else {
            return;
        };
        if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
            return;
        }
        let x = (position.x - bounds.origin.x) / bounds.size.width;
        let y = (position.y - bounds.origin.y) / bounds.size.height;
        let on_screen = self.shown.touch(x, y);
        match phase {
            TouchPhase::Begin if on_screen.is_none() || !screen.takes_touches() => return,
            TouchPhase::Begin => self.touching = true,
            TouchPhase::Move if !self.touching => return,
            TouchPhase::End if !self.touching => return,
            TouchPhase::End => self.touching = false,
            TouchPhase::Move => {}
        }
        if phase != TouchPhase::Move {
            // The remote takes no part in a touch that goes on over it.
            cx.notify();
        }
        // A drag that leaves the screen stops at its edge.
        let (x, y) = self.shown.screen_point(x, y);
        if self.platform == DevicePlatform::Android {
            self.android_send(android_touch_message(phase, x, y), cx);
        } else {
            let (_, degrees) = self.sent();
            self.send(touch_message(degrees, phase, x, y), cx);
        }
        if phase == TouchPhase::End
            && let Some(overlay) = &self.ax_overlay
        {
            overlay.refresh();
        }
    }

    /// Turns the device a quarter from the way it faces.
    fn turn(&mut self, cx: &mut Context<Self>) {
        match self.platform {
            DevicePlatform::Ios => self.send(turn_message(self.screen.as_ref()), cx),
            DevicePlatform::Android => self.turn_android(cx),
        }
    }

    /// An emulator is asked for one of the four ways, so its host says first which one it
    /// faces: an agent can have turned it since tern read that.
    fn turn_android(&mut self, cx: &mut Context<Self>) {
        let Some(backend) = self.backend.as_ref() else {
            return;
        };
        if self.pending || self.detail.is_none() {
            return;
        }
        let read = device_server::detail(backend, self.detail_input());
        self.pending = true;
        self.revision += 1;
        let task = cx.spawn(async move |this, cx| {
            let read = read.await;
            let _ = this.update(cx, |this, cx| {
                this.pending = false;
                // Without an answer it goes by what was read before, and says what is wrong
                // as it turns.
                if let Ok(detail) = read {
                    this.detail = Some(detail);
                }
                let detail = this.detail.as_ref();
                let facing = detail.and_then(|detail| detail.settings.orientation);
                let picture = this.screen.as_ref();
                let picture = picture.map(|screen| (screen.width, screen.height));
                let value = turned_from(facing, picture);
                this.act(DeviceAction::SetOrientation { value }, cx);
            });
        });
        self.keep(task);
        cx.notify();
    }

    /// The picture alone, as big as fits `place` with `margin` around it,
    /// for a place other than the panel: a window of its own, or the floating
    /// player's `card`, where the conversation shows around the device.
    pub fn screen(
        &mut self,
        place: &Place,
        margin: f32,
        card: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entity = cx.entity_id();
        // The tools of a device on the card turn its accessibility frames on.
        let picture = self.picture(place, margin, 0., card, card, window, cx);
        // The stream answered with an error and is trying again, or the device
        // closed and may restart; the picture shown last stays, dimmed. The
        // note has a ground of its own, as the conversation's note on earlier
        // messages, to be read over any screen.
        let reconnecting = (self.status.is_some() || self.waiting).then(|| {
            let area = place.area.get();
            let size = mini_player::Size {
                width: f32::from(area.width),
                height: f32::from(area.height),
            };
            let theme = cx.theme();
            let note = div()
                .px_3()
                .py_1()
                .rounded_full()
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(crate::text::t(cx).reconnecting);
            // On the card it dims the screen alone, as nothing of the card's
            // may lie around the device.
            let dimmed = if card {
                let on = self.card(size, cx);
                corners::round(placed(on.screen), on.radii)
            } else {
                div().absolute().top_0().left_0().size_full()
            };
            dimmed
                .flex()
                .items_center()
                .justify_center()
                .bg(theme.background.opacity(0.5))
                .child(note)
        });
        div()
            .relative()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(place.measure(entity))
            .child(picture)
            .children(reconnecting)
            .into_any_element()
    }

    /// The picture, as big as fits `place` with `margin` around it and
    /// `beside` across kept for what sits beside it. The one on the `card` lies
    /// over the conversation, which shows around it, and `ax` draws the
    /// accessibility frames over the screen while they are on.
    #[allow(clippy::too_many_arguments)]
    fn picture(
        &mut self,
        place: &Place,
        margin: f32,
        beside: f32,
        card: bool,
        ax: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let framed = self.is_framed(cx);
        let background = cx.theme().background;
        let look = self.look(framed);
        let shown = look.layout.turned(look.degrees);
        let area = place.area.get();
        let (width, height) = if area.width > px(0.) && area.height > px(0.) {
            fit(
                shown.aspect(),
                f32::from(area.width) - 2. * margin - beside,
                f32::from(area.height) - 2. * margin,
            )
        } else {
            (PICTURE_WIDTH, PICTURE_WIDTH / shown.aspect())
        };
        let scale = if shown.width > 0. {
            width / shown.width
        } else {
            0.
        };
        let screen = shown.screen.scaled(scale);
        self.shown = shown;
        // What lies over the screen, with its outline cut out: a video surface
        // takes no rounded corners. On the card it is Xcode's frame alone,
        // since what is around the device is not one color.
        #[cfg(target_os = "macos")]
        let overlay = {
            let pixels = window.scale_factor();
            let pixels = |length: f32| (length * pixels).round() as u32;
            let background = (!card).then_some(background);
            self.overlay_for(look.overlay(background, pixels(width), pixels(height)), cx)
        };
        #[cfg(target_os = "macos")]
        let covered = overlay.is_some();
        #[cfg(not(target_os = "macos"))]
        let covered = {
            let _ = (window, background);
            false
        };
        // Without that picture, or until it is drawn, the screen is round
        // itself, so what is around the device shows past its corners. On the
        // card it is under that picture too, which covers nothing past the
        // device there.
        let radii = match (covered, card) {
            (true, false) => [0.; 4],
            #[cfg(target_os = "macos")]
            (true, true) => look.corners_under_frame(scale),
            (false, true) if !framed => self.card_radii(width),
            _ => look.corners(scale),
        };
        let round = radii != [0.; 4];
        // A picture with round corners has nothing behind it, which would show
        // around their curve.
        let ground = self.frame.is_none() || !round;
        let picture = corners::round(div(), radii)
            .absolute()
            .left(px(screen.x))
            .top(px(screen.y))
            .w(px(screen.width))
            .h(px(screen.height))
            .overflow_hidden()
            .when(ground, |this| this.bg(tern_ui::theme::device_screen_off()));
        let available =
            self.platform == DevicePlatform::Android || device_server::IOS_LIVE_VIEW_AVAILABLE;
        let picture = picture.when(
            available && self.frame.is_none() && self.status.is_none(),
            |this| {
                this.flex().items_center().justify_center().child(
                    tern_ui::look::Spinner::new()
                        .small()
                        .color(cx.theme().muted_foreground),
                )
            },
        );
        #[cfg(target_os = "macos")]
        let picture = picture.when_some(self.frame.clone(), |this, picture| {
            if round {
                return this.child(corners::rounded_video(picture.buffer, radii));
            }
            this.child(
                surface(picture.buffer)
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            )
        });
        #[cfg(not(target_os = "macos"))]
        let picture = picture.when_some(self.frame.clone(), |this, image| {
            let shown = move |window: &mut Window, cx: &mut App| {
                tern_ui::textures::while_drawn(&image, window, cx);
                Some(Ok(image.clone()))
            };
            this.child(
                corners::round(img(shown), radii)
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            )
        });
        let picture = picture.when(!available, |picture| {
            picture
                .bg(cx.theme().muted)
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .child(
                    div()
                        .text_center()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(crate::text::t(cx).rail.live_view_unavailable),
                )
        });
        let elements = self
            .ax_overlay
            .as_ref()
            .map_or(&[][..], ax::Overlay::elements);
        let ax_frames = (ax && !elements.is_empty()).then(|| {
            div()
                .absolute()
                .left(px(screen.x))
                .top(px(screen.y))
                .w(px(screen.width))
                .h(px(screen.height))
                .children(elements.iter().map(|element| ax_frame(element, cx)))
        });
        let frame = div()
            .id("device-picture")
            .relative()
            .w(px(width))
            .h(px(height));
        let body = look.body(scale);
        // Alone on the card, the screen has the card's own shadow.
        let shadow = (card && framed).then(|| look.shadow(covered || !body.is_empty(), scale));
        // The edges of the screen and of the hole in Xcode's frame can each end
        // within a pixel, and the conversation would show between them.
        let backing = (card && covered).then(|| {
            corners::round(placed(screen.grown(1.)), radii).bg(tern_ui::theme::device_screen_off())
        });
        let frame = frame
            .children(shadow)
            .children(body)
            .children(backing)
            .child(picture);
        #[cfg(target_os = "macos")]
        let frame = frame.when_some(overlay, |this, image| {
            // A new size, a closed tab or a closed window leaves the picture
            // of before out of the GPU's memory.
            let shown = move |window: &mut Window, cx: &mut App| {
                tern_ui::textures::while_drawn(&image, window, cx);
                Some(Ok(image.clone()))
            };
            this.child(
                img(shown)
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            )
        });
        let down = place.bounds.clone();
        frame
            .when(self.android.live(), |frame| self.keyboard(frame, cx))
            .when(self.takes_keys(), |frame| self.take_keys(frame, cx))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.touch(TouchPhase::Begin, event.position, down.get(), cx);
                    if this.touching && this.android.live() {
                        window.focus(&this.android.focus, cx);
                    }
                }),
            )
            .children(ax_frames)
            .child(place.track())
            .child(place.capture_drag(cx.entity().downgrade(), Self::touch))
            .into_any_element()
    }
}

/// An accessibility element's frame over the screen, with its label above
/// it, as upstream's `border-info/80 bg-info/10`.
fn ax_frame(element: &AxElement, cx: &App) -> Div {
    let theme = cx.theme();
    div()
        .absolute()
        .left(relative(element.x))
        .top(relative(element.y))
        .w(relative(element.width))
        .h(relative(element.height))
        .border_1()
        .border_color(theme.info.opacity(0.8))
        .bg(theme.info.opacity(0.1))
        .when(!element.label.is_empty(), |this| {
            this.child(
                div()
                    .absolute()
                    .top(px(-14.))
                    .left_0()
                    .max_w_full()
                    .truncate()
                    .rounded_sm()
                    .bg(theme.info)
                    .px_1()
                    .text_size(px(9.))
                    .line_height(px(14.))
                    .text_color(theme.info_foreground)
                    .child(element.label.clone()),
            )
        })
}

impl DevicePanel {
    /// Whether the device answers and its video can come.
    fn there(&self) -> bool {
        self.status.is_none() && !self.waiting
    }

    /// Whether the device takes input. An iOS device does once its helper
    /// socket reports the screen; an Android one over the socket its video
    /// comes on.
    fn input_connected(&self) -> bool {
        self.there()
            && match self.platform {
                DevicePlatform::Ios => self
                    .screen
                    .as_ref()
                    .is_some_and(|screen| !screen.input_unavailable),
                DevicePlatform::Android => self.android.live(),
            }
    }

    /// What the controls rail reads.
    fn rail_input(&self, cx: &App) -> RailInput {
        let streaming = self.frame.is_some() && self.there();
        RailInput {
            platform: Some(self.platform),
            host_kind: self.host_kind,
            input_connected: self.input_connected(),
            streaming,
            settings: self.detail.as_ref().map(|detail| detail.settings.clone()),
            pending: self.pending,
            keyboard_settled: self.settled.done,
            screenshot_available: if self.platform == DevicePlatform::Ios
                && device_server::IOS_LIVE_VIEW_AVAILABLE
            {
                streaming
            } else {
                self.backend.is_some()
            },
            screenshot_pending: self.screenshot_pending,
            framed: prefs::get(cx).device_frame,
            folds: self.screen.as_ref().is_some_and(ScreenConfig::folds),
        }
    }

    fn keep(&mut self, task: Task<()>) {
        self.tasks.retain(|task| !task.is_ready());
        self.tasks.push(task);
    }

    fn call_error(&self, error: &DeviceCallError, cx: &App) -> SharedString {
        crate::device_list::error_text(error, &self.name, crate::text::t(cx).devices).into()
    }

    /// Puts away why a setting failed. When the settings were never read,
    /// it reads them again, so the tools do not wait on a read that ended.
    fn dismiss_settings_error(&mut self, cx: &mut Context<Self>) {
        self.settings_error = None;
        if self.detail.is_none() {
            self.read_settings(cx);
        }
        cx.notify();
    }

    fn detail_input(&self) -> DeviceDetailInput {
        DeviceDetailInput {
            host_id: self.host_id.clone(),
            device_id: self.device.clone(),
        }
    }

    /// Reads the device's settings from its host, which only a host that
    /// runs commands, this Mac or one over SSH, offers.
    fn read_settings(&mut self, cx: &mut Context<Self>) {
        let Some(backend) = &self.backend else {
            return;
        };
        let revision = self.revision;
        if self.reading == Some(revision) || !self.rail_input(cx).runs_host_commands() {
            return;
        }
        self.reading = Some(revision);
        let read = device_server::detail(backend, self.detail_input());
        let task = cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |this, cx| {
                // What made it old brings the settings itself.
                if this.revision != revision {
                    return;
                }
                this.reading = None;
                match result {
                    Ok(detail) => {
                        // The error of a change stays until the user puts it
                        // away. Only a failed read is over with this one.
                        if this.detail.replace(detail).is_none() {
                            this.settings_error = None;
                        }
                        this.settle_keyboard(cx);
                    }
                    // What was read before stays when only reading it again
                    // failed. The next change says what is wrong.
                    Err(_) if this.detail.is_some() => {}
                    Err(error) => this.set_settings_error(&error, cx),
                }
                cx.notify();
            });
        });
        self.keep(task);
    }

    /// Changes a setting of the device, or asks it to do something. One
    /// action goes at a time, and none before the settings were read.
    fn act(&mut self, action: DeviceAction, cx: &mut Context<Self>) {
        self.act_then(action, cx, |_, _| {});
    }

    /// Acts as [`Self::act`] does, and runs `done` once the device took the
    /// action.
    fn act_then(
        &mut self,
        action: DeviceAction,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        let Some(answer) = self.start_action(action, cx) else {
            return;
        };
        let task = cx.spawn(async move |this, cx| {
            let result = answer.await;
            let _ = this.update(cx, |this, cx| {
                if this.finish_action(result, cx) {
                    done(this, cx);
                }
            });
        });
        self.keep(task);
    }

    /// Acts as [`Self::act`] does, and empties `field` once the device took
    /// the action, as upstream's `SubmitRow`.
    fn act_clearing(
        &mut self,
        action: DeviceAction,
        field: Entity<gpui_kit::component::input::InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(answer) = self.start_action(action, cx) else {
            return;
        };
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = answer.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.finish_action(result, cx) {
                    field.update(cx, |field, cx| field.set_value("", window, cx));
                }
            });
        });
        self.keep(task);
    }

    fn start_action(
        &mut self,
        action: DeviceAction,
        cx: &mut Context<Self>,
    ) -> Option<impl Future<Output = Result<DeviceDetail, DeviceCallError>> + use<>> {
        let backend = self.backend.as_ref()?;
        if self.pending || self.detail.is_none() {
            return None;
        }
        let answer = device_server::act(
            backend,
            DeviceActionInput {
                host_id: self.host_id.clone(),
                device_id: self.device.clone(),
                action,
            },
        );
        self.pending = true;
        self.revision += 1;
        self.settings_error = None;
        cx.notify();
        Some(answer)
    }

    /// Takes the device's answer to an action, and says whether it took it.
    fn finish_action(
        &mut self,
        result: Result<DeviceDetail, DeviceCallError>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.pending = false;
        self.revision += 1;
        let done = result.is_ok();
        match result {
            Ok(detail) => {
                self.detail = Some(detail);
                self.settle_keyboard(cx);
            }
            Err(error) => {
                self.set_settings_error(&error, cx);
            }
        }
        cx.notify();
        done
    }

    /// Presses Home; a second press soon after opens the app switcher.
    fn press_home(&mut self, cx: &mut Context<Self>) {
        let press = self.home.press(Instant::now());
        self.send_home_press(press, cx);
    }

    /// Opens iOS's app switcher in one press, as a double press of Home
    /// does.
    fn press_app_switcher(&mut self, cx: &mut Context<Self>) {
        let press = self.home.app_switcher();
        self.send_home_press(press, cx);
    }

    fn send_home_press(&mut self, press: HomePress, cx: &mut Context<Self>) {
        let message = press.message(self.platform);
        if self.platform == DevicePlatform::Android {
            self.android_send(message, cx);
        } else {
            self.send(message, cx);
        }
        self.foreground_went_home(cx);
    }

    /// Brings the framed view back upright, as upstream's "Restore 3D
    /// view" turns its phone back to portrait.
    fn restore_view(&mut self, cx: &mut Context<Self>) {
        let shown = self.screen.as_ref().map(ScreenConfig::shown);
        if self.platform == DevicePlatform::Ios
            && shown.is_some_and(|shown| shown != Orientation::Portrait)
        {
            self.send(orientation_message(Orientation::Portrait), cx);
        }
    }

    /// Takes a picture of the device's screen and saves it to Downloads, as
    /// upstream's browser downloads it. A capture always finishes, even when
    /// the panel closes meanwhile; the user asked for it.
    fn save_screenshot(&mut self, cx: &mut Context<Self>) {
        let Some(backend) = &self.backend else {
            return;
        };
        if self.screenshot_pending {
            return;
        }
        let shot = device_server::screenshot(
            backend,
            self.host_id.clone(),
            self.device.clone(),
            self.platform,
        );
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_millis());
        let name = tern_devices::controls::screenshot_file_name(&self.name, millis);
        self.screenshot_pending = true;
        self.note = None;
        let saving = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let saved = match shot.await {
                Ok(png) => {
                    saving
                        .spawn(async move {
                            let downloads = tern_core::dirs::home()
                                .unwrap_or_default()
                                .join("Downloads");
                            std::fs::create_dir_all(&downloads)
                                .and_then(|()| std::fs::write(downloads.join(&name), png))
                                .map(|()| name)
                                .map_err(|_| ScreenshotError::Failed)
                        })
                        .await
                }
                Err(error) => Err(error),
            };
            let shown = this.update(cx, |this, cx| {
                this.screenshot_pending = false;
                let rail = crate::text::t(cx).rail;
                let note = match &saved {
                    Ok(name) => Note::Saved((rail.screenshot_saved)(name).into()),
                    Err(ScreenshotError::Status(status)) => {
                        Note::Error((rail.screenshot_status)(*status).into())
                    }
                    Err(ScreenshotError::Incomplete) => {
                        Note::Error(rail.screenshot_incomplete.into())
                    }
                    Err(ScreenshotError::Failed) => Note::Error(rail.screenshot_failed.into()),
                };
                this.set_note(note, cx);
            });
            // The note of a saved picture goes after a while; an error stays
            // until the next try.
            if shown.is_ok() && saved.is_ok() {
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
}

impl DevicePanel {
    fn shown_note(&self) -> Option<Note> {
        let failed = self.settings_error.clone();
        let failed = failed.filter(|_| self.tools.is_none());
        self.note.clone().or(failed.map(Note::Error))
    }

    /// The banner over the top of the screen: why a setting or a screenshot
    /// failed, or where the screenshot was saved. It lies over the screen
    /// rather than pushing it down; the note of a saved screenshot goes on
    /// its own, and a failure stays until it is put away. The tools say why a
    /// setting failed while they show.
    fn render_note(&self, cx: &mut Context<Self>) -> Option<Banner> {
        let note = self.shown_note()?;
        let banner = match note {
            Note::Error(text) => Banner::new("device-note", Tone::Danger, text),
            Note::Saved(text) => Banner::new("device-note", Tone::Info, text).icon(Lucide::Camera),
        };
        Some(banner.on_dismiss(
            crate::text::t(cx).dismiss,
            cx.listener(|this, _, _, cx| {
                // The note shows first, so putting it away shows a setting's
                // failure under it, if one is waiting.
                if this.note.take().is_some() {
                    cx.notify();
                } else {
                    this.dismiss_settings_error(cx);
                }
            }),
        ))
    }
}

impl Render for DevicePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let framed = prefs::get(cx).device_frame;
        let xcode_missing = framed && self.xcode_frame_missing();
        let place = self.place.clone();
        let panel = cx.entity_id();
        let margin = if framed { PICTURE_MARGIN } else { 0. };
        // The rail sits against the device and moves with it, so the space
        // beside the device keeps the rail and a gap on each side of it.
        let beside = RAIL_PILL + 2. * RAIL_GAP;
        let picture = self.picture(&place, margin, beside, false, true, window, cx);
        let rail = self.render_rail(cx);
        let note = self.render_note(cx);
        let tools = self.render_tools(window, cx);
        // In a wide tab the tools sit beside the device; in a narrow one
        // they lie over it, as upstream's `@[700px]` container query.
        let docked = docked(f32::from(self.tab.area.get().width));
        let theme = cx.theme();
        // Why the video is not coming, over the bottom of the screen, as
        // upstream notes a lost input.
        let reconnecting = || SharedString::from(crate::text::t(cx).reconnecting);
        let status = self
            .status
            .clone()
            .or_else(|| self.waiting.then(reconnecting));
        let status = status.map(|status| {
            div()
                .absolute()
                .bottom_0()
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .p_2()
                .child(
                    div()
                        .min_w_0()
                        .max_w_full()
                        .whitespace_normal()
                        .text_center()
                        .rounded_md()
                        .bg(theme.background.opacity(0.85))
                        .px_2()
                        .py_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(status),
                )
        });
        let (beside, over) = match tools {
            Some(tools) if docked => (Some(tools), None),
            tools => (None, tools),
        };
        let beside = beside.map(|tools| tools.flex_none().w(px(tools::TOOLS_WIDTH)).border_l_1());
        let over = over.map(|tools| {
            tools
                .absolute()
                .top_0()
                .bottom_0()
                .right_0()
                .w_full()
                .max_w(px(tools::TOOLS_WIDTH))
                .border_l_1()
                .shadow_lg()
                .occlude()
        });
        let device = v_flex()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .child(
                div()
                    .id("device-area")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    // Measures the space so the picture fits it.
                    .child(place.measure(panel))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(RAIL_GAP))
                            .child(picture)
                            .child(rail),
                    )
                    .children(status)
                    .context_menu(move |menu, _, cx| {
                        let t = crate::text::t(cx);
                        menu.item(
                            PopupMenuItem::new(t.show_device_frame)
                                .checked(framed)
                                .on_click(move |_, _, cx| prefs::set_device_frame(!framed, cx)),
                        )
                        // Says Xcode's frame is missing, and offers to
                        // point tern at it.
                        .when(xcode_missing, |menu| {
                            menu.separator()
                                .item(PopupMenuItem::new(t.device_frame_missing).disabled(true))
                                .item(
                                    PopupMenuItem::new(t.choose_xcode)
                                        .on_click(|_, _, cx| crate::xcode::choose(cx)),
                                )
                        })
                    }),
            )
            // Over the top of the screen, so the screen stays where it is.
            .children(note.map(|note| banner::layer().child(note)));
        div()
            .relative()
            .size_full()
            .bg(theme.background)
            .child(self.tab.measure(panel))
            .child(h_flex().size_full().child(device).children(beside))
            .children(over)
    }
}
