//! The remote of a floating screen: its buttons in a pill beside the card, as the rail's
//! are beside the screen in the panel, so that none of them covers the screen. It shows
//! while the pointer is on the card, on the remote or on the way between the two, while
//! the card is dragged, and while its menu is open. It comes on the side that the pointer
//! came in by.
//!
//! Where it stands is [`tern_devices::remote`]'s, and [`MiniPlayer`](crate::mini_player)
//! gives it that with what the card does.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_devices::apart::CardAct;
use tern_devices::controls::Control;
use tern_devices::mini_player::{Frame, Point as At};
use tern_devices::remote::{
    BUTTON, BUTTON_GAP, Both, PADDING, Placed, Side as OfCardSide, entered,
};
use tern_ui::look::Lucide;
use tern_ui::resize::DragUntilRelease as _;

use crate::device_panel::{rail_button, window_item};
use crate::mini_player::{PlayerDrag, Screen};

/// The remote's own buttons beside those of the screen: the grip, the menu and close.
pub(crate) const OWN_BUTTONS: usize = 3;

const ON: Control = Control { enabled: true };

/// Takes what the user does with the card to whoever has it.
type Does<T> = Rc<dyn Fn(T, &mut App)>;

/// The card that a remote is beside.
#[derive(Clone)]
pub(crate) struct OfCard {
    /// Does what the user asks of the card.
    pub act: Does<CardAct>,
    /// Whether the screen shows in a window of its own too.
    pub in_window: bool,
    /// Whether the panel shows the tools of its device.
    pub tools_open: bool,
}

impl OfCard {
    pub fn on_click(&self, act: CardAct) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let does = self.act.clone();
        move |_, _, cx| does(act, cx)
    }

    /// Adds the other places of the screen to the remote's menu.
    pub fn places(&self, menu: PopupMenu, cx: &App) -> PopupMenu {
        menu.item(
            PopupMenuItem::new(crate::text::t(cx).back_to_panel)
                .icon(Lucide::PanelRight)
                .on_click(self.on_click(CardAct::ToPanel)),
        )
        .item(window_item(self.in_window, cx).on_click(self.on_click(CardAct::ToggleWindow)))
    }
}

/// What the player gives the remote each time the card is laid out.
pub(crate) struct Given {
    /// Where the two stand, with the remote on either side.
    pub beside: Both,
    pub card: OfCard,
    /// Whether the user drags the card.
    pub dragged: bool,
    /// Begins a drag of the card at this place of the pointer.
    pub press: Does<Point<Pixels>>,
}

pub(crate) struct Remote {
    screen: Screen,
    given: Given,
    /// The side it stands on, which it keeps to while it shows, so that it does not go over
    /// the card from under the pointer.
    side: OfCardSide,
    /// Where the pointer was last, if that was over the window.
    pointer: Option<At>,
    /// Where the conversation area that the card is in begins.
    origin: Rc<Cell<Point<Pixels>>>,
    /// Whether the pointer is on the card, on the remote or between them.
    over: bool,
    menu_open: bool,
    _changes: Subscription,
}

impl Remote {
    pub fn new(screen: Screen, given: Given, cx: &mut Context<Self>) -> Self {
        let changes = screen.watch_remote(cx);
        Self {
            screen,
            given,
            side: OfCardSide::Right,
            pointer: None,
            origin: Rc::default(),
            over: false,
            menu_open: false,
            _changes: changes,
        }
    }

    pub fn is_of(&self, screen: &Screen) -> bool {
        self.screen.id() == screen.id()
    }

    pub fn give(&mut self, given: Given) {
        self.given = given;
        if self.shows() {
            self.side = self.placed().side;
        }
    }

    fn placed(&self) -> Placed {
        self.given.beside.on(self.side)
    }

    pub fn shows(&self) -> bool {
        self.over || self.menu_open || self.given.dragged
    }

    /// Hears where the pointer is, and whether it is `over` the card, the remote or the way
    /// between them. A remote that comes does so on the side the pointer came in by, or on
    /// the other one where that has no room.
    fn pointed(&mut self, pointer: Point<Pixels>, over: bool, cx: &mut Context<Self>) {
        let at = self.in_area(pointer);
        let from = self.pointer.replace(at);
        if self.over == over {
            return;
        }
        if over && !self.shows() {
            self.side = entered(self.given.beside.card(), from, at);
            self.side = self.placed().side;
        }
        self.over = over;
        cx.notify();
    }

    fn in_area(&self, pointer: Point<Pixels>) -> At {
        let at = pointer - self.origin.get();
        At {
            x: f32::from(at.x),
            y: f32::from(at.y),
        }
    }

    fn set_menu_open(&mut self, open: bool, pointer: Point<Pixels>, cx: &mut Context<Self>) {
        self.menu_open = open;
        if open {
            self.screen.remote_menu_opened(cx);
        } else {
            // The menu kept the pointer from what it lay over, which that has not left.
            let at = self.in_area(pointer);
            let mut ground = self.placed().ground(true).into_iter();
            self.over = ground.any(|frame| frame.contains(at));
        }
        cx.notify();
    }

