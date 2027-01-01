//! The simulator's language follows the computer's, which each test says.

use gpui_kit::{Global, UpdateGlobal as _};

use super::*;
use crate::device_panel::simulator::language::PATIENCE;

const KOREAN: Option<&str> = Some("ko");
const ENGLISH: Option<&str> = Some("en");

/// The language this computer types in.
struct Computer(Option<&'static str>);

impl Global for Computer {}

struct Server<F>(F);

impl<F: FnMut() -> Vec<RecordedCall>> Server<F> {
    /// The languages asked for since the last look, as `<simulator> <language>`.
    fn asked(&mut self) -> (Vec<String>, Vec<RecordedCall>) {
        let mut calls = (self.0)();
        calls.retain(|call| call.input["type"] == "setKeyboardLanguage");
        let text = |value: &Value| value.as_str().unwrap().to_owned();
        let languages = calls.iter().map(|call| {
            let device = text(&call.input["deviceId"]);
            format!("{device} {}", text(&call.input["value"]))
        });
        (languages.collect(), calls)
    }

    /// The one language asked for, which must be `language`.
    fn only(&mut self, language: &str) -> RecordedCall {
        let (asked, mut calls) = self.asked();
        assert_eq!(asked, [language]);
        calls.remove(0)
    }

    fn nothing(&mut self) {
        assert!(self.asked().0.is_empty());
    }
}

fn setting_up<'a, const N: usize>(
    language: Option<&'static str>,
    cx: &'a mut TestAppContext,
) -> (
    [Simulator; N],
    Server<impl FnMut() -> Vec<RecordedCall>>,
    &'a mut VisualTestContext,
) {
    let (backend, calls) = Backend::record_calls();
    let (shown, cx) = simulators(Some(backend), DevicePlatform::Ios, cx);
    cx.update(|window, cx| {
        window.activate_window();
        cx.set_global(Computer(language));
        cx.set_global(input_language::Source(|cx| {
            cx.global::<Computer>().0.map(str::to_owned)
        }));
    });
    for simulator in &shown {
        simulator.connect(cx);
    }
    (shown, Server(calls), cx)
}

/// The computer's language changes, which the system tells each panel.
fn switch<const N: usize>(
    shown: &[Simulator; N],
    language: Option<&'static str>,
    cx: &mut VisualTestContext,
) {
    cx.update(|_, cx| Computer::set_global(cx, Computer(language)));
    for simulator in shown {
        simulator
            .panel
            .update(cx, |panel, cx| panel.computer_switched(cx));
    }
    cx.run_until_parked();
}

fn done(call: RecordedCall, cx: &mut VisualTestContext) {
    call.answer(Ok(
        json!({ "hostId": "local", "deviceId": "fixture-0", "settings": {} }),
    ));
    cx.run_until_parked();
}

#[gpui_kit::test]
fn keys_wait_for_a_new_language_and_go_in_order(cx: &mut TestAppContext) {
    let (shown, mut server, cx) = setting_up::<1>(ENGLISH, cx);
    let [simulator] = &shown;
    simulator.click(cx);
    done(server.only("fixture-0 en"), cx);
    assert_eq!(typing("a", simulator, cx), "+4 -4");
    server.nothing();

    switch(&shown, KOREAN, cx);
    let korean = server.only("fixture-0 ko");
    for name in ["g", "shift-k", "s"] {
        assert_eq!(typing(name, simulator, cx), "", "{name}");
    }
    done(korean, cx);
    assert_eq!(simulator.typed(), "+10 -10 +225 +14 -14 -225 +22 -22");
    // From then on they go at once.
    assert_eq!(typing("a", simulator, cx), "+4 -4");
    server.nothing();
}

