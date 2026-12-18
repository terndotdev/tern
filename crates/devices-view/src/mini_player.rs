//! The floating player over the conversation, as upstream's preview mini
//! player: a card with a screen the thread shows, such as its device, kept
//! in view while the panel is put away. The user moves it by its pill and
//! resizes it from its edges and corners. Only the screen scales: the pill
//! keeps its size at every size of the card.
//!
//! A screen also opens in a window of its own, as upstream's separate
//! preview window: small, above other apps' windows, and on every Space. It
//! stands apart from the panel and the player, and takes input as they do.
//!
//! The wide work board floats and pops out the same way, as a card of its
//! own beside the thread's: it is the project's, so its card stays as the
//! user moves between threads, and it shows in one place at a time.
//!
//! The view that holds the player, the workspace, reaches it through
//! [`Host`]: what the player reads of it and what it asks of it.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::rc::Rc;

use gpui_kit::component::*;
use gpui_kit::*;
use tern_devices::mini_player::{self, Edge, Players, Source};
use tern_protocol::ids::ThreadId;
use tern_ui::look::{self, Lucide};

use crate::device_panel::DevicePanel;
#[cfg(target_os = "macos")]
use crate::mac_app_panel::MacAppPanel;
use crate::place::Place;
use crate::text::t;

/// What a drag on the player carries. Where it began is in [`Floating`].
pub struct PlayerDrag;

