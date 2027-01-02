use gpui_kit::component::WindowExt as _;
use gpui_kit::{
    AnyWindowHandle, Entity, Modifiers, TestAppContext, VisualTestContext, point, px, size,
};
use tern_devices::apart::CardAct;
use tern_devices::device::ScreenConfig;
use tern_devices::device_tabs::TOOLS;
use tern_devices::mini_player::{self, Left, Source};
use tern_devices::server::DeviceCallError;
use tern_devices_view::device_panel::NoteCame;
use tern_devices_view::mini_player::RELEASE_DELAY;
use tern_protocol::device::{DeviceHostSummary, DeviceServiceState, HostKind};
use tern_protocol::ids::ThreadId;

use crate::state::DevicesChange;
use crate::workspace::Workspace;
use crate::workspace::test_support::{self, cards, device, devices, open_window, tell_devices};

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

/// The device the tests show.
const PHONE: &str = "phone";

fn phone() -> Source {
    Source::Device(device(PHONE))
}

/// The separate window the workspace holds now.
fn separate(this: &Workspace) -> Option<AnyWindowHandle> {
    this.stage.devices.player.window()
}

/// Whether `window` is still open.
fn is_open(window: AnyWindowHandle, cx: &mut VisualTestContext) -> bool {
    cx.update(|_, cx| cx.windows().contains(&window))
}

/// Lets the windows tern let go of be removed.
fn settle(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(RELEASE_DELAY);
    cx.run_until_parked();
}

/// Opens a device on the thread `a`, and its screen in a window of its own,
/// returning that window.
fn phone_in_window(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> AnyWindowHandle {
    workspace.update(cx, |this, cx| this.select(Some(ThreadId("a".into())), cx));
    tell_devices(workspace, devices(&[("a", PHONE)], &[]), cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            this.change_devices(DevicesChange::ToggleWindow(phone()), cx);
            separate(this).unwrap()
        })
    })
}

#[test]
fn closing_the_window_lets_go_of_it_after_the_click() {
    run("close_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn close_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let first = phone_in_window(&workspace, cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            // The panel's button closes it, and tern forgets it at once.
            this.change_devices(DevicesChange::ToggleWindow(phone()), cx);
            assert!(separate(this).is_none());
        })
    });
    // The window goes after the click that closed it.
    assert!(is_open(first, cx));
    settle(cx);
    assert!(!is_open(first, cx));
}

#[test]
fn quick_toggles_keep_the_window_opened_since() {
    run("quick_toggles_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn quick_toggles_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let first = phone_in_window(&workspace, cx);
    // Closed and opened again before the first window goes.
    let second = cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            this.change_devices(DevicesChange::ToggleWindow(phone()), cx);
            this.change_devices(DevicesChange::ToggleWindow(phone()), cx);
            separate(this).unwrap()
        })
    });
    assert_ne!(first, second);
    settle(cx);
    assert!(!is_open(first, cx));
    assert!(is_open(second, cx));
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            assert_eq!(separate(this), Some(second));
            this.change_devices(DevicesChange::ToggleWindow(phone()), cx);
        })
    });
    settle(cx);
    assert!(!is_open(second, cx));
    cx.update(|_, cx| assert!(separate(workspace.read(cx)).is_none()));
}

