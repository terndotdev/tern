//! Which devices a server has, and what the user's and an agent's come to as they close.

use tern_core::panel::PanelTab;
use tern_core::panel::owners::Owner;
use tern_devices::DeviceKey;
use tern_devices::device_tabs::LIST;
use tern_protocol::device::{DevicePlatform, DeviceServiceState, DeviceSession};
use tern_protocol::ids::ThreadId;

use super::super::super::{
    ClosedDevice, DeviceChange, DevicesChange, PanelChange, Reply, TabChange,
};
use super::*;

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

fn device(id: &str) -> DeviceKey {
    DeviceKey {
        host_id: "local".into(),
        device_id: id.into(),
    }
}

fn select(thread: &str) -> Input {
    Input::Select(Some(id(thread)))
}

impl Window {
    /// `server` says that its threads have these devices open.
    fn devices(&mut self, server: ServerId, open: &[(&str, &str)]) {
        let sessions = open.iter().map(|(thread, device)| DeviceSession {
            thread_id: id(thread),
            host_id: "local".into(),
            device_id: (*device).into(),
            platform: DevicePlatform::Ios,
        });
        let devices = Box::new(DeviceServiceState {
            sessions: sessions.collect(),
            ..DeviceServiceState::default()
        });
        self.take(Input::Devices(DevicesChange::Came { server, devices }));
    }

    /// The thread on screen has `open`, which get their tabs.
    fn follow_tabs(&mut self, open: &[&str]) {
        let follow = DeviceChange::Follow {
            open: open.iter().map(|id| device(id)).collect(),
            may_show_panel: true,
        };
        let slot = self.state.panel().slot();
        let follow = PanelChange::In(slot, TabChange::Device(follow));
        self.take(Input::Panel(follow));
    }

    fn user_opens(&mut self, thread: &str, name: &str) {
        self.take(Input::Devices(DevicesChange::Opened {
            thread: id(thread),
            device: device(name),
        }));
    }

    /// Closes a device on the thread on screen. Gives which the server closes too, and what
    /// goes with it.
    fn closes(&mut self, name: &str, letting_go: bool) -> (Vec<String>, Option<ClosedDevice>) {
        let device = device(name);
        let out = self.take(Input::Devices(DevicesChange::Closes { device, letting_go }));
        let closed = out.requests.into_iter().filter_map(|request| {
            let Request::CloseDevice { input, .. } = request else {
                return None;
            };
            assert_eq!(input.shutdown, None);
            Some(input.device_id)
        });
        let reply = out.reply.map(|reply| {
            let Reply::DeviceClosed(closed) = reply else {
                panic!("nothing else is told: {reply:?}");
            };
            closed
        });
        (closed.collect(), reply)
    }

    fn tabs_now(&self) -> &[PanelTab] {
        self.state.panel().tabs().tabs()
    }
}

/// A window on the thread `a` of a server that is connected.
fn window() -> (Window, ServerId) {
    let mut window = Window::new();
    let server = window.follow(HOME, "token");
    window.take(Input::ServerShown(key(HOME)));
    window.link(server, Link::Connected);
    window.take(select("a"));
    (window, server)
}

#[test]
fn a_server_without_devices_is_not_one_that_said_nothing_yet() {
    let (mut window, home) = window();
    let away = window.follow(AWAY, "token");
    assert_eq!(window.state.devices(), None);
    window.devices(away, &[("a", "phone")]);
    assert_eq!(window.state.devices(), None, "another one said it");
    window.devices(home, &[]);
    assert_eq!(window.state.devices(), Some(&DeviceServiceState::default()));

    // They stay while the connection is lost, and go as the server is paired again.
    window.devices(home, &[("a", "phone")]);
    window.link(home, Link::Disconnected("gone".into()));
    assert_eq!(window.state.devices().unwrap().sessions.len(), 1);
    window.take(Input::ServerLeft);
    window.follow(HOME, "again");
    window.take(Input::ServerShown(key(HOME)));
    assert_eq!(window.state.devices(), None);
    // What the one from before still says is nobody's.
    window.devices(home, &[("a", "phone")]);
    assert_eq!(window.state.devices(), None);
}