#[gpui_kit::test]
fn a_press_in_the_same_language_holds_nothing_up(cx: &mut TestAppContext) {
    let (shown, mut server, cx) = setting_up::<2>(KOREAN, cx);
    let [first, second] = &shown;
    first.click(cx);
    done(server.only("fixture-0 ko"), cx);
    // Pressed again with the focus, it asks nothing.
    first.click(cx);
    server.nothing();
    second.click(cx);
    done(server.only("fixture-1 ko"), cx);
    // Back from elsewhere, it has the server look whether the user switched in
    // iOS, and the keys go on meanwhile.
    first.click(cx);
    let look = server.only("fixture-0 ko");
    assert_eq!(typing("a", first, cx), "+4 -4");
    done(look, cx);
    assert_eq!(first.typed(), "");
}

#[gpui_kit::test]
fn only_the_last_of_several_switches_is_set(cx: &mut TestAppContext) {
    let (shown, mut server, cx) = setting_up::<1>(ENGLISH, cx);
    let [simulator] = &shown;
    simulator.click(cx);
    done(server.only("fixture-0 en"), cx);
    switch(&shown, KOREAN, cx);
    let korean = server.only("fixture-0 ko");
    for language in [ENGLISH, KOREAN, Some("ja"), ENGLISH] {
        switch(&shown, language, cx);
    }
    // One at a time, so the answer that comes late is never of an older one.
    server.nothing();
    assert_eq!(typing("h", simulator, cx), "");
    done(korean, cx);
    assert_eq!(simulator.typed(), "");
    done(server.only("fixture-0 en"), cx);
    assert_eq!(simulator.typed(), "+11 -11");
    server.nothing();
}

#[gpui_kit::test]
fn keys_typed_around_a_switch_come_out_in_the_language_of_each(cx: &mut TestAppContext) {
    let (shown, mut server, cx) = setting_up::<1>(KOREAN, cx);
    let [simulator] = &shown;
    simulator.click(cx);
    let korean = server.only("fixture-0 ko");
    press("g", false, cx);
    switch(&shown, ENGLISH, cx);
    press("h", false, cx);
    done(korean, cx);
    assert_eq!(simulator.typed(), "+10 -10");
    done(server.only("fixture-0 en"), cx);
    assert_eq!(simulator.typed(), "+11 -11");
}

/// A press that went ahead would send the keys to another field.
#[gpui_kit::test]
fn presses_and_pastes_stay_behind_the_keys_that_wait(cx: &mut TestAppContext) {
    let (shown, mut server, cx) = setting_up::<1>(KOREAN, cx);
    let [simulator] = &shown;
    simulator.click(cx);
    let touches = |simulator: &Simulator| {
        let sent = simulator.sent.take();
        sent.iter().map(|message| message[0]).collect::<Vec<_>>()
    };
    // The press that gives the focus goes at once.
    assert_eq!(touches(simulator), [3, 3]);
    press("g", false, cx);
    simulator.click(cx);
    cx.write_to_clipboard(ClipboardItem::new_string("둘".into()));
    press(
        if PRIMARY_IS_CONTROL {
            "ctrl-v"
        } else {
            "cmd-v"
        },
        false,
        cx,
    );
    assert!(touches(simulator).is_empty());
    done(server.only("fixture-0 ko"), cx);
    assert_eq!(touches(simulator), [6, 6, 3, 3, 18]);
}

#[gpui_kit::test]
fn a_language_that_cannot_be_set_leaves_typing_as_it_was(cx: &mut TestAppContext) {
    let (shown, mut server, cx) = setting_up::<2>(KOREAN, cx);
    let [simulator, other] = &shown;
    let error = |cx: &mut VisualTestContext| {
        let panel = &simulator.panel;
        panel.read_with(cx, |panel, _| panel.settings_error.clone())
    };
    simulator.click(cx);
    press("g", false, cx);
    let korean = server.only("fixture-0 ko");
    cx.run_until_parked();
    let before = error(cx);
    // As a server from before this answers.
    korean.answer(Err(failed()));
    cx.run_until_parked();
    assert_eq!(simulator.typed(), "+10 -10");
    assert_eq!(typing("a", simulator, cx), "+4 -4");
    server.nothing();
    assert_eq!(error(cx), before);
    // The next focus tries again.
    other.click(cx);
    done(server.only("fixture-1 ko"), cx);
    simulator.click(cx);
    server.only("fixture-0 ko");
}