#[test]
fn closing_a_window_let_go_of_keeps_the_new_one() {
    run("close_released_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn close_released_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let first = phone_in_window(&workspace, cx);
    workspace.update(cx, |this, cx| {
        this.change_devices(DevicesChange::ToggleWindow(phone()), cx);
        this.change_devices(DevicesChange::ToggleWindow(phone()), cx);
    });
    let now = |cx: &mut VisualTestContext| workspace.read_with(cx, |this, _| separate(this));
    let second = now(cx).unwrap();
    // The user closes the first window before tern removes it.
    assert!(VisualTestContext::from_window(first, cx).simulate_close());
    assert_eq!(now(cx), Some(second));
    // Closing the screen's own window forgets it.
    assert!(VisualTestContext::from_window(second, cx).simulate_close());
    assert_eq!(now(cx), None);
}

#[test]
fn the_remote_of_a_card_stays_beside_it_as_it_turns_and_shrinks() {
    run("remote_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn remote_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    workspace.update(cx, |this, cx| this.select(Some(ThreadId("a".into())), cx));
    tell_devices(&workspace, devices(&[("a", PHONE)], &[]), cx);
    workspace.update(cx, |this, cx| {
        this.change_devices(DevicesChange::Float(phone()), cx)
    });
    for (framed, width, height) in [
        (true, 1080., 2400.),
        (true, 2400., 1080.),
        (false, 1080., 2400.),
        (false, 2400., 1080.),
    ] {
        cx.update(|_, cx| crate::prefs::set_device_frame(framed, cx));
        // As narrow as a card gets.
        workspace.update(cx, |this, cx| {
            let screen = ScreenConfig {
                width,
                height,
                ..ScreenConfig::default()
            };
            let panel = this.stage.devices.shown[0].panel.clone();
            panel.update(cx, |panel, cx| panel.set_screen(screen, cx));
            let thread = this.state.thread_key().unwrap();
            let left = Left::Resized(mini_player::Frame::default());
            this.change_devices(DevicesChange::Dragged { thread, left }, cx);
        });
        cx.run_until_parked();
        let card = cx.debug_bounds("mini-player").unwrap();
        cards::button("remote-close", cx);
        let remote = cx.debug_bounds("remote").unwrap();
        let what = format!("{framed} {width}: {remote:?} beside {card:?}");
        assert_eq!(remote.left(), card.right() + px(8.), "{what}");
        assert_eq!(remote.size.width, px(46.), "{what}");
        for button in ["remote-grip", "device-home", "remote-more", "remote-close"] {
            let button = cx.debug_bounds(button).unwrap();
            assert_eq!(button.intersect(&remote), button, "{what}");
        }
        // It is there only for the pointer.
        cx.simulate_mouse_move(point(px(2.), px(2.)), None, Modifiers::default());
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("remote"), None, "{what}");
    }
}

/// The server has the devices on this computer, which has tools for them.
fn here(mut devices: DeviceServiceState) -> DeviceServiceState {
    devices.hosts = vec![DeviceHostSummary {
        id: "local".into(),
        label: "This computer".into(),
        kind: HostKind::Local,
        platforms: Vec::new(),
        tool_inspection_error: None,
        hub_installed: true,
        agent_device_installed: true,
    }];
    devices
}

/// Has another device take the card over, and presses `button` before that is drawn.
fn press_on_old_card(
    button: &'static str,
    workspace: &Entity<Workspace>,
    cx: &mut VisualTestContext,
) {
    let at = cards::button(button, cx);
    cx.simulate_mouse_move(at, None, Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            let tablet = Source::Device(device("tablet"));
            this.change_devices(DevicesChange::Float(tablet), cx);
        });
        cards::click_as_drawn(at, window, cx);
    });
    cx.run_until_parked();
}

