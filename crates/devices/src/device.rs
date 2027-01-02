//! A device screen from the hub: its video, which way it is turned, and the
//! input sent back.
//!
//! Ported from `upstream/packages/client-runtime/src/device/stream.ts`, for
//! iOS simulators, whose hub (serve-sim) serves H.264 in AVCC frames beside a
//! helper socket for screen changes and input.
//!
//! The picture turns the way the device faces, as Simulator and upstream
//! show it: a turned iPhone lies on its side even on the home screen, which
//! keeps drawing upright inside it. Upstream reads that from `orientation`,
//! which is only the way the hub itself last asked the device to face, so
//! its picture stays put when anything else turns the device, such as the
//! agent's `agent-device orientation`. The hub also reports
//! `deviceOrientation`, the way the device faces whoever turned it, and tern
//! turns the picture, maps touches and turns on from that.
//!
//! A device that folds, such as the iPhone Duo simulator, has a screen on each
//! side of the fold. The hub's main stream follows the screen it last saw
//! turned on and can stay on the dark one after a fold, so tern streams each
//! screen by itself and shows the one the hinge angle turns on, as the hub's
//! own viewer does.

use serde::Deserialize;
use serde_json::json;
use tern_protocol::device::{DeviceOrientation, DevicePlatform};

/// One frame of the hub's AVCC stream: a length, a tag byte, and a payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AvccChunk {
    /// An `AVCDecoderConfigurationRecord` (avcC): the decoder settings for the
    /// frames that follow.
    Description(Vec<u8>),
    /// A frame that decodes alone: length-prefixed NAL units.
    Keyframe(Vec<u8>),
    /// A frame that needs the ones before it.
    Delta(Vec<u8>),
    /// A JPEG of the screen, to show before the video starts.
    Seed(Vec<u8>),
    /// The stream ended for good, such as when a device lease ended.
    End(Vec<u8>),
}

/// Splits the hub's AVCC stream into frames as its bytes arrive.
#[derive(Debug, Default)]
pub struct AvccDemuxer {
    buffer: Vec<u8>,
}

impl AvccDemuxer {
    /// Takes the next bytes and returns the frames they complete. A frame
    /// with a tag this client does not know is skipped.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<AvccChunk> {
        self.buffer.extend_from_slice(bytes);
        let mut chunks = Vec::new();
        let mut offset = 0;
        while let Some(header) = self.buffer[offset..].first_chunk::<4>() {
            let length = u32::from_be_bytes(*header) as usize;
            if self.buffer.len() - offset - 4 < length {
                break;
            }
            if length >= 1 {
                let payload = self.buffer[offset + 5..offset + 4 + length].to_vec();
                let chunk = match self.buffer[offset + 4] {
                    1 => Some(AvccChunk::Description(payload)),
                    2 => Some(AvccChunk::Keyframe(payload)),
                    3 => Some(AvccChunk::Delta(payload)),
                    4 => Some(AvccChunk::Seed(payload)),
                    7 => Some(AvccChunk::End(payload)),
                    _ => None,
                };
                chunks.extend(chunk);
            }
            offset += 4 + length;
        }
        self.buffer.drain(..offset);
        chunks
    }
}

/// What an avcC record tells a decoder: how many bytes prefix each NAL unit
/// in a frame, and the sequence and picture parameter sets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecoderConfig {
    pub nal_length_size: u8,
    pub sps: Vec<Vec<u8>>,
    pub pps: Vec<Vec<u8>>,
}

/// Reads an `AVCDecoderConfigurationRecord`, or `None` when it is cut short
/// or names no parameter sets.
pub fn decoder_config(avcc: &[u8]) -> Option<DecoderConfig> {
    let nal_length_size = (avcc.get(4)? & 0b11) + 1;
    let mut offset = 5;
    let sets = |count_mask: u8, offset: &mut usize| -> Option<Vec<Vec<u8>>> {
        let count = avcc.get(*offset)? & count_mask;
        *offset += 1;
        let mut sets = Vec::new();
        for _ in 0..count {
            let length =
                u16::from_be_bytes([*avcc.get(*offset)?, *avcc.get(*offset + 1)?]) as usize;
            *offset += 2;
            sets.push(avcc.get(*offset..*offset + length)?.to_vec());
            *offset += length;
        }
        Some(sets)
    };
    let sps = sets(0b1_1111, &mut offset)?;
    let pps = sets(0xff, &mut offset)?;
    (!sps.is_empty() && !pps.is_empty()).then_some(DecoderConfig {
        nal_length_size,
        sps,
        pps,
    })
}

/// Decides when the decoder must be built again and which frames it can take.
///
/// The hub sends a description before each keyframe. A new one, such as after
/// a fold changes the screen's size, needs a new decoder; the same one again
/// keeps the decoder it has. A new decoder can only start at a keyframe.
#[derive(Debug, Default)]
pub struct DecodeGate {
    description: Option<Vec<u8>>,
    keyed: bool,
}

impl DecodeGate {
    /// Takes a description, and says whether to build a decoder for it.
    pub fn describe(&mut self, avcc: &[u8]) -> bool {
        if self.description.as_deref() == Some(avcc) {
            return false;
        }
        self.description = Some(avcc.to_vec());
        self.keyed = false;
        true
    }

    /// The decoder for the last description could not be built, so the next
    /// one, even the same, builds again.
    pub fn failed(&mut self) {
        self.description = None;
        self.keyed = false;
    }

    /// Takes a frame, and says whether the decoder can decode it.
    pub fn admits(&mut self, keyframe: bool) -> bool {
        if self.description.is_none() {
            return false;
        }
        self.keyed |= keyframe;
        self.keyed
    }
}

/// Which way a device faces, or its screen is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Orientation {
    #[default]
    Portrait,
    PortraitUpsideDown,
    LandscapeLeft,
    LandscapeRight,
}

impl Orientation {
    pub fn key(self) -> &'static str {
        match self {
            Orientation::Portrait => "portrait",
            Orientation::PortraitUpsideDown => "portrait_upside_down",
            Orientation::LandscapeLeft => "landscape_left",
            Orientation::LandscapeRight => "landscape_right",
        }
    }

    /// The next way to face when the user turns the device a quarter.
    pub fn turned(self) -> Self {
        match self {
            Orientation::Portrait => Orientation::LandscapeLeft,
            Orientation::LandscapeLeft => Orientation::PortraitUpsideDown,
            Orientation::PortraitUpsideDown => Orientation::LandscapeRight,
            Orientation::LandscapeRight => Orientation::Portrait,
        }
    }
}

/// What the helper socket says about the screen (tag `0x82`).
#[derive(Debug, Clone, PartialEq, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ScreenConfig {
    /// The size of the frames the hub sends, which stay as the panel is built
    /// whichever way the device faces.
    pub width: f32,
    pub height: f32,
    /// The way the device was asked to face.
    pub orientation: Orientation,
    /// The way the screen is drawn. Older hubs leave it out.
    #[serde(default)]
    pub screen_orientation: Option<Orientation>,
    /// The way the device faces, whoever turned it. Older hubs leave it out,
    /// and it is unknown until the device has turned once.
    #[serde(default, deserialize_with = "device_facing")]
    pub device_orientation: Option<Orientation>,
    #[serde(default)]
    pub input_unavailable: bool,
    /// Whether the hub has no way to press keys on the screen it follows,
    /// though it takes touches there.
    #[serde(default)]
    pub keyboard_unavailable: bool,
    /// The screen the hub captures and sends input to, by the simulator's
    /// screen ID.
    #[serde(default)]
    pub screen_id: Option<u8>,
    /// Whether the device folds. Unknown until the hub has asked the device.
    #[serde(default)]
    pub supports_hinge_angle: Option<bool>,
    /// The hinge angle the device was last asked for: 0 is closed, 180 open.
    #[serde(default)]
    pub hinge_angle: Option<f32>,
    /// A named pose the hinge was put in, such as `tent`.
    #[serde(default)]
    pub hinge_pose: Option<String>,
}

