//! The remote comes and goes with the pointer over a card that floats on a window alone.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::{
    AppContext as _, Bounds, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    Modifiers, MouseButton, MouseMoveEvent, ParentElement as _, Pixels, Point, Render, Styled as _,
    TestAppContext, VisualTestContext, Window, div, point, px, size,
};
use tern_devices::apart::{CardAct, Screens};
use tern_devices::device::ScreenConfig;
use tern_devices::mini_player::{Point as At, Source};
use tern_protocol::device::{DeviceKeyboard, DevicePlatform, HostKind};
use tern_ui::Sends;

use crate::device_panel::{DevicePanel, PanelDevice};
use crate::mini_player::{Ask, CardShown, MiniPlayer, Screen};
use crate::prefs::Prefs;

struct Floating {
    screens: Screens<u8, ()>,
    player: MiniPlayer<u8>,
    panel: Entity<DevicePanel>,
    /// What had the keys before the remote was pressed.
    focus: FocusHandle,
    acts: Vec<CardAct>,
}

impl Render for Floating {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let card = self.screens.cards.get(&1).unwrap().clone();
        let take = |this: &mut Self, ask: Ask<u8>, _: &mut Window, cx: &mut Context<Self>| {
            match ask {
                Ask::OfCard { act, .. } => this.acts.push(act),
                Ask::Drag(press) => this.player.press(press),
                Ask::WindowClosed(_) => {}
            }
            cx.notify();
        };
        let asks = Sends::new(cx.weak_entity(), window.window_handle(), |ask| ask, take);
        let shown = CardShown {
            thread: 1,
            player: card,
            screen: Screen::Device(self.panel.clone()),
            in_window: false,
            tools_open: false,
        };
        let under = div()
            .track_focus(&self.focus)
            .size_full()
            .into_any_element();
        let redraws = cx.entity_id();
        let drawn = self
            .player
            .draw(under, Some(shown), true, &asks, redraws, cx);
        div().size_full().flex().child(drawn)
    }
}

fn floating(
    platform: DevicePlatform,
    cx: &mut TestAppContext,
) -> (Entity<Floating>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(Prefs {
            device_frame: false,
            simulator_keyboard: DeviceKeyboard::Hardware,
            xcode_path: None,
            save_device_frame: |_, _| {},
            save_simulator_keyboard: |_, _| {},
            save_xcode_path: |_, _| {},
        });
    });
    let (view, cx) = cx.add_window_view(|_, cx| {
        let device = PanelDevice {
            name: "Phone".into(),
            id: "phone".into(),
            platform,
            host_id: "local".into(),
            host_kind: Some(HostKind::Local),
            host_diagnostics: None,
        };
        let panel = cx.new(|cx| DevicePanel::new(device, None, cx));
        let mut screens = Screens::none();
        let source = Source::Device(panel.read(cx).device());
        screens.cards.open(1, source);
        let left = tern_devices::mini_player::Left::At(At { x: 200., y: 100. });
        screens.cards.place(&1, left);
        Floating {
            screens,
            player: MiniPlayer::new(Rc::new(Cell::new(Bounds::default()))),
            panel,
            focus: cx.focus_handle(),
            acts: Vec::new(),
        }
    });
    cx.simulate_resize(size(px(900.), px(800.)));
    cx.run_until_parked();
    (view, cx)
}

/// The device shows a picture `width` by `height`.
fn show_screen(view: &Entity<Floating>, width: f32, height: f32, cx: &mut VisualTestContext) {
    let panel = view.read_with(cx, |view, _| view.panel.clone());
    panel.update(cx, |panel, cx| {
        let screen = ScreenConfig {
            width,
            height,
            ..ScreenConfig::default()
        };
        panel.set_screen(screen, cx);
    });
    view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
}

fn go(to: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_mouse_move(to, None, Modifiers::default());
    cx.run_until_parked();
}

fn held(to: Point<Pixels>, cx: &mut VisualTestContext) {
    cx.simulate_event(MouseMoveEvent {
        position: to,
        pressed_button: Some(MouseButton::Left),
        modifiers: Modifiers::default(),
    });
    cx.run_until_parked();
}