    fn render_pill(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (border, ground, muted) = (theme.border, theme.popover, theme.muted_foreground);
        let Given { card, press, .. } = &self.given;
        let press = press.clone();
        let grip = div()
            .id("remote-grip")
            .debug_selector(|| "remote-grip".into())
            .size(px(BUTTON))
            .flex()
            .items_center()
            .justify_center()
            .cursor_grab()
            .text_color(muted)
            .child(Icon::new(Lucide::GripHorizontal).size_4())
            .on_mouse_down(MouseButton::Left, move |event, _, cx| {
                cx.stop_propagation();
                press(event.position, cx);
            })
            .drag_until_release(PlayerDrag);
        let t = crate::text::t(cx);
        let close = rail_button("remote-close", Lucide::X, t.close_floating, ON)
            .on_click(card.on_click(CardAct::Close));
        let more = self.render_more(cx);
        let mut buttons = vec![grip.into_any_element()];
        buttons.extend(self.screen.remote_buttons(card, cx));
        buttons.extend([more, close.into_any_element()]);

        let frame = self.placed().remote;
        let rows = (frame.height - 2. * PADDING + BUTTON_GAP) / (BUTTON + BUTTON_GAP);
        let rows = (rows.round() as usize).max(1);
        let mut buttons = buttons.into_iter().peekable();
        let mut columns = Vec::new();
        while buttons.peek().is_some() {
            let column = buttons.by_ref().take(rows);
            columns.push(v_flex().gap(px(BUTTON_GAP)).children(column));
        }
        // A touch that began on the screen and goes on over the remote is the screen's.
        let covered = self
            .screen
            .is_touched(cx)
            .then(|| div().absolute().top_0().left_0().size_full().occlude());
        div()
            .id("remote")
            .debug_selector(|| "remote".into())
            .absolute()
            .left(px(frame.x))
            .top(px(frame.y))
            .w(px(frame.width))
            .h(px(frame.height))
            .flex()
            .gap(px(BUTTON_GAP))
            // The border is a part of it.
            .p(px(PADDING - 1.))
            .rounded(px(BUTTON / 2. + PADDING))
            .border_1()
            .border_color(border)
            .bg(ground)
            .shadow_md()
            // Clicks and scrolls on it are its own, not the conversation's under it.
            .occlude()
            // The keys stay where they are, such as on the device's screen.
            .capture_any_mouse_down(|_, window, _| window.prevent_default())
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .children(columns)
            .children(covered)
            .into_any_element()
    }

    fn render_more(&self, cx: &mut Context<Self>) -> AnyElement {
        let (screen, card) = (self.screen.clone(), self.given.card.clone());
        // Away from the card, which it would cover.
        let anchor = match self.side {
            OfCardSide::Left => Anchor::TopRight,
            OfCardSide::Right => Anchor::TopLeft,
        };
        let remote = cx.weak_entity();
        let more: Button = rail_button("remote-more", Lucide::Ellipsis, screen.more_label(cx), ON);
        more.dropdown_menu_with_anchor(anchor, move |menu, window, cx| {
            screen.remote_menu(menu, &card, window, cx)
        })
        .on_open_change(move |open, window, cx| {
            let pointer = window.mouse_position();
            let _ = remote.update(cx, |this, cx| this.set_menu_open(*open, pointer, cx));
        })
        .into_any_element()
    }

    /// Hears where the pointer goes, from over all that the card and the remote draw. It
    /// takes nothing from what is under it. What lies over them, such as a dialog, keeps
    /// the pointer.
    fn watch_pointer(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let ground = self.placed().ground(self.shows());
        let remote = cx.weak_entity();
        let origin = self.origin.clone();
        canvas(
            move |area, window, _| {
                origin.set(area.origin);
                let on = |frame: &Frame| {
                    let bounds = Bounds::new(
                        area.origin + point(px(frame.x), px(frame.y)),
                        size(px(frame.width), px(frame.height)),
                    );
                    window.insert_hitbox(bounds, HitboxBehavior::Normal)
                };
                ground.iter().map(on).collect::<Vec<_>>()
            },
            move |_, ground, window, _| {
                let moved = remote.clone();
                let look = Rc::new(move |window: &Window, cx: &mut App| {
                    let over = ground.iter().any(|hitbox| hitbox.is_hovered(window));
                    let pointer = window.mouse_position();
                    let _ = moved.update(cx, |this, cx| this.pointed(pointer, over, cx));
                });
                window.on_mouse_event({
                    let (look, remote) = (look.clone(), remote.clone());
                    move |event: &MouseMoveEvent, phase, window, cx| {
                        if phase != DispatchPhase::Capture {
                            return;
                        }
                        // A touch on the screen, a drag of the card or a selection in the
                        // conversation goes on: nothing comes or goes until it ends.
                        if event.pressed_button.is_some() {
                            let _ = remote.update(cx, |this, _| {
                                this.pointer = Some(this.in_area(event.position));
                            });
                        } else {
                            look(window, cx);
                        }
                    }
                });
                window.on_mouse_event(move |_: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        look(window, cx);
                    }
                });
                window.on_mouse_event(move |event: &MouseExitEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && event.pressed_button.is_none() {
                        let _ = remote.update(cx, |this, cx| {
                            this.pointed(event.position, false, cx);
                            // It can come back anywhere.
                            this.pointer = None;
                        });
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full()
    }
}

impl Render for Remote {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pill = self.shows().then(|| self.render_pill(cx));
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .children(pill)
            .child(self.watch_pointer(cx))
    }
}

#[cfg(test)]
mod tests;