/// The group the player's parts show on hover in.
const GROUP: &str = "mini-player";
/// The same for the work board's card, apart from the thread's.
const BOARD_GROUP: &str = "work-board-player";
/// How far the resize handles reach past the player's edges.
const HANDLE: f32 = 4.;
/// The least space between the pill and the card's top right corner.
const PILL_INSET: f32 = 6.;
/// How wide a separate window starts, and the smallest it gets.
const WINDOW_WIDTH: f32 = 320.;
const WINDOW_MIN: (f32, f32) = (240., 160.);
/// The work board's card and window: as wide as tall by this, for a list
/// that reads down.
const BOARD_ASPECT: f32 = 0.75;
/// How big the work board's window starts.
const BOARD_WINDOW: (f32, f32) = (440., 640.);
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
    /// The wide work board, drawn as it is.
    type Board: Render;

    /// The app's id on Linux, which a separate window carries.
    #[cfg(target_os = "linux")]
    const LINUX_APP_ID: &'static str;

    fn floating(&self) -> &Floating<Self::Thread, Self::Server, Self::Board>;
    fn floating_mut(&mut self) -> &mut Floating<Self::Thread, Self::Server, Self::Board>;

    /// The thread on screen.
    fn thread_key(&self) -> Option<Self::Thread>;
    /// The device the thread on screen has open, and its panel.
    fn device(&self) -> Option<(&str, &Entity<DevicePanel>)>;
    /// The Mac app tab, while it is open.
    #[cfg(target_os = "macos")]
    fn mac_app(&self) -> Option<&Entity<MacAppPanel>>;
    /// The wide work board, while it is open.
    fn board(&self) -> Option<&Entity<Self::Board>>;
    /// The source the panel shows now, if it shows one the player can.
    fn panel_source(&self) -> Option<Source>;
    /// The composer's place, kept as it is laid out, in window coordinates.
    fn composer(&self, cx: &App) -> Rc<Cell<Bounds<Pixels>>>;
    /// The work board's name, and the words of its card's close button.
    fn board_title(cx: &App) -> SharedString;
    fn board_close(cx: &App) -> &'static str;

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

    /// What draws `source`, while the thread has it.
    fn screen_of(&self, source: &Source) -> Option<Screen<Self::Board>> {
        match source {
            Source::Device(id) => self
                .device()
                .filter(|(device, _)| device == id)
                .map(|(_, panel)| Screen::Device(panel.clone())),
            #[cfg(target_os = "macos")]
            Source::MacApp => self.mac_app().cloned().map(Screen::MacApp),
            #[cfg(not(target_os = "macos"))]
            Source::MacApp => None,
            Source::WorkBoard => self.board().cloned().map(Screen::WorkBoard),
        }
    }

    /// Whether the thread on screen floats `device`, so its tab stays shut.
    fn device_elsewhere(&self, device: &str) -> bool {
        self.floats_now(&Source::Device(device.to_owned()))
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
        let Some(screen) = self.screen_of(&source) else {
            return;
        };
        self.close_window(cx);
        let size = screen.window_size(cx);
        let display = self.floating().display;
        let title = screen.window_title(Self::board_title, cx);
        let workspace = cx.weak_entity();
        let options = WindowOptions {
            #[cfg(target_os = "linux")]
            app_id: Some(Self::LINUX_APP_ID.into()),
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(display, size, cx))),
            display_id: display,
            titlebar: Some(TitlebarOptions {
                title: Some(title),
                ..Default::default()
            }),
            // Above other windows, as upstream's, without taking focus.
            kind: WindowKind::Floating,
            focus: false,
            is_minimizable: false,
            window_min_size: Some(gpui_kit::size(px(WINDOW_MIN.0), px(WINDOW_MIN.1))),
            ..Default::default()
        };
        let opened = gpui_kit::open_window(options, cx, |window, cx| {
            #[cfg(target_os = "macos")]
            crate::pop_out::stay_shown(window);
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
        if let Some(open) = self.floating_mut().window.take() {
            open.release(cx);
            self.sync_window_label(cx);
        }
    }

    /// Tells the device panel and the Mac app tab whether their screen is
    /// in a window of its own, so their menus offer to close it.
    fn sync_window_label(&mut self, cx: &mut Context<Self>) {
        #[cfg(target_os = "macos")]
        if let Some(panel) = self.mac_app().cloned() {
            let open = self.in_window(&Source::MacApp);
            panel.update(cx, |panel, cx| panel.set_in_window(open, cx));
        }
        let Some((device, panel)) = self.device() else {
            return;
        };
        let open = self.in_window(&Source::Device(device.to_owned()));
        panel.update(cx, |panel, cx| panel.set_in_window(open, cx));
    }

    /// Whether the thread on screen floats `source` already.
    fn floats_now(&self, source: &Source) -> bool {
        if source == &Source::WorkBoard {
            return self.floating().board.get(&()).is_some();
        }
        self.thread_key()
            .is_some_and(|thread| self.floating().players.floats(&thread, source))
    }

    /// Closes the separate window when its screen is no longer followed,
    /// as when the thread on screen has another device, and forgets a
    /// gesture under way.
    fn sync_player(&mut self, cx: &mut Context<Self>) {
        if self
            .floating()
            .window
            .as_ref()
            .is_some_and(|open| self.screen_of(&open.source).is_none())
        {
            self.close_window(cx);
        }
        self.sync_window_label(cx);
        self.floating_mut().gesture = None;
    }

    /// Follows a drag on the player: moves it, or resizes it from an edge,
    /// once the pointer moved past the slop.
    fn drag_player(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let area = player_area(self, cx);
        // The board's card is no thread's, so it moves with none on screen.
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
        let floating = self.floating_mut();
        match (&source, frame, &thread) {
            (Source::WorkBoard, None, _) => floating.board.move_to(&(), &source, position),
            (Source::WorkBoard, Some(frame), _) => floating.board.resize(&(), &source, frame),
            (_, None, Some(thread)) => floating.players.move_to(thread, &source, position),
            (_, Some(frame), Some(thread)) => floating.players.resize(thread, &source, frame),
            (_, _, None) => {}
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
        let thread = self.thread_key();
        let player = match (&gesture.source, &thread) {
            (Source::WorkBoard, _) => self.floating().board.get(&()),
            (_, Some(thread)) => self.floating().players.get(thread),
            (_, None) => None,
        };
        let Some(player) = player.cloned() else {
            return;
        };
        let Some(aspect) = self
            .screen_of(&gesture.source)
            .and_then(|screen| screen.aspect(true, cx))
        else {
            return;
        };
        let area = player_area(self, cx);
        let frame = mini_player::layout(&player, gesture.aspect, area);
        if let Some(settled) = mini_player::settle(frame, edge, gesture.aspect, aspect, area) {
            match (&gesture.source, &thread) {
                (Source::WorkBoard, _) => {
                    self.floating_mut()
                        .board
                        .resize(&(), &gesture.source, settled)
                }
                (_, Some(thread)) => {
                    self.floating_mut()
                        .players
                        .resize(thread, &gesture.source, settled)
                }
                (_, None) => {}
            }
        }
    }

    /// The conversation area with the player over it.
    fn with_player(&mut self, main: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let player = render_player(self, cx);
        let board = render_board_player(self, cx);
        let floating = self.floating();
        let has_player = player.is_some()
            || board.is_some()
            || floating.board.get(&()).is_some()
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
            .children(board)
            .into_any_element()
    }
}

/// The players of the threads and what draws them. `T` names a thread, `S`
/// a server, and `B` is the work board.
pub struct Floating<T, S, B: 'static> {
    pub players: Players<T>,
    /// The work board's card, the same for every thread.
    pub board: Players<()>,
    /// What draws the player's screen, its own view so that the screen's
    /// frames redraw it alone.
    view: Option<Entity<ScreenView<B>>>,
    /// The conversation area the player floats over, as last laid out, in
    /// window coordinates.
    area: Rc<Cell<Bounds<Pixels>>>,
    /// The composer's place the player was last laid out around.
    composer: Rc<Cell<Bounds<Pixels>>>,
    gesture: Option<Gesture>,
    /// The screen shown in a window of its own.
    window: Option<SeparateWindow<B>>,
    /// Each server's device sessions as last seen, by thread and device, to
    /// tell the ones opened since. A server is missing until its first
    /// snapshot.
    pub sessions: HashMap<S, HashSet<(ThreadId, String)>>,
    /// The display the main window is on, where a separate window opens.
    pub display: Option<DisplayId>,
}

