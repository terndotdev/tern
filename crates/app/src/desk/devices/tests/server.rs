//! What the server is asked of the devices, and what stays of them as the window goes to
//! another thread or server and as the connection is lost.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::EntityId;
use serde_json::json;
use tern_backend::{Backend, RecordedCall};
use tern_devices_view::device_setup::SetupDone;
use tern_protocol::device::DEVICE_CLOSE;

use super::*;
use crate::state::Link;

const OTHER: &str = "wss://other.invalid";

fn key(origin: &str) -> ServerKey {
    ServerKey(origin.into())
}

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

/// What draws the device `name`, while something shows it.
fn entity(
    workspace: &Entity<Workspace>,
    name: &str,
    cx: &mut VisualTestContext,
) -> Option<EntityId> {
    workspace.read_with(cx, |this, _| {
        this.device_panel(&device(name)).map(Entity::entity_id)
    })
}

/// Has the calls to the server on screen come to the test.
fn listen(
    workspace: &Entity<Workspace>,
    cx: &mut VisualTestContext,
) -> impl FnMut() -> Vec<RecordedCall> + use<> {
    let (backend, mut calls) = Backend::record_calls();
    workspace.update(cx, |this, _| this.answer_by(backend));
    move || {
        let mut calls = calls();
        calls.retain(|call| call.method == DEVICE_CLOSE);
        calls
    }
}

