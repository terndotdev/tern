//! The floating player over the conversation, as upstream's preview mini
//! player: a card with a screen the thread shows, such as its device, kept
//! in view while the panel is put away. The user moves it by its pill and
//! resizes it from its edges and corners. Only the screen scales: the pill
//! keeps its size at every size of the card.
//!
//! A screen also opens in a window of its own, as upstream's separate
//! preview window: small and above other apps where the desktop allows. It
//! stands apart from the panel and the player, and takes input as they do.
//!
//! The view that holds the player, the workspace, reaches it through
//! [`Host`]: what the player reads of it and what it asks of it.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::rc::Rc;

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_core::Unique;
use tern_devices::DeviceKey;
use tern_devices::mini_player::{self, Card, Edge, Players, Source};
use tern_devices::seat::Seat;
use tern_protocol::device::DeviceServiceState;
use tern_protocol::ids::ThreadId;
use tern_ui::look::{self, Lucide};
use tern_ui::resize::NoDragImage;

use crate::corners;
use crate::device_panel::DevicePanel;
#[cfg(target_os = "macos")]
use crate::mac_app_panel::MacAppPanel;
use crate::place::{Place, placed};
use crate::text::t;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

/// What a drag on the player carries. Where it began is in [`Floating`].
pub struct PlayerDrag;

/// The group the player's parts show on hover in.
const GROUP: &str = "mini-player";
/// How far the resize handles reach past the player's edges.
const HANDLE: f32 = 4.;
/// The least space between the pill and the screen's top right corner.
const PILL_INSET: f32 = 6.;
/// How wide a separate window starts, and the smallest it gets.
const WINDOW_WIDTH: f32 = 320.;
const WINDOW_MIN: (f32, f32) = (240., 160.);
/// How long a separate window tern let go of stays before it is removed:
/// past the display cycle after it was hidden, by which time macOS no
/// longer watches it as the key window.
pub const RELEASE_DELAY: std::time::Duration = std::time::Duration::from_millis(100);

