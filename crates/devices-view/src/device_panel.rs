//! The screen of the device a thread has open, in a tab of the panel beside
//! the conversation: it turns with the device's screen, follows a foldable as
//! it folds, and takes touches. The device's frame, read from Xcode or drawn
//! as upstream draws a device it has no model of, can be drawn around it.
//!
//! The controls rail against its right edge is upstream's `DeviceControlsRail`:
//! the device's buttons, its settings, its tools, a screenshot, the panel's
//! actions and the choice of view. The tools open beside the device.

mod android;
mod simulator;
#[cfg(all(test, target_os = "macos"))]
mod tests;
mod tools;

#[cfg(target_os = "macos")]
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_backend::Backend;
use tern_devices::DeviceKey;
use tern_devices::controls::{Control, HomePress, HomePresses, RailInput, Rotate};
use tern_devices::device::{
    AndroidButton, Fold, Orientation, ScreenConfig, TouchPhase, android_button_message,
    android_touch_message, fit, hinge_message, orientation_message, touch_message, turn_message,
};
use tern_devices::device_frame::FrameLayout;
use tern_devices::hub::AxElement;
use tern_devices::mini_player;
use tern_devices::server::{self as device_server, DeviceCallError, ScreenshotError};
use tern_devices::tools::docked;
use tern_protocol::device::{
    DeviceAction, DeviceActionInput, DeviceAppearance, DeviceDetail, DeviceDetailInput,
    DeviceOrientation, DevicePlatform, DeviceTextSize, HostKind,
};

use crate::corners;
use crate::place::{Float, OpenWindow, Place};
use crate::prefs::{self, Prefs};
use tern_ui::banner::{self, Banner, Tone};
use tern_ui::look::Lucide;

pub use simulator::{forget_turned_off, init};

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
/// A fold button, upstream's `icon`.
const FOLD_BUTTON: f32 = 32.;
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

impl EventEmitter<DeviceInput> for DevicePanel {}
impl EventEmitter<ShowDevices> for DevicePanel {}
impl EventEmitter<CloseDevicePanel> for DevicePanel {}
impl EventEmitter<PowerOffDevice> for DevicePanel {}
impl EventEmitter<Float> for DevicePanel {}
impl EventEmitter<OpenWindow> for DevicePanel {}