fn shows(cx: &mut VisualTestContext) -> bool {
    cx.debug_bounds("remote").is_some()
}

/// Where the card and its remote are, with the pointer on the card, which it came to from
/// the right.
fn both(cx: &mut VisualTestContext) -> (Bounds<Pixels>, Bounds<Pixels>) {
    let card = cx.debug_bounds("mini-player").unwrap();
    go(point(card.right() + px(20.), card.center().y), cx);
    go(card.center(), cx);
    (card, cx.debug_bounds("remote").unwrap())
}

const AWAY: Point<Pixels> = Point {
    x: px(20.),
    y: px(20.),
};

#[gpui_kit::test]
fn it_shows_for_the_pointer_on_the_card_on_itself_and_on_the_way(cx: &mut TestAppContext) {
    let (_, cx) = floating(DevicePlatform::Ios, cx);
    assert!(!shows(cx));
    let (card, remote) = both(cx);
    assert_eq!(remote.left(), card.right() + px(8.));
    for x in [
        card.right() + px(1.),
        card.right() + px(7.),
        remote.center().x,
    ] {
        go(point(x, remote.center().y), cx);
        assert!(shows(cx), "{x:?}");
    }
    go(point(remote.right() + px(3.), remote.center().y), cx);
    assert!(!shows(cx));
    // Where it was takes nothing of the conversation.
    go(remote.center(), cx);
    assert!(!shows(cx));
}

#[gpui_kit::test]
fn it_comes_on_the_side_the_pointer_came_in_by_and_keeps_to_it(cx: &mut TestAppContext) {
    let (_, cx) = floating(DevicePlatform::Ios, cx);
    let card = cx.debug_bounds("mini-player").unwrap();
    let y = card.center().y;
    let left = point(card.left() - px(20.), y);
    let right = point(card.right() + px(20.), y);
    let (on_left, on_right) = (card.left() + px(10.), card.right() - px(10.));
    let gap = px(8.);
    for (from, near, far, from_left) in [
        (left, on_left, on_right, true),
        (right, on_right, on_left, false),
        // One so quick that it is past the middle at once.
        (left, on_right, on_left, true),
        (right, on_left, on_right, false),
    ] {
        go(AWAY, cx);
        go(from, cx);
        assert!(!shows(cx));
        // It keeps to its side as the pointer goes across the card.
        for x in [near, far, near] {
            go(point(x, y), cx);
            let remote = cx.debug_bounds("remote").unwrap();
            let there = if from_left {
                remote.right() == card.left() - gap
            } else {
                remote.left() == card.right() + gap
            };
            assert!(there, "{from:?} {x:?}: {remote:?} beside {card:?}");
            // The card does not move as it comes.
            assert_eq!(cx.debug_bounds("mini-player").unwrap(), card);
        }
    }
}

#[gpui_kit::test]
fn a_touch_that_leaves_the_screen_goes_on_without_it(cx: &mut TestAppContext) {
    let (view, cx) = floating(DevicePlatform::Ios, cx);
    show_screen(&view, 400., 800., cx);
    let touched = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, cx| view.panel.read(cx).is_touched())
    };
    let (card, remote) = both(cx);
    go(AWAY, cx);
    // A press that began elsewhere does not bring it, such as a selection of text.
    cx.simulate_mouse_down(AWAY, MouseButton::Left, Modifiers::default());
    held(card.center(), cx);
    assert!(!shows(cx));
    cx.simulate_mouse_up(AWAY, MouseButton::Left, Modifiers::default());
    go(AWAY, cx);

    // One that began on the screen presses none of its buttons, and leaves it there
    // until it ends.
    go(card.center(), cx);
    cx.simulate_mouse_down(card.center(), MouseButton::Left, Modifiers::default());
    assert!(touched(cx));
    held(remote.center(), cx);
    held(AWAY, cx);
    assert!(shows(cx) && touched(cx));
    let close = cx.debug_bounds("remote-close").unwrap().center();
    held(close, cx);
    cx.simulate_mouse_up(close, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(view.read_with(cx, |view, _| view.acts.len()), 0);
    assert!(!touched(cx));
    go(AWAY, cx);
    assert!(!shows(cx));
}