/// The iPhone Duo's screen outside the fold, by its simulator screen ID.
pub const COVER_SCREEN: u8 = 1;
/// The iPhone Duo's screen inside the fold.
pub const INNER_SCREEN: u8 = 3;
/// The widest hinge angle that still shows the cover screen. The hub turns
/// screens at the same angle.
const COVER_MAX_ANGLE: f32 = 54.;

/// Where the hub streams a screen from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Feed {
    /// The stream of whichever screen the hub follows.
    Main,
    /// The stream of one screen of a device that folds.
    Screen(u8),
}

/// Whether a device that folds is closed or open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fold {
    Closed,
    Open,
}

impl Fold {
    /// The hinge angle that folds the device the other way.
    pub fn toggled_angle(self) -> f32 {
        match self {
            Fold::Closed => 180.,
            Fold::Open => 0.,
        }
    }

    /// The screen this fold turns on.
    pub fn screen(self) -> u8 {
        match self {
            Fold::Closed => COVER_SCREEN,
            Fold::Open => INNER_SCREEN,
        }
    }
}

impl ScreenConfig {
    /// The way the device faces, which turns the picture: the device's own
    /// report, else the way the hub asked it to face. When the hub asked for
    /// upright but the screen draws sideways, something else turned the
    /// device, so the screen's way says where it faces.
    pub fn shown(&self) -> Orientation {
        if let Some(facing) = self.device_orientation {
            return facing;
        }
        match (self.orientation, self.screen_orientation) {
            (Orientation::Portrait, Some(screen)) => screen,
            (asked, _) => asked,
        }
    }

    /// How far to turn the frames, in degrees clockwise, so the picture reads
    /// upright.
    pub fn rotation(&self) -> i32 {
        rotation(self.shown(), self.width, self.height)
    }

    /// The width over the height of the picture as it reads upright.
    pub fn aspect(&self) -> f32 {
        let (long, short) = (self.width.max(self.height), self.width.min(self.height));
        match self.rotation() {
            90 | -90 => long / short,
            _ => self.width / self.height,
        }
    }

    /// Whether the device folds, once the hub knows.
    pub fn folds(&self) -> bool {
        self.supports_hinge_angle == Some(true)
    }

    /// Whether a device that folds is closed or open, by the hinge angle it
    /// was asked for. `None` for a device that does not fold.
    pub fn fold(&self) -> Option<Fold> {
        if !self.folds() {
            return None;
        }
        let closed = match self.hinge_angle {
            _ if self.hinge_pose.as_deref() == Some("tent") => true,
            Some(angle) => angle <= COVER_MAX_ANGLE,
            None => self.screen_id == Some(COVER_SCREEN),
        };
        Some(if closed { Fold::Closed } else { Fold::Open })
    }

    /// The streams to read: one per screen for a device that folds, the main
    /// one otherwise, or `None` while the hub has not said whether it folds.
    pub fn feeds(&self) -> Option<Vec<Feed>> {
        Some(match self.supports_hinge_angle? {
            true => vec![Feed::Screen(COVER_SCREEN), Feed::Screen(INNER_SCREEN)],
            false => vec![Feed::Main],
        })
    }

    /// The stream to show.
    pub fn feed(&self) -> Feed {
        match self.fold() {
            Some(fold) => Feed::Screen(fold.screen()),
            None => Feed::Main,
        }
    }

    /// The stream this report describes the screen of.
    fn reported_feed(&self) -> Feed {
        match (self.folds(), self.screen_id) {
            (true, Some(id)) => Feed::Screen(id),
            _ => Feed::Main,
        }
    }

    /// Whether a touch on the shown screen reaches it. The hub sends input to
    /// the screen it follows, which lags a fold by a moment and can stay on
    /// the dark screen, so a touch then would land on the wrong one.
    pub fn takes_touches(&self) -> bool {
        match self.feed() {
            Feed::Main => true,
            Feed::Screen(id) => self.screen_id == Some(id),
        }
    }
}

/// The hub's `deviceOrientation`, the way the device itself faces. A device
/// turned to its left shows its interface turned to the right, so the two
/// sides swap. A device lying flat, or a value tern does not know, says
/// nothing about where the picture faces.
fn device_facing<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Orientation>, D::Error> {
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(match value.as_ref().and_then(serde_json::Value::as_str) {
        Some("portrait") => Some(Orientation::Portrait),
        Some("pud" | "portrait-upside-down") => Some(Orientation::PortraitUpsideDown),
        Some("landscape-right") => Some(Orientation::LandscapeLeft),
        Some("landscape-left") => Some(Orientation::LandscapeRight),
        _ => None,
    })
}

/// How far to turn a `width` by `height` frame, in degrees clockwise, for a
/// device facing `shown`. The hub sends frames the way the screen is built
/// whatever it draws; a frame wider than tall is already upright.
pub fn rotation(shown: Orientation, width: f32, height: f32) -> i32 {
    if width > height {
        return 0;
    }
    match shown {
        Orientation::Portrait => 0,
        Orientation::LandscapeLeft => 90,
        Orientation::LandscapeRight => -90,
        Orientation::PortraitUpsideDown => 180,
    }
}

/// Where a touch at `(x, y)` on a picture turned `degrees`, each from 0 to 1,
/// lands on the frame the hub sent.
pub fn frame_point(degrees: i32, x: f32, y: f32) -> (f32, f32) {
    match degrees {
        90 => (y, 1. - x),
        -90 => (1. - y, x),
        180 => (1. - x, 1. - y),
        _ => (x, y),
    }
}

/// The way each screen was last drawn, so each stream's frames turn by their
/// own screen while the hub's reports move to another after a fold.
#[derive(Debug, Clone, Default)]
pub struct Turns {
    shown: Vec<(Feed, Orientation)>,
}

impl Turns {
    pub fn record(&mut self, screen: &ScreenConfig) {
        let feed = screen.reported_feed();
        let shown = screen.shown();
        match self.shown.iter_mut().find(|(known, _)| *known == feed) {
            Some(entry) => entry.1 = shown,
            None => self.shown.push((feed, shown)),
        }
    }

    /// How far to turn a `width` by `height` frame from `feed`, in degrees
    /// clockwise. A screen not yet reported is drawn upright.
    pub fn rotation(&self, feed: Feed, width: f32, height: f32) -> i32 {
        let shown = self
            .shown
            .iter()
            .find(|(known, _)| *known == feed)
            .map(|(_, shown)| *shown)
            .unwrap_or_default();
        rotation(shown, width, height)
    }
}

/// The helper is the sole writer. Publish the chosen feed together with
/// the last orientation reported for each screen, even across reconnects.
#[cfg(any(target_os = "macos", test))]
#[derive(Default)]
pub(crate) struct Screens(tokio::sync::watch::Sender<ScreenState>);

#[cfg(any(target_os = "macos", test))]
#[derive(Default)]
struct ScreenState {
    shown: Option<Feed>,
    turns: Turns,
}

#[cfg(any(target_os = "macos", test))]
impl ScreenState {
    fn rotation(&self, feed: Feed, (width, height): (f32, f32)) -> Option<i32> {
        (self.shown.unwrap_or(Feed::Main) == feed).then(|| self.turns.rotation(feed, width, height))
    }
}

