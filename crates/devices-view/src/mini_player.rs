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
//! What shows where is known elsewhere. [`MiniPlayer`] draws it, and keeps
//! what only the window has: the separate window, and a drag until it ends.
//! What the user asks by the card or the window comes back as an [`Ask`].

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_devices::apart::{CardAct, ScreenWindow, WindowId};
use tern_devices::mini_player::{self, Card, Edge, Left, Player, Source};
use tern_ui::Sends;
use tern_ui::look::{self, Lucide};
use tern_ui::resize::DragUntilRelease as _;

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

/// What a drag on the player carries. Where it began is in [`MiniPlayer`].
#[derive(Clone)]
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

/// What the user asks by the card of a thread or by the separate window. `T` names the
/// thread, among every server's.
pub enum Ask<T> {
    /// To drag the card, which they pressed.
    Drag(Press<T>),
    /// To do this with the card, which showed this as they pressed it.
    OfCard {
        thread: T,
        source: Source,
        act: CardAct,
    },
    /// They closed the separate window itself.
    WindowClosed(WindowId),
}

/// The card over the conversation on screen, for [`MiniPlayer::draw`].
pub struct CardShown<T> {
    pub thread: T,
    pub player: Player,
    /// What draws its source.
    pub screen: Screen,
    /// Whether that shows in a window of its own too.
    pub in_window: bool,
}

/// What draws the card of the thread on screen and the separate window, and a drag on the
/// card.
pub struct MiniPlayer<T> {
    /// What draws the card's screen, its own view so that the screen's
    /// frames redraw it alone.
    view: Option<Entity<ScreenView>>,
    /// The conversation area the card floats over, as last laid out, in
    /// window coordinates.
    area: Rc<Cell<Bounds<Pixels>>>,
    /// The composer's place the card was last laid out around.
    seen_composer: Rc<Cell<Bounds<Pixels>>>,
    /// The composer's place, kept as it is laid out, in window coordinates.
    composer: Rc<Cell<Bounds<Pixels>>>,
    drag: Option<Drag<T>>,
    /// The screen shown in a window of its own.
    window: Option<SeparateWindow>,
    /// Where that window was as it closed, if it is to open there again.
    left_at: Option<(WindowId, WindowPlace)>,
    /// The display the main window is on, where a separate window opens.
    pub display: Option<DisplayId>,
}

/// A window that is to open.
pub struct Opening {
    pub id: WindowId,
    pub screen: Screen,
    /// Where one that was at this place opens again, as the display it was on may be gone
    /// since.
    pub place_again: fn(WindowPlace, &App) -> WindowPlace,
    /// The app's id, which the window carries.
    #[cfg(target_os = "linux")]
    pub app_id: &'static str,
}