impl<T, S, B> Default for Floating<T, S, B> {
    fn default() -> Self {
        Self {
            players: Players::default(),
            board: Players::default(),
            view: None,
            area: Rc::default(),
            composer: Rc::default(),
            gesture: None,
            window: None,
            sessions: HashMap::new(),
            display: None,
        }
    }
}

impl<T, S, B> Floating<T, S, B> {
    /// The separate window open now.
    pub fn window(&self) -> Option<AnyWindowHandle> {
        self.window.as_ref().map(|open| open.window)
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

/// A screen in a window of its own.
struct SeparateWindow<B: 'static> {
    source: Source,
    window: AnyWindowHandle,
    /// What the window draws.
    view: Entity<ScreenView<B>>,
}

impl<B: 'static> SeparateWindow<B> {
    /// Lets go of the window: it draws nothing and hides at once, and is
    /// removed a moment later.
    ///
    /// The work board's button that docks it back is in this window, so
    /// the window is the key one, in the middle of its own click, when it
    /// goes. Removed then, its view is torn down while macOS still watches
    /// it for the Touch Bar, and tern aborts (#1062). Hidden first, it
    /// stops being the key window, and macOS lets go of it before it is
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
pub enum Screen<B: 'static> {
    Device(Entity<DevicePanel>),
    #[cfg(target_os = "macos")]
    MacApp(Entity<MacAppPanel>),
    WorkBoard(Entity<B>),
}

impl<B> Clone for Screen<B> {
    fn clone(&self) -> Self {
        match self {
            Screen::Device(panel) => Screen::Device(panel.clone()),
            #[cfg(target_os = "macos")]
            Screen::MacApp(panel) => Screen::MacApp(panel.clone()),
            Screen::WorkBoard(panel) => Screen::WorkBoard(panel.clone()),
        }
    }
}

