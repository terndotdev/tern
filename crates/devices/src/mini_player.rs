//! The floating player over the conversation: a small picture of a screen,
//! such as a device's, that the user moves and resizes while they read.
//!
//! Ported from upstream's `previewMiniPlayerStore.ts` (what each thread
//! floats) and `previewMiniPlayerLayout.ts` (where the player sits and how a
//! resize keeps the picture's shape). Positions are in the conversation
//! area's own coordinates, its top left at zero.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use tern_core::Instant;
use tern_protocol::device::DeviceServiceState;
use tern_protocol::ids::ThreadId;

use crate::DeviceKey;
use crate::device::fit;
use crate::device_frame::{ANDROID_ROUNDNESS, FrameLayout, Rect};
use crate::seat::{Identity, Seat};

/// The space kept between the player and the edges of its area.
pub const EDGE_GAP: f32 = 12.;
/// The box a new player fits in.
const DEFAULT_BOX: Size = Size {
    width: 320.,
    height: 320.,
};
/// The smallest box a resize leaves, unless the area is smaller. Only the
/// screen scales with the card, so this keeps room for the controls on it,
/// which keep their size.
pub const MIN_SIZE: Size = Size {
    width: 240.,
    height: 150.,
};
/// The corners of a card whose screen has square or smaller corners.
pub const CORNER_RADIUS: f32 = 12.;
/// How far the pointer moves before a press on the card's handle drags it.
pub const DRAG_SLOP: f32 = 6.;

/// What a player shows. A browser preview can join these once tern has one.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Source {
    /// A simulator, an emulator or a phone.
    Device(DeviceKey),
    /// The debug mirror of another Mac app's window.
    MacApp,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Size {
    pub width: f32,
    pub height: f32,
}

/// The space the player floats in, in its own coordinates, and the
/// composer along its bottom, which the player keeps clear of as upstream's
/// does.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Area {
    pub width: f32,
    pub height: f32,
    pub composer: Option<Composer>,
}

/// Where the composer is: its left and right edges and its top.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Composer {
    pub left: f32,
    pub right: f32,
    pub top: f32,
}

impl Area {
    /// How far down a player from `x` and `width` wide can reach: to the
    /// composer's top when it is above the composer, else to the bottom.
    pub(crate) fn floor(&self, x: f32, width: f32) -> f32 {
        match self.composer {
            Some(composer) if x < composer.right && x + width > composer.left => composer.top,
            _ => self.height,
        }
    }
}

/// Where the player is drawn and how big.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Frame {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Frame {
    pub(crate) fn at(position: Point, size: Size) -> Self {
        Self {
            x: position.x,
            y: position.y,
            width: size.width,
            height: size.height,
        }
    }

    pub fn size(&self) -> Size {
        Size {
            width: self.width,
            height: self.height,
        }
    }

    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    pub fn contains(&self, at: Point) -> bool {
        (self.x..self.right()).contains(&at.x) && (self.y..self.bottom()).contains(&at.y)
    }
}

/// An edge or a corner the player is resized from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Edge {
    Top,
    Bottom,
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Edge {
    pub const ALL: [Edge; 8] = [
        Edge::Top,
        Edge::Bottom,
        Edge::Left,
        Edge::Right,
        Edge::TopLeft,
        Edge::TopRight,
        Edge::BottomLeft,
        Edge::BottomRight,
    ];

    fn top(self) -> bool {
        matches!(self, Edge::Top | Edge::TopLeft | Edge::TopRight)
    }

    fn bottom(self) -> bool {
        matches!(self, Edge::Bottom | Edge::BottomLeft | Edge::BottomRight)
    }

    fn left(self) -> bool {
        matches!(self, Edge::Left | Edge::TopLeft | Edge::BottomLeft)
    }

    fn right(self) -> bool {
        matches!(self, Edge::Right | Edge::TopRight | Edge::BottomRight)
    }
}

/// A thread's player: what it shows, and where the user left it. Until the
/// user moves or resizes it, it sits in the bottom right at its default size.
#[derive(Debug, Clone, PartialEq)]
pub struct Player {
    pub source: Source,
    pub position: Option<Point>,
    pub width: Option<f32>,
    /// Whether its device is there. The Mac app window always is.
    seat: Seat,
}

/// Where a drag left a player.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Left {
    /// It was moved, and has the size it had.
    At(Point),
    Resized(Frame),
}

impl Player {
    /// Takes in where a drag left it.
    pub fn place(&mut self, left: Left) {
        match left {
            Left::At(position) => self.position = Some(position),
            Left::Resized(frame) => {
                self.width = Some(frame.width);
                self.position = Some(Point {
                    x: frame.x,
                    y: frame.y,
                });
            }
        }
    }

    /// Whether what it shows is the last of a device that closed and may
    /// restart.
    pub fn is_waiting(&self) -> bool {
        self.seat.is_waiting()
    }

    /// What tells its device from others.
    pub(crate) fn identity(&self) -> &Identity {
        self.seat.identity()
    }
}

/// A device the user closed on a thread, which stays closed through a
/// restart.
#[derive(Debug, Clone)]
struct PutAway<K> {
    thread: K,
    device: DeviceKey,
    seat: Seat,
    /// The server closes it too, as for one the user opened. One that opens
    /// after that is a new one, not this one back from a restart.
    closing: bool,
}