#[test]
fn the_server_closes_only_a_device_that_the_user_opened_there_and_lets_go() {
    let (mut window, server) = window();
    window.devices(server, &[("a", "phone"), ("a", "tablet"), ("b", "phone")]);
    window.follow_tabs(&["phone", "tablet"]);
    window.user_opens("a", "phone");
    let closed = |was_users, on_server| {
        Some(ClosedDevice {
            was_users,
            on_server,
        })
    };
    // It leaves the panel alone, and is the user's still.
    let kept = window.closes("phone", false);
    assert_eq!(kept, (vec![], closed(false, false)));
    assert!(window.state.user_opened_device(&id("a"), &device("phone")));
    assert_eq!(window.tabs_now(), [device("tablet").tab()]);

    assert_eq!(
        window.closes("tablet", true),
        (vec![], closed(false, false))
    );
    let phone = window.closes("phone", true);
    assert_eq!(phone, (vec!["phone".to_owned()], closed(true, true)));
    assert!(window.tabs_now().is_empty());
    // Once is enough.
    assert_eq!(window.closes("phone", true), (vec![], closed(false, false)));

    // Opened on one thread, it is an agent's on another, and nothing is left to close of
    // one that is off.
    window.user_opens("a", "phone");
    window.take(select("b"));
    assert_eq!(window.closes("phone", true), (vec![], closed(false, false)));
    window.take(select("a"));
    window.devices(server, &[]);
    assert_eq!(window.closes("phone", true), (vec![], closed(true, false)));

    window.take(Input::Select(None));
    assert_eq!(window.closes("phone", true), (vec![], None));
}

#[test]
fn the_list_comes_back_for_the_device_the_user_opened_from_it() {
    for by_user in [true, false] {
        let (mut window, server) = window();
        window.devices(server, &[("a", "phone")]);
        if by_user {
            window.user_opens("a", "phone");
        }
        window.follow_tabs(&["phone"]);
        assert_eq!(window.tabs_now(), [device("phone").tab()]);
        window.devices(server, &[]);
        window.follow_tabs(&[]);
        let list: &[PanelTab] = if by_user { &[LIST] } else { &[] };
        assert_eq!(window.tabs_now(), list);
        assert_eq!(window.state.panel_owner(), &Owner::Thread(id("a")));
    }
}

#[test]
fn a_device_is_drawn_from_one_thread_to_the_next_that_has_it() {
    let (mut window, server) = window();
    let show = |window: &mut Window, apart: &[&str]| {
        let apart = apart.iter().map(|id| device(id)).collect();
        window.take(Input::Devices(DevicesChange::Show { apart }));
        window.state.open().devices
    };
    let has = [("a", "phone"), ("b", "phone"), ("b", "tablet")];
    window.devices(server, &has);
    window.follow_tabs(&["phone"]);
    assert_eq!(show(&mut window, &[]), [device("phone")]);

    // The panel of the next thread is there before its devices have their tabs in it.
    window.take(select("b"));
    assert!(window.tabs_now().is_empty());
    assert_eq!(window.state.open().devices, [device("phone")]);
    window.follow_tabs(&["phone"]);
    // One can show apart from the panel, or both there and in it.
    let shown = show(&mut window, &["phone", "tablet"]);
    assert_eq!(shown, [device("phone"), device("tablet")]);

    // One that is off keeps its last picture for as long as its place waits for it, and
    // none comes for one that nothing drew.
    window.devices(server, &[]);
    assert_eq!(show(&mut window, &["tablet", "watch"]), shown);
    window.follow_tabs(&[]);
    assert_eq!(show(&mut window, &[]), []);

    window.devices(server, &has);
    assert_eq!(show(&mut window, &["phone"]), [device("phone")]);
    window.take(Input::Select(None));
    assert_eq!(show(&mut window, &["phone"]), []);
}

#[test]
fn nothing_draws_a_device_of_a_server_that_was_left() {
    let (mut window, server) = window();
    window.devices(server, &[("a", "phone")]);
    let apart = vec![device("phone")];
    window.take(Input::Devices(DevicesChange::Show { apart }));
    assert_eq!(window.state.open().devices, [device("phone")]);
    window.take(Input::ServerLeft);
    assert_eq!(window.state.open().devices, []);
}