#[gpui_kit::test]
fn keys_go_after_a_while_without_an_answer(cx: &mut TestAppContext) {
    let (shown, mut server, cx) = setting_up::<1>(KOREAN, cx);
    let [simulator] = &shown;
    simulator.click(cx);
    let korean = server.only("fixture-0 ko");
    press("g", false, cx);
    press("k", false, cx);
    cx.executor()
        .advance_clock(PATIENCE - std::time::Duration::from_millis(1));
    assert_eq!(simulator.typed(), "");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(1));
    cx.run_until_parked();
    assert_eq!(simulator.typed(), "+10 -10 +14 -14");
    // The next ones do not wait for the same answer, and it repeats none.
    assert_eq!(typing("s", simulator, cx), "+22 -22");
    done(korean, cx);
    assert_eq!(simulator.typed(), "");
    server.nothing();
}

#[gpui_kit::test]
fn only_the_simulator_with_the_focus_is_told(cx: &mut TestAppContext) {
    let (shown, mut server, cx) = setting_up::<2>(ENGLISH, cx);
    let [first, second] = &shown;
    switch(&shown, KOREAN, cx);
    server.nothing();
    second.click(cx);
    done(server.only("fixture-1 ko"), cx);
    switch(&shown, ENGLISH, cx);
    done(server.only("fixture-1 en"), cx);
    first.click(cx);
    done(server.only("fixture-0 en"), cx);
}

/// A switch made while another app was in front, which the system does not tell
/// tern of.
#[gpui_kit::test]
fn a_key_notices_a_switch_nobody_told_of(cx: &mut TestAppContext) {
    let (shown, mut server, cx) = setting_up::<1>(ENGLISH, cx);
    let [simulator] = &shown;
    simulator.click(cx);
    done(server.only("fixture-0 en"), cx);
    cx.update(|_, cx| Computer::set_global(cx, Computer(KOREAN)));
    assert_eq!(typing("g", simulator, cx), "");
    done(server.only("fixture-0 ko"), cx);
    assert_eq!(simulator.typed(), "+10 -10");
}

#[gpui_kit::test]
fn a_simulator_that_turned_off_or_restarted_is_told_again(cx: &mut TestAppContext) {
    let (shown, mut server, cx) = setting_up::<1>(KOREAN, cx);
    let [simulator] = &shown;
    simulator.click(cx);
    press("g", false, cx);
    let before = server.only("fixture-0 ko");
    // What waited for the one that is gone goes with it.
    simulator.restart(cx);
    done(before, cx);
    assert_eq!(simulator.typed(), "");
    assert_eq!(typing("a", simulator, cx), "");
    done(server.only("fixture-0 ko"), cx);
    assert_eq!(simulator.typed(), "+4 -4");

    turn_off(cx);
    assert_eq!(typing("a", simulator, cx), "");
    done(server.only("fixture-0 ko"), cx);
    assert_eq!(simulator.typed(), "+4 -4");
}

#[gpui_kit::test]
fn keys_go_as_before_where_no_language_can_be_read_or_set(cx: &mut TestAppContext) {
    // A computer that does not tell its language.
    let (shown, mut server, cx) = setting_up::<1>(None, cx);
    let [simulator] = &shown;
    simulator.click(cx);
    assert_eq!(typing("a", simulator, cx), "+4 -4");
    // A device Expo's cloud lends, where tern runs no commands.
    simulator.panel.update(cx, |panel, _| {
        panel.host_kind = Some(HostKind::Eas);
    });
    switch(&shown, KOREAN, cx);
    assert_eq!(typing("a", simulator, cx), "+4 -4");
    server.nothing();
}