#[test]
fn a_press_on_a_card_that_just_changed_does_nothing() {
    run("old_card_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn old_card_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.simulate_resize(size(px(1400.), px(900.)));
    workspace.update(cx, |this, cx| this.select(Some(ThreadId("a".into())), cx));
    let both = [("a", PHONE), ("a", "tablet")];
    tell_devices(&workspace, here(devices(&[], &[PHONE, "tablet"])), cx);
    tell_devices(&workspace, here(devices(&both, &[])), cx);
    for button in ["device-tools", "remote-close"] {
        workspace.update(cx, |this, cx| {
            this.change_devices(DevicesChange::Float(phone()), cx);
        });
        cx.run_until_parked();
        press_on_old_card(button, &workspace, cx);
        workspace.read_with(cx, |this, _| {
            // The user has not seen yet that it is on the card.
            let tablet = Source::Device(device("tablet"));
            assert!(this.state.floats(&tablet), "{button}");
            let tabs = this.panel().tabs().tabs();
            assert_eq!(tabs, [device(PHONE).tab()], "{button}");
        });
    }
    // The same press once it is drawn.
    let tablet = Source::Device(device("tablet"));
    press("device-tools", cx);
    workspace.read_with(cx, |this, _| {
        assert!(this.state.shows_tools(&tablet) && this.state.floats(&tablet));
    });
    press("remote-close", cx);
    workspace.read_with(cx, |this, _| {
        assert!(this.state.card().is_none());
        assert!(!this.panel().tabs().contains(&TOOLS));
    });
}

fn press(button: &'static str, cx: &mut VisualTestContext) {
    let at = cards::button(button, cx);
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
}

#[test]
fn the_tools_of_a_floating_device_open_in_the_panel_and_go_back_with_it() {
    run("tools_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn tools_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.simulate_resize(size(px(1400.), px(900.)));
    workspace.update(cx, |this, cx| this.select(Some(ThreadId("a".into())), cx));
    tell_devices(&workspace, here(devices(&[], &[PHONE])), cx);
    tell_devices(&workspace, here(devices(&[("a", PHONE)], &[])), cx);
    assert!(cx.debug_bounds("device-tools-in-tab").is_none());
    press("device-tools", cx);
    // They show beside the card, which has its screen still.
    assert!(cx.debug_bounds("device-tools-in-tab").is_some());
    let card = cx.debug_bounds("mini-player").unwrap();
    assert!(card.right() <= cx.debug_bounds("device-tools-in-tab").unwrap().left());
    workspace.read_with(cx, |this, cx| {
        let panel = this.stage.devices.shown[0].panel.read(cx);
        assert!(panel.is_drawn() && panel.shows_tools());
    });

    // Back in the panel the device has them beside it, in its own tab.
    workspace.update(cx, |this, cx| this.press_card(CardAct::ToPanel, cx));
    cx.run_until_parked();
    workspace.read_with(cx, |this, cx| {
        assert_eq!(this.panel().tabs().tabs(), [device(PHONE).tab()]);
        assert!(this.stage.devices.tools.is_none());
        assert!(this.stage.devices.shown[0].panel.read(cx).shows_tools());
    });

    // Closed by the same button, they are closed there too.
    workspace.update(cx, |this, cx| {
        this.change_devices(DevicesChange::Float(phone()), cx);
    });
    cx.run_until_parked();
    press("device-tools", cx);
    press("device-tools", cx);
    workspace.read_with(cx, |this, cx| {
        assert!(this.panel().tabs().is_empty() && this.state.floats(&phone()));
        assert!(!this.stage.devices.shown[0].panel.read(cx).shows_tools());
    });
}

#[test]
fn what_came_of_a_press_on_the_remote_shows_over_the_window() {
    run("said_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn said_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    workspace.update(cx, |this, cx| this.select(Some(ThreadId("a".into())), cx));
    tell_devices(&workspace, devices(&[("a", PHONE)], &[]), cx);
    let fails = |cx: &mut VisualTestContext| {
        workspace.update(cx, |this, cx| {
            let panel = this.stage.devices.shown[0].panel.clone();
            panel.update(cx, |panel, cx| {
                panel.set_error(&DeviceCallError::Other("it is gone".into()), cx)
            });
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.notifications(cx).len())
    };
    // In the panel the device's tab says it over the screen.
    assert_eq!(fails(cx), 0);
    workspace.update(cx, |this, cx| {
        this.change_devices(DevicesChange::Float(phone()), cx)
    });
    cx.run_until_parked();
    assert_eq!(fails(cx), 1);
    // It was said, so the tab does not say it again once the device is back there.
    workspace.update(cx, |this, cx| {
        let panel = this.stage.devices.shown[0].panel.clone();
        let again = panel.update(cx, |panel, cx| panel.take_note(NoteCame::Note, false, cx));
        assert!(again.is_none());
    });
}