#[test]
fn a_device_two_threads_have_open_goes_on_from_one_to_the_other() {
    run("server::same_device_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn same_device_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    set_auto_float(false, cx);
    workspace.update(cx, |this, cx| {
        this.change_shell(|shell| shell.threads.push(thread("c")), cx);
    });
    let open = [("a", "phone"), ("b", "phone"), ("b", "tablet")];
    select(&workspace, "a", cx);
    tell_devices(&workspace, devices(&open, &[]), cx);
    let phone = entity(&workspace, "phone", cx);
    assert!(phone.is_some());

    // Each in an update of its own.
    select(&workspace, "b", cx);
    assert_eq!(entity(&workspace, "phone", cx), phone);
    assert!(entity(&workspace, "tablet", cx).is_some());
    // And within one, also over and back.
    workspace.update(cx, |this, cx| {
        for thread in ["a", "b", "a"] {
            this.select(Some(id(thread)), cx);
        }
    });
    draw(cx);
    assert_eq!(entity(&workspace, "phone", cx), phone);
    assert_eq!(entity(&workspace, "tablet", cx), None);

    // Its picture starts over once a thread without it was there.
    select(&workspace, "c", cx);
    assert_eq!(entity(&workspace, "phone", cx), None);
    select(&workspace, "a", cx);
    let again = entity(&workspace, "phone", cx);
    assert!(again.is_some() && again != phone);
}

#[test]
fn the_devices_stay_while_the_connection_is_lost() {
    run("server::lost_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn lost_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    set_auto_float(false, cx);
    select(&workspace, "a", cx);
    let here = devices(&[("a", "phone")], &[]);
    tell_devices(&workspace, here.clone(), cx);
    let before = (places(&workspace, cx), entity(&workspace, "phone", cx));
    for link in [
        Link::Disconnected("gone".into()),
        Link::Connecting,
        Link::Connected,
    ] {
        workspace.update(cx, |this, cx| this.set_link(&key(SERVER), link, cx));
        let now = (places(&workspace, cx), entity(&workspace, "phone", cx));
        assert_eq!(now, before);
    }
    tell_devices(&workspace, here, cx);
    let now = (places(&workspace, cx), entity(&workspace, "phone", cx));
    assert_eq!(now, before);
}

#[test]
fn a_server_that_said_nothing_yet_of_its_devices_is_not_one_without_any() {
    run("server::unsaid_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn unsaid_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    select(&workspace, "a", cx);
    let toggle = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext| {
        cx.update(|window, cx| workspace.update(cx, |this, cx| this.toggle_devices(window, cx)));
        draw(cx);
        let tabs = places(workspace, cx).tabs;
        (tabs, cx.update(|window, cx| window.has_active_dialog(cx)))
    };
    // Whether it has to be set up is not known, so the list shows, which waits for it.
    assert_eq!(toggle(&workspace, cx), (vec![LIST], false));
    assert_eq!(toggle(&workspace, cx), (Vec::new(), false));
    tell_devices(&workspace, DeviceServiceState::default(), cx);
    assert_eq!(toggle(&workspace, cx), (Vec::new(), true));
}

#[test]
fn only_a_device_the_user_opened_closes_on_the_server_with_its_tab() {
    run("server::close_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn close_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    set_auto_float(false, cx);
    let mut calls = listen(&workspace, cx);
    select(&workspace, "a", cx);
    let both = devices(&[("a", "phone"), ("a", "tablet")], &[]);
    tell_devices(&workspace, both, cx);
    workspace.update(cx, |this, cx| {
        this.user_opens("a", "phone", cx);
        for name in ["phone", "tablet"] {
            this.close_panel_tab(&device(name).tab(), cx);
        }
    });
    let sent: Vec<_> = calls().into_iter().map(|call| call.input).collect();
    let phone = json!({ "threadId": "a", "hostId": "local", "deviceId": "phone" });
    assert_eq!(sent, [phone]);
    assert_eq!(places(&workspace, cx).tabs, []);

    // One that is off already has nothing to close.
    tell_devices(&workspace, devices(&[("a", "tablet")], &["phone"]), cx);
    workspace.update(cx, |this, cx| this.user_opens("a", "phone", cx));
    workspace.update(cx, |this, cx| {
        this.close_panel_tab(&device("phone").tab(), cx);
        // Nor has the one the agent opened, whoever closes it again.
        this.close_panel_tab(&device("tablet").tab(), cx);
    });
    assert!(calls().is_empty());
}

/// Has the window follow another server, which it goes to.
fn go_to_other(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    workspace.update(cx, |this, cx| {
        let shell = tern_core::Shell {
            threads: vec![thread("there")],
            synchronized: true,
            ..Default::default()
        };
        this.add_server(&key(OTHER), Backend::unconnected(), shell, cx);
        this.switch_to(&key(OTHER), cx);
    });
}

/// The device was back in the panel until the server said that it was gone: whether it was
/// open still was looked up in the devices of the server on screen by then.
#[test]
fn a_device_turned_off_stays_closed_though_the_window_went_to_another_server() {
    run("server::off_elsewhere_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn off_elsewhere_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    set_auto_float(false, cx);
    let mut calls = listen(&workspace, cx);
    select(&workspace, "a", cx);
    let both = devices(&[("a", "phone"), ("a", "tablet")], &[]);
    tell_devices(&workspace, both, cx);
    workspace.update(cx, |this, cx| {
        let phone = this.device_panel(&device("phone")).unwrap().clone();
        this.power_off_device(phone, cx);
    });
    let call = calls().remove(0);
    assert_eq!(call.input["shutdown"], true);

    go_to_other(&workspace, cx);
    call.answer(Ok(json!(null)));
    cx.run_until_parked();
    workspace.update(cx, |this, cx| this.switch_to(&key(SERVER), cx));
    select(&workspace, "a", cx);
    assert_eq!(places(&workspace, cx).tabs, tabs_of(&["tablet"]));
}

/// The setup of one server's devices showed what another one said of its own, and opened
/// the devices of that one as it was done.
#[test]
fn the_setup_of_devices_is_of_the_server_it_was_opened_for() {
    run("server::setup_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn setup_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    select(&workspace, "a", cx);
    tell_devices(&workspace, DeviceServiceState::default(), cx);
    cx.update(|window, cx| workspace.update(cx, |this, cx| this.toggle_devices(window, cx)));
    draw(cx);
    let setup = workspace.read_with(cx, |this, _| {
        let (_, setup) = this.stage.devices.setup.as_ref().unwrap();
        setup.upgrade().unwrap()
    });
    let told = Rc::new(Cell::new(0));
    cx.update(|_, cx| {
        let told = told.clone();
        cx.observe(&setup, move |_, _| told.set(told.get() + 1))
            .detach();
    });

    go_to_other(&workspace, cx);
    workspace.update(cx, |this, cx| {
        this.select(Some(id("there")), cx);
        let said = Incoming::Device(DeviceEvent::State(devices(&[], &["phone"])));
        this.take_in(this.id_of(&key(OTHER)), said, cx);
    });
    cx.run_until_parked();
    assert_eq!(told.get(), 0);
    // It hears what its own says also from there.
    tell_devices(&workspace, devices(&[], &["tablet"]), cx);
    assert_eq!(told.get(), 1);

    setup.update(cx, |_, cx| cx.emit(SetupDone));
    draw(cx);
    assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    assert_eq!(places(&workspace, cx).tabs, []);
}