impl<B: Render> Screen<B> {
    fn id(&self) -> EntityId {
        match self {
            Screen::Device(panel) => panel.entity_id(),
            #[cfg(target_os = "macos")]
            Screen::MacApp(panel) => panel.entity_id(),
            Screen::WorkBoard(panel) => panel.entity_id(),
        }
    }

    /// How many times as wide as it is tall the screen is drawn, `bare` or
    /// framed as the setting says, once known.
    fn aspect(&self, bare: bool, cx: &App) -> Option<f32> {
        match self {
            Screen::Device(panel) => Some(panel.read(cx).screen_aspect(bare, cx)),
            #[cfg(target_os = "macos")]
            Screen::MacApp(panel) => panel.read(cx).aspect(),
            Screen::WorkBoard(_) => Some(BOARD_ASPECT),
        }
    }

    /// The radius of the screen's corners at `width`: a device's own, a
    /// window's square.
    fn radius(&self, width: f32, cx: &App) -> f32 {
        match self {
            Screen::Device(panel) => panel.read(cx).screen_radius(width, cx),
            #[cfg(target_os = "macos")]
            Screen::MacApp(_) => 0.,
            Screen::WorkBoard(_) => 0.,
        }
    }

    /// Its name; the work board's is `board`'s.
    fn title(&self, board: fn(&App) -> SharedString, cx: &App) -> SharedString {
        match self {
            Screen::Device(panel) => panel.read(cx).name(),
            #[cfg(target_os = "macos")]
            Screen::MacApp(panel) => panel.read(cx).name(cx),
            Screen::WorkBoard(_) => board(cx),
        }
    }

    /// What its window is called: a screen's says it is a preview.
    fn window_title(&self, board: fn(&App) -> SharedString, cx: &App) -> SharedString {
        match self {
            Screen::WorkBoard(_) => self.title(board, cx),
            _ => (t(cx).preview_window)(&self.title(board, cx)).into(),
        }
    }

    /// How big its window starts: a screen as wide as a phone's window, the
    /// work board as a list reads.
    fn window_size(&self, cx: &App) -> gpui_kit::Size<Pixels> {
        match self {
            Screen::WorkBoard(_) => size(px(BOARD_WINDOW.0), px(BOARD_WINDOW.1)),
            _ => {
                let aspect = self.aspect(false, cx).unwrap_or(1.);
                size(px(WINDOW_WIDTH), px((WINDOW_WIDTH / aspect).round()))
            }
        }
    }

