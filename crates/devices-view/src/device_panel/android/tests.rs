//! Exercise the bitmap adapter with synthetic pixels, with no hub or codec.
use super::{DevicePanel, Problem, Update, mpsc};
use crate::device_panel::PanelDevice;
use crate::prefs::Prefs;
use gpui_kit::{
    Bounds, Entity, Modifiers, MouseButton, Pixels, TestAppContext, VisualTestContext, point, px,
    size,
};
use serde_json::{Value, json};
use tern_devices::android::Frame;
use tern_protocol::device::{DeviceKeyboard, DevicePlatform};

fn panel(cx: &mut TestAppContext) -> (Entity<DevicePanel>, &mut VisualTestContext) {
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
    let (panel, cx) = cx.add_window_view(|_, cx| {
        DevicePanel::new(
            PanelDevice {
                name: "Test".into(),
                id: "fixture".into(),
                platform: DevicePlatform::Android,
                host_id: "local".into(),
                host_kind: None,
                host_diagnostics: None,
            },
            None,
            cx,
        )
    });
    cx.simulate_resize(size(px(500.), px(640.)));
    cx.run_until_parked();
    (panel, cx)
}

fn show(
    panel: &Entity<DevicePanel>,
    input: &mpsc::Sender<Vec<u8>>,
    width: u32,
    height: u32,
    cx: &mut VisualTestContext,
) -> Bounds<Pixels> {
    let frame = Frame {
        width,
        height,
        pixels: vec![255; (4 * width * height) as usize],
    };
    panel.update(cx, |panel, cx| {
        panel.android_update(Update::Frame(frame, input.clone()), cx)
    });
    cx.run_until_parked();
    panel.read_with(cx, |panel, cx| {
        assert!(panel.rail_input(cx).input_connected);
        panel.place.bounds.get()
    })
}

fn next(rx: &mut mpsc::Receiver<Vec<u8>>) -> Value {
    rx.try_recv()
        .ok()
        .and_then(|message| serde_json::from_slice(&message).ok())
        .unwrap_or_default()
}

#[gpui_kit::test]
fn touches_follow_the_drawn_picture_as_it_turns_and_resizes(cx: &mut TestAppContext) {
    let (panel, cx) = panel(cx);
    let (input, mut rx) = mpsc::channel(32);
    for (framed, width, height, window) in [
        (false, 36, 80, 460.),
        (false, 80, 36, 320.),
        (true, 36, 80, 460.),
        (true, 80, 36, 320.),
        (true, 80, 36, 650.),
    ] {
        panel.update(cx, |_, cx| cx.global_mut::<Prefs>().device_frame = framed);
        cx.simulate_resize(size(px(window), px(620.)));
        let bounds = show(&panel, &input, width, height, cx);
        assert_eq!(bounds.size.width > bounds.size.height, width > height);
        let screen = panel.read_with(cx, |panel, _| {
            let scale = f32::from(bounds.size.width) / panel.shown.width;
            panel.shown.screen.scaled(scale)
        });
        assert_eq!(screen.x > 0., framed);
        let at = bounds.origin
            + point(
                px(screen.x + screen.width * 0.25),
                px(screen.y + screen.height * 0.75),
            );
        let outside = bounds.origin + point(bounds.size.width + px(16.), -px(10.));
        cx.simulate_click(outside, Modifiers::default());
        if framed {
            let bezel = bounds.origin + point(px(screen.x / 2.), bounds.size.height / 2.);
            cx.simulate_click(bezel, Modifiers::default());
        }
        assert!(rx.try_recv().is_err());
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(outside, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(outside, MouseButton::Left, Modifiers::default());
        let down = next(&mut rx);
        assert_eq!(down["action"], "down");
        // GPUI rounds the outer bounds to pixels, independently on each axis.
        for (axis, expected, length) in [("x", 0.25, screen.width), ("y", 0.75, screen.height)] {
            let error = (down[axis].as_f64().unwrap() - expected).abs() * f64::from(length);
            assert!(error <= 1., "{axis} missed by {error} px at {window}");
        }
        for action in ["move", "up"] {
            assert_eq!(
                next(&mut rx),
                json!({"type":"touch","action":action,"x":1.0,"y":0.0})
            );
        }
        assert!(rx.try_recv().is_err());
    }
}

#[gpui_kit::test]
fn only_the_focused_live_screen_receives_keys_and_a_disconnected_drag_stays_ended(
    cx: &mut TestAppContext,
) {
    let (panel, cx) = panel(cx);
    let (input, mut rx) = mpsc::channel(32);
    let at = show(&panel, &input, 32, 64, cx).center();
    cx.simulate_keystrokes("enter");
    assert!(rx.try_recv().is_err());
    cx.simulate_click(at, Modifiers::default());
    assert_eq!(next(&mut rx)["action"], "down");
    assert_eq!(next(&mut rx)["action"], "up");
    cx.simulate_keystrokes("a enter");
    assert_eq!(next(&mut rx), json!({"type":"text","text":"a"}));
    assert_eq!(next(&mut rx), json!({"type":"key","keycode":66}));
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
    assert_eq!(next(&mut rx)["action"], "down");
    panel.update(cx, |panel, cx| {
        panel.android_update(Update::Offline(Problem::Disconnected), cx);
        assert!(!panel.rail_input(cx).input_connected);
        assert!(panel.frame.is_some());
    });
    cx.run_until_parked();
    cx.simulate_click(at, Modifiers::default());
    cx.simulate_keystrokes("enter");
    assert!(rx.try_recv().is_err());
    let (fresh, mut now) = mpsc::channel(32);
    show(&panel, &fresh, 32, 64, cx);
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    assert!(now.try_recv().is_err());
    cx.simulate_click(at, Modifiers::default());
    assert_eq!(next(&mut now)["action"], "down");
    assert_eq!(next(&mut now)["action"], "up");
    assert!(rx.try_recv().is_err());
}

#[gpui_kit::test]
fn a_tap_or_swipe_refreshes_the_overlay_only_when_the_finger_lifts(cx: &mut TestAppContext) {
    let (panel, cx) = panel(cx);
    let (input, _messages) = mpsc::channel(32);
    let at = show(&panel, &input, 32, 64, cx).center();
    let (backend, live) = tern_backend::Backend::record_live();
    live.connect();
    let (_send, updates) = mpsc::channel(1);
    let (refresh, mut requested) = mpsc::channel(1);
    let feed = tern_devices::server::AxFeed { updates, refresh };
    panel.update(cx, |panel, cx| {
        panel.set_drawn(true, cx);
        panel.set_ax_overlay(true, cx);
        panel
            .ax_overlay
            .as_mut()
            .unwrap()
            .listen(backend.session().unwrap(), feed, cx);
    });

    cx.simulate_click(at, Modifiers::default());
    assert_eq!(requested.try_recv(), Ok(()));
    cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::default());
    for dy in [10., 20., 30.] {
        cx.simulate_mouse_move(
            at + point(px(0.), px(dy)),
            MouseButton::Left,
            Modifiers::default(),
        );
    }
    assert!(requested.try_recv().is_err());
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    assert_eq!(requested.try_recv(), Ok(()));
    cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default());
    assert!(requested.try_recv().is_err());
    cx.simulate_click(at, Modifiers::default());
    cx.simulate_click(at, Modifiers::default());
    assert_eq!(requested.try_recv(), Ok(()));
    assert!(requested.try_recv().is_err());
}