#[cfg(any(target_os = "macos", test))]
impl Screens {
    pub(crate) fn record(&self, screen: &ScreenConfig) {
        let mut turns = self.0.borrow().turns.clone();
        turns.record(screen);
        self.0.send_replace(ScreenState {
            shown: Some(screen.feed()),
            turns,
        });
    }

    /// Rotate without holding a read guard. A fold or a change of orientation
    /// during that work can make the frame obsolete. Keep the final read
    /// guard until the event is queued so a new report cannot overtake it.
    pub(crate) fn show_frame<T>(
        &self,
        feed: Feed,
        size: (f32, f32),
        rotate: impl FnOnce(i32) -> Option<T>,
        stopped: impl FnOnce() -> bool,
        enqueue: impl FnOnce(T),
    ) {
        let Some(degrees) = self.0.borrow().rotation(feed, size) else {
            return;
        };
        let Some(frame) = rotate(degrees) else {
            return;
        };
        let current = self.0.borrow();
        if !stopped() && current.rotation(feed, size) == Some(degrees) {
            enqueue(frame);
        }
    }
}

/// The largest size with `aspect`, width over height, that fits in `width`
/// by `height`.
pub fn fit(aspect: f32, width: f32, height: f32) -> (f32, f32) {
    if width <= 0. || height <= 0. || aspect <= 0. {
        return (0., 0.);
    }
    if width / height > aspect {
        (height * aspect, height)
    } else {
        (width, width / aspect)
    }
}

/// The outline of one screen of a simulator, from its device profile.
#[derive(Debug, Clone, PartialEq)]
pub struct ScreenShape {
    /// The size of its frames, in pixels, the way the screen is built.
    pub width: f32,
    pub height: f32,
    /// Its corner radii in pixels, clockwise from the top left. A foldable's
    /// cover screen is barely rounded on the side of the fold.
    pub radii: [f32; 4],
    /// Pixels per point.
    pub scale: f32,
    /// The DeviceKit chrome its frame is drawn from, such as
    /// `com.apple.dt.devicekit.chrome.phone11`.
    pub chrome: Option<String>,
    /// The name of the PDF in the device type's resources that is the
    /// screen's exact outline.
    pub mask: Option<String>,
    /// Whether it is on the device itself, and not one to connect to it, which
    /// an iPhone lists beside its own.
    pub built_in: bool,
}

impl ScreenShape {
    /// Its corner radii as fractions of the picture's width, clockwise from
    /// the top left of the picture turned `degrees`.
    pub fn corners(&self, degrees: i32) -> [f32; 4] {
        let (turns, upright_width) = match degrees {
            90 => (1, self.height),
            -90 => (3, self.height),
            180 => (2, self.width),
            _ => (0, self.width),
        };
        let mut corners = self.radii;
        corners.rotate_right(turns);
        corners.map(|radius| radius / upright_width)
    }

    /// Its size in points, the unit its chrome is measured in.
    pub fn points(&self) -> (f32, f32) {
        (self.width / self.scale, self.height / self.scale)
    }
}

/// The shape of the screen whose frames are `width` by `height` pixels, the
/// way it is built. The encoder can round a size up to an even number.
pub fn shape_for(shapes: &[ScreenShape], width: f32, height: f32) -> Option<&ScreenShape> {
    shapes
        .iter()
        .find(|shape| (shape.width - width).abs() <= 2. && (shape.height - height).abs() <= 2.)
}

/// The screen a device with `shapes` shows before the hub says which: its own,
/// or `None` for one that folds, which has two.
pub fn only_screen(shapes: &[ScreenShape]) -> Option<&ScreenShape> {
    let mut built_in = shapes.iter().filter(|shape| shape.built_in);
    built_in.next().filter(|_| built_in.next().is_none())
}

/// The shapes of the touch screens in a device type's `capabilities.plist`,
/// read as JSON. A screen that does not name its chrome or outline takes the
/// ones its `profile.plist` names for the device.
pub fn screen_shapes(
    capabilities: &serde_json::Value,
    profile: &serde_json::Value,
) -> Vec<ScreenShape> {
    let named = |value: &serde_json::Value, fallback: &serde_json::Value| {
        value
            .as_str()
            .or_else(|| fallback.as_str())
            .map(str::to_owned)
    };
    let Some(displays) = capabilities["capabilities"]["displays"].as_array() else {
        return Vec::new();
    };
    displays
        .iter()
        .filter(|display| display["hasDigitizer"].as_bool() == Some(true))
        .filter_map(|display| {
            let number = |key: &str| display[key].as_f64().map(|value| value as f32);
            let scale = number("scale").unwrap_or(1.);
            let radius = |key: &str| number(key).unwrap_or(0.) * scale;
            Some(ScreenShape {
                width: number("width")?,
                height: number("height")?,
                radii: [
                    radius("cornerRadiusUL"),
                    radius("cornerRadiusUR"),
                    radius("cornerRadiusLR"),
                    radius("cornerRadiusLL"),
                ],
                scale,
                chrome: named(&display["chromeIdentifier"], &profile["chromeIdentifier"]),
                mask: named(
                    &display["framebufferMaskIdentifier"],
                    &profile["framebufferMask"],
                ),
                built_in: display["displayType"].as_str() == Some("integrated"),
            })
        })
        .collect()
}

/// Where the device type of simulator `udid` keeps its profile, from
/// `xcrun simctl list -j devices devicetypes`.
pub fn device_type_bundle(simctl: &serde_json::Value, udid: &str) -> Option<String> {
    let device_type = simctl["devices"]
        .as_object()?
        .values()
        .filter_map(|devices| devices.as_array())
        .flatten()
        .find(|device| device["udid"].as_str() == Some(udid))?["deviceTypeIdentifier"]
        .as_str()?;
    simctl["devicetypes"]
        .as_array()?
        .iter()
        .find(|row| row["identifier"].as_str() == Some(device_type))?["bundlePath"]
        .as_str()
        .map(str::to_owned)
}

/// What a helper socket message says, by its tag byte.
#[derive(Debug, Clone, PartialEq)]
pub enum HelperMessage {
    /// The hub takes input from this client now (`0x83`).
    InputAdmitted,
    Screen(ScreenConfig),
    /// Whether the hub pasted the text it was sent (`0x92`). It says so before
    /// iOS asks whether the app may paste.
    Pasted(bool),
    /// Something this client does not act on.
    Other,
}

pub fn read_helper_message(bytes: &[u8]) -> HelperMessage {
    match bytes.split_first() {
        Some((0x83, _)) => HelperMessage::InputAdmitted,
        Some((0x82, json)) => serde_json::from_slice(json)
            .map(HelperMessage::Screen)
            .unwrap_or(HelperMessage::Other),
        Some((0x92, json)) => serde_json::from_slice::<serde_json::Value>(json)
            .ok()
            .and_then(|answer| answer["ok"].as_bool())
            .map_or(HelperMessage::Other, HelperMessage::Pasted),
        _ => HelperMessage::Other,
    }
}

/// A stage of a touch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchPhase {
    Begin,
    Move,
    End,
}

pub(crate) fn tagged(tag: u8, payload: serde_json::Value) -> Vec<u8> {
    let mut message = vec![tag];
    message.extend(payload.to_string().into_bytes());
    message
}

/// The helper message for a touch at `(x, y)` on a picture turned `degrees`.
pub fn touch_message(degrees: i32, phase: TouchPhase, x: f32, y: f32) -> Vec<u8> {
    let (x, y) = frame_point(degrees, x.clamp(0., 1.), y.clamp(0., 1.));
    let phase = match phase {
        TouchPhase::Begin => "begin",
        TouchPhase::Move => "move",
        TouchPhase::End => "end",
    };
    tagged(0x03, json!({ "type": phase, "x": x, "y": y }))
}

