use gpui_kit::{
    AnyWindowHandle, AppContext as _, Entity, Subscription, TestAppContext, VisualTestContext,
};
use tern_devices::mini_player::Source;
use tern_devices_view::device_panel::{DevicePanel, PanelDevice};
use tern_devices_view::mini_player::{Host as _, RELEASE_DELAY};
use tern_protocol::device::DevicePlatform;

use crate::workspace::Workspace;
use crate::workspace::test_support::{self, open_window};

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

/// The device the tests show.
const PHONE: &str = "phone";

fn phone() -> Source {
    Source::Device(PHONE.into())
}

/// The separate window the workspace holds now.
fn separate(this: &Workspace) -> Option<AnyWindowHandle> {
    this.floating.window()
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

/// Opens a device in the panel, with no server behind it, and moves its
/// screen to a window of its own, returning that window. An emulator, as a
/// simulator's panel reads its frame from Xcode, which a test does without.
fn phone_in_window(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> AnyWindowHandle {
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            let shown = PanelDevice {
                name: "Phone".into(),
                id: PHONE.into(),
                platform: DevicePlatform::Android,
                host_id: String::new(),
                host_kind: None,
                host_diagnostics: None,
            };
            let panel = cx.new(|cx| DevicePanel::new(shown, None, cx));
            this.device = Some((
                PHONE.into(),
                panel,
                std::array::from_fn(|_| Subscription::new(|| {})),
            ));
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
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            this.toggle_window(phone(), cx);
            this.toggle_window(phone(), cx);
            let second = separate(this).unwrap();
            // The user closes the first window before tern removes it.
            this.window_closed(first, cx);
            assert_eq!(separate(this), Some(second));
            // Closing the screen's own window forgets it.
            this.window_closed(second, cx);
            assert!(separate(this).is_none());
        })
    });
}