    /// The screen, filling `place` with `margin` around it. The panel's
    /// entity draws it from the frames it already has, so no second stream
    /// is opened.
    fn render(
        &self,
        place: &Place,
        margin: f32,
        bare: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        match self {
            Screen::Device(panel) => Some(panel.update(cx, |panel, cx| {
                panel.screen(place, margin, bare, window, cx)
            })),
            #[cfg(target_os = "macos")]
            Screen::MacApp(panel) => panel.update(cx, |panel, cx| panel.screen(place, cx)),
            // The board draws itself; it shows in one place at a time.
            Screen::WorkBoard(panel) => Some(panel.clone().into_any_element()),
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

/// The work board's card, while it floats.
fn render_board_player<H: Host>(host: &mut H, cx: &mut Context<H>) -> Option<AnyElement> {
    let player = host.floating().board.get(&())?.clone();
    let screen = host.screen_of(&player.source)?;
    render_player_card(host, player, screen, cx)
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
    screen: Screen<H::Board>,
    cx: &mut Context<H>,
) -> Option<AnyElement> {
    // A resize keeps the shape it began with, should the screen turn.
    let aspect = match &host.floating().gesture {
        Some(gesture) if gesture.edge.is_some() && gesture.source == player.source => {
            gesture.aspect
        }
        _ => screen.aspect(true, cx)?,
    };
    let area = player_area(host, cx);
    if area.width <= 0. || area.height <= 0. {
        return None;
    }
    let frame = mini_player::layout(&player, aspect, area);
    let radius = mini_player::corner_radius(screen.radius(frame.width, cx));
    let view = match screen {
        // The board draws itself, and its card is its own.
        Screen::WorkBoard(panel) => panel.into_any_element(),
        screen => match &host.floating().view {
            Some(view) if view.read(cx).screen.id() == screen.id() => {
                view.clone().into_any_element()
            }
            _ => {
                let view = cx.new(|cx| ScreenView::new(screen, true, cx));
                host.floating_mut().view = Some(view.clone());
                view.into_any_element()
            }
        },
    };
    let handles: Vec<_> = Edge::ALL
        .into_iter()
        .map(|edge| render_handle(edge, &player.source, frame, aspect, cx))
        .collect();
    let pill = render_pill(host, &player.source, frame, aspect, radius, cx);
    let theme = cx.theme();
    let (id, group) = match player.source {
        Source::WorkBoard => ("work-board-player", BOARD_GROUP),
        _ => ("mini-player", GROUP),
    };
    Some(
        div()
            .id(id)
            .group(group)
            .absolute()
            .left(px(frame.x))
            .top(px(frame.y))
            .w(px(frame.width))
            .h(px(frame.height))
            // Clicks and scrolls on the player are its own, not the
            // conversation's under it.
            .occlude()
            .child(
                div()
                    .size_full()
                    .rounded(px(radius))
                    .overflow_hidden()
                    .bg(theme.muted)
                    .shadow_lg()
                    .child(view),
            )
            // The border lies over the screen: the screen's outline fills
            // its corners with the page.
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .rounded(px(radius))
                    .border_1()
                    .border_color(theme.border),
            )
            .child(pill)
            .children(handles)
            .into_any_element(),
    )
}

/// The actions over the card's top right corner, shown while the pointer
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
    let board = source == &Source::WorkBoard;
    let group = if board { BOARD_GROUP } else { GROUP };
    let close_label = if board {
        H::board_close(cx)
    } else {
        t.close_floating
    };
    let mark = div()
        .absolute()
        .top(inset + px(4.))
        .right(inset + px(4.))
        .size_2()
        .rounded_full()
        .bg(theme.foreground.opacity(0.25))
        .group_hover(group, |this| this.invisible());
    let pill = h_flex()
        .id("mini-player-pill")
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
        .group_hover(group, |this| this.visible())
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
                    look::icon_button("mini-player-close", Lucide::X, close_label).on_click(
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

/// What a drag on the player draws under the pointer: nothing, as the card
/// itself follows the pointer.
struct NoDragImage;

impl Render for NoDragImage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// A screen alone, as big as fits: the player's, or a separate window's.
struct ScreenView<B: 'static> {
    screen: Screen<B>,
    place: Place,
    /// Without the device's frame, as the player shows it. A separate
    /// window follows the frame setting.
    bare: bool,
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

impl<B: 'static> ScreenView<B> {
    fn new(screen: Screen<B>, bare: bool, cx: &mut Context<Self>) -> Self {
        let frames = match &screen {
            Screen::Device(panel) => cx.observe(panel, |_, _, cx| cx.notify()),
            #[cfg(target_os = "macos")]
            Screen::MacApp(panel) => cx.observe(panel, |_, _, cx| cx.notify()),
            Screen::WorkBoard(panel) => cx.observe(panel, |_, _, cx| cx.notify()),
        };
        Self {
            screen,
            place: Place::default(),
            bare,
            fitted: None,
            _frames: frames,
            _appearance: None,
            released: false,
        }
    }
}

impl<B: Render> Render for ScreenView<B> {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let background = div().size_full().bg(cx.theme().background);
        if self.released {
            return background;
        }
        // A separate window takes the screen's shape as it turns.
        if !self.bare
            && let Some(aspect) = self.screen.aspect(false, cx)
        {
            let fitted = self.fitted.replace(aspect);
            if fitted.is_some_and(|fitted| (fitted - aspect).abs() > 0.01) {
                let width = window.viewport_size().width;
                window.resize(size(width, (width / aspect).round()));
            }
        }
        let screen = self.screen.render(&self.place, 0., self.bare, window, cx);
        background.children(screen)
    }
}
