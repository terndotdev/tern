//! A simulator's panel on a server that answers as each test says, with what
//! the panel sends the simulator read back.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::component::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, ClipboardItem, Context, Entity, IntoElement, KeyBinding, KeyDownEvent,
    Keystroke, Modifiers, ModifiersChangedEvent, ParentElement as _, Render, Styled as _,
    TestAppContext, VisualTestContext, Window, actions, div, px, size,
};
use serde_json::{Value, json};
use tern_backend::{Backend, RecordedCall};
use tern_devices::device::ScreenConfig;
use tern_protocol::device::{
    DeviceAction, DeviceKeyboard, DevicePlatform, DeviceSummary, HostKind,
};

use super::{DevicePanel, PRIMARY_IS_CONTROL, device_server};
use crate::device_panel::{DeviceInput, PanelDevice};
use crate::input_language;
use crate::place::Place;
use crate::prefs::Prefs;

actions!(simulator_tests, [Shortcut]);

mod language;

type Sent = Rc<RefCell<Vec<Vec<u8>>>>;

/// Simulators beside each other: the first in the panel, the others as the
/// card and the separate window draw them.
struct Devices(Vec<(Entity<DevicePanel>, Place)>);

impl Render for Devices {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut shown = Vec::new();
        for (at, (panel, place)) in self.0.iter().enumerate() {
            let slot = div().w(px(400.)).h_full();
            shown.push(match at {
                0 => slot.child(panel.clone()),
                _ => slot.child(
                    panel.update(cx, |panel, cx| panel.screen(place, 0., at == 1, window, cx)),
                ),
            });
        }
        div().flex().size_full().children(shown)
    }
}

fn screen() -> ScreenConfig {
    ScreenConfig {
        width: 400.,
        height: 800.,
        ..ScreenConfig::default()
    }
}

struct Simulator {
    panel: Entity<DevicePanel>,
    place: Place,
    sent: Sent,
}

impl Simulator {
    /// What went to the simulator since the last look, without the touches: a
    /// key pressed (`+`) or released (`-`) by its usage, or text pasted.
    fn typed(&self) -> String {
        let sent = std::mem::take(&mut *self.sent.borrow_mut());
        let read = sent.iter().filter_map(|message| {
            let (tag, json) = message.split_first()?;
            let message: Value = serde_json::from_slice(json).ok()?;
            match tag {
                3 => None,
                6 if message["type"] == "down" => Some(format!("+{}", message["usage"])),
                6 => Some(format!("-{}", message["usage"])),
                18 => Some(format!("paste {}", message["text"])),
                tag => Some(format!("{tag} {message}")),
            }
        });
        read.collect::<Vec<_>>().join(" ")
    }

    /// The helper socket reports the simulator's screen.
    fn connect(&self, cx: &mut VisualTestContext) {
        self.report(|_| {}, cx);
    }

    fn report(&self, change: impl FnOnce(&mut ScreenConfig), cx: &mut VisualTestContext) {
        let mut screen = screen();
        change(&mut screen);
        self.panel
            .update(cx, |panel, cx| panel.set_screen(screen, cx));
        cx.run_until_parked();
    }

    /// Its screen shows, and its stream connects.
    fn show(&self, cx: &mut VisualTestContext) {
        self.panel.update(cx, |panel, cx| panel.set_drawn(true, cx));
        self.connect(cx);
    }

    /// It turns off and on again while the panel shows it.
    fn restart(&self, cx: &mut VisualTestContext) {
        self.panel.update(cx, |panel, cx| {
            panel.set_waiting(true, cx);
            panel.set_waiting(false, cx);
        });
        self.connect(cx);
    }

    /// Clicks the middle of its screen.
    fn click(&self, cx: &mut VisualTestContext) {
        cx.simulate_click(self.place.bounds.get().center(), Modifiers::default());
    }
}

fn device(at: usize, platform: DevicePlatform) -> PanelDevice {
    PanelDevice {
        name: "iPhone".into(),
        id: format!("fixture-{at}"),
        platform,
        host_id: "local".into(),
        host_kind: Some(HostKind::Local),
        host_diagnostics: None,
    }
}