/// What the workspace gives the player and what the player asks of it.
///
/// The player keeps its own state in [`Floating`], which the host holds.
/// The rest is the host's: which thread and screens are on screen, what
/// the panel shows, where the composer is, and what putting a player back
/// in the panel or away means for its tabs.
pub trait Host: Sized + 'static {
    /// Names a thread, among every server's.
    type Thread: Clone + Eq + Hash + 'static;
    /// Names a server.
    type Server: Eq + Hash + 'static;

    /// The app's id on Linux, which a separate window carries.
    #[cfg(target_os = "linux")]
    const LINUX_APP_ID: &'static str;

    fn floating(&self) -> &Floating<Self::Thread, Self::Server>;
    fn floating_mut(&mut self) -> &mut Floating<Self::Thread, Self::Server>;

    /// The thread on screen.
    fn thread_key(&self) -> Option<Self::Thread>;
    /// What draws each device the thread on screen shows.
    fn devices(&self) -> Vec<(DeviceKey, Entity<DevicePanel>)>;
    /// The Mac app tab, while it is open.
    #[cfg(target_os = "macos")]
    fn mac_app(&self) -> Option<&Entity<MacAppPanel>>;
    /// The source the panel shows now, if it shows one the player can.
    fn panel_source(&self) -> Option<Source>;
    /// The composer's place, kept as it is laid out, in window coordinates.
    fn composer(&self, cx: &App) -> Rc<Cell<Bounds<Pixels>>>;

    /// Puts the player of `source` away and shows its source in the panel
    /// again.
    fn player_to_panel(&mut self, source: &Source, cx: &mut Context<Self>);
    /// Puts the player of `source` away, and lets go of its source as
    /// closing its tab would.
    fn close_player(&mut self, source: &Source, cx: &mut Context<Self>);
    /// Shows `source` in a window of its own, or closes that window when it
    /// is open.
    fn toggle_window(&mut self, source: Source, cx: &mut Context<Self>);
    /// The user closed the separate window `closed`.
    fn window_closed(&mut self, closed: AnyWindowHandle, cx: &mut Context<Self>);

    /// Where a window that was at `place` opens again, as the display it was
    /// on may be gone since.
    fn place_again(place: WindowPlace, cx: &App) -> WindowPlace;

    /// What draws `source`, while the thread has it.
    fn screen_of(&self, source: &Source) -> Option<Screen> {
        match source {
            Source::Device(wanted) => self
                .devices()
                .into_iter()
                .find(|(device, _)| device == wanted)
                .map(|(_, panel)| Screen::Device(panel)),
            #[cfg(target_os = "macos")]
            Source::MacApp => self.mac_app().cloned().map(Screen::MacApp),
            #[cfg(not(target_os = "macos"))]
            Source::MacApp => None,
        }
    }

    /// Whether `source` shows in a window of its own.
    fn in_window(&self, source: &Source) -> bool {
        self.floating()
            .window
            .as_ref()
            .is_some_and(|open| &open.source == source)
    }

    /// Shows `source` in a window of its own, in place of any other.
    fn open_window(&mut self, source: Source, cx: &mut Context<Self>) {
        let display = self.floating().display;
        if let Some(screen) = self.screen_of(&source) {
            let bounds = Bounds::centered(display, screen.window_size(cx), cx);
            self.open_window_at(source, screen, WindowPlace { bounds, display }, cx);
        }
    }

    /// Shows `screen`, which draws `source`, in a window of its own at a
    /// place on a display.
    fn open_window_at(
        &mut self,
        source: Source,
        screen: Screen,
        place: WindowPlace,
        cx: &mut Context<Self>,
    ) {
        self.close_window(cx);
        let title = screen.window_title(cx);
        let workspace = cx.weak_entity();
        let options = WindowOptions {
            #[cfg(target_os = "linux")]
            app_id: Some(Self::LINUX_APP_ID.into()),
            window_bounds: Some(WindowBounds::Windowed(place.bounds)),
            display_id: place.display,
            titlebar: Some(TitlebarOptions {
                title: Some(title),
                ..Default::default()
            }),
            // Ask for a floating window without activating it.
            kind: WindowKind::Floating,
            focus: false,
            is_minimizable: false,
            window_min_size: Some(gpui_kit::size(px(WINDOW_MIN.0), px(WINDOW_MIN.1))),
            ..Default::default()
        };
        let opened = gpui_kit::open_window(options, cx, |window, cx| {
            #[cfg(target_os = "macos")]
            crate::pop_out::stay_shown(window);
            #[cfg(target_os = "linux")]
            let _ = linux::stay_shown(window);
            #[cfg(windows)]
            windows::stay_shown(window);
            window.on_window_should_close(cx, move |window, cx| {
                let closed = window.window_handle();
                let _ = workspace.update(cx, |this, cx| this.window_closed(closed, cx));
                true
            });
            // Light or dark as tern is, following the setting.
            #[cfg(target_os = "macos")]
            crate::pop_out::set_dark(window, cx.theme().is_dark());
            cx.new(|cx| {
                let mut view = ScreenView::new(screen, false, cx);
                view._appearance = Some(cx.observe_global_in::<gpui_kit::component::Theme>(
                    window,
                    |_, window, cx| {
                        #[cfg(target_os = "macos")]
                        crate::pop_out::set_dark(window, cx.theme().is_dark());
                        #[cfg(not(target_os = "macos"))]
                        let _ = (window, cx);
                    },
                ));
                view
            })
        });
        let Ok((window, view)) = opened else {
            return;
        };
        self.floating_mut().window = Some(SeparateWindow {
            source,
            seat: Seat::default(),
            window,
            view,
        });
        self.sync_window_label(cx);
        cx.notify();
    }

    /// Closes the separate window, if one is open. Tern forgets it at once,
    /// so what shows where stays as the user asked, and the window goes a
    /// moment later ([`SeparateWindow::release`]).
    fn close_window(&mut self, cx: &mut Context<Self>) {
        self.floating_mut().aside = None;
        if let Some(open) = self.floating_mut().window.take() {
            open.release(cx);
            self.sync_window_label(cx);
        }
    }

    /// Closes the window of a device that is not there, and forgets where it
    /// was and a gesture under way, as another thread comes on screen.
    fn leave_thread(&mut self, cx: &mut Context<Self>) {
        self.floating_mut().gesture = None;
        self.floating_mut().aside = None;
        if (self.floating().window.as_ref()).is_some_and(|open| !open.seat.is_open()) {
            self.close_window(cx);
        }
    }

    /// Closes the separate window of a device that did not come back, and
    /// keeps its place, or opens it there again for one that did.
    fn settle_window(&mut self, cx: &mut Context<Self>) {
        let floating = self.floating_mut();
        if let Some(open) = floating.window.take_if(|open| !open.seat.shows()) {
            // Without a place to go back to, it opens as a new window does.
            let place = open.window.update(cx, |_, window, cx| WindowPlace {
                bounds: Bounds::new(window.bounds().origin, window.viewport_size()),
                display: window.display(cx).map(|display| display.id()),
            });
            self.floating_mut().aside = place.ok().map(|place| Aside {
                source: open.source.clone(),
                seat: open.seat.clone(),
                place,
            });
            open.release(cx);
        } else if let Some(aside) = floating.aside.take_if(|aside| aside.seat.is_open())
            && let Some(screen) = self.screen_of(&aside.source)
        {
            let place = Self::place_again(aside.place, cx);
            self.open_window_at(aside.source, screen, place, cx);
        }
    }

    /// Tells the device panels and the Mac app tab whether their screen is
    /// in a window of its own, so their menus offer to close it.
    fn sync_window_label(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        if let Some(panel) = self.mac_app().cloned() {
            let open = self.in_window(&Source::MacApp);
            panel.update(cx, |panel, cx| panel.set_in_window(open, cx));
        }
        for (device, panel) in self.devices() {
            let open = self.in_window(&Source::Device(device));
            panel.update(cx, |panel, cx| panel.set_in_window(open, cx));
        }
    }

    /// Whether the thread on screen floats `source` already.
    fn floats_now(&self, source: &Source) -> bool {
        self.thread_key()
            .is_some_and(|thread| self.floating().players.floats(&thread, source))
    }

    /// Closes the separate window when the thread on screen does not have
    /// its screen, as when another thread shows, and forgets a gesture on a
    /// player that is gone.
    fn sync_player(&mut self, cx: &mut Context<Self>) {
        self.settle_window(cx);
        if let Some(open) = &self.floating().window {
            let view = open.view.clone();
            match self.screen_of(&open.source) {
                // An emulator that restarted with another id has a new panel.
                Some(screen) => view.update(cx, |view, cx| view.show(screen, cx)),
                None => self.close_window(cx),
            }
        }
        self.sync_window_label(cx);
        let gesture = self.floating().gesture.as_ref();
        if gesture.is_some_and(|gesture| !self.floats_now(&gesture.source)) {
            self.floating_mut().gesture = None;
        }
    }

    /// Follows a drag on the player: moves it, or resizes it from an edge,
    /// once the pointer moved past the slop.
    fn drag_player(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let area = player_area(self, cx);
        let thread = self.thread_key();
        let Some(gesture) = &mut self.floating_mut().gesture else {
            return;
        };
        let delta = mini_player::Point {
            x: f32::from(position.x - gesture.pointer.x),
            y: f32::from(position.y - gesture.pointer.y),
        };
        if !gesture.moved && !mini_player::past_slop(delta) {
            return;
        }
        gesture.moved = true;
        let frame = match gesture.edge {
            None => None,
            Some(edge) => Some(mini_player::resize(
                gesture.frame,
                edge,
                delta,
                gesture.aspect,
                area,
            )),
        };
        let position = mini_player::drag(gesture.frame, delta, area);
        let source = gesture.source.clone();
        let players = &mut self.floating_mut().players;
        match (frame, &thread) {
            (None, Some(thread)) => players.move_to(thread, &source, position),
            (Some(frame), Some(thread)) => players.resize(thread, &source, frame),
            (_, None) => {}
        }
        cx.notify();
    }

    /// Ends a drag on the player. A resize the screen turned under takes
    /// the screen's new shape, the edges across from the handle kept.
    fn end_player_drag(&mut self, cx: &mut Context<Self>) {
        let Some(gesture) = self.floating_mut().gesture.take() else {
            return;
        };
        cx.notify();
        let Some(edge) = gesture.edge else {
            return;
        };
        let Some(thread) = self.thread_key() else {
            return;
        };
        let Some(player) = self.floating().players.get(&thread).cloned() else {
            return;
        };
        let Some(aspect) = self
            .screen_of(&gesture.source)
            .and_then(|screen| screen.aspect(cx))
        else {
            return;
        };
        let area = player_area(self, cx);
        let frame = mini_player::layout(&player, gesture.aspect, area);
        if let Some(settled) = mini_player::settle(frame, edge, gesture.aspect, aspect, area) {
            self.floating_mut()
                .players
                .resize(&thread, &gesture.source, settled);
        }
    }

    /// The conversation area with the player over it.
    fn with_player(&mut self, main: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let player = render_player(self, cx);
        let floating = self.floating();
        let has_player = player.is_some()
            || self
                .thread_key()
                .is_some_and(|thread| floating.players.get(&thread).is_some());
        let (area, seen) = (floating.area.clone(), floating.composer.clone());
        let composer = self.composer(cx);
        let workspace = cx.entity_id();
        div()
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(main)
            .child(
                canvas(
                    // The conversation, composer included, is laid out by
                    // now: a change to either places the player again.
                    move |bounds, _, cx| {
                        let moved = area.replace(bounds) != bounds;
                        let composer = composer.get();
                        if (seen.replace(composer) != composer || moved) && has_player {
                            tern_ui::redraw::after_frame(workspace, cx);
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .children(player)
            .into_any_element()
    }
}

/// The players of the threads and what draws them. `T` names a thread, and
/// `S` a server.
pub struct Floating<T, S> {
    pub players: Players<T>,
    /// What draws the player's screen, its own view so that the screen's
    /// frames redraw it alone.
    view: Option<Entity<ScreenView>>,
    /// The conversation area the player floats over, as last laid out, in
    /// window coordinates.
    area: Rc<Cell<Bounds<Pixels>>>,
    /// The composer's place the player was last laid out around.
    composer: Rc<Cell<Bounds<Pixels>>>,
    gesture: Option<Gesture>,
    /// The screen shown in a window of its own.
    window: Option<SeparateWindow>,
    /// Where that window was, once its device did not come back in time.
    aside: Option<Aside>,
    /// Each server's device sessions as last seen, by thread and device, to
    /// tell the ones opened since. A server is missing until its first
    /// snapshot.
    pub sessions: HashMap<S, HashSet<(ThreadId, DeviceKey)>>,
    /// The display the main window is on, where a separate window opens.
    pub display: Option<DisplayId>,
}

impl<T, S> Default for Floating<T, S> {
    fn default() -> Self {
        Self {
            players: Players::default(),
            view: None,
            area: Rc::default(),
            composer: Rc::default(),
            gesture: None,
            window: None,
            aside: None,
            sessions: HashMap::new(),
            display: None,
        }
    }
}

impl<T, S> Floating<T, S> {
    /// The separate window open now.
    pub fn window(&self) -> Option<AnyWindowHandle> {
        self.window.as_ref().map(|open| open.window)
    }

    /// The device in the separate window, also while it may restart, or the
    /// one that is back since its window closed.
    pub fn window_device(&self) -> Option<&DeviceKey> {
        let open = self.window.as_ref().filter(|open| open.seat.shows());
        let open = open.map(|open| &open.source);
        let back = || {
            self.aside
                .as_ref()
                .filter(|aside| aside.seat.is_open())
                .map(|aside| &aside.source)
        };
        match open.or_else(back)? {
            Source::Device(device) => Some(device),
            Source::MacApp => None,
        }
    }

    /// Whether the separate window shows something, waits for a device that
    /// starts, or opens again for one that is back.
    pub fn window_is_taken(&self) -> bool {
        match (&self.window, &self.aside) {
            (Some(open), _) => open.seat.is_taken(),
            (None, Some(aside)) => aside.seat.is_open(),
            (None, None) => false,
        }
    }

    /// Whether `source` floats or shows in the window as the last of a
    /// device that closed and may restart.
    pub fn is_waiting(&self, thread: &T, device: &DeviceKey) -> bool
    where
        T: Eq + Hash,
    {
        let source = Source::Device(device.clone());
        let card = self
            .players
            .get(thread)
            .is_some_and(|player| player.source == source && player.is_waiting());
        let window = self
            .window
            .as_ref()
            .is_some_and(|open| open.source == source && open.seat.is_waiting());
        card || window
    }

    /// Notes that the user closed `device` on `thread`, the one on screen, as
    /// [`Players::put_away`] does.
    pub fn put_away(&mut self, thread: T, device: DeviceKey, closing: bool)
    where
        T: Eq + Hash,
    {
        let window = self.window.as_ref();
        let seat = window
            .filter(|open| open.source == Source::Device(device.clone()))
            .map(|open| open.seat.clone());
        self.players.put_away(thread, device, seat, closing);
    }

    /// Takes in what the server says of the device in the separate window, on
    /// `thread`, as [`Players::follow`] does for the cards.
    pub fn follow_window(
        &mut self,
        thread: &ThreadId,
        state: &DeviceServiceState,
    ) -> Option<Unique> {
        let (source, seat) = match (&mut self.window, &mut self.aside) {
            (Some(open), _) => (&mut open.source, &mut open.seat),
            (None, Some(aside)) => (&mut aside.source, &mut aside.seat),
            (None, None) => return None,
        };
        match source {
            Source::Device(device) => seat.follow(device, thread, state),
            Source::MacApp => None,
        }
    }

    /// Ends `wait`, and says whether the card or the window of a device
    /// waited for it.
    pub fn give_up(&mut self, wait: Unique) -> bool
    where
        T: Eq + Hash,
    {
        let window = self
            .window
            .as_mut()
            .is_some_and(|open| open.seat.give_up(wait));
        self.players.give_up(wait) || window
    }

    /// Forgets the separate window the user closed, unless tern let go of
    /// it already and shows the screen elsewhere, or in a window opened
    /// since. Says whether it was the one open.
    pub fn forget_window(&mut self, closed: AnyWindowHandle) -> bool {
        if self
            .window
            .as_ref()
            .is_none_or(|open| open.window != closed)
        {
            return false;
        }
        self.window = None;
        true
    }
}

/// Where a screen shows apart from the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Apart {
    /// Over the conversation.
    Card,
    /// In a window of its own.
    Window,
}

/// The place of a separate window whose device did not come back, for when
/// it does.
struct Aside {
    source: Source,
    seat: Seat,
    place: WindowPlace,
}

/// Where a window is: its content's size and its top left corner, from that of
/// the display it is on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowPlace {
    pub bounds: Bounds<Pixels>,
    pub display: Option<DisplayId>,
}

/// A screen in a window of its own.
struct SeparateWindow {
    source: Source,
    /// Whether its device is there.
    seat: Seat,
    window: AnyWindowHandle,
    /// What the window draws.
    view: Entity<ScreenView>,
}

impl SeparateWindow {
    /// Lets go of the window: it draws nothing and hides at once, and is
    /// removed a moment later.
    ///
    /// The window may be the key one, in the middle of a click in it, when
    /// it goes. Removed then, its view is torn down while macOS still
    /// watches it for the Touch Bar, and tern aborts (#1062). Hidden first,
    /// it stops being the key window, and macOS lets go of it before it is
    /// removed. The removal holds this window alone, so a window opened
    /// since stays.
    fn release(self, cx: &mut App) {
        self.view.update(cx, |view, cx| {
            view.released = true;
            cx.notify();
        });
        #[cfg(target_os = "macos")]
        let _ = self
            .window
            .update(cx, |_, window, _| crate::pop_out::hide(window));
        let window = self.window;
        cx.spawn(async move |cx| {
            cx.background_executor().timer(RELEASE_DELAY).await;
            // The user may have closed it meanwhile.
            let _ = window.update(cx, |_, window, _| window.remove_window());
        })
        .detach();
    }
}

/// A move or resize under way: on what, from where.
struct Gesture {
    source: Source,
    /// None moves the player.
    edge: Option<Edge>,
    pointer: Point<Pixels>,
    frame: mini_player::Frame,
    /// The picture's shape as the gesture began, kept until it ends.
    aspect: f32,
    /// Whether the pointer moved past the slop, so it drags.
    moved: bool,
}

/// A screen the player can show: the panel tab that draws it, whose
/// stream the player shows as it is.
#[derive(Clone)]
pub enum Screen {
    Device(Entity<DevicePanel>),
    #[cfg(target_os = "macos")]
    MacApp(Entity<MacAppPanel>),
}

impl Screen {
    fn id(&self) -> EntityId {
        match self {
            Screen::Device(panel) => panel.entity_id(),
            #[cfg(target_os = "macos")]
            Screen::MacApp(panel) => panel.entity_id(),
        }
    }

    /// How many times as wide as it is tall the screen is drawn, with the
    /// device's frame when the setting shows it, once known.
    fn aspect(&self, cx: &App) -> Option<f32> {
        match self {
            Screen::Device(panel) => Some(panel.read(cx).screen_aspect(cx)),
            #[cfg(target_os = "macos")]
            Screen::MacApp(panel) => panel.read(cx).aspect(),
        }
    }

    /// Where it is on a card of `size`. A window is square, so its card has
    /// the least corners there are.
    fn card(&self, size: mini_player::Size, cx: &App) -> Card {
        match self {
            Screen::Device(panel) => panel.read(cx).card(size, cx),
            #[cfg(target_os = "macos")]
            Screen::MacApp(_) => Card::bare(size, mini_player::corner_radii([0.; 4])),
        }
    }

    /// Its name.
    fn title(&self, cx: &App) -> SharedString {
        match self {
            Screen::Device(panel) => panel.read(cx).name(),
            #[cfg(target_os = "macos")]
            Screen::MacApp(panel) => panel.read(cx).name(cx),
        }
    }

    /// What its window is called, which says it is a preview.
    fn window_title(&self, cx: &App) -> SharedString {
        (t(cx).preview_window)(&self.title(cx)).into()
    }

    /// How big its window starts: as wide as a phone's window.
    fn window_size(&self, cx: &App) -> gpui_kit::Size<Pixels> {
        let aspect = self.aspect(cx).unwrap_or(1.);
        size(px(WINDOW_WIDTH), px((WINDOW_WIDTH / aspect).round()))
    }

    /// The screen, filling `place` with `margin` around it, over the
    /// conversation when on the `card`. The panel's entity draws it from the
    /// frames it already has, so no second stream is opened.
    fn render(
        &self,
        place: &Place,
        margin: f32,
        card: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        match self {
            Screen::Device(panel) => Some(panel.update(cx, |panel, cx| {
                panel.screen(place, margin, card, window, cx)
            })),
            #[cfg(target_os = "macos")]
            Screen::MacApp(panel) => panel.update(cx, |panel, cx| panel.screen(place, card, cx)),
        }
    }
}

/// The conversation area the player floats in, with the composer it
/// keeps clear of.
fn player_area<H: Host>(host: &H, cx: &App) -> mini_player::Area {
    let area = host.floating().area.get();
    let composer = host.composer(cx).get();
    mini_player::Area {
        width: f32::from(area.size.width),
        height: f32::from(area.size.height),
        composer: (composer.size.width > px(0.) && area.intersects(&composer)).then(|| {
            mini_player::Composer {
                left: f32::from(composer.left() - area.left()),
                right: f32::from(composer.right() - area.left()),
                top: f32::from(composer.top() - area.top()),
            }
        }),
    }
}

fn render_player<H: Host>(host: &mut H, cx: &mut Context<H>) -> Option<AnyElement> {
    let thread = host.thread_key()?;
    let player = host.floating().players.get(&thread)?.clone();
    if !mini_player::shows(Some(&player.source), host.panel_source().as_ref()) {
        return None;
    }
    let screen = host.screen_of(&player.source)?;
    render_player_card(host, player, screen, cx)
}

/// A player's card: `screen` at `player`'s place and size, with its pill
/// and resize handles.
fn render_player_card<H: Host>(
    host: &mut H,
    player: mini_player::Player,
    screen: Screen,
    cx: &mut Context<H>,
) -> Option<AnyElement> {
    // A resize keeps the shape it began with, should the screen turn.
    let aspect = match &host.floating().gesture {
        Some(gesture) if gesture.edge.is_some() && gesture.source == player.source => {
            gesture.aspect
        }
        _ => screen.aspect(cx)?,
    };
    let area = player_area(host, cx);
    if area.width <= 0. || area.height <= 0. {
        return None;
    }
    let frame = mini_player::layout(&player, aspect, area);
    let card = screen.card(frame.size(), cx);
    let view = match &host.floating().view {
        Some(view) if view.read(cx).screen.id() == screen.id() => view.clone().into_any_element(),
        _ => {
            let view = cx.new(|cx| ScreenView::new(screen, true, cx));
            host.floating_mut().view = Some(view.clone());
            view.into_any_element()
        }
    };
    let handles: Vec<_> = Edge::ALL
        .into_iter()
        .map(|edge| render_handle(edge, &player.source, frame, aspect, cx))
        .collect();
    let pill = render_pill(host, &player.source, frame, aspect, card.radii[1], cx);
    let theme = cx.theme();
    let shown = div().size_full().child(view);
    // A device in its frame has an outline and a shadow of its own. The screen
    // alone has the card's, whose border lies over it, as it fills the card.
    let (shown, border) = if card.framed {
        (shown, None)
    } else {
        let shown = corners::round(shown, card.radii)
            .overflow_hidden()
            .bg(theme.background)
            .shadow_lg();
        let border = corners::round(div(), card.radii)
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .border_1()
            .border_color(theme.border);
        (shown, Some(border))
    };
    Some(
        div()
            .id("mini-player")
            .debug_selector(|| "mini-player".into())
            .group(GROUP)
            .absolute()
            .left(px(frame.x))
            .top(px(frame.y))
            .w(px(frame.width))
            .h(px(frame.height))
            // Clicks and scrolls on the player are its own, not the
            // conversation's under it.
            .occlude()
            .child(shown)
            .children(border)
            // Inside the screen, not over the bezel.
            .child(placed(card.screen).child(pill))
            // On the edges of the device's body, which its buttons reach past.
            .child(placed(card.body).children(handles))
            .into_any_element(),
    )
}

/// The actions over the screen's top right corner, shown while the pointer
/// is on the card. Dragging the pill moves the card. It keeps its size
/// whatever the card's, clear of the screen's rounded corner.
fn render_pill<H: Host>(
    host: &H,
    source: &Source,
    frame: mini_player::Frame,
    aspect: f32,
    radius: f32,
    cx: &mut Context<H>,
) -> AnyElement {
    let t = t(cx);
    let theme = cx.theme();
    let inset = px(PILL_INSET.max((radius * 0.3).round()));
    let started = source.clone();
    let mark = div()
        .absolute()
        .top(inset + px(4.))
        .right(inset + px(4.))
        .size_2()
        .rounded_full()
        .bg(theme.foreground.opacity(0.25))
        .group_hover(GROUP, |this| this.invisible());
    let pill = h_flex()
        .id("mini-player-pill")
        .debug_selector(|| "mini-player-pill".into())
        .absolute()
        .top(inset)
        .right(inset)
        .h_8()
        .p_0p5()
        .gap_0p5()
        .items_center()
        .rounded(px(look::RADIUS_LG))
        .border_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .shadow_md()
        .cursor_grab()
        .invisible()
        .group_hover(GROUP, |this| this.visible())
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this: &mut H, event: &MouseDownEvent, _, cx| {
                // Not a touch on the screen under the pill.
                cx.stop_propagation();
                this.floating_mut().gesture = Some(Gesture {
                    source: started.clone(),
                    edge: None,
                    pointer: event.position,
                    frame,
                    aspect,
                    moved: false,
                });
            }),
        )
        .on_drag(PlayerDrag, |_, _, _, cx| cx.new(|_| NoDragImage))
        .child(
            div()
                .px_1()
                .text_color(theme.muted_foreground)
                .child(Icon::new(Lucide::GripHorizontal).size_3p5()),
        )
        .child(
            // A press on a button is not the start of a drag.
            h_flex()
                .gap_0p5()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child({
                    let source = source.clone();
                    look::icon_button("mini-player-panel", Lucide::PanelRight, t.back_to_panel)
                        .on_click(cx.listener(move |this: &mut H, _, _, cx| {
                            this.player_to_panel(&source, cx)
                        }))
                })
                .child({
                    let source = source.clone();
                    let label = if host.in_window(&source) {
                        t.close_window
                    } else {
                        t.open_in_window
                    };
                    look::icon_button("mini-player-window", Lucide::AppWindow, label)
                        .selected(host.in_window(&source))
                        .on_click(cx.listener(move |this: &mut H, _, _, cx| {
                            this.toggle_window(source.clone(), cx)
                        }))
                })
                .child({
                    let source = source.clone();
                    look::icon_button("mini-player-close", Lucide::X, t.close_floating).on_click(
                        cx.listener(move |this: &mut H, _, _, cx| this.close_player(&source, cx)),
                    )
                }),
        );
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .child(mark)
        .child(pill)
        .into_any_element()
}