/// The helper message that turns the device to face `orientation`.
pub fn orientation_message(orientation: Orientation) -> Vec<u8> {
    tagged(0x07, json!({ "orientation": orientation.key() }))
}

/// The helper message for the rail's Rotate: the device turned a quarter
/// from the way it faces.
///
/// It turns from the device, not from the way the screen is drawn. A screen
/// that does not take the new way, such as the iPhone home screen or an app
/// that never turns upside down, stays as it was, so turning from it would
/// ask for the same way again and Rotate would stop turning the device.
/// Before the hub reports the screen, the device is taken to face upright.
pub fn turn_message(screen: Option<&ScreenConfig>) -> Vec<u8> {
    let current = screen.map_or(Orientation::Portrait, ScreenConfig::shown);
    orientation_message(current.turned())
}

/// The way an emulator is asked to face as Rotate turns it a quarter, from
/// `facing`, as its host says it faces. Like a simulator it turns from there and
/// not from what its screen shows, which an app can keep to one way, and it turns
/// clockwise, which brings it to what Android calls landscape right.
///
/// A server from before hosts said that leaves only the `picture`, its width and
/// height, to go by. It tells upright from sideways alone, so Rotate goes between
/// the two.
pub fn turned_from(
    facing: Option<DeviceOrientation>,
    picture: Option<(f32, f32)>,
) -> DeviceOrientation {
    match facing {
        Some(DeviceOrientation::Portrait) => DeviceOrientation::LandscapeRight,
        Some(DeviceOrientation::LandscapeRight) => DeviceOrientation::PortraitUpsideDown,
        Some(DeviceOrientation::PortraitUpsideDown) => DeviceOrientation::LandscapeLeft,
        Some(DeviceOrientation::LandscapeLeft) => DeviceOrientation::Portrait,
        None if picture.is_some_and(|(width, height)| width > height) => {
            DeviceOrientation::Portrait
        }
        None => DeviceOrientation::LandscapeRight,
    }
}

/// The helper message that moves the hinge of a device that folds to
/// `angle` degrees.
pub fn hinge_message(angle: f32) -> Vec<u8> {
    tagged(0x0f, json!({ "angle": angle }))
}

/// The helper message that presses the Home button.
pub fn home_message() -> Vec<u8> {
    tagged(0x04, json!({ "button": "home" }))
}

/// The helper message that presses Home twice, which opens the app
/// switcher.
pub fn app_switcher_message() -> Vec<u8> {
    tagged(0x04, json!({ "button": "app_switcher" }))
}

// The server supplies the hub path. Keep authenticated requests on
// the connected server's origin.
pub(crate) fn valid_hub_path(path: &str) -> bool {
    path.starts_with('/')
        && !path.starts_with("//")
        && !path.contains(['\\', '?', '#'])
        && !path.chars().any(char::is_whitespace)
}

/// Where the hub at `base_path` on the server at `origin` takes a picture
/// of `device`'s screen, with a POST.
pub fn screenshot_url(
    origin: &str,
    base_path: &str,
    device: &str,
    host: &str,
    platform: DevicePlatform,
) -> Option<String> {
    if !valid_hub_path(base_path) {
        return None;
    }
    let http = origin
        .replacen("ws://", "http://", 1)
        .replacen("wss://", "https://", 1);
    let vendor = match platform {
        DevicePlatform::Ios => "serve-sim",
        DevicePlatform::Android => "serve-emu",
    };
    let mut url = format!(
        "{}{}/vendor/{vendor}/api/screenshot?device={}",
        http.trim_end_matches('/'),
        base_path.trim_end_matches('/'),
        encode(device)
    );
    if platform == DevicePlatform::Android {
        url.push_str("&hostId=");
        url.push_str(&encode(host));
    }
    Some(url)
}

pub use tern_protocol::device::extract_png;

/// The hub's addresses for an iOS device: its video and its helper socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HubUrls {
    pub video: String,
    pub helper: String,
}

impl HubUrls {
    /// The video of `feed`.
    pub fn feed(&self, feed: Feed) -> String {
        match feed {
            Feed::Main => self.video.clone(),
            Feed::Screen(id) => self
                .video
                .replace("/stream.avcc", &format!("/panel/{id}/stream.avcc")),
        }
    }
}

/// Where to reach `device` through the server at `origin`, which serves the
/// hub at `base_path`. The requests carry the session's bearer token, which
/// the server takes on the hub's routes as on its own; a browser, which
/// cannot set that header on a stream, mints a ticket instead.
pub fn hub_urls(origin: &str, base_path: &str, device: &str) -> HubUrls {
    let http = origin
        .replacen("ws://", "http://", 1)
        .replacen("wss://", "https://", 1);
    let http = format!(
        "{}{}/vendor/serve-sim",
        http.trim_end_matches('/'),
        base_path.trim_end_matches('/')
    );
    let ws = http
        .replacen("http://", "ws://", 1)
        .replacen("https://", "wss://", 1);
    let device = encode(device);
    HubUrls {
        video: format!("{http}/helper/{device}/stream.avcc"),
        helper: format!("{ws}/helper/ws?device={device}"),
    }
}

/// Where the hub serves an Android device: one socket for its video and its
/// input, with each frame's header so keyframes are known.
pub fn android_hub_url(origin: &str, base_path: &str, device: &str, host: &str) -> Option<String> {
    if !valid_hub_path(base_path) {
        return None;
    }
    let ws = origin
        .replacen("http://", "ws://", 1)
        .replacen("https://", "wss://", 1);
    Some(format!(
        "{}{}/vendor/serve-emu/ws?device={}&frame-meta=1&hostId={}",
        ws.trim_end_matches('/'),
        base_path.trim_end_matches('/'),
        encode(device),
        encode(host)
    ))
}

/// `SEMU`, the tag of a frame's header on the Android socket.
const SEMU_MAGIC: u32 = 0x5345_4d55;
const SEMU_HEADER_BYTES: usize = 16;

/// A frame from the Android socket: Annex B H.264, and whether it is a
/// keyframe when its header says.
fn semu_packet(raw: &[u8]) -> (&[u8], Option<bool>) {
    if raw.len() > SEMU_HEADER_BYTES && raw.starts_with(&SEMU_MAGIC.to_be_bytes()) && raw[4] == 1 {
        return (&raw[SEMU_HEADER_BYTES..], Some(raw[5] & 1 != 0));
    }
    (raw, None)
}