/// The player of each thread, and the devices the user closed there, for the
/// session. `K` names a thread.
#[derive(Debug, Clone)]
pub struct Players<K> {
    by_thread: HashMap<K, Player>,
    put_away: Vec<PutAway<K>>,
}

impl<K> Default for Players<K> {
    fn default() -> Self {
        Self {
            by_thread: HashMap::new(),
            put_away: Vec::new(),
        }
    }
}

impl<K: Eq + Hash> Players<K> {
    /// `thread`'s player, unless its device is gone.
    pub fn get(&self, thread: &K) -> Option<&Player> {
        self.by_thread
            .get(thread)
            .filter(|player| player.seat.shows())
    }

    /// Whether `thread`'s player shows `source`.
    pub fn floats(&self, thread: &K, source: &Source) -> bool {
        self.get(thread)
            .is_some_and(|player| &player.source == source)
    }

    /// Whether any thread's player shows `source`.
    pub fn floats_anywhere(&self, source: &Source) -> bool {
        self.by_thread
            .values()
            .any(|player| player.seat.shows() && &player.source == source)
    }

    /// Whether `thread`'s player has something to show, or waits for a
    /// device that starts, so nothing else floats there on its own.
    pub fn is_taken(&self, thread: &K) -> bool {
        self.by_thread
            .get(thread)
            .is_some_and(|player| player.seat.is_taken())
    }

    /// Floats `source` for `thread`. A player the thread has already keeps
    /// its place and size, and takes the new source.
    pub fn open(&mut self, thread: K, source: Source) {
        if let Source::Device(device) = &source {
            self.bring_back(&thread, device);
        }
        let player = self.by_thread.entry(thread).or_insert(Player {
            source: source.clone(),
            position: None,
            width: None,
            seat: Seat::default(),
        });
        if player.source != source {
            player.source = source;
            player.seat = Seat::default();
        }
    }

    /// Floats a device that opened on `thread` with no one asking for its
    /// place, unless something floats there already or the user closed it.
    pub fn offer(&mut self, thread: K, device: DeviceKey) {
        if !self.is_taken(&thread) && !self.is_put_away(&thread, &device) {
            self.open(thread, Source::Device(device));
        }
    }

    /// Puts `thread`'s player away, and says what it showed.
    pub fn close(&mut self, thread: &K) -> Option<Source> {
        self.by_thread
            .remove(thread)
            .filter(|player| player.seat.shows())
            .map(|player| player.source)
    }

    /// Notes that the user closed `device` on `thread`, which puts its player
    /// away too. `seat` is that of a window which shows it, if one does, and
    /// `closing` says that the server closes it as well.
    pub fn put_away(&mut self, thread: K, device: DeviceKey, seat: Option<Seat>, closing: bool) {
        self.bring_back(&thread, &device);
        let source = Source::Device(device.clone());
        let card = match self.by_thread.get(&thread) {
            Some(player) if player.source == source => self.by_thread.remove(&thread),
            _ => None,
        };
        // One closed while it restarts comes back closed.
        let seat = card.map(|player| player.seat).or(seat).unwrap_or_default();
        self.put_away.push(PutAway {
            thread,
            device,
            closing: closing && seat.is_open(),
            seat,
        });
    }

    /// Whether the user closed `device` on `thread`.
    pub fn is_put_away(&self, thread: &K, device: &DeviceKey) -> bool {
        self.put_away
            .iter()
            .any(|away| &away.thread == thread && &away.device == device)
    }

    /// Forgets that the user closed `device` on `thread`.
    pub fn bring_back(&mut self, thread: &K, device: &DeviceKey) {
        self.put_away
            .retain(|away| !(&away.thread == thread && &away.device == device));
    }

    /// Takes in what a server says of its devices. `thread_of` names the
    /// thread of a player on that server, and is `None` for another's. A
    /// device that closed keeps its player for a while, and one that is back
    /// has its own again.
    pub fn follow(
        &mut self,
        state: &DeviceServiceState,
        thread_of: impl Fn(&K) -> Option<&ThreadId>,
        now: Instant,
    ) {
        for (thread, player) in &mut self.by_thread {
            if let (Some(thread), Source::Device(device)) = (thread_of(thread), &mut player.source)
            {
                player.seat.follow(device, thread, state, now);
            }
        }
        self.put_away.retain_mut(|away| {
            let Some(thread) = thread_of(&away.thread) else {
                return true;
            };
            away.seat.follow(&mut away.device, thread, state, now);
            away.seat.is_open() || (away.seat.shows() && !away.closing)
        });
    }

    /// When the first wait for a device is over, if there is one.
    pub fn waits_until(&self) -> Option<Instant> {
        let players = self.by_thread.values().map(|player| &player.seat);
        let away = self.put_away.iter().map(|away| &away.seat);
        players.chain(away).filter_map(Seat::waits_until).min()
    }

    /// Ends the waits that are over by `now`, and says whether a player has
    /// nothing to show since.
    pub fn end_waits(&mut self, now: Instant) -> bool {
        let mut ended = false;
        for player in self.by_thread.values_mut() {
            ended |= player.seat.end_wait(now);
        }
        // One that opens after this is a new one, which may show.
        self.put_away.retain_mut(|away| !away.seat.end_wait(now));
        ended
    }