#[gpui_kit::test]
fn a_click_that_drags_nothing_leaves_it_to_the_pointer(cx: &mut TestAppContext) {
    let (view, cx) = floating(DevicePlatform::Ios, cx);
    show_screen(&view, 400., 800., cx);
    let (card, _) = both(cx);
    let grip = cx.debug_bounds("remote-grip").unwrap().center();
    for at in [grip, card.origin] {
        go(at, cx);
        cx.simulate_click(at, Modifiers::default());
        cx.run_until_parked();
        go(AWAY, cx);
        assert!(!shows(cx), "{at:?}");
        both(cx);
    }
    // An edge that was only clicked does not hold the card in its shape either.
    show_screen(&view, 800., 400., cx);
    let card = cx.debug_bounds("mini-player").unwrap();
    assert!(card.size.width > card.size.height, "{card:?}");
}

#[gpui_kit::test]
fn a_press_on_it_leaves_the_keys_where_they_are(cx: &mut TestAppContext) {
    let (view, cx) = floating(DevicePlatform::Android, cx);
    cx.update(|window, cx| {
        let focus = view.read(cx).focus.clone();
        window.focus(&focus, cx);
    });
    both(cx);
    for id in ["device-tools", "remote-close"] {
        let button = cx.debug_bounds(id).unwrap();
        cx.simulate_click(button.center(), Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| assert!(view.read(cx).focus.is_focused(window), "{id}"));
    }
    let acts = view.read_with(cx, |view, _| view.acts.clone());
    assert_eq!(acts, [CardAct::ToggleTools, CardAct::Close]);
}

#[gpui_kit::test]
fn it_stays_while_its_menu_is_open(cx: &mut TestAppContext) {
    let (view, cx) = floating(DevicePlatform::Ios, cx);
    cx.update(|window, cx| {
        let focus = view.read(cx).focus.clone();
        window.focus(&focus, cx);
    });
    both(cx);
    let more = cx.debug_bounds("remote-more").unwrap().center();
    cx.simulate_click(more, Modifiers::default());
    cx.run_until_parked();
    go(AWAY, cx);
    assert!(shows(cx));
    // Back on the other half of the card it is where it was.
    let card = cx.debug_bounds("mini-player").unwrap();
    let remote = cx.debug_bounds("remote").unwrap();
    go(point(card.left() + px(10.), card.center().y), cx);
    assert_eq!(cx.debug_bounds("remote"), Some(remote));
    go(AWAY, cx);
    // The device restarts, so the menu is filled again. It stays open and has the keys.
    view.update(cx, |view, cx| {
        view.panel
            .update(cx, |panel, cx| panel.set_waiting(true, cx));
    });
    cx.run_until_parked();
    assert!(shows(cx));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    assert!(!shows(cx));
    // The keys go back to what had them.
    cx.update(|window, cx| assert!(view.read(cx).focus.is_focused(window)));
}

#[gpui_kit::test]
fn an_emulator_and_a_simulator_have_the_same_buttons_but_back(cx: &mut TestAppContext) {
    let order = |platform, cx: &mut TestAppContext| {
        let (_, cx) = floating(platform, cx);
        both(cx);
        let buttons = [
            "remote-grip",
            "device-home",
            "device-app-switcher",
            "device-recents",
            "device-back",
            "device-rotate",
            "device-screenshot",
            "device-tools",
            "remote-more",
            "remote-close",
        ];
        let there = buttons.into_iter().filter_map(|id| {
            let top = cx.debug_bounds(id)?.top();
            Some((id, top))
        });
        let there: Vec<_> = there.collect();
        // From top to bottom.
        assert!(
            there.windows(2).all(|pair| pair[0].1 < pair[1].1),
            "{there:?}"
        );
        there.into_iter().map(|(id, _)| id).collect::<Vec<_>>()
    };
    let simulator = order(DevicePlatform::Ios, cx);
    let emulator = order(DevicePlatform::Android, cx);
    assert_eq!(simulator[2], "device-app-switcher");
    assert_eq!(emulator[2..4], ["device-recents", "device-back"]);
    assert_eq!(simulator[3..], emulator[4..]);
}