fn simulators<const N: usize>(
    backend: Option<Backend>,
    platform: DevicePlatform,
    cx: &mut TestAppContext,
) -> ([Simulator; N], &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        super::init(cx);
        // The language of the computer the test runs on does not matter.
        cx.set_global(input_language::Source(|_| None));
        cx.set_global(Prefs {
            device_frame: false,
            simulator_keyboard: DeviceKeyboard::Hardware,
            xcode_path: None,
            save_device_frame: |_, _| {},
            save_simulator_keyboard: |_, _| {},
            save_xcode_path: |_, _| {},
        });
    });
    let simulators: [Simulator; N] = std::array::from_fn(|at| {
        let sent = Sent::default();
        let panel = cx.new(|cx| DevicePanel::new(device(at, platform), backend.clone(), cx));
        let record = sent.clone();
        cx.update(|cx| {
            cx.subscribe(&panel, move |_, DeviceInput(message), _| {
                record.borrow_mut().push(message.clone());
            })
            .detach();
        });
        let place = match at {
            0 => cx.read(|cx| panel.read(cx).place.clone()),
            _ => Place::default(),
        };
        Simulator { panel, place, sent }
    });
    let panels = simulators
        .each_ref()
        .map(|shown| (shown.panel.clone(), shown.place.clone()));
    let (_, cx) = cx.add_window_view(|window, cx| {
        let devices = cx.new(|_| Devices(panels.into()));
        Root::new(devices, window, cx)
    });
    cx.simulate_resize(size(px(400. * N as f32), px(700.)));
    cx.run_until_parked();
    (simulators, cx)
}

fn connected(cx: &mut TestAppContext) -> (Simulator, &mut VisualTestContext) {
    let ([simulator], cx) = simulators(None, DevicePlatform::Ios, cx);
    simulator.connect(cx);
    (simulator, cx)
}

/// Presses a key, or repeats one held down.
fn press(name: &str, is_held: bool, cx: &mut VisualTestContext) {
    let os = cx.update(|_, cx| cx.platform_info().os);
    cx.simulate_event(KeyDownEvent {
        keystroke: Keystroke::parse_with_os(name, os).unwrap(),
        is_held,
        prefer_character_input: false,
    });
}

fn typing(name: &str, simulator: &Simulator, cx: &mut VisualTestContext) -> String {
    press(name, false, cx);
    simulator.typed()
}

#[gpui_kit::test]
fn keys_type_into_the_simulator_once_its_screen_was_pressed(cx: &mut TestAppContext) {
    let (simulator, cx) = connected(cx);
    assert_eq!(typing("a", &simulator, cx), "");
    simulator.click(cx);
    for (name, sent) in [
        ("a", "+4 -4"),
        ("shift-a", "+225 +4 -4 -225"),
        ("enter", "+40 -40"),
        ("backspace", "+42 -42"),
        ("left", "+80 -80"),
        ("escape", "+41 -41"),
    ] {
        assert_eq!(typing(name, &simulator, cx), sent, "{name}");
    }
    // Held down, it is pressed again as often as the computer says.
    press("backspace", true, cx);
    press("backspace", true, cx);
    assert_eq!(simulator.typed(), "+42 -42 +42 -42");
}

#[gpui_kit::test]
fn tab_types_a_tab_and_leaves_the_focus_where_it_is(cx: &mut TestAppContext) {
    let (simulator, cx) = connected(cx);
    simulator.click(cx);
    assert_eq!(typing("tab", &simulator, cx), "+43 -43");
    assert_eq!(typing("shift-tab", &simulator, cx), "+225 +43 -43 -225");
    assert_eq!(typing("a", &simulator, cx), "+4 -4");
}

#[gpui_kit::test]
fn caps_lock_types_capitals_and_leaves_other_keys(cx: &mut TestAppContext) {
    let (simulator, cx) = connected(cx);
    simulator.click(cx);
    cx.simulate_event(ModifiersChangedEvent {
        modifiers: Modifiers::default(),
        capslock: gpui_kit::Capslock { on: true },
    });
    for (name, sent) in [
        ("a", "+225 +4 -4 -225"),
        ("shift-a", "+4 -4"),
        ("1", "+30 -30"),
    ] {
        assert_eq!(typing(name, &simulator, cx), sent, "{name}");
    }
}