    /// Takes in where a drag left `thread`'s player. It goes for what the player shows by
    /// now, as another source takes the place it had.
    pub fn place(&mut self, thread: &K, left: Left) {
        if let Some(player) = self.by_thread.get_mut(thread) {
            player.place(left);
        }
    }

    /// Forgets the threads `gone` picks, such as the deleted ones.
    pub fn forget_threads(&mut self, gone: impl Fn(&K) -> bool) {
        self.by_thread.retain(|thread, _| !gone(thread));
        self.put_away.retain(|away| !gone(&away.thread));
    }

    /// Puts away the player of `device` on each thread `on` picks.
    pub fn unfloat(&mut self, device: &DeviceKey, on: impl Fn(&K) -> bool) {
        self.by_thread.retain(|thread, player| {
            !(on(thread) && matches!(&player.source, Source::Device(shown) if shown == device))
        });
    }
}

/// Whether the player shows: not while the panel beside the conversation
/// shows the same source, so one screen is never drawn twice.
pub fn shows(player: Option<&Source>, in_panel: Option<&Source>) -> bool {
    player.is_some_and(|source| in_panel != Some(source))
}

/// Where `player` is drawn in `area`, for a picture `aspect` times as wide
/// as it is tall. A player that no longer fits, as the window or a panel
/// narrowed, shrinks and moves to stay inside, and above the composer.
pub fn layout(player: &Player, aspect: f32, area: Area) -> Frame {
    let aspect = sane(aspect);
    let width = player.width.unwrap_or_else(|| default_width(aspect));
    let place = |room_height: f32| {
        let room = Size {
            width: area.width - 2. * EDGE_GAP,
            height: room_height,
        };
        let size = fit_width(width, aspect, room, min_width(aspect));
        let position = player.position.unwrap_or(Point {
            x: area.width - EDGE_GAP - size.width,
            y: area.height - EDGE_GAP - size.height,
        });
        Frame::at(clamp_position(position, area, size), size)
    };
    let frame = place(area.height - 2. * EDGE_GAP);
    let floor = area.floor(frame.x, frame.width);
    if frame.y + frame.height + EDGE_GAP <= floor {
        return frame;
    }
    // Too tall for the room above the composer: smaller, to fit there.
    place(floor - 2. * EDGE_GAP)
}

/// `position` moved so a player of `size` stays inside `area` and above
/// its composer, its gap kept. A player bigger than the room keeps to the
/// top left.
pub fn clamp_position(position: Point, area: Area, size: Size) -> Point {
    let x = position
        .x
        .min(area.width - size.width - EDGE_GAP)
        .max(EDGE_GAP);
    let floor = area.floor(x, size.width);
    Point {
        x,
        y: position.y.min(floor - size.height - EDGE_GAP).max(EDGE_GAP),
    }
}

/// Where a drag that began on a player at `start` leaves it, the pointer
/// `delta` from where it went down.
pub fn drag(start: Frame, delta: Point, area: Area) -> Point {
    clamp_position(
        Point {
            x: start.x + delta.x,
            y: start.y + delta.y,
        },
        area,
        start.size(),
    )
}

/// The frame a resize from `edge` leaves, the pointer `delta` from where it
/// went down on a player at `start`. The picture keeps `aspect`, and the
/// edges across from the one dragged stay put.
pub fn resize(start: Frame, edge: Edge, delta: Point, aspect: f32, area: Area) -> Frame {
    let aspect = sane(aspect);
    let (left, right, top, bottom) = (edge.left(), edge.right(), edge.top(), edge.bottom());
    let (far_right, far_bottom) = (start.right(), start.bottom());
    let floor = area.floor(start.x, start.width);
    let room = Size {
        width: if left {
            far_right - EDGE_GAP
        } else if right {
            area.width - EDGE_GAP - start.x
        } else {
            area.width - 2. * EDGE_GAP
        },
        height: if top {
            far_bottom - EDGE_GAP
        } else if bottom {
            floor - EDGE_GAP - start.y
        } else {
            floor - 2. * EDGE_GAP
        },
    };
    let wanted_width = start.width
        + if right {
            delta.x
        } else if left {
            -delta.x
        } else {
            0.
        };
    let wanted_height = start.height
        + if bottom {
            delta.y
        } else if top {
            -delta.y
        } else {
            0.
        };
    let horizontal = left || right;
    let vertical = top || bottom;
    // A corner follows the pointer along the picture's diagonal, so it does
    // not jump between the axes as the pointer crosses it.
    let wanted = if horizontal && vertical {
        (wanted_width + wanted_height / aspect) / (1. + 1. / (aspect * aspect))
    } else if horizontal {
        wanted_width
    } else {
        wanted_height * aspect
    };
    // A player already under the minimum, in a small area, may stay so.
    let size = fit_width(wanted, aspect, room, start.width.min(min_width(aspect)));
    resized_to(start, edge, size, area)
}

/// The frame of a player at `start` that a resize from `edge` leaves `size` big.
/// The edges across from that one stay put.
pub(crate) fn resized_to(start: Frame, edge: Edge, size: Size, area: Area) -> Frame {
    let position = Point {
        x: if edge.left() {
            start.right() - size.width
        } else {
            start.x
        },
        y: if edge.top() {
            start.bottom() - size.height
        } else {
            start.y
        },
    };
    Frame::at(clamp_position(position, area, size), size)
}

