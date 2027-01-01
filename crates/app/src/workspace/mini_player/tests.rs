use gpui_kit::{AnyWindowHandle, Entity, TestAppContext, VisualTestContext};
use tern_devices::device::ScreenConfig;
use tern_devices::mini_player::{self, Left, Source};
use tern_devices_view::mini_player::{Host as _, RELEASE_DELAY};
use tern_protocol::ids::ThreadId;

use crate::state::DevicesChange;
use crate::workspace::Workspace;
use crate::workspace::test_support::{self, device, devices, open_window, tell_devices};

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
    this.stage.devices.floating.window()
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
            this.toggle_window(phone(), cx);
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
            this.toggle_window(phone(), cx);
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
            this.toggle_window(phone(), cx);
            this.toggle_window(phone(), cx);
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
            this.toggle_window(phone(), cx);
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
        this.toggle_window(phone(), cx);
        this.toggle_window(phone(), cx);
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
fn the_buttons_of_a_card_stay_inside_the_screen_as_it_turns_and_shrinks() {
    run("buttons_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn buttons_in_scratch(cx: &mut TestAppContext) {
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
            let thread = this.thread_key().unwrap();
            let left = Left::Resized(mini_player::Frame::default());
            this.change_devices(DevicesChange::Dragged { thread, left }, cx);
        });
        cx.run_until_parked();
        let card = cx.debug_bounds("mini-player").unwrap();
        let pill = cx.debug_bounds("mini-player-pill").unwrap();
        let screen = workspace.read_with(cx, |this, cx| {
            let size = mini_player::Size {
                width: card.size.width.into(),
                height: card.size.height.into(),
            };
            this.stage.devices.shown[0]
                .panel
                .read(cx)
                .card(size, cx)
                .screen
        });
        let right = f32::from(pill.right() - card.left());
        let top = f32::from(pill.top() - card.top());
        let what = format!("{framed} {width}: {pill:?} on {card:?}, {screen:?}");
        assert_eq!(screen.y > 0., framed, "{what}");
        assert!(
            top >= screen.y + 6. && right <= screen.right() - 6.,
            "{what}"
        );
        assert!(f32::from(pill.left() - card.left()) > screen.x, "{what}");
        let bottom = f32::from(pill.bottom() - card.top());
        assert!(bottom < screen.bottom(), "{what}");
    }
}