#[gpui_kit::test]
fn the_shortcuts_of_tern_and_the_system_are_not_typed(cx: &mut TestAppContext) {
    let (simulator, cx) = connected(cx);
    let [bound, unbound] = if PRIMARY_IS_CONTROL {
        ["ctrl-k", "ctrl-j"]
    } else {
        ["cmd-k", "cmd-j"]
    };
    cx.update(|_, cx| {
        let ran = |_: &Shortcut, _: &mut gpui_kit::App| {};
        cx.on_action(ran);
        cx.bind_keys([
            KeyBinding::new(bound, Shortcut, None),
            KeyBinding::new("alt-b", Shortcut, None),
        ]);
    });
    simulator.click(cx);
    for name in [bound, "alt-b", unbound] {
        assert_eq!(typing(name, &simulator, cx), "", "{name}");
    }
    // One nobody bound that iOS knows.
    if !PRIMARY_IS_CONTROL {
        assert_eq!(typing("ctrl-space", &simulator, cx), "+224 +44 -44 -224");
    }
}

#[gpui_kit::test]
fn keys_go_only_to_the_simulator_pressed_last_wherever_it_shows(cx: &mut TestAppContext) {
    let (shown, cx) = simulators::<3>(None, DevicePlatform::Ios, cx);
    for simulator in &shown {
        simulator.connect(cx);
    }
    for (at, pressed) in shown.iter().enumerate() {
        pressed.click(cx);
        press("a", false, cx);
        for (other, simulator) in shown.iter().enumerate() {
            let sent = if other == at { "+4 -4" } else { "" };
            assert_eq!(simulator.typed(), sent, "{other} with {at} pressed");
        }
    }
}

/// macOS's Korean layout, whose keys GPUI names by the Latin letter on them,
/// with the Hangul beside it.
#[gpui_kit::test]
fn a_key_is_pressed_by_its_letter_while_the_computer_types_hangul(cx: &mut TestAppContext) {
    let (simulator, cx) = connected(cx);
    simulator.click(cx);
    for (name, types, sent) in [
        ("a", "ㅁ", "+4 -4"),
        ("shift-r", "ㄲ", "+225 +21 -21 -225"),
        ("`", "₩", "+53 -53"),
    ] {
        let mut keystroke = Keystroke::parse(name).unwrap();
        keystroke.key_char = Some(types.into());
        cx.simulate_event(KeyDownEvent {
            keystroke,
            is_held: false,
            prefer_character_input: false,
        });
        assert_eq!(simulator.typed(), sent, "{name}");
    }
}

#[gpui_kit::test]
fn a_simulator_that_takes_no_input_gets_no_keys(cx: &mut TestAppContext) {
    let (simulator, cx) = connected(cx);
    simulator.click(cx);
    simulator.report(|screen| screen.input_unavailable = true, cx);
    assert_eq!(typing("a", &simulator, cx), "");
    simulator.report(|screen| screen.keyboard_unavailable = true, cx);
    simulator.click(cx);
    assert_eq!(typing("a", &simulator, cx), "");
}

#[gpui_kit::test]
fn an_emulator_gets_no_keys_of_a_simulator(cx: &mut TestAppContext) {
    let ([emulator], cx) = simulators(None, DevicePlatform::Android, cx);
    emulator.connect(cx);
    emulator.click(cx);
    assert_eq!(typing("a", &emulator, cx), "");
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let keyboard = |window: &Window| window.try_find("device-keyboard").is_some();
    assert!(!cx.update(|window, _| keyboard(window)));
}