/// Whether a press that moved by `delta` is a drag yet, and no longer a
/// press that wobbled.
pub fn past_slop(delta: Point) -> bool {
    delta.x.hypot(delta.y) >= DRAG_SLOP
}

/// The frame a resize leaves once it ends, when the screen turned under it:
/// the new shape, the edges across from `edge` where the resize left them.
/// None when the shape held during the resize is the screen's still.
pub fn settle(frame: Frame, edge: Edge, held: f32, aspect: f32, area: Area) -> Option<Frame> {
    if (sane(held) - sane(aspect)).abs() < 1e-4 {
        return None;
    }
    Some(resize(frame, edge, Point::default(), aspect, area))
}

/// The radius of the corners of an Android screen drawn `width` by `height` on
/// the card, as upstream's `resolveDeviceMiniPlayerCornerRadius`. Nothing says
/// what its own are, and an emulator sends round ones filled with black.
pub fn android_radius(width: f32, height: f32) -> f32 {
    ANDROID_ROUNDNESS * width.min(height)
}

/// The radii of the card's corners for a screen whose own are `screen`.
pub fn corner_radii(screen: [f32; 4]) -> [f32; 4] {
    screen.map(|radius| radius.max(CORNER_RADIUS))
}

/// Where what a card shows is on it, from the card's top left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Card {
    /// Whether the device's frame is drawn around the screen. The card has no
    /// ground of its own then: what it lies over shows around the device.
    pub framed: bool,
    /// The device's body, whose edges the card is resized from. Its buttons
    /// reach past it. The screen when it has no frame.
    pub body: Rect,
    pub screen: Rect,
    /// The radii of the screen's corners, clockwise from the top left.
    pub radii: [f32; 4],
}

impl Card {
    /// The screen alone, which fills a card of `size`.
    pub fn bare(size: Size, radii: [f32; 4]) -> Self {
        let screen = Rect::new(0., 0., size.width, size.height);
        Self {
            framed: false,
            body: screen,
            screen,
            radii,
        }
    }

    /// A device in its frame, laid out as it is turned, in the middle of a
    /// card of `size` and as big as fits. The card has the frame's shape but
    /// while it is resized as the device turns. `radii` are in the layout's
    /// unit.
    pub fn framed(shown: &FrameLayout, size: Size, radii: [f32; 4]) -> Self {
        let (width, height) = fit(shown.aspect(), size.width, size.height);
        let scale = if shown.width > 0. {
            width / shown.width
        } else {
            0.
        };
        let (dx, dy) = ((size.width - width) / 2., (size.height - height) / 2.);
        let place = |rect: Rect| rect.scaled(scale).moved(dx, dy);
        Self {
            framed: true,
            body: place(shown.body),
            screen: place(shown.screen),
            radii: radii.map(|radius| radius * scale),
        }
    }
}

/// A band of a picture with round corners: its rows from `top` to `bottom`,
/// between `left` and `right`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Band {
    pub left: u32,
    pub right: u32,
    pub top: u32,
    pub bottom: u32,
}

/// Cuts a picture into bands, top to bottom, that leave out what is past its
/// corners of `radii`, clockwise from the top left. It is for a picture that is
/// drawn as a rectangle only, as a video surface is. All is in device pixels,
/// and the bands in whole ones, so they meet with no gap and no overlap. The
/// rows between the corners are one band.
///
/// Every band costs a draw, so one goes on over the next rows of a corner while
/// what it leaves out there stays within `slack` of the curve.
pub fn rounded_bands(width: u32, height: u32, radii: [f32; 4], slack: f32) -> Vec<Band> {
    let limit = width.min(height) as f32 / 2.;
    let [top_left, top_right, bottom_right, bottom_left] =
        radii.map(|radius| radius.clamp(0., limit));
    // Each half from its own edge, where its corners are, to the middle.
    let half = height / 2;
    let mut bands = half_bands(width, half, top_left, top_right, slack);
    let below = half_bands(width, height - half, bottom_left, bottom_right, slack);
    for band in below.into_iter().rev() {
        let band = Band {
            top: height - band.bottom,
            bottom: height - band.top,
            ..band
        };
        match bands.last_mut() {
            Some(last) if (last.left, last.right) == (band.left, band.right) => {
                last.bottom = band.bottom;
            }
            _ => bands.push(band),
        }
    }
    bands.retain(|band| band.left < band.right);
    bands
}

/// The bands of the half of a picture that has corners of `left` and `right`,
/// with its `rows` counted from the edge that has them.
fn half_bands(width: u32, rows: u32, left: f32, right: f32, slack: f32) -> Vec<Band> {
    // How far in the corner reaches on a row. A pixel that is only partly
    // inside is left out.
    let reach = |radius: f32, row: u32| {
        let up = (radius - row as f32).max(0.);
        (radius - (radius * radius - up * up).sqrt()).ceil() as u32
    };
    // Whether a band that starts `from` across can cover `row` as well.
    let holds = |radius: f32, from: u32, row: u32| {
        let (across, up) = (radius - from as f32, radius - (row + 1) as f32);
        from == reach(radius, row) || (up >= 0. && radius - across.hypot(up) <= slack)
    };
    let mut bands: Vec<Band> = Vec::new();
    for row in 0..rows {
        match bands.last_mut() {
            Some(band) if holds(left, band.left, row) && holds(right, width - band.right, row) => {
                band.bottom = row + 1;
            }
            _ => bands.push(Band {
                left: reach(left, row),
                right: width.saturating_sub(reach(right, row)),
                top: row,
                bottom: row + 1,
            }),
        }
    }
    bands
}