/// A handle along `edge` of the player that resizes it from there.
fn render_handle<H: Host>(
    edge: Edge,
    source: &Source,
    frame: mini_player::Frame,
    aspect: f32,
    cx: &mut Context<H>,
) -> AnyElement {
    let side = px(2. * HANDLE);
    let corner = px(4. * HANDLE);
    let out = px(-HANDLE);
    let corner_out = px(-2. * HANDLE);
    let handle = div().id(("mini-player-edge", edge as usize)).absolute();
    let handle = match edge {
        Edge::Top => handle
            .left_0()
            .right_0()
            .top(out)
            .h(side)
            .cursor_ns_resize(),
        Edge::Bottom => handle
            .left_0()
            .right_0()
            .bottom(out)
            .h(side)
            .cursor_ns_resize(),
        Edge::Left => handle
            .top_0()
            .bottom_0()
            .left(out)
            .w(side)
            .cursor_ew_resize(),
        Edge::Right => handle
            .top_0()
            .bottom_0()
            .right(out)
            .w(side)
            .cursor_ew_resize(),
        Edge::TopLeft => handle
            .top(corner_out)
            .left(corner_out)
            .size(corner)
            .cursor_nwse_resize(),
        Edge::BottomRight => handle
            .bottom(corner_out)
            .right(corner_out)
            .size(corner)
            .cursor_nwse_resize(),
        Edge::TopRight => handle
            .top(corner_out)
            .right(corner_out)
            .size(corner)
            .cursor_nesw_resize(),
        Edge::BottomLeft => handle
            .bottom(corner_out)
            .left(corner_out)
            .size(corner)
            .cursor_nesw_resize(),
    };
    let started = source.clone();
    handle
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this: &mut H, event: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.floating_mut().gesture = Some(Gesture {
                    source: started.clone(),
                    edge: Some(edge),
                    pointer: event.position,
                    frame,
                    aspect,
                    moved: false,
                });
            }),
        )
        .on_drag(PlayerDrag, |_, _, _, cx| cx.new(|_| NoDragImage))
        .into_any_element()
}