#[gpui_kit::test]
fn a_paste_sends_the_text_whole(cx: &mut TestAppContext) {
    let (simulator, cx) = connected(cx);
    let paste = if PRIMARY_IS_CONTROL {
        "ctrl-v"
    } else {
        "cmd-v"
    };
    cx.write_to_clipboard(ClipboardItem::new_string("한글\n🦀".into()));
    simulator.click(cx);
    assert_eq!(typing(paste, &simulator, cx), r#"paste "한글\n🦀""#);
    cx.write_to_clipboard(ClipboardItem::new_string(String::new()));
    assert_eq!(typing(paste, &simulator, cx), "");
}

/// The settings a server answers, with the keyboard in use when it knows.
fn settings(keyboard: Option<&str>) -> Value {
    let mut settings = json!({ "appearance": "light", "textSize": "default" });
    if let Some(keyboard) = keyboard {
        settings["keyboard"] = json!(keyboard);
    }
    json!({ "hostId": "local", "deviceId": "fixture-0", "settings": settings })
}

/// The one call the panel made, which must be `method`.
fn only(calls: &mut impl FnMut() -> Vec<RecordedCall>, method: &str) -> RecordedCall {
    let mut calls = calls();
    assert_eq!(calls.len(), 1);
    let call = calls.remove(0);
    assert_eq!(call.method, method);
    call
}

fn answer(call: RecordedCall, keyboard: Option<&str>, cx: &mut VisualTestContext) {
    call.answer(Ok(settings(keyboard)));
    cx.run_until_parked();
}

fn enabled(simulator: &Simulator, cx: &mut VisualTestContext) -> bool {
    simulator.panel.read_with(cx, |panel, cx| {
        let rail = panel.rail_input(cx).rail();
        rail.keyboard.is_some_and(|keyboard| keyboard.enabled)
    })
}

/// Whether each of the open menu's two choices is checked.
fn checked(cx: &mut VisualTestContext) -> [bool; 2] {
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.update(|window, _| {
        let menu = window.within("popup-menu");
        [0usize, 1].map(|item| menu.find(item).checked() == Some(true))
    })
}

#[gpui_kit::test]
fn a_simulator_nobody_chose_a_keyboard_for_is_held_to_the_hardware_one(cx: &mut TestAppContext) {
    let (backend, mut calls) = Backend::record_calls();
    let ([simulator], cx) = simulators(Some(backend), DevicePlatform::Ios, cx);
    // Read as its tab opens, and left alone until its screen shows.
    answer(only(&mut calls, "device.detail"), Some("hardware"), cx);
    assert!(calls().is_empty());
    let draw = |drawn, cx: &mut VisualTestContext| {
        simulator
            .panel
            .update(cx, |panel, cx| panel.set_drawn(drawn, cx));
    };
    draw(true, cx);
    // Only a Mac has a stream to wait for, which would undo what was set before.
    let read = only(&mut calls, "device.detail");
    if device_server::IOS_LIVE_VIEW_AVAILABLE {
        answer(read, Some("hardware"), cx);
        assert!(calls().is_empty());
        assert!(!enabled(&simulator, cx));
        simulator.connect(cx);
        answer(only(&mut calls, "device.detail"), Some("hardware"), cx);
    } else {
        simulator.connect(cx);
        answer(read, Some("hardware"), cx);
    }
    let set = only(&mut calls, "device.action");
    assert_eq!(set.input["type"], "setKeyboard");
    assert_eq!(set.input["value"], "hardware");
    // The button waits for it.
    assert!(!enabled(&simulator, cx));
    answer(set, Some("hardware"), cx);
    assert!(enabled(&simulator, cx));
    // Once is enough while it stays open.
    draw(false, cx);
    draw(true, cx);
    answer(only(&mut calls, "device.detail"), Some("hardware"), cx);
    assert!(calls().is_empty());
}

#[gpui_kit::test]
fn the_choice_made_in_the_simulator_stays_when_its_tab_opens(cx: &mut TestAppContext) {
    let (backend, mut calls) = Backend::record_calls();
    let ([simulator], cx) = simulators(Some(backend), DevicePlatform::Ios, cx);
    simulator.show(cx);
    answer(only(&mut calls, "device.detail"), Some("software"), cx);
    assert!(calls().is_empty());
    assert!(enabled(&simulator, cx));
    // A simulator that restarted forgot it.
    simulator.restart(cx);
    answer(only(&mut calls, "device.detail"), Some("hardware"), cx);
    assert_eq!(only(&mut calls, "device.action").input["value"], "hardware");
}

/// Opens the first simulator's tab in a panel of its own, on a server that says
/// "hardware", and gives the keyboard the panel sets there.
fn keyboard_set_on_opening(
    backend: &Backend,
    calls: &mut impl FnMut() -> Vec<RecordedCall>,
    cx: &mut VisualTestContext,
) -> (Entity<DevicePanel>, String) {
    let panel =
        cx.new(|cx| DevicePanel::new(device(0, DevicePlatform::Ios), Some(backend.clone()), cx));
    panel.update(cx, |panel, cx| {
        panel.set_drawn(true, cx);
        panel.set_screen(screen(), cx);
    });
    answer(only(calls, "device.detail"), Some("hardware"), cx);
    let set = only(calls, "device.action");
    let keyboard = set.input["value"].as_str().unwrap().to_owned();
    answer(set, Some(&keyboard), cx);
    (panel, keyboard)
}

fn default_keyboard(keyboard: DeviceKeyboard, cx: &mut VisualTestContext) {
    cx.update(|_, cx| cx.global_mut::<Prefs>().simulator_keyboard = keyboard);
}

/// The server lists the first simulator as off.
fn turn_off(cx: &mut VisualTestContext) {
    let off: DeviceSummary = serde_json::from_value(json!({
        "hostId": "local", "id": "fixture-0", "platform": "ios", "name": "iPhone", "booted": false
    }))
    .unwrap();
    cx.update(|_, cx| super::forget_turned_off(&[off], cx));
}

#[gpui_kit::test]
fn a_simulator_nobody_chose_for_gets_the_default_keyboard(cx: &mut TestAppContext) {
    let (backend, mut calls) = Backend::record_calls();
    let ([], cx) = simulators(None, DevicePlatform::Ios, cx);
    for (default, set) in [
        (DeviceKeyboard::Software, "software"),
        (DeviceKeyboard::Hardware, "hardware"),
    ] {
        default_keyboard(default, cx);
        let (panel, keyboard) = keyboard_set_on_opening(&backend, &mut calls, cx);
        assert_eq!(keyboard, set);
        // What the menu checks.
        let shown = panel.read_with(cx, |panel, _| panel.keyboard_in_use());
        assert_eq!(shown, Some(default));
        // It applies again once the simulator was off.
        turn_off(cx);
    }
}

#[gpui_kit::test]
fn the_keyboard_picked_in_the_menu_outlives_the_tab_but_not_the_simulator(cx: &mut TestAppContext) {
    let (backend, mut calls) = Backend::record_calls();
    let ([simulator], cx) = simulators(Some(backend.clone()), DevicePlatform::Ios, cx);
    default_keyboard(DeviceKeyboard::Software, cx);
    simulator.show(cx);
    answer(only(&mut calls, "device.detail"), Some("hardware"), cx);
    let set = only(&mut calls, "device.action");
    assert_eq!(set.input["value"], "software");
    answer(set, Some("software"), cx);
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.update(|window, cx| window.click("device-keyboard", cx));
    cx.run_until_parked();
    answer(only(&mut calls, "device.detail"), Some("software"), cx);
    cx.simulate_keystrokes("down enter");
    let set = only(&mut calls, "device.action");
    assert_eq!(set.input["value"], "hardware");
    answer(set, Some("hardware"), cx);

    let (_, keyboard) = keyboard_set_on_opening(&backend, &mut calls, cx);
    assert_eq!(keyboard, "hardware");
    turn_off(cx);
    let (_, keyboard) = keyboard_set_on_opening(&backend, &mut calls, cx);
    assert_eq!(keyboard, "software");
}

#[gpui_kit::test]
fn a_new_default_leaves_an_open_simulator_alone(cx: &mut TestAppContext) {
    let (backend, mut calls) = Backend::record_calls();
    let ([], cx) = simulators(None, DevicePlatform::Ios, cx);
    let (panel, _) = keyboard_set_on_opening(&backend, &mut calls, cx);
    default_keyboard(DeviceKeyboard::Software, cx);
    cx.run_until_parked();
    assert!(calls().is_empty());
    panel.update(cx, |panel, cx| panel.read_settings(cx));
    answer(only(&mut calls, "device.detail"), Some("hardware"), cx);
    assert!(calls().is_empty());
    let (_, keyboard) = keyboard_set_on_opening(&backend, &mut calls, cx);
    assert_eq!(keyboard, "hardware");
}

fn failed() -> tern_core::RpcError {
    tern_core::RpcError::Failed(json!({
        "_tag": "DeviceOperationError", "operation": "keyboard", "reason": "command_failed"
    }))
}

#[gpui_kit::test]
fn a_keyboard_that_cannot_be_set_says_so_and_can_be_picked(cx: &mut TestAppContext) {
    let (backend, mut calls) = Backend::record_calls();
    let ([simulator], cx) = simulators(Some(backend), DevicePlatform::Ios, cx);
    simulator.show(cx);
    answer(only(&mut calls, "device.detail"), Some("hardware"), cx);
    only(&mut calls, "device.action").answer(Err(failed()));
    cx.run_until_parked();
    let says_so = |cx: &mut VisualTestContext| {
        let panel = &simulator.panel;
        panel.read_with(cx, |panel, _| panel.settings_error.is_some())
    };
    assert!(says_so(cx));
    assert!(enabled(&simulator, cx));
    // Reading the settings again, as the menu does, does not put it away.
    simulator
        .panel
        .update(cx, |panel, cx| panel.read_settings(cx));
    answer(only(&mut calls, "device.detail"), Some("hardware"), cx);
    assert!(says_so(cx));
}

#[gpui_kit::test]
fn a_restarted_simulator_is_not_held_to_what_was_read_before(cx: &mut TestAppContext) {
    let (backend, mut calls) = Backend::record_calls();
    let ([simulator], cx) = simulators(Some(backend), DevicePlatform::Ios, cx);
    simulator.show(cx);
    answer(only(&mut calls, "device.detail"), Some("software"), cx);
    // It restarts while its settings are read again.
    simulator
        .panel
        .update(cx, |panel, cx| panel.read_settings(cx));
    simulator.restart(cx);
    let mut reads = calls();
    assert_eq!(reads.len(), 2);
    let after = reads.remove(1);
    answer(reads.remove(0), Some("software"), cx);
    assert!(!enabled(&simulator, cx));
    // The first read after it fails, and the next one works.
    after.answer(Err(failed()));
    cx.run_until_parked();
    assert!(!enabled(&simulator, cx));
    simulator
        .panel
        .update(cx, |panel, cx| panel.dismiss_settings_error(cx));
    answer(only(&mut calls, "device.detail"), Some("hardware"), cx);
    assert_eq!(only(&mut calls, "device.action").input["value"], "hardware");
}

#[gpui_kit::test]
fn the_menu_sets_the_keyboard_and_checks_the_one_in_use(cx: &mut TestAppContext) {
    let (backend, mut calls) = Backend::record_calls();
    let ([simulator], cx) = simulators(Some(backend), DevicePlatform::Ios, cx);
    simulator.show(cx);
    answer(only(&mut calls, "device.detail"), Some("software"), cx);
    let open = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| window.click("device-keyboard", cx));
        cx.run_until_parked();
    };
    open(cx);
    assert_eq!(checked(cx), [false, true]);
    // An agent switched it since: the open menu reads it again and follows.
    answer(only(&mut calls, "device.detail"), Some("hardware"), cx);
    assert_eq!(checked(cx), [true, false]);
    cx.simulate_keystrokes("down down enter");
    let set = only(&mut calls, "device.action");
    assert_eq!(set.input["type"], "setKeyboard");
    assert_eq!(set.input["value"], "software");
    assert!(!enabled(&simulator, cx));
    answer(set, Some("software"), cx);
    open(cx);
    assert_eq!(checked(cx), [false, true]);
}

#[gpui_kit::test]
fn a_read_from_before_a_change_does_not_undo_it(cx: &mut TestAppContext) {
    let (backend, mut calls) = Backend::record_calls();
    let ([simulator], cx) = simulators(Some(backend), DevicePlatform::Ios, cx);
    simulator.show(cx);
    answer(only(&mut calls, "device.detail"), Some("software"), cx);
    simulator.panel.update(cx, |panel, cx| {
        panel.set_drawn(false, cx);
        panel.set_drawn(true, cx);
    });
    let read = only(&mut calls, "device.detail");
    simulator.panel.update(cx, |panel, cx| {
        let value = DeviceKeyboard::Hardware;
        panel.act(DeviceAction::SetKeyboard { value }, cx);
    });
    answer(only(&mut calls, "device.action"), Some("hardware"), cx);
    answer(read, Some("software"), cx);
    let shown = simulator
        .panel
        .read_with(cx, |panel, _| panel.keyboard_in_use());
    assert_eq!(shown, Some(DeviceKeyboard::Hardware));
}