/// The device sessions in `now` that `before` did not have: those opened
/// since, which may float on their own. The first snapshot, with nothing
/// before it, is where things stand, and opens nothing.
pub fn opened<T: Eq + Hash + Clone>(before: Option<&HashSet<T>>, now: &HashSet<T>) -> Vec<T> {
    match before {
        Some(before) => now.difference(before).cloned().collect(),
        None => Vec::new(),
    }
}

/// Whether closing the tab that shows a live device floats it instead,
/// as upstream does with the setting to show floating previews on.
pub fn floats_on_close(auto_show: bool, live: bool) -> bool {
    auto_show && live
}

/// An aspect a picture can have: one for a source that reported none yet.
pub(crate) fn sane(aspect: f32) -> f32 {
    if aspect.is_finite() && aspect > 0. {
        aspect
    } else {
        1.
    }
}

/// The width of a new player: as big as fits the default box.
fn default_width(aspect: f32) -> f32 {
    DEFAULT_BOX.width.min(DEFAULT_BOX.height * aspect)
}

/// The narrowest a player gets: as wide as [`MIN_SIZE`], and as tall.
fn min_width(aspect: f32) -> f32 {
    MIN_SIZE.width.max(MIN_SIZE.height * aspect)
}

/// A width near `wanted`, at least `min` unless `room` is smaller, and the
/// size it gives the picture.
pub(crate) fn fit_width(wanted: f32, aspect: f32, room: Size, min: f32) -> Size {
    let width = wanted
        .max(min)
        .min(room.width.max(1.))
        .min((room.height * aspect).max(1.))
        .round();
    Size {
        width,
        height: (width / aspect).round(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device_frame::{self, Align, ChromeButton, Insets};

    const AREA: Area = Area {
        width: 1000.,
        height: 800.,
        composer: None,
    };
    /// The same area, with a composer along its bottom.
    const WITH_COMPOSER: Area = Area {
        width: 1000.,
        height: 800.,
        composer: Some(Composer {
            left: 100.,
            right: 900.,
            top: 650.,
        }),
    };
    /// A phone held upright.
    const PHONE: f32 = 0.5;

    fn key(id: &str) -> DeviceKey {
        DeviceKey {
            host_id: "local".into(),
            device_id: id.into(),
        }
    }

    fn device(id: &str) -> Source {
        Source::Device(key(id))
    }

    fn frame(x: f32, y: f32, width: f32, height: f32) -> Frame {
        Frame {
            x,
            y,
            width,
            height,
        }
    }

    fn player(position: Option<Point>, width: Option<f32>) -> Player {
        Player {
            source: device("a"),
            position,
            width,
            seat: Seat::default(),
        }
    }

    #[test]
    fn each_thread_keeps_its_own_player() {
        let mut players = Players::default();
        players.open(1, device("a"));
        players.open(2, Source::MacApp);
        players.place(&1, Left::At(Point { x: 40., y: 50. }));

        assert!(players.floats(&1, &device("a")));
        assert!(players.floats(&2, &Source::MacApp));
        assert!(!players.floats(&2, &device("a")));
        assert_eq!(
            players.get(&1).unwrap().position,
            Some(Point { x: 40., y: 50. })
        );
        assert_eq!(players.get(&2).unwrap().position, None);
    }

    #[test]
    fn opening_again_keeps_the_place_and_size() {
        let mut players = Players::default();
        players.open(1, device("a"));
        players.place(&1, Left::Resized(frame(30., 40., 200., 400.)));
        players.open(1, device("b"));

        let player = players.get(&1).unwrap();
        assert_eq!(player.source, device("b"));
        assert_eq!(player.width, Some(200.));
        assert_eq!(player.position, Some(Point { x: 30., y: 40. }));
    }

    #[test]
    fn closing_forgets_the_player() {
        let mut players = Players::default();
        players.open(1, device("a"));

        assert_eq!(players.close(&1), Some(device("a")));
        assert_eq!(players.close(&1), None);
        assert!(players.get(&1).is_none());
    }

    #[test]
    fn a_move_keeps_the_size_and_makes_no_player() {
        let mut players = Players::default();
        players.open(1, device("a"));
        players.place(&1, Left::Resized(frame(1., 2., 300., 600.)));
        let to = Point { x: 5., y: 6. };
        players.place(&1, Left::At(to));
        players.place(&2, Left::At(to));

        assert_eq!(players.get(&1).unwrap(), &player(Some(to), Some(300.)));
        assert!(players.get(&2).is_none());
    }

    #[test]
    fn hides_while_the_panel_shows_the_same_source() {
        assert!(!shows(None, None));
        assert!(shows(Some(&device("a")), None));
        assert!(shows(Some(&device("a")), Some(&device("b"))));
        assert!(shows(Some(&device("a")), Some(&Source::MacApp)));
        assert!(!shows(Some(&device("a")), Some(&device("a"))));
        assert!(!shows(Some(&Source::MacApp), Some(&Source::MacApp)));
    }

    #[test]
    fn a_new_player_sits_bottom_right_in_the_default_box() {
        let frame = layout(&player(None, None), PHONE, AREA);

        assert_eq!(frame, self::frame(748., 308., 240., 480.));
        let wide = layout(&player(None, None), 2., AREA);
        assert_eq!(wide, self::frame(668., 628., 320., 160.));
    }

    #[test]
    fn a_player_shrinks_and_moves_to_stay_in_a_smaller_area() {
        let placed = player(Some(Point { x: 700., y: 300. }), Some(300.));
        let small = Area {
            width: 500.,
            height: 400.,
            composer: None,
        };

        // 400 high leaves 376 for the picture, 188 wide.
        assert_eq!(layout(&placed, PHONE, small), frame(300., 12., 188., 376.));
        assert_eq!(layout(&placed, PHONE, AREA), frame(688., 188., 300., 600.));
    }

    #[test]
    fn clamping_keeps_the_gap_on_every_side() {
        let size = Size {
            width: 200.,
            height: 100.,
        };

        assert_eq!(
            clamp_position(Point { x: -50., y: -50. }, AREA, size),
            Point { x: 12., y: 12. }
        );
        assert_eq!(
            clamp_position(Point { x: 990., y: 790. }, AREA, size),
            Point { x: 788., y: 688. }
        );
        // Too big for the area: the top left wins.
        let tiny = Area {
            width: 100.,
            height: 50.,
            composer: None,
        };
        assert_eq!(
            clamp_position(Point { x: 50., y: 50. }, tiny, size),
            Point { x: 12., y: 12. }
        );
    }

    #[test]
    fn a_drag_moves_by_the_pointer_and_stays_inside() {
        let start = frame(100., 100., 160., 320.);

        assert_eq!(
            drag(start, Point { x: 30., y: -20. }, AREA),
            Point { x: 130., y: 80. }
        );
        assert_eq!(
            drag(start, Point { x: 5000., y: 5000. }, AREA),
            Point { x: 828., y: 468. }
        );
    }

    #[test]
    fn a_resize_keeps_the_shape_from_every_edge_and_corner() {
        let start = frame(400., 100., 300., 600.);
        let grow = Point { x: 40., y: 40. };
        let cases = [
            // The right edge grows by the pointer, the left edge stays.
            (Edge::Right, frame(400., 100., 340., 680.)),
            // The left edge follows the pointer, which moved right: smaller.
            (Edge::Left, frame(440., 100., 260., 520.)),
            // The bottom edge grows the height, the width follows.
            (Edge::Bottom, frame(400., 100., 320., 640.)),
            // The top edge moves down: smaller, the bottom stays at 700.
            (Edge::Top, frame(400., 140., 280., 560.)),
            // A corner follows the pointer along the picture's diagonal.
            (Edge::BottomRight, frame(400., 100., 324., 648.)),
            (Edge::TopLeft, frame(424., 148., 276., 552.)),
            (Edge::TopRight, frame(400., 116., 292., 584.)),
            (Edge::BottomLeft, frame(392., 100., 308., 616.)),
        ];
        for (edge, expected) in cases {
            let resized = resize(start, edge, grow, PHONE, AREA);
            assert_eq!(resized, expected, "{edge:?}");
            assert_eq!(resized.width / resized.height, PHONE, "{edge:?}");
        }
    }

    #[test]
    fn a_resize_keeps_the_edges_across_from_the_one_dragged() {
        let start = frame(400., 100., 300., 600.);
        let shrink = Point { x: 40., y: 40. };

        let from_top_left = resize(start, Edge::TopLeft, shrink, PHONE, AREA);
        assert_eq!(from_top_left.x + from_top_left.width, 700.);
        assert_eq!(from_top_left.y + from_top_left.height, 700.);
        let from_bottom_right = resize(start, Edge::BottomRight, shrink, PHONE, AREA);
        assert_eq!((from_bottom_right.x, from_bottom_right.y), (400., 100.));
    }

    #[test]
    fn a_resize_stops_at_the_area_and_at_the_minimum() {
        let start = frame(400., 200., 200., 400.);

        // The bottom can go down to 788, so the height to 588.
        let big = resize(
            start,
            Edge::BottomRight,
            Point { x: 900., y: 900. },
            PHONE,
            AREA,
        );
        assert_eq!(big, frame(400., 200., 294., 588.));
        // At least 240 wide and 150 tall.
        let tall = frame(400., 100., 300., 600.);
        let small = resize(tall, Edge::Right, Point { x: -900., y: 0. }, PHONE, AREA);
        assert_eq!(small, frame(400., 100., 240., 480.));
        let wide = frame(100., 100., 400., 200.);
        let small = resize(wide, Edge::Bottom, Point { x: 0., y: -900. }, 2., AREA);
        assert_eq!(small, frame(100., 100., 300., 150.));
    }

    #[test]
    fn a_new_player_sits_above_the_composer_it_would_cover() {
        assert_eq!(
            layout(&player(None, None), PHONE, WITH_COMPOSER),
            frame(748., 158., 240., 480.)
        );
        let beside = Area {
            composer: Some(Composer {
                left: 100.,
                right: 700.,
                top: 650.,
            }),
            ..WITH_COMPOSER
        };
        assert_eq!(
            layout(&player(None, None), PHONE, beside),
            frame(748., 308., 240., 480.)
        );
    }

    #[test]
    fn a_player_too_tall_for_the_room_above_the_composer_shrinks() {
        let low_room = Area {
            composer: Some(Composer {
                left: 100.,
                right: 900.,
                top: 300.,
            }),
            ..WITH_COMPOSER
        };

        assert_eq!(
            layout(&player(None, None), PHONE, low_room),
            frame(850., 12., 138., 276.)
        );
    }

    #[test]
    fn a_drag_or_resize_stops_at_the_composer() {
        let start = frame(500., 100., 160., 320.);
        assert_eq!(
            drag(start, Point { x: 0., y: 1000. }, WITH_COMPOSER),
            Point { x: 500., y: 318. }
        );
        let start = frame(400., 100., 200., 400.);
        assert_eq!(
            resize(
                start,
                Edge::Bottom,
                Point { x: 0., y: 500. },
                PHONE,
                WITH_COMPOSER
            ),
            frame(400., 100., 269., 538.)
        );
    }

    #[test]
    fn the_card_stays_between_its_smallest_and_the_area_from_every_edge() {
        let starts = [
            (PHONE, frame(400., 100., 300., 600.)),
            (2., frame(300., 200., 400., 200.)),
        ];
        for (aspect, start) in starts {
            for edge in Edge::ALL {
                let far = 5000.;
                let shrunk = resize(start, edge, Point { x: far, y: far }, aspect, AREA);
                let shrunk_other = resize(start, edge, Point { x: -far, y: -far }, aspect, AREA);
                for small in [shrunk, shrunk_other] {
                    assert!(
                        small.width >= MIN_SIZE.width && small.height >= MIN_SIZE.height,
                        "{edge:?} {aspect}: {small:?}"
                    );
                }
                for grown in [shrunk, shrunk_other] {
                    assert!(
                        grown.x >= EDGE_GAP && grown.y >= EDGE_GAP,
                        "{edge:?}: {grown:?}"
                    );
                    assert!(
                        grown.x + grown.width <= AREA.width - EDGE_GAP
                            && grown.y + grown.height <= AREA.height - EDGE_GAP,
                        "{edge:?} {aspect}: {grown:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_saved_size_out_of_bounds_is_brought_back() {
        let tiny = layout(&player(None, Some(10.)), PHONE, AREA);
        assert_eq!(
            tiny.size(),
            Size {
                width: MIN_SIZE.width,
                height: 2. * MIN_SIZE.width,
            }
        );
        let huge = layout(&player(None, Some(5000.)), PHONE, AREA);
        assert_eq!(huge, frame(600., 12., 388., 776.));
    }

    #[test]
    fn a_press_drags_only_past_the_slop() {
        assert!(!past_slop(Point { x: 3., y: 4. }));
        assert!(past_slop(Point { x: 6., y: 0. }));
        assert!(past_slop(Point { x: -4., y: -5. }));
    }

    #[test]
    fn a_resize_the_screen_turned_under_settles_to_the_new_shape() {
        let held = frame(400., 100., 300., 600.);
        assert_eq!(settle(held, Edge::BottomRight, PHONE, PHONE, AREA), None);
        // Turned to landscape while the top left corner was held: the
        // bottom right stays where the resize left it.
        let settled = settle(held, Edge::TopLeft, PHONE, 2., AREA).unwrap();
        assert_eq!(settled.width / settled.height, 2.);
        assert_eq!(settled.x + settled.width, 700.);
        assert_eq!(settled.y + settled.height, 700.);
    }

    #[test]
    fn the_card_rounds_at_least_as_much_as_its_default() {
        assert_eq!(corner_radii([0., 30., 30., 8.]), [12., 30., 30., 12.]);
    }

    /// A phone with a button on each side, whose frame is wider at the bottom.
    fn framed_phone() -> FrameLayout {
        let button = |edge| ChromeButton {
            image: "B".into(),
            edge,
            align: Align::Leading,
            along: 100.,
            inset: 8.,
            on_top: false,
        };
        let (left, right) = (
            button(device_frame::Edge::Left),
            button(device_frame::Edge::Right),
        );
        let bezel = Insets {
            left: 20.,
            top: 20.,
            right: 20.,
            bottom: 40.,
        };
        FrameLayout::framed(bezel, 400., 800., &[(&left, 18., 60.), (&right, 18., 60.)])
    }

    #[test]
    fn a_framed_card_keeps_the_frames_shape_within_the_same_sizes() {
        let upright = framed_phone();
        for degrees in [0, 90, -90, 180] {
            let shown = upright.turned(degrees);
            for width in [None, Some(1.), Some(350.), Some(5000.)] {
                let frame = layout(&player(None, width), shown.aspect(), WITH_COMPOSER);
                assert!(frame.width >= MIN_SIZE.width && frame.height >= MIN_SIZE.height);
                assert!(frame.x >= EDGE_GAP && frame.y >= EDGE_GAP);
                assert!(frame.x + frame.width <= WITH_COMPOSER.width - EDGE_GAP);
                assert!(frame.y + frame.height <= 650. - EDGE_GAP);

                let card = Card::framed(&shown, frame.size(), [50.; 4]);
                // The device fills the card, but for less than a point, as a
                // card's size is in whole ones.
                let scale = frame.width / shown.width;
                assert!((card.screen.width - shown.screen.width * scale).abs() < 1.);
                assert!((card.screen.height - shown.screen.height * scale).abs() < 1.);
                assert!((card.radii[0] - 50. * scale).abs() < 1.);
                // The bezel is around the screen, and the buttons reach past
                // the body to the card's edges.
                let (body, screen) = (card.body, card.screen);
                assert!(body.x < screen.x && screen.right() < body.right());
                assert!(body.y < screen.y && screen.bottom() < body.bottom());
                let across = body.x > 3. && body.right() < frame.width - 3.;
                let down = body.y > 3. && body.bottom() < frame.height - 3.;
                assert_eq!((across, down), (degrees % 180 == 0, degrees % 180 != 0));
            }
        }
    }

    #[test]
    fn a_device_that_turns_during_a_resize_stays_whole_in_the_middle_of_its_card() {
        let shown = framed_phone().turned(90);
        // The card is still as tall as it was.
        let size = Size {
            width: 300.,
            height: 600.,
        };
        let card = Card::framed(&shown, size, [50.; 4]);
        assert_eq!(card.body.x, 0.);
        assert_eq!(card.body.right(), size.width);
        assert!((card.body.y + card.body.bottom() - size.height).abs() < 0.01);
    }

    #[test]
    fn a_screen_without_a_frame_fills_its_card() {
        let size = Size {
            width: 300.,
            height: 600.,
        };
        let card = Card::bare(size, [30.; 4]);
        assert_eq!(card.screen, Rect::new(0., 0., 300., 600.));
        assert_eq!(card.body, card.screen);
        assert!(!card.framed);
    }

    #[test]
    fn only_sessions_opened_after_the_first_snapshot_float() {
        let first: HashSet<_> = [(1, "a")].into();
        assert!(opened(None, &first).is_empty());
        let now: HashSet<_> = [(1, "a"), (2, "b")].into();
        assert_eq!(opened(Some(&first), &now), [(2, "b")]);
        assert!(opened(Some(&now), &first).is_empty());
    }

    #[test]
    fn closing_a_live_device_tab_floats_it_with_the_setting_on() {
        assert!(floats_on_close(true, true));
        assert!(!floats_on_close(false, true));
        assert!(!floats_on_close(true, false));
    }

    #[test]
    fn bands_fill_a_rounded_picture_without_a_gap() {
        // A phone, one that folds, which is round on one side only, and corners
        // that meet, at sizes a resize goes through.
        let shapes = [
            (540, 1174, [103.7; 4]),
            (541, 1176, [104.2; 4]),
            (480, 698, [12., 60.4, 60.4, 12.]),
            (61, 61, [40.; 4]),
            (300, 200, [1.5; 4]),
        ];
        for ((width, height, radii), slack) in shapes
            .into_iter()
            .flat_map(|shape| [0., 1., 2.].map(|slack| (shape, slack)))
        {
            let bands = rounded_bands(width, height, radii, slack);
            assert!(bands.windows(2).all(|pair| pair[0].bottom == pair[1].top));
            // How far a point is from the picture's edge, which a corner bends in.
            let inside = |x: f32, y: f32| {
                let [tl, tr, br, bl] = radii.map(|radius| radius.min(width as f32 / 2.));
                let (right, below) = (width as f32 - x, height as f32 - y);
                [
                    (tl, x, y),
                    (tr, right, y),
                    (br, right, below),
                    (bl, x, below),
                ]
                .into_iter()
                .filter(|(radius, x, y)| x.max(*y) <= *radius)
                .map(|(radius, x, y)| radius - (radius - x).hypot(radius - y))
                .fold(x.min(y).min(right).min(below), f32::min)
            };
            for y in 0..height {
                let band = bands
                    .iter()
                    .find(|band| (band.top..band.bottom).contains(&y));
                for x in 0..width {
                    let depths = [(0., 0.), (1., 0.), (0., 1.), (1., 1.)]
                        .map(|(dx, dy)| inside(x as f32 + dx, y as f32 + dy));
                    let drawn = band.is_some_and(|band| (band.left..band.right).contains(&x));
                    // A pixel is in when all of it is within the corners.
                    let whole = depths.iter().all(|depth| *depth >= -0.00005);
                    assert!(
                        whole || !drawn,
                        "{x} {y} is past the corner, of {width}x{height}, slack {slack}"
                    );
                    // One that is left out all the same is close to the curve.
                    let close = depths.iter().all(|depth| *depth <= slack + 0.01);
                    assert!(
                        drawn || !whole || close,
                        "{x} {y} is left out, of {width}x{height}, slack {slack}"
                    );
                }
            }
        }
        // Without corners it is drawn whole, and so is what lies between them.
        assert_eq!(rounded_bands(300, 200, [0.; 4], 1.).len(), 1);
        let bands = rounded_bands(540, 1174, [104.; 4], 2.);
        assert!(
            bands
                .iter()
                .any(|band| band.bottom - band.top >= 1174 - 2 * 104)
        );
        assert!(bands.len() < 100, "{} bands", bands.len());
        assert!(rounded_bands(0, 0, [12.; 4], 1.).is_empty());
    }

    #[test]
    fn a_source_without_a_shape_is_square() {
        let frame = layout(&player(None, None), 0., AREA);
        assert_eq!(
            frame.size(),
            Size {
                width: 320.,
                height: 320.,
            }
        );
    }
}