/// A screen alone, as big as fits: the player's, or a separate window's.
struct ScreenView {
    screen: Screen,
    place: Place,
    /// Whether it is the player's, with the conversation around the device,
    /// and not a separate window's.
    card: bool,
    /// The shape a separate window was last fitted to.
    fitted: Option<f32>,
    /// Draws again when the screen's panel has a new frame, and only then.
    _frames: Subscription,
    /// Keeps a separate window light or dark as the setting says.
    _appearance: Option<Subscription>,
    /// Whether tern let go of the separate window, which then draws
    /// nothing until it is removed: the screen shows elsewhere by then.
    released: bool,
}

impl ScreenView {
    fn new(screen: Screen, card: bool, cx: &mut Context<Self>) -> Self {
        let frames = Self::frames(&screen, cx);
        Self {
            screen,
            place: Place::default(),
            card,
            fitted: None,
            _frames: frames,
            _appearance: None,
            released: false,
        }
    }

    /// Shows `screen` in place of the one before.
    fn show(&mut self, screen: Screen, cx: &mut Context<Self>) {
        if self.screen.id() != screen.id() {
            self._frames = Self::frames(&screen, cx);
            self.screen = screen;
            cx.notify();
        }
    }

    fn frames(screen: &Screen, cx: &mut Context<Self>) -> Subscription {
        match screen {
            Screen::Device(panel) => cx.observe(panel, |_, _, cx| cx.notify()),
            #[cfg(target_os = "macos")]
            Screen::MacApp(panel) => cx.observe(panel, |_, _, cx| cx.notify()),
        }
    }
}

impl Render for ScreenView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The card has the conversation around the device, a window nothing.
        let ground = cx.theme().background;
        let view = div().size_full().when(!self.card, |this| this.bg(ground));
        if self.released {
            return view;
        }
        // A separate window takes the screen's shape as it turns.
        if !self.card
            && let Some(aspect) = self.screen.aspect(cx)
        {
            let fitted = self.fitted.replace(aspect);
            if fitted.is_some_and(|fitted| (fitted - aspect).abs() > 0.01) {
                let width = window.viewport_size().width;
                window.resize(size(width, (width / aspect).round()));
            }
        }
        let screen = self.screen.render(&self.place, 0., self.card, window, cx);
        view.children(screen)
    }
}