impl<T: Clone + PartialEq + 'static> MiniPlayer<T> {
    /// `composer` is where the composer is, kept as that is laid out.
    pub fn new(composer: Rc<Cell<Bounds<Pixels>>>) -> Self {
        Self {
            view: None,
            area: Rc::default(),
            seen_composer: Rc::default(),
            composer,
            drag: None,
            window: None,
            left_at: None,
            display: None,
        }
    }

    /// The separate window open now.
    pub fn window(&self) -> Option<AnyWindowHandle> {
        self.window.as_ref().map(|open| open.window)
    }

    /// Has the separate window be as `wanted` says: closes it, or has it show `screen`, which
    /// draws its source, and keeps the place of one that is to open again. Says whether it is
    /// to open now, by [`Self::open_window`].
    pub fn keep_window(
        &mut self,
        wanted: Option<&ScreenWindow>,
        screen: Option<&Screen>,
        cx: &mut App,
    ) -> bool {
        let same = |id: WindowId| wanted.filter(|wanted| wanted.id == id);
        let closes = |open: &SeparateWindow| same(open.id).is_none_or(|same| !same.is_open);
        if let Some(open) = self.window.take_if(|open| closes(open)) {
            self.left_at = same(open.id).and_then(|_| {
                let place = open.window.update(cx, |_, window, cx| WindowPlace {
                    bounds: Bounds::new(window.bounds().origin, window.viewport_size()),
                    display: window.display(cx).map(|display| display.id()),
                });
                Some((open.id, place.ok()?))
            });
            open.release(cx);
        }
        self.left_at.take_if(|(id, _)| same(*id).is_none());
        let (Some(screen), true) = (screen, wanted.is_some_and(|wanted| wanted.is_open)) else {
            return false;
        };
        if let Some(open) = &self.window {
            // An emulator that restarted with another id has a new panel.
            open.view
                .update(cx, |view, cx| view.show(screen.clone(), cx));
            return false;
        }
        true
    }

    /// Opens the separate window, and says whether it could. `asks` hears as the user closes
    /// it.
    pub fn open_window(&mut self, opening: Opening, asks: Sends<Ask<T>>, cx: &mut App) -> bool {
        let Opening {
            id,
            screen,
            place_again,
            #[cfg(target_os = "linux")]
            app_id,
        } = opening;
        let place = match self.left_at.take() {
            Some((_, place)) => place_again(place, cx),
            None => WindowPlace {
                bounds: Bounds::centered(self.display, screen.window_size(cx), cx),
                display: self.display,
            },
        };
        let title = screen.window_title(cx);
        let options = WindowOptions {
            #[cfg(target_os = "linux")]
            app_id: Some(app_id.into()),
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
            window.on_window_should_close(cx, move |_, cx| {
                asks.send(Ask::WindowClosed(id), cx);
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
            return false;
        };
        self.window = Some(SeparateWindow { id, window, view });
        true
    }

    /// Lets go of the window `id`, which the user closed: it goes by itself. Tern may have
    /// done so already, and shows the screen elsewhere or in a window opened since.
    pub fn window_closed(&mut self, id: WindowId) {
        self.window.take_if(|open| open.id == id);
    }

    /// Begins a drag on the card that was pressed.
    pub fn press(&mut self, press: Press<T>) {
        self.drag = Some(Drag { press, left: None });
    }

    /// `card` where a drag has it by now.
    fn as_dragged(&self, mut card: Player) -> Player {
        if let Some(left) = self.drag.as_ref().and_then(|drag| drag.left) {
            card.place(left);
        }
        card
    }

    /// Ends a drag unless it is on `card`, that of this thread: that one is gone, or it shows
    /// another screen by now, which has the place the drag had it at. Gives where that is.
    #[must_use = "the card is to have that place"]
    pub fn end_drag_of_gone(&mut self, card: Option<(&T, &Source)>) -> Option<(T, Left)> {
        let gone = |drag: &mut Drag<T>| card != Some((&drag.press.thread, &drag.press.source));
        let drag = self.drag.take_if(gone)?;
        Some((drag.press.thread, drag.left?))
    }

    /// Follows a drag on the card to where the pointer is: moves it, or resizes it from an
    /// edge, once the pointer moved past the slop. Says whether it is to be drawn again.
    pub fn drag(&mut self, pointer: Point<Pixels>) -> bool {
        let area = self.room();
        let Some(Drag { press, left }) = &mut self.drag else {
            return false;
        };
        let delta = mini_player::Point {
            x: f32::from(pointer.x - press.pointer.x),
            y: f32::from(pointer.y - press.pointer.y),
        };
        if left.is_none() && !mini_player::past_slop(delta) {
            return false;
        }
        let (frame, aspect) = (press.frame, press.aspect);
        *left = Some(match press.edge {
            None => Left::At(mini_player::drag(frame, delta, area)),
            Some(edge) => Left::Resized(mini_player::resize(frame, edge, delta, aspect, area)),
        });
        true
    }

    /// Ends a drag on `card`, which `screen` draws, and gives where it has that. A resize the
    /// screen turned under takes the screen's new shape, the edges across from the handle
    /// kept.
    #[must_use = "the card is to have that place"]
    pub fn end_drag(
        &mut self,
        card: Option<&Player>,
        screen: Option<&Screen>,
        cx: &App,
    ) -> Option<(T, Left)> {
        let card = card.map(|card| self.as_dragged(card.clone()));
        let Drag { press, mut left } = self.drag.take()?;
        if let (Some(edge), Some(card)) = (press.edge, card)
            && let Some(aspect) = screen.and_then(|screen| screen.aspect(cx))
        {
            let area = self.room();
            let frame = mini_player::layout(&card, press.aspect, area);
            let settled = mini_player::settle(frame, edge, press.aspect, aspect, area);
            left = settled.map(Left::Resized).or(left);
        }
        Some((press.thread, left?))
    }

    /// The conversation area with the card over it. `has_card` says whether its thread has
    /// one, also while that is not drawn. `redraws` is the view that draws this.
    pub fn draw(
        &mut self,
        main: AnyElement,
        card: Option<CardShown<T>>,
        has_card: bool,
        asks: &Sends<Ask<T>>,
        redraws: EntityId,
        cx: &mut App,
    ) -> AnyElement {
        let player = card.and_then(|card| self.draw_card(card, asks, cx));
        let (area, seen) = (self.area.clone(), self.seen_composer.clone());
        let composer = self.composer.clone();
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
                        if (seen.replace(composer) != composer || moved) && has_card {
                            tern_ui::redraw::after_frame(redraws, cx);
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

    /// The conversation area the card floats in, with the composer it
    /// keeps clear of.
    fn room(&self) -> mini_player::Area {
        let (area, composer) = (self.area.get(), self.composer.get());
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

    /// The card: its screen at its place and size, with its pill and resize handles.
    fn draw_card(
        &mut self,
        card: CardShown<T>,
        asks: &Sends<Ask<T>>,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let CardShown {
            thread,
            player,
            screen,
            in_window,
        } = card;
        let player = self.as_dragged(player);
        // A resize keeps the shape it began with, should the screen turn.
        let resized = self.drag.as_ref().map(|drag| &drag.press);
        let resized = resized.filter(|press| press.edge.is_some() && press.source == player.source);
        let aspect = match resized {
            Some(press) => press.aspect,
            None => screen.aspect(cx)?,
        };
        let area = self.room();
        if area.width <= 0. || area.height <= 0. {
            return None;
        }
        let frame = mini_player::layout(&player, aspect, area);
        let card = screen.card(frame.size(), cx);
        let view = match &self.view {
            Some(view) if view.read(cx).screen.id() == screen.id() => {
                view.clone().into_any_element()
            }
            _ => {
                let view = cx.new(|cx| ScreenView::new(screen, true, cx));
                self.view = Some(view.clone());
                view.into_any_element()
            }
        };
        let press = |edge| {
            let (thread, source) = (thread.clone(), player.source.clone());
            move |pointer| Press {
                thread: thread.clone(),
                source: source.clone(),
                edge,
                pointer,
                frame,
                aspect,
            }
        };
        let handles: Vec<_> = Edge::ALL
            .into_iter()
            .map(|edge| render_handle(edge, press(Some(edge)), asks))
            .collect();
        let pill = render_pill(
            &thread,
            &player.source,
            in_window,
            press(None),
            card.radii[1],
            asks,
            cx,
        );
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
    id: WindowId,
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

/// A press on the card, which begins a move or a resize.
pub struct Press<T> {
    thread: T,
    source: Source,
    /// None moves the card.
    edge: Option<Edge>,
    pointer: Point<Pixels>,
    /// Where the card was drawn.
    frame: mini_player::Frame,
    /// The picture's shape as it was pressed, kept until the drag ends.
    aspect: f32,
}

struct Drag<T> {
    press: Press<T>,
    /// Where it has the card by now, once the pointer moved past the slop, so that it drags.
    left: Option<Left>,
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
    pub fn aspect(&self, cx: &App) -> Option<f32> {
        match self {
            Screen::Device(panel) => Some(panel.read(cx).screen_aspect(cx)),
            #[cfg(target_os = "macos")]
            Screen::MacApp(panel) => panel.read(cx).aspect(),
        }
    }

    /// Says whether it shows in a window of its own, which its menu offers to close then.
    pub fn set_in_window(&self, in_window: bool, cx: &mut App) {
        match self {
            Screen::Device(panel) => {
                panel.update(cx, |panel, cx| panel.set_in_window(in_window, cx));
            }
            #[cfg(target_os = "macos")]
            Screen::MacApp(panel) => {
                panel.update(cx, |panel, cx| panel.set_in_window(in_window, cx));
            }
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

/// The actions over the screen's top right corner, shown while the pointer
/// is on the card. Dragging the pill moves the card. It keeps its size
/// whatever the card's, clear of the screen's rounded corner.
fn render_pill<T: Clone + 'static>(
    thread: &T,
    source: &Source,
    in_window: bool,
    press: impl Fn(Point<Pixels>) -> Press<T> + 'static,
    radius: f32,
    asks: &Sends<Ask<T>>,
    cx: &App,
) -> AnyElement {
    let t = t(cx);
    let theme = cx.theme();
    let inset = px(PILL_INSET.max((radius * 0.3).round()));
    let pressed = asks.clone();
    let on_click = |act| {
        let (asks, thread, source) = (asks.clone(), thread.clone(), source.clone());
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            let (thread, source) = (thread.clone(), source.clone());
            let of_card = Ask::OfCard {
                thread,
                source,
                act,
            };
            asks.send(of_card, cx);
        }
    };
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
        .on_mouse_down(MouseButton::Left, move |event, _, cx| {
            // Not a touch on the screen under the pill.
            cx.stop_propagation();
            pressed.send(Ask::Drag(press(event.position)), cx);
        })
        .drag_until_release(PlayerDrag)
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
                .child(
                    look::icon_button("mini-player-panel", Lucide::PanelRight, t.back_to_panel)
                        .on_click(on_click(CardAct::ToPanel)),
                )
                .child({
                    let label = if in_window {
                        t.close_window
                    } else {
                        t.open_in_window
                    };
                    look::icon_button("mini-player-window", Lucide::AppWindow, label)
                        .selected(in_window)
                        .on_click(on_click(CardAct::ToggleWindow))
                })
                .child(
                    look::icon_button("mini-player-close", Lucide::X, t.close_floating)
                        .on_click(on_click(CardAct::Close)),
                ),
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
fn render_handle<T: 'static>(
    edge: Edge,
    press: impl Fn(Point<Pixels>) -> Press<T> + 'static,
    asks: &Sends<Ask<T>>,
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
    let asks = asks.clone();
    handle
        .on_mouse_down(MouseButton::Left, move |event, _, cx| {
            cx.stop_propagation();
            asks.send(Ask::Drag(press(event.position)), cx);
        })
        .drag_until_release(PlayerDrag)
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