/// The NAL units of an Annex B stream, without their start codes.
fn nal_units(stream: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 2 < stream.len() {
        if stream[i] == 0 && stream[i + 1] == 0 && stream[i + 2] == 1 {
            starts.push((i, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    starts
        .iter()
        .enumerate()
        .map(|(index, &(_, from))| {
            let to = starts
                .get(index + 1)
                .map_or(stream.len(), |&(next, _)| next);
            // A four-byte start code leaves a zero before the next three.
            let mut unit = &stream[from..to];
            while let [rest @ .., 0] = unit {
                unit = rest;
            }
            unit
        })
        .filter(|unit| !unit.is_empty())
        .collect()
}

/// The avcC record for one sequence and one picture parameter set, with
/// four-byte lengths before each NAL unit.
fn avcc_record(sps: &[u8], pps: &[u8]) -> Vec<u8> {
    let mut record = vec![
        1,
        *sps.get(1).unwrap_or(&0),
        *sps.get(2).unwrap_or(&0),
        *sps.get(3).unwrap_or(&0),
        0xff,
        0xe1,
    ];
    record.extend((sps.len() as u16).to_be_bytes());
    record.extend(sps);
    record.push(1);
    record.extend((pps.len() as u16).to_be_bytes());
    record.extend(pps);
    record
}

/// Turns the Android socket's Annex B frames into what the iOS stream
/// sends: an avcC description whenever the parameter sets change, then
/// frames with lengths before their NAL units.
#[derive(Debug, Default)]
pub struct AnnexbFeed {
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
    described: Option<Vec<u8>>,
}

impl AnnexbFeed {
    /// Takes one message of the socket and returns what it carries.
    pub fn push(&mut self, raw: &[u8]) -> Vec<AvccChunk> {
        let (stream, flagged) = semu_packet(raw);
        let mut frame = Vec::new();
        let mut idr = false;
        for unit in nal_units(stream) {
            match unit[0] & 0x1f {
                7 => self.sps = Some(unit.to_vec()),
                8 => self.pps = Some(unit.to_vec()),
                // Access unit delimiters carry nothing to decode.
                9 => {}
                kind => {
                    idr |= kind == 5;
                    frame.extend((unit.len() as u32).to_be_bytes());
                    frame.extend(unit);
                }
            }
        }
        let mut chunks = Vec::new();
        if let (Some(sps), Some(pps)) = (&self.sps, &self.pps) {
            let record = avcc_record(sps, pps);
            if self.described.as_ref() != Some(&record) {
                self.described = Some(record.clone());
                chunks.push(AvccChunk::Description(record));
            }
        }
        if !frame.is_empty() {
            chunks.push(match flagged.unwrap_or(idr) {
                true => AvccChunk::Keyframe(frame),
                false => AvccChunk::Delta(frame),
            });
        }
        chunks
    }

    /// The encoder restarted, such as at a new size: the next parameter
    /// sets describe the stream again.
    pub fn restart(&mut self) {
        *self = Self::default();
    }
}

/// Whether a text message from the Android socket says the encoder
/// restarted, so a new description and keyframe follow.
pub fn is_video_session(text: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text)
        .is_ok_and(|message| message["type"] == "video-session")
}

/// Asks the Android socket for a keyframe, so a new decoder can start.
pub fn android_keyframe_request() -> Vec<u8> {
    json!({ "type": "reset-video", "ack": false })
        .to_string()
        .into_bytes()
}

/// A touch at `(x, y)` on an Android screen, each from 0 to 1. Its frames
/// come upright, so nothing turns.
pub fn android_touch_message(phase: TouchPhase, x: f32, y: f32) -> Vec<u8> {
    let action = match phase {
        TouchPhase::Begin => "down",
        TouchPhase::Move => "move",
        TouchPhase::End => "up",
    };
    json!({ "type": "touch", "action": action, "x": x.clamp(0., 1.), "y": y.clamp(0., 1.) })
        .to_string()
        .into_bytes()
}

/// An Android device's navigation buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AndroidButton {
    Home,
    Back,
    Recents,
}

pub fn android_button_message(button: AndroidButton) -> Vec<u8> {
    let kind = match button {
        AndroidButton::Home => "home",
        AndroidButton::Back => "back",
        AndroidButton::Recents => "recents",
    };
    json!({ "type": kind }).to_string().into_bytes()
}

pub(crate) fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(tag: u8, payload: &[u8]) -> Vec<u8> {
        let mut bytes = ((payload.len() + 1) as u32).to_be_bytes().to_vec();
        bytes.push(tag);
        bytes.extend_from_slice(payload);
        bytes
    }

    #[test]
    fn a_screenshot_uses_the_connected_servers_origin() {
        let origin = "wss://example.invalid";
        assert_eq!(
            screenshot_url(
                origin,
                "/api/device-hub/",
                "a/b",
                "device & host",
                DevicePlatform::Android
            )
            .as_deref(),
            Some(
                "https://example.invalid/api/device-hub/vendor/serve-emu/api/screenshot?device=a%2Fb&hostId=device%20%26%20host"
            )
        );
        for base in ["@other.invalid/path", "//other.invalid/path", "/api?query"] {
            assert_eq!(
                screenshot_url(origin, base, "fixture", "local", DevicePlatform::Ios),
                None
            );
        }
    }

    #[test]
    fn a_screenshot_keeps_its_png_without_the_warnings_around_it() {
        let png: Vec<u8> = [
            &[137, 80, 78, 71, 13, 10, 26, 10][..],
            &[0, 0, 0, 1],
            b"IHDR",
            &[7],
            &[1, 2, 3, 4],
            &[0, 0, 0, 0],
            b"IEND",
            &[5, 6, 7, 8],
        ]
        .concat();
        let printed = [
            b"Warning: multiple displays\n".as_slice(),
            &png,
            b"\ntrailing",
        ]
        .concat();
        assert_eq!(extract_png(&printed), Some(png.as_slice()));
        assert_eq!(extract_png(&png[..png.len() - 2]), None);
    }

    #[test]
    fn frames_split_however_the_bytes_arrive() {
        let stream: Vec<u8> = [
            frame(4, b"jpeg"),
            frame(1, b"avcC"),
            frame(9, b"?"),
            frame(2, b"key"),
        ]
        .concat();
        let mut demuxer = AvccDemuxer::default();
        let mut chunks = Vec::new();
        for byte in &stream {
            chunks.extend(demuxer.push(std::slice::from_ref(byte)));
        }
        assert_eq!(
            chunks,
            [
                AvccChunk::Seed(b"jpeg".to_vec()),
                AvccChunk::Description(b"avcC".to_vec()),
                AvccChunk::Keyframe(b"key".to_vec()),
            ]
        );
        let mut whole = AvccDemuxer::default();
        assert_eq!(whole.push(&stream), chunks);
    }

    fn screen(orientation: Orientation, shown: Option<Orientation>) -> ScreenConfig {
        ScreenConfig {
            width: 1206.,
            height: 2622.,
            orientation,
            screen_orientation: shown,
            ..ScreenConfig::default()
        }
    }

    fn facing(orientation: Orientation, shown: Orientation, device: Orientation) -> ScreenConfig {
        ScreenConfig {
            device_orientation: Some(device),
            ..screen(orientation, Some(shown))
        }
    }

    #[test]
    fn the_picture_turns_the_way_the_device_faces() {
        use Orientation::*;
        // The home screen draws upright, and lies on its side with the device.
        assert_eq!(
            facing(LandscapeLeft, Portrait, LandscapeLeft).rotation(),
            90
        );
        assert_eq!(
            facing(LandscapeRight, Portrait, LandscapeRight).rotation(),
            -90
        );
        // An app that does not turn upside down: the device does.
        assert_eq!(
            facing(PortraitUpsideDown, LandscapeLeft, PortraitUpsideDown).rotation(),
            180
        );
        // Turned by the agent's CLI: the hub's own request stays portrait.
        assert_eq!(
            facing(Portrait, LandscapeRight, LandscapeRight).rotation(),
            -90
        );
        // Hubs that do not report the device: the way it was asked to face,
        assert_eq!(screen(LandscapeLeft, Some(Portrait)).rotation(), 90);
        assert_eq!(screen(PortraitUpsideDown, None).rotation(), 180);
        // or the screen's way when only something else turned it,
        assert_eq!(screen(Portrait, Some(LandscapeRight)).rotation(), -90);
        // and upright once it was asked back.
        assert_eq!(screen(Portrait, Some(Portrait)).rotation(), 0);
        // A landscape frame is upright as it is.
        let mut wide = screen(LandscapeLeft, Some(LandscapeLeft));
        (wide.width, wide.height) = (2622., 1206.);
        assert_eq!(wide.rotation(), 0);
    }

    #[test]
    fn a_sideways_picture_is_wider_than_tall() {
        use Orientation::*;
        assert!(screen(Portrait, Some(Portrait)).aspect() < 1.);
        let sideways = screen(LandscapeLeft, Some(LandscapeLeft)).aspect();
        assert!((sideways - 2622. / 1206.).abs() < 1e-4);
    }

    #[test]
    fn touches_land_where_they_show() {
        use Orientation::*;
        let point = |screen: ScreenConfig, x, y| frame_point(screen.rotation(), x, y);
        // Upright: as touched.
        assert_eq!(point(screen(Portrait, None), 0.25, 0.75), (0.25, 0.75));
        // The top left of a picture turned 90° is the frame's bottom left.
        assert_eq!(
            point(screen(LandscapeLeft, Some(LandscapeLeft)), 0., 0.),
            (0., 1.)
        );
        assert_eq!(
            point(screen(LandscapeRight, Some(LandscapeRight)), 0., 0.),
            (1., 0.)
        );
        assert_eq!(
            point(screen(PortraitUpsideDown, None), 0.25, 0.75),
            (0.75, 0.25)
        );
        // The home screen on a turned device: the picture turns, so a touch
        // at its top left lands at the frame's bottom left.
        assert_eq!(
            point(facing(LandscapeLeft, Portrait, LandscapeLeft), 0., 0.),
            (0., 1.)
        );
    }

    #[test]
    fn reads_the_helper_messages() {
        assert_eq!(read_helper_message(&[0x83]), HelperMessage::InputAdmitted);
        let answer = |json: &str| read_helper_message(&[&[0x92], json.as_bytes()].concat());
        assert_eq!(
            answer(r#"{"requestId":1,"ok":true}"#),
            HelperMessage::Pasted(true)
        );
        // A message too long to read is answered without its number.
        assert_eq!(
            answer(r#"{"ok":false,"error":"Could not paste into the simulator"}"#),
            HelperMessage::Pasted(false)
        );
        assert_eq!(answer("{"), HelperMessage::Other);
        let mut config = vec![0x82];
        config.extend_from_slice(
            br#"{"width":1206,"height":2622,"orientation":"landscape_left","screenOrientation":"portrait","deviceOrientation":"landscape-right","inputUnavailable":false,"screenId":1}"#,
        );
        assert_eq!(
            read_helper_message(&config),
            HelperMessage::Screen(ScreenConfig {
                screen_id: Some(1),
                ..facing(
                    Orientation::LandscapeLeft,
                    Orientation::Portrait,
                    Orientation::LandscapeLeft
                )
            })
        );
        // The device's other sides, and ways that say nothing of the picture.
        let device = |value: &str| {
            let json = format!(
                r#"{{"width":1,"height":2,"orientation":"portrait","deviceOrientation":{value}}}"#
            );
            serde_json::from_str::<ScreenConfig>(&json)
                .unwrap()
                .device_orientation
        };
        assert_eq!(
            device(r#""landscape-left""#),
            Some(Orientation::LandscapeRight)
        );
        assert_eq!(device(r#""pud""#), Some(Orientation::PortraitUpsideDown));
        assert_eq!(device(r#""portrait""#), Some(Orientation::Portrait));
        assert_eq!(device(r#""face-up""#), None);
        assert_eq!(device("null"), None);
        assert_eq!(device("3"), None);
        assert_eq!(
            read_helper_message(&[0x90, b'{', b'}']),
            HelperMessage::Other
        );
    }

    #[test]
    fn a_touch_goes_in_frame_coordinates() {
        let sideways = screen(Orientation::LandscapeLeft, Some(Orientation::LandscapeLeft));
        let message = touch_message(sideways.rotation(), TouchPhase::Begin, 0., 0.);
        assert_eq!(message[0], 0x03);
        let body: serde_json::Value = serde_json::from_slice(&message[1..]).unwrap();
        assert_eq!(body, json!({ "type": "begin", "x": 0.0, "y": 1.0 }));
    }

    #[test]
    fn hub_addresses_go_through_the_server() {
        let urls = hub_urls("ws://127.0.0.1:4317/", "/api/device-hub", "ABC 1");
        assert_eq!(
            urls.video,
            "http://127.0.0.1:4317/api/device-hub/vendor/serve-sim/helper/ABC%201/stream.avcc"
        );
        assert_eq!(
            urls.helper,
            "ws://127.0.0.1:4317/api/device-hub/vendor/serve-sim/helper/ws?device=ABC%201"
        );
        let secure = hub_urls("wss://host", "/api/device-hub", "d");
        assert!(
            secure.video.starts_with("https://host/") && secure.helper.starts_with("wss://host/")
        );
    }

    #[test]
    fn reads_the_parameter_sets_of_a_recorded_avcc() {
        // The description an iPhone 16 Pro simulator's hub sent.
        let avcc = (0..74)
            .step_by(2)
            .map(|i| {
                u8::from_str_radix(
                    &"01640033ffe1001627640033ac13143c04c0149e6a9a81010103c20108f801000428ee3cb0"
                        [i..i + 2],
                    16,
                )
                .unwrap()
            })
            .collect::<Vec<u8>>();
        let config = decoder_config(&avcc).unwrap();
        assert_eq!(config.nal_length_size, 4);
        assert_eq!(config.sps.len(), 1);
        assert_eq!(config.sps[0].len(), 0x16);
        // NAL unit types: 7 is a sequence parameter set, 8 a picture one.
        assert_eq!(config.sps[0][0] & 0x1f, 7);
        assert_eq!(config.pps, [vec![0x28, 0xee, 0x3c, 0xb0]]);
        assert_eq!(decoder_config(&avcc[..10]), None);
    }

    #[test]
    fn turning_goes_round_a_quarter_at_a_time() {
        let mut orientation = Orientation::Portrait;
        let mut seen = Vec::new();
        for _ in 0..4 {
            orientation = orientation.turned();
            seen.push(orientation);
        }
        assert_eq!(seen.last(), Some(&Orientation::Portrait));
        assert_eq!(orientation_message(Orientation::LandscapeLeft)[0], 0x07);
    }

    #[test]
    fn an_emulator_turns_a_quarter_from_each_way_it_faces() {
        use DeviceOrientation::*;
        // Only its host tells: an app that stays upright shows nothing of it.
        let upright = Some((1080., 2400.));
        let mut facing = Portrait;
        let mut seen = Vec::new();
        for _ in 0..4 {
            facing = turned_from(Some(facing), upright);
            seen.push(facing);
        }
        assert_eq!(
            seen,
            [LandscapeRight, PortraitUpsideDown, LandscapeLeft, Portrait]
        );
    }

    #[test]
    fn an_emulator_whose_host_does_not_say_how_it_faces_turns_by_its_picture() {
        use DeviceOrientation::*;
        assert_eq!(turned_from(None, Some((1080., 2400.))), LandscapeRight);
        assert_eq!(turned_from(None, Some((2400., 1080.))), Portrait);
        assert_eq!(turned_from(None, None), LandscapeRight);
    }

    #[test]
    fn rotate_turns_on_from_the_way_the_device_faces() {
        let request = |message: Vec<u8>| -> serde_json::Value {
            assert_eq!(message[0], 0x07);
            serde_json::from_slice(&message[1..]).unwrap()
        };
        assert_eq!(
            request(turn_message(None)),
            json!({ "orientation": "landscape_left" })
        );
        // The home screen stays upright after the device was turned.
        let home = facing(
            Orientation::LandscapeLeft,
            Orientation::Portrait,
            Orientation::LandscapeLeft,
        );
        assert_eq!(
            request(turn_message(Some(&home))),
            json!({ "orientation": "portrait_upside_down" })
        );
        // An app that does not turn upside down stays on its side.
        let app = facing(
            Orientation::PortraitUpsideDown,
            Orientation::LandscapeLeft,
            Orientation::PortraitUpsideDown,
        );
        assert_eq!(
            request(turn_message(Some(&app))),
            json!({ "orientation": "landscape_right" })
        );
        // Turned by the agent's CLI: on from where it faces, not from portrait.
        let agent = facing(
            Orientation::Portrait,
            Orientation::LandscapeLeft,
            Orientation::LandscapeLeft,
        );
        assert_eq!(
            request(turn_message(Some(&agent))),
            json!({ "orientation": "portrait_upside_down" })
        );
        // A hub that does not report the device: the way it was asked to face.
        let older = screen(Orientation::LandscapeLeft, Some(Orientation::Portrait));
        assert_eq!(
            request(turn_message(Some(&older))),
            json!({ "orientation": "portrait_upside_down" })
        );
    }

    /// The iPhone Duo as the hub reports it, `screen` being the one it follows.
    fn duo(angle: f32, screen: u8) -> ScreenConfig {
        let (width, height) = if screen == COVER_SCREEN {
            (1398., 2034.)
        } else {
            (2007., 2853.)
        };
        ScreenConfig {
            width,
            height,
            screen_id: Some(screen),
            supports_hinge_angle: Some(true),
            hinge_angle: Some(angle),
            ..ScreenConfig::default()
        }
    }

    #[test]
    fn the_hinge_picks_the_screen_to_show() {
        assert_eq!(duo(0., 1).fold(), Some(Fold::Closed));
        assert_eq!(duo(0., 1).feed(), Feed::Screen(COVER_SCREEN));
        assert_eq!(duo(180., 3).feed(), Feed::Screen(INNER_SCREEN));
        // Half open reads on the inner screen, as the hub turns it on.
        assert_eq!(duo(90., 3).fold(), Some(Fold::Open));
        assert_eq!(duo(54., 1).fold(), Some(Fold::Closed));
        // The hub can stay on the dark cover screen after unfolding; the
        // hinge still says the inner one is on.
        assert_eq!(duo(180., 1).feed(), Feed::Screen(INNER_SCREEN));
        let tent = ScreenConfig {
            hinge_pose: Some("tent".into()),
            ..duo(80., 3)
        };
        assert_eq!(tent.fold(), Some(Fold::Closed));
        // Toggling goes all the way the other way.
        assert_eq!(Fold::Closed.toggled_angle(), 180.);
        assert_eq!(Fold::Open.toggled_angle(), 0.);
    }

    #[test]
    fn only_a_device_that_folds_reads_each_screen() {
        assert_eq!(
            duo(0., 1).feeds(),
            Some(vec![Feed::Screen(COVER_SCREEN), Feed::Screen(INNER_SCREEN)])
        );
        let phone = ScreenConfig {
            supports_hinge_angle: Some(false),
            ..screen(Orientation::Portrait, None)
        };
        assert_eq!(phone.feeds(), Some(vec![Feed::Main]));
        assert_eq!(phone.feed(), Feed::Main);
        assert!(phone.takes_touches());
        // Not known yet: wait before choosing.
        assert_eq!(screen(Orientation::Portrait, None).feeds(), None);
    }

    #[test]
    fn touches_wait_for_the_hub_to_follow_the_shown_screen() {
        assert!(duo(180., 3).takes_touches());
        assert!(duo(0., 1).takes_touches());
        // Unfolded while the hub still sends input to the cover screen.
        assert!(!duo(180., 1).takes_touches());
    }

    #[test]
    fn each_screen_turns_by_its_own_way() {
        let mut turns = Turns::default();
        let inner = ScreenConfig {
            screen_orientation: Some(Orientation::LandscapeLeft),
            ..duo(180., 3)
        };
        turns.record(&inner);
        turns.record(&duo(0., 1));
        // The cover screen's report does not turn the inner screen's frames.
        assert_eq!(turns.rotation(Feed::Screen(INNER_SCREEN), 2007., 2853.), 90);
        assert_eq!(turns.rotation(Feed::Screen(COVER_SCREEN), 1398., 2034.), 0);
        // A screen never reported is drawn upright.
        assert_eq!(turns.rotation(Feed::Main, 1206., 2622.), 0);
    }

    #[test]
    fn only_frames_still_current_after_rotation_are_queued() {
        let screens = Screens::default();
        let inner = ScreenConfig {
            screen_orientation: Some(Orientation::LandscapeLeft),
            ..duo(180., INNER_SCREEN)
        };
        let cover = duo(0., COVER_SCREEN);
        let mut queued = Vec::new();
        let mut frame = |feed, during: Option<&ScreenConfig>, stopped| {
            screens.show_frame(
                feed,
                (1206., 2622.),
                |degrees| {
                    if let Some(report) = during {
                        screens.record(report);
                    }
                    Some(degrees)
                },
                || stopped,
                |degrees| queued.push((feed, degrees)),
            );
        };
        frame(Feed::Main, None, false);
        screens.record(&inner);
        frame(Feed::Main, None, false);
        frame(inner.feed(), Some(&cover), false);
        frame(cover.feed(), None, false);
        // Unfold before the hub catches up. Keep the inner screen's rotation.
        let lagging = duo(180., COVER_SCREEN);
        screens.record(&lagging);
        frame(inner.feed(), Some(&lagging), false);
        frame(inner.feed(), Some(&duo(180., INNER_SCREEN)), false);
        frame(inner.feed(), None, true);
        frame(inner.feed(), None, false);
        assert_eq!(
            queued,
            [
                (Feed::Main, 0),
                (cover.feed(), 0),
                (inner.feed(), 90),
                (inner.feed(), 0)
            ]
        );
    }

    #[test]
    fn a_new_description_builds_a_decoder_that_starts_at_a_keyframe() {
        let mut gate = DecodeGate::default();
        assert!(!gate.admits(false));
        assert!(gate.describe(b"folded"));
        assert!(!gate.admits(false));
        assert!(gate.admits(true));
        assert!(gate.admits(false));
        // The same description again keeps the decoder and its frames.
        assert!(!gate.describe(b"folded"));
        assert!(gate.admits(false));
        // Unfolding changes the size: a new decoder, from the next keyframe.
        assert!(gate.describe(b"unfolded"));
        assert!(!gate.admits(false));
        assert!(gate.admits(true));
        // A decoder that could not be built is tried again.
        gate.failed();
        assert!(!gate.admits(true));
        assert!(gate.describe(b"unfolded"));
    }

    #[test]
    fn the_picture_fits_the_panel() {
        assert_eq!(fit(0.5, 400., 400.), (200., 400.));
        assert_eq!(fit(2., 400., 400.), (400., 200.));
        assert_eq!(fit(1., 0., 400.), (0., 0.));
    }

    #[test]
    fn corners_follow_the_screen_as_it_turns() {
        // The Duo's profile: a cover screen barely rounded on the fold side,
        // and a touchless TV out that has no shape.
        let capabilities = json!({ "capabilities": { "displays": [
            { "width": 1398, "height": 2034, "scale": 3, "hasDigitizer": true,
              "cornerRadiusUL": 8, "cornerRadiusUR": 59, "cornerRadiusLR": 59, "cornerRadiusLL": 8,
              "chromeIdentifier": "com.apple.dt.devicekit.chrome.phone15",
              "framebufferMaskIdentifier": "1C89" },
            { "width": 720, "height": 480, "scale": 1, "hasDigitizer": false },
            { "width": 2007, "height": 2853, "scale": 3, "hasDigitizer": true,
              "cornerRadiusUL": 55, "cornerRadiusUR": 55, "cornerRadiusLR": 55, "cornerRadiusLL": 55 },
        ] } });
        let profile = json!({
            "chromeIdentifier": "com.apple.dt.devicekit.chrome.phone15",
            "framebufferMask": "1C89",
        });
        let shapes = screen_shapes(&capabilities, &profile);
        assert_eq!(shapes.len(), 2);
        // The encoder rounds the inner screen up to an even size.
        let inner = shape_for(&shapes, 2008., 2854.).unwrap();
        assert_eq!(inner.radii, [165.; 4]);
        assert!(shape_for(&shapes, 1206., 2622.).is_none());
        let cover = shape_for(&shapes, 1398., 2034.).unwrap();
        let [tl, tr, br, bl] = cover.corners(0);
        assert_eq!(
            (tl, tr, br, bl),
            (24. / 1398., 177. / 1398., 177. / 1398., 24. / 1398.)
        );
        // Turned a quarter clockwise, the fold side is on top.
        let turned = cover.corners(90);
        assert_eq!(turned[0], 24. / 2034.);
        assert_eq!(turned[1], 24. / 2034.);
        assert_eq!(turned[2], 177. / 2034.);
        assert_eq!(cover.corners(-90)[0], 177. / 2034.);
    }

    #[test]
    fn each_screen_has_its_own_chrome() {
        let capabilities = json!({ "capabilities": { "displays": [
            { "width": 1398, "height": 2034, "scale": 3, "hasDigitizer": true,
              "chromeIdentifier": "com.apple.dt.devicekit.chrome.phone15",
              "framebufferMaskIdentifier": "COVER" },
            { "width": 2007, "height": 2853, "scale": 3, "hasDigitizer": true,
              "chromeIdentifier": "com.apple.dt.devicekit.chrome.phone14" },
        ] } });
        let profile = json!({
            "chromeIdentifier": "com.apple.dt.devicekit.chrome.phone15",
            "framebufferMask": "PROFILE",
        });
        let shapes = screen_shapes(&capabilities, &profile);
        assert_eq!(shapes[0].mask.as_deref(), Some("COVER"));
        assert_eq!(
            shapes[1].chrome.as_deref(),
            Some("com.apple.dt.devicekit.chrome.phone14")
        );
        // A screen that names no outline takes the device's.
        assert_eq!(shapes[1].mask.as_deref(), Some("PROFILE"));
        assert_eq!(shapes[1].points(), (669., 951.));
        assert!(
            screen_shapes(&capabilities, &serde_json::Value::Null)[1]
                .mask
                .is_none()
        );
    }

    #[test]
    fn a_device_shows_its_own_screen_first_unless_it_folds() {
        // An iPhone lists the display of a window that resizes, too.
        let shapes = |displays: &[(i32, &str)]| {
            let display = |(width, kind): &(i32, &str)| json!({ "width": width, "height": 2000, "hasDigitizer": true, "displayType": kind });
            let displays: Vec<_> = displays.iter().map(display).collect();
            let capabilities = json!({ "capabilities": { "displays": displays } });
            screen_shapes(&capabilities, &serde_json::Value::Null)
        };
        let phone = shapes(&[(1200, "integrated"), (7680, "scene")]);
        assert_eq!(only_screen(&phone).map(|shape| shape.width), Some(1200.));
        let folds = shapes(&[(1398, "integrated"), (2007, "integrated"), (7680, "scene")]);
        assert_eq!(only_screen(&folds), None);
    }

    #[test]
    fn each_screen_has_its_own_stream() {
        let urls = hub_urls("ws://127.0.0.1:4317", "/api/device-hub", "D");
        assert_eq!(urls.feed(Feed::Main), urls.video);
        assert_eq!(
            urls.feed(Feed::Screen(INNER_SCREEN)),
            "http://127.0.0.1:4317/api/device-hub/vendor/serve-sim/helper/D/panel/3/stream.avcc"
        );
        assert_eq!(hinge_message(180.)[0], 0x0f);
    }

    fn semu(key: bool, annexb: &[u8]) -> Vec<u8> {
        let mut packet = SEMU_MAGIC.to_be_bytes().to_vec();
        packet.extend([1, u8::from(key), 0, 0]);
        packet.extend(0u64.to_be_bytes());
        packet.extend(annexb);
        packet
    }

    #[test]
    fn android_frames_become_what_the_decoder_takes() {
        let sps = [0x67, 0x42, 0xc0, 0x1f, 0xaa];
        let pps = [0x68, 0xce, 0x3c];
        let idr = [0x65, 0x88, 0x84];
        let slice = [0x41, 0x9a, 0x02];
        let start = |unit: &[u8], long: bool| {
            let mut bytes = if long {
                vec![0, 0, 0, 1]
            } else {
                vec![0, 0, 1]
            };
            bytes.extend(unit);
            bytes
        };
        let keyframe = [
            start(&[0x09, 0xf0], true),
            start(&sps, true),
            start(&pps, false),
            start(&idr, true),
        ]
        .concat();
        let mut feed = AnnexbFeed::default();
        let chunks = feed.push(&semu(true, &keyframe));
        let mut lengthed = 3u32.to_be_bytes().to_vec();
        lengthed.extend(idr);
        assert_eq!(chunks.len(), 2);
        let AvccChunk::Description(record) = &chunks[0] else {
            panic!("expected a description first, got {:?}", chunks[0]);
        };
        let config = decoder_config(record).expect("a record the decoder reads");
        assert_eq!(
            (
                config.nal_length_size,
                &config.sps[0][..],
                &config.pps[0][..]
            ),
            (4, &sps[..], &pps[..])
        );
        assert_eq!(chunks[1], AvccChunk::Keyframe(lengthed));
        // The same parameter sets again describe nothing new.
        assert_eq!(feed.push(&semu(true, &keyframe)).len(), 1);
        // Without a header, the slice's type says it is not a keyframe.
        let delta = feed.push(&start(&slice, true));
        assert!(matches!(&delta[..], [AvccChunk::Delta(_)]));
        // After a restart, as at a new size, the stream is described again.
        feed.restart();
        assert!(matches!(feed.push(&keyframe)[0], AvccChunk::Description(_)));
    }

    #[test]
    fn android_input_and_its_socket() {
        for path in [
            "@other.invalid",
            "//other.invalid",
            "/path?hostId=wrong",
            "/#fragment",
        ] {
            assert_eq!(
                android_hub_url("ws://127.0.0.1:4317", path, "fixture", "local"),
                None
            );
        }
        assert_eq!(
            android_hub_url(
                "ws://127.0.0.1:4317",
                "/api/device-hub",
                "Pixel 9",
                "phone & tablet"
            )
            .unwrap(),
            "ws://127.0.0.1:4317/api/device-hub/vendor/serve-emu/ws?device=Pixel%209&frame-meta=1&hostId=phone%20%26%20tablet"
        );
        let touch: serde_json::Value =
            serde_json::from_slice(&android_touch_message(TouchPhase::Begin, 1.5, 0.25)).unwrap();
        assert_eq!(
            touch,
            json!({ "type": "touch", "action": "down", "x": 1.0, "y": 0.25 })
        );
        assert_eq!(
            android_button_message(AndroidButton::Recents),
            br#"{"type":"recents"}"#
        );
        assert!(is_video_session(r#"{"type":"video-session","width":1080}"#));
        assert!(!is_video_session("ack"));
    }
}