#[cfg(target_os = "macos")]
type Overlay = crate::device_art::Overlay;
/// Xcode artwork is only available on macOS.
#[cfg(not(target_os = "macos"))]
type Overlay = &'static tern_devices::device_frame::ShapeProfile;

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
    /// How the device looks, from the Xcode on this Mac.
    #[cfg(target_os = "macos")]
    art: Arc<crate::device_art::DeviceArt>,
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
    /// The tools beside the device, while they show.
    tools: Option<tools::ToolsState>,
    /// The size of the whole tab, which says whether the tools sit beside
    /// the device or over it.
    tab: Place,
    /// Whether the frames of the device's accessibility elements show over
    /// its screen, and the frames last read. It stays on when the tools
    /// close, as upstream's.
    ax_overlay: bool,
    ax_elements: Vec<AxElement>,
    ax_feed: Option<Task<()>>,
    /// What the server says of the device's host, when it says anything.
    host_diagnostics: Option<String>,
    _prefs: Subscription,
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
            art: Arc::default(),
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
            tab: Place::default(),
            ax_overlay: false,
            ax_elements: Vec::new(),
            ax_feed: None,
            host_diagnostics,
            _prefs: prefs,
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
        self.in_window = in_window;
        cx.notify();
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
        self.note = Some(Note::Error(self.call_error(error, cx)));
        cx.notify();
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
            use crate::device_art::cache;

            if let Some(kept) = cache::kept(&self.device, &chosen, cx) {
                self.art = kept;
            }
            let device = self.device.clone();
            self._reading = Some(cx.spawn(async move |this, cx| {
                let art = cache::read(device, chosen, cx).await;
                let _ = this.update(cx, |this, cx| {
                    this.art = art;
                    cx.notify();
                });
            }));
        }
        #[cfg(not(target_os = "macos"))]
        let _ = &self.device;
    }

    /// The size of the frames the hub sends, and how far the picture is
    /// turned from them: by the picture on screen when there is one, else by
    /// the hub's report.
    fn sent(&self) -> ((f32, f32), i32) {
        #[cfg(target_os = "macos")]
        if let Some(frame) = &self.frame {
            return (frame.sent_size(), frame.degrees);
        }
        match &self.screen {
            Some(screen) => ((screen.width, screen.height), screen.rotation()),
            None => ((9., 19.5), 0),
        }
    }

    /// The frame around the screen as it is built, how far it turns, and the
    /// picture that draws the frame and the screen's outline, if any.
    #[cfg(target_os = "macos")]
    fn look(&self, framed: bool, background: Hsla) -> (FrameLayout, i32, Option<Overlay>) {
        use crate::device_art::{Art, ProfileArt};
        use tern_devices::device::shape_for;
        use tern_devices::device_frame::{ShapeProfile, shape_profile};

        let rgba = |color: Hsla| {
            let color = Rgba::from(color);
            [color.r, color.g, color.b, color.a]
        };

        let ((width, height), degrees) = self.sent();
        let shape = shape_for(&self.art.shapes, width, height);
        // The chrome measures in points; without a profile, pixels will do.
        let (screen_width, screen_height) = shape.map_or((width, height), |shape| shape.points());
        let mut radii = shape.map_or([0.; 4], |shape| {
            shape.radii.map(|radius| radius / shape.scale)
        });
        let mask = shape.and_then(|shape| self.art.mask(shape));
        let chrome = shape
            .and_then(|shape| shape.chrome.as_deref())
            .and_then(|identifier| self.art.chrome(identifier));
        let (layout, art) = match (framed, chrome) {
            (false, _) => (FrameLayout::bare(screen_width, screen_height), Art::Bare),
            (true, Some(loaded)) => (
                loaded.layout(screen_width, screen_height),
                Art::Chrome(loaded.clone()),
            ),
            // Without Xcode's frame, the body upstream draws for a device
            // it has no model of.
            (true, None) => {
                let long = screen_width.max(screen_height);
                let portrait = if long > 0. {
                    screen_width.min(screen_height) / long
                } else {
                    0.
                };
                let profile = shape_profile(self.platform, &self.name, portrait);
                if shape.is_none() {
                    let unit = ShapeProfile::unit(screen_width, screen_height);
                    radii = [profile.screen_radius * unit; 4];
                }
                (
                    FrameLayout::profile(profile, screen_width, screen_height),
                    Art::Profile(ProfileArt::new(
                        profile,
                        screen_width,
                        screen_height,
                        rgba(tern_ui::theme::device_metal()),
                        rgba(tern_ui::theme::device_glass()),
                    )),
                )
            }
        };
        // A bare rectangle needs no picture over it.
        let outlined = mask.is_some() || radii.iter().any(|radius| *radius > 0.);
        let overlay = (!matches!(art, Art::Bare) || outlined).then(|| Overlay {
            layout: layout.clone(),
            degrees,
            art,
            mask,
            radii,
            background: rgba(background),
            width: 0,
            height: 0,
        });
        (layout, degrees, overlay)
    }

    #[cfg(not(target_os = "macos"))]
    fn look(&self, framed: bool, _: Hsla) -> (FrameLayout, i32, Option<Overlay>) {
        let ((width, height), degrees) = self.sent();
        if framed && self.platform == DevicePlatform::Android {
            let aspect = width.min(height) / width.max(height).max(1.);
            let profile =
                tern_devices::device_frame::shape_profile(self.platform, &self.name, aspect);
            return (
                FrameLayout::profile(profile, width, height),
                degrees,
                Some(profile),
            );
        }
        (FrameLayout::bare(width, height), degrees, None)
    }

    /// Whether a simulator's frame is drawn without Xcode's chrome for its
    /// screen, which the user may want to point tern at Xcode for. Away from
    /// macOS there is no Xcode to point at, so the menu offers none.
    fn xcode_frame_missing(&self) -> bool {
        if self.platform != DevicePlatform::Ios {
            return false;
        }
        #[cfg(target_os = "macos")]
        {
            let ((width, height), _) = self.sent();
            tern_devices::device::shape_for(&self.art.shapes, width, height)
                .and_then(|shape| shape.chrome.as_deref())
                .and_then(|identifier| self.art.chrome(identifier))
                .is_none()
        }
        #[cfg(not(target_os = "macos"))]
        false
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
        // A drag that leaves the screen stops at its edge.
        let (x, y) = self.shown.screen_point(x, y);
        if self.platform == DevicePlatform::Android {
            self.android_send(android_touch_message(phase, x, y), cx);
            return;
        }
        let (_, degrees) = self.sent();
        cx.emit(DeviceInput(touch_message(degrees, phase, x, y)));
    }

    /// Turns the device a quarter from the way it was last asked to face.
    fn turn(&mut self, cx: &mut Context<Self>) {
        cx.emit(DeviceInput(turn_message(self.screen.as_ref())));
    }

    /// How many times as wide as it is tall the picture is drawn: the
    /// screen alone when `bare`, else with the device's frame when the
    /// setting shows it.
    pub fn screen_aspect(&self, bare: bool, cx: &App) -> f32 {
        let framed = !bare && prefs::get(cx).device_frame;
        let (layout, degrees, _) = self.look(framed, cx.theme().background);
        layout.turned(degrees).aspect()
    }

    /// The radii of the screen's corners when it is drawn `width` wide,
    /// without the device's frame, clockwise from the top left.
    pub fn screen_radii(&self, width: f32, cx: &App) -> [f32; 4] {
        let (layout, degrees, overlay) = self.look(false, cx.theme().background);
        let shown = layout.turned(degrees).width;
        #[cfg(target_os = "macos")]
        let mut radii = overlay.map_or([0.; 4], |overlay| overlay.radii);
        #[cfg(not(target_os = "macos"))]
        let mut radii = {
            let _ = overlay;
            [0.; 4]
        };
        if shown <= 0. {
            return [0.; 4];
        }
        // The device's own top left corner is elsewhere once it is turned.
        radii.rotate_right(degrees.rem_euclid(360) as usize / 90);
        radii.map(|radius| radius * width / shown)
    }

    /// The picture alone, as big as fits `place` with `margin` around it,
    /// for a place other than the panel: the floating player shows the
    /// screen `bare`, without the device's frame, and a window of its own
    /// follows the frame setting.
    pub fn screen(
        &mut self,
        place: &Place,
        margin: f32,
        bare: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entity = cx.entity_id();
        let picture = self.picture(place, margin, 0., bare, false, window, cx);
        // The stream answered with an error and is trying again, or the device
        // closed and may restart; the picture shown last stays, dimmed. The
        // note has a ground of its own, as the conversation's note on earlier
        // messages, to be read over any screen.
        let reconnecting = (self.status.is_some() || self.waiting).then(|| {
            let width = f32::from(place.area.get().width);
            let radii = mini_player::corner_radii(self.screen_radii(width, cx));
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
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .when(bare, |this| corners::round(this, radii))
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
    /// `beside` across kept for what sits beside it. A `bare` one leaves out
    /// the device's frame, and `ax` draws the accessibility frames over the
    /// screen while they are on.
    #[allow(clippy::too_many_arguments)]
    fn picture(
        &mut self,
        place: &Place,
        margin: f32,
        beside: f32,
        bare: bool,
        ax: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let framed = !bare && prefs::get(cx).device_frame;
        let theme = cx.theme();
        let (background, placeholder) = (theme.background, tern_ui::theme::device_screen_off());
        let (layout, degrees, overlay) = self.look(framed, background);
        let shown = layout.turned(degrees);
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
        // On the card the picture itself is round, as the card is. Elsewhere
        // the outline fills what is past the corners with what is around it.
        #[cfg(target_os = "macos")]
        let radii = bare.then(|| mini_player::corner_radii(self.screen_radii(width, cx)));
        #[cfg(target_os = "macos")]
        let (outlined, overlay) = {
            let overlay = overlay.filter(|_| !bare);
            let pixels = window.scale_factor();
            let overlay = overlay.map(|overlay| Overlay {
                width: (width * pixels).round() as u32,
                height: (height * pixels).round() as u32,
                ..overlay
            });
            let outlined = overlay.is_some();
            (outlined, self.overlay_for(overlay, cx))
        };
        #[cfg(not(target_os = "macos"))]
        let outlined = {
            let _ = window;
            overlay.is_some()
        };
        #[cfg(not(target_os = "macos"))]
        let unit = tern_devices::device_frame::ShapeProfile::unit(screen.width, screen.height);

        let picture = div()
            .absolute()
            .left(px(screen.x))
            .top(px(screen.y))
            .w(px(screen.width))
            .h(px(screen.height))
            .when(!outlined, |this| this.rounded_md())
            .overflow_hidden();
        // A picture with round corners has nothing behind it, which would show
        // around their curve.
        #[cfg(target_os = "macos")]
        let picture = match radii {
            Some(_) if self.frame.is_some() => picture,
            Some(radii) => corners::round(picture, radii).bg(placeholder),
            None => picture.bg(placeholder),
        };
        #[cfg(not(target_os = "macos"))]
        let picture = picture.bg(placeholder);
        #[cfg(not(target_os = "macos"))]
        let picture = picture.when_some(overlay, |picture, profile| {
            picture.rounded(px(profile.screen_radius * unit))
        });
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
        let picture = picture.when_some(self.frame.clone(), |this, picture| match radii {
            Some(radii) => this.child(corners::rounded_video(picture.buffer, radii)),
            None => this.child(
                surface(picture.buffer)
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            ),
        });
        #[cfg(not(target_os = "macos"))]
        let picture = picture.when_some(self.frame.clone(), |this, image| {
            this.child(
                img(move |window: &mut Window, cx: &mut App| {
                    tern_ui::textures::while_drawn(&image, window, cx);
                    Some(Ok(image.clone()))
                })
                .size_full()
                .when_some(overlay, |image, profile| {
                    image.rounded(px(profile.screen_radius * unit))
                })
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
        let ax_frames = (ax && self.ax_overlay && !self.ax_elements.is_empty()).then(|| {
            div()
                .absolute()
                .left(px(screen.x))
                .top(px(screen.y))
                .w(px(screen.width))
                .h(px(screen.height))
                .children(self.ax_elements.iter().map(|element| ax_frame(element, cx)))
        });
        let frame = div()
            .id("device-picture")
            .relative()
            .w(px(width))
            .h(px(height));
        #[cfg(not(target_os = "macos"))]
        let frame = frame.when_some(overlay, |frame, profile| {
            let body = self.shown.body.scaled(scale);
            frame.child(
                div()
                    .absolute()
                    .left(px(body.x))
                    .top(px(body.y))
                    .w(px(body.width))
                    .h(px(body.height))
                    .rounded(px(profile.outer_radius() * unit))
                    .border(px((unit * 0.012).max(1.)))
                    .border_color(tern_ui::theme::device_metal())
                    .bg(tern_ui::theme::device_glass()),
            )
        });
        let frame = frame.child(picture);
        // The frame, with the screen's outline cut out of it, lies over the
        // video: a video surface takes no rounded corners.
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
        let read = device_server::detail(
            backend,
            DeviceDetailInput {
                host_id: self.host_id.clone(),
                device_id: self.device.clone(),
            },
        );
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
                    Err(error) => this.settings_error = Some(this.call_error(&error, cx)),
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
            Err(error) => self.settings_error = Some(self.call_error(&error, cx)),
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
            cx.emit(DeviceInput(message));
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
            cx.emit(DeviceInput(orientation_message(Orientation::Portrait)));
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
                this.note = Some(note);
                cx.notify();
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

/// A rail button: ghost, 28px, pressed while `selected`, as upstream's
/// `RailButton`.
pub(crate) fn rail_button(
    id: &'static str,
    icon: Lucide,
    tooltip: &'static str,
    control: Control,
) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .size(px(RAIL_BUTTON))
        .icon(icon)
        .tooltip(tooltip)
        .disabled(!control.enabled)
}

/// The thin line between the rail's groups.
pub(crate) fn rail_divider(cx: &App) -> Div {
    div()
        .my_1()
        .h(px(1.))
        .w_5()
        .flex_none()
        .bg(cx.theme().border.opacity(0.7))
}

/// The rounded pill the rail's buttons sit on. Upstream's is the page at
/// 80% over the page; GPUI draws a shadow under a fill, so it is opaque.
pub(crate) fn rail_pill(cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .flex_none()
        .items_center()
        .gap_1()
        .rounded_full()
        .border_1()
        .border_color(theme.border.opacity(0.5))
        .bg(theme.background)
        .shadow_sm()
}

impl DevicePanel {
    /// The controls rail beside the device's right edge, top to bottom: the
    /// device's buttons, its settings, a screenshot and more, and the view.
    fn render_rail(&self, cx: &mut Context<Self>) -> Div {
        let t = crate::text::t(cx);
        let r = t.rail;
        let input = self.rail_input(cx);
        let rail = input.rail();
        let simlock = self.host_kind == Some(HostKind::Simlock);
        let settings = self.detail.as_ref().map(|detail| detail.settings.clone());
        let panel = cx.weak_entity();

        let mut pill = rail_pill(cx).p_2().child(
            rail_button("device-home", Lucide::House, r.home, rail.home)
                .on_click(cx.listener(|this, _, _, cx| this.press_home(cx))),
        );
        if let Some(app_switcher) = rail.app_switcher {
            pill = pill.child(
                rail_button(
                    "device-app-switcher",
                    Lucide::GalleryHorizontalEnd,
                    r.app_switcher,
                    app_switcher,
                )
                .on_click(cx.listener(|this, _, _, cx| this.press_app_switcher(cx))),
            );
        }
        if let Some(back) = rail.back {
            pill = pill.child(
                rail_button("device-back", Lucide::ChevronLeft, r.back, back).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.android_send(android_button_message(AndroidButton::Back), cx)
                    }),
                ),
            );
        }
        if let Some(recents) = rail.recents {
            pill = pill.child(
                rail_button("device-recents", Lucide::Square, r.recents, recents).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.android_send(android_button_message(AndroidButton::Recents), cx)
                    }),
                ),
            );
        }
        match rail.rotate {
            Some((Rotate::Turn, control)) => {
                pill = pill.child(
                    rail_button("device-rotate", Lucide::RotateCcw, r.rotate, control)
                        .on_click(cx.listener(|this, _, _, cx| this.turn(cx))),
                );
            }
            Some((Rotate::Menu, control)) => {
                let panel = panel.clone();
                pill = pill.child(
                    rail_button("device-rotate", Lucide::RotateCcw, r.rotate, control)
                        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                            let r = crate::text::t(cx).rail;
                            let item = |label: &'static str, value| {
                                let panel = panel.clone();
                                PopupMenuItem::new(label).on_click(move |_, _, cx| {
                                    let _ = panel.update(cx, |this, cx| {
                                        this.act(DeviceAction::SetOrientation { value }, cx)
                                    });
                                })
                            };
                            menu.item(item(r.portrait, DeviceOrientation::Portrait))
                                .item(item(r.landscape, DeviceOrientation::LandscapeLeft))
                        }),
                );
            }
            None => {}
        }
        if rail.appearance.is_some() || rail.text_size.is_some() || rail.tools.is_some() {
            pill = pill.child(rail_divider(cx));
        }
        if let Some(appearance) = rail.appearance {
            let next = rail.next_appearance;
            let (icon, label) = match next {
                DeviceAppearance::Light => (Lucide::Sun, r.light_mode),
                DeviceAppearance::Dark => (Lucide::Moon, r.dark_mode),
            };
            pill = pill.child(
                rail_button("device-appearance", icon, label, appearance).on_click(cx.listener(
                    move |this, _, _, cx| this.act(DeviceAction::SetAppearance { value: next }, cx),
                )),
            );
        }
        if let Some(text_size) = rail.text_size {
            let current = settings.as_ref().and_then(|settings| settings.text_size);
            let panel = panel.clone();
            pill = pill.child(
                rail_button("device-text-size", Lucide::Type, r.text_size, text_size)
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                        let r = crate::text::t(cx).rail;
                        [
                            (DeviceTextSize::Small, r.text_small),
                            (DeviceTextSize::Default, r.text_default),
                            (DeviceTextSize::Large, r.text_large),
                            (DeviceTextSize::ExtraLarge, r.text_extra_large),
                        ]
                        .into_iter()
                        .fold(
                            menu.min_w(px(160.)),
                            |menu, (value, label)| {
                                let panel = panel.clone();
                                menu.item(
                                    PopupMenuItem::new(label)
                                        .checked(current == Some(value))
                                        .on_click(move |_, _, cx| {
                                            let _ = panel.update(cx, |this, cx| {
                                                this.act(DeviceAction::SetTextSize { value }, cx)
                                            });
                                        }),
                                )
                            },
                        )
                    }),
            );
        }
        if let Some(keyboard) = rail.keyboard {
            let label = if rail.keyboard_unread {
                r.keyboard_unread
            } else {
                r.keyboard
            };
            let opened = panel.clone();
            let panel = panel.clone();
            pill = pill.child(
                rail_button("device-keyboard", Lucide::Keyboard, label, keyboard)
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, cx| {
                        simulator::keyboard_menu(menu, &panel, window, cx)
                    })
                    .on_open_change(move |open, _, cx| {
                        if *open {
                            let _ = opened.update(cx, |this, cx| this.read_settings(cx));
                        }
                    }),
            );
        }
        if let Some(tools) = rail.tools {
            pill = pill.child(
                rail_button("device-tools", Lucide::SlidersHorizontal, r.tools, tools)
                    .selected(self.tools.is_some())
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_tools(window, cx))),
            );
        }
        if let Some(screenshot) = rail.screenshot {
            let label = if self.screenshot_pending {
                r.capturing
            } else {
                r.screenshot
            };
            pill = pill.child(
                rail_button("device-screenshot", Lucide::Camera, label, screenshot)
                    .on_click(cx.listener(|this, _, _, cx| this.save_screenshot(cx))),
            );
        }
        let in_window = self.in_window;
        pill = pill.child(
            rail_button(
                "device-more",
                Lucide::Ellipsis,
                r.more,
                Control { enabled: true },
            )
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                let t = crate::text::t(cx);
                let emit = |event: fn(&mut Context<DevicePanel>)| {
                    let panel = panel.clone();
                    move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        let _ = panel.update(cx, |_, cx| event(cx));
                    }
                };
                menu.item(
                    PopupMenuItem::new(t.float)
                        .icon(Lucide::PictureInPicture2)
                        .on_click(emit(|cx| cx.emit(Float))),
                )
                .item(
                    PopupMenuItem::new(if in_window {
                        t.close_window
                    } else {
                        t.open_in_window
                    })
                    .icon(Lucide::AppWindow)
                    .on_click(emit(|cx| cx.emit(OpenWindow))),
                )
                .item(
                    PopupMenuItem::new(t.devices.device_list)
                        .icon(Lucide::List)
                        .on_click(emit(|cx| cx.emit(ShowDevices))),
                )
                .item(
                    PopupMenuItem::new(t.rail.close_panel)
                        .icon(Lucide::X)
                        .on_click(emit(|cx| cx.emit(CloseDevicePanel))),
                )
                .separator()
                .item(
                    PopupMenuItem::new(if simlock {
                        t.rail.return_to_pool
                    } else {
                        t.rail.power_off
                    })
                    .icon(Lucide::Power)
                    .on_click(emit(|cx| cx.emit(PowerOffDevice))),
                )
            }),
        );
        // One toggle for the frame: upstream's second button switched to its
        // flat 2D view, which tern draws only as the frame turned off.
        let framed = input.framed;
        pill = pill.child(rail_divider(cx)).child(
            rail_button(
                "device-framed",
                Lucide::Smartphone,
                r.framed_view,
                rail.framed_view,
            )
            .selected(framed)
            .on_click(move |_, _, cx| prefs::set_device_frame(!framed, cx)),
        );
        if let Some(restore) = rail.restore {
            pill = pill.child(
                rail_button("device-restore", Lucide::Maximize, r.restore_view, restore)
                    .on_click(cx.listener(|this, _, _, cx| this.restore_view(cx))),
            );
        }

        // A device that folds gets its fold controls under the rail, as
        // upstream's.
        let fold = self.screen.as_ref().and_then(ScreenConfig::fold);
        let folding = fold.map(|fold| {
            let enabled = input.input_connected;
            let button = |id: &'static str, icon: Lucide, label: &'static str, pressed: bool| {
                Button::new(id)
                    .ghost()
                    .size(px(FOLD_BUTTON))
                    .icon(icon)
                    .tooltip(label)
                    .selected(pressed)
                    .disabled(!enabled)
            };
            rail_pill(cx)
                .p_1()
                .child(
                    button(
                        "device-fold",
                        Lucide::FoldHorizontal,
                        r.fold,
                        fold == Fold::Closed,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.set_fold(Fold::Closed, cx))),
                )
                .child(
                    button(
                        "device-unfold",
                        Lucide::UnfoldHorizontal,
                        r.unfold,
                        fold == Fold::Open,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.set_fold(Fold::Open, cx))),
                )
        });

        v_flex()
            .flex_none()
            .items_center()
            .gap_2()
            .child(pill)
            .children(folding)
    }

    /// Folds or unfolds a device that folds, unless it already is.
    fn set_fold(&mut self, wanted: Fold, cx: &mut Context<Self>) {
        if let Some(fold) = self.screen.as_ref().and_then(ScreenConfig::fold)
            && fold != wanted
        {
            cx.emit(DeviceInput(hinge_message(fold.toggled_angle())));
        }
    }

    /// The banner over the top of the screen: why a setting or a screenshot
    /// failed, or where the screenshot was saved. It lies over the screen
    /// rather than pushing it down; the note of a saved screenshot goes on
    /// its own, and a failure stays until it is put away. The tools say why a
    /// setting failed while they show.
    fn render_note(&self, cx: &mut Context<Self>) -> Option<Banner> {
        let note = self.note.clone().or_else(|| {
            self.settings_error
                .clone()
                .filter(|_| self.tools.is_none())
                .map(Note::Error)
        })?;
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
