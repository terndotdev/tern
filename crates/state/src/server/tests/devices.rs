//! Which devices a server has, where each shows, and what the user's and an agent's come to
//! as they close.

use std::time::Duration;

use tern_connections::servers::ServerThread;
use tern_core::panel::launcher::Surface;
use tern_core::panel::owners::Owner;
use tern_core::panel::{PanelTab, ToolTab};
use tern_devices::DeviceKey;
use tern_devices::apart::{Apart, CardAct};
use tern_devices::device_tabs::{LIST, TOOLS};
use tern_devices::mini_player::{Left, Point, Source};
use tern_devices::seat::RESTART_WAIT;
use tern_protocol::device::{DevicePlatform, DeviceServiceState, DeviceSession, DeviceSummary};
use tern_protocol::ids::ThreadId;

use super::super::super::{DevicesChange, DrawnDevice, PanelChange, TabChange};
use super::panels::listing;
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

fn screen(id: &str) -> Source {
    Source::Device(device(id))
}

fn tabs(ids: &[&str]) -> Vec<PanelTab> {
    ids.iter().map(|id| device(id).tab()).collect()
}

fn select(thread: &str) -> Input {
    Input::Select(Some(id(thread)))
}

impl Window {
    fn change_devices(&mut self, change: DevicesChange) -> Out {
        self.take(Input::Devices(change))
    }

    /// `server` says that its threads have these devices open. It lists the phone and the
    /// tablet also while they are off.
    fn devices(&mut self, server: ServerId, open: &[(&str, &str)]) {
        let platform = DevicePlatform::Ios;
        let sessions = open.iter().map(|(thread, device)| DeviceSession {
            thread_id: id(thread),
            host_id: "local".into(),
            device_id: (*device).into(),
            platform,
        });
        let listed = ["phone", "tablet"].map(|name| DeviceSummary {
            host_id: "local".into(),
            id: name.into(),
            platform,
            name: name.into(),
            version: String::new(),
            booted: open.iter().any(|(_, open)| *open == name),
            physical: false,
        });
        let devices = Box::new(DeviceServiceState {
            sessions: sessions.collect(),
            devices: listed.into(),
            ..DeviceServiceState::default()
        });
        self.change_devices(DevicesChange::Came { server, devices });
    }

    fn user_picks(&mut self, thread: &str, name: &str, opens: bool) {
        self.change_devices(DevicesChange::Picked {
            thread: id(thread),
            device: device(name),
            opens,
        });
    }

    /// Closes the tab of a device on the thread on screen. Gives which the server closes too.
    fn closes(&mut self, name: &str) -> Vec<String> {
        let out = self.change_devices(DevicesChange::CloseTab(device(name)));
        let closed = out.requests.into_iter().filter_map(|request| {
            let Request::CloseDevice { input, .. } = request else {
                return None;
            };
            assert_eq!(input.shutdown, None);
            Some(input.device_id)
        });
        closed.collect()
    }

    fn tabs_now(&self) -> &[PanelTab] {
        self.state.panel().tabs().tabs()
    }

    /// The devices that something draws, and whether each is waited for.
    fn drawn_now(&self) -> Vec<(DeviceKey, bool)> {
        let drawn = self.state.open().devices.into_iter();
        drawn
            .map(|DrawnDevice { device, waits }| (device, waits))
            .collect()
    }

    /// The user presses a button on the card of the thread on screen, which was drawn with
    /// `source`.
    fn presses_card(&mut self, source: Source, act: CardAct) -> Out {
        let thread = self.state.thread_key().unwrap();
        self.change_devices(DevicesChange::OfCard {
            thread,
            source,
            act,
        })
    }

    fn card(&self) -> Option<Source> {
        self.state.card().map(|card| card.source.clone())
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
    assert!(window.state.devices().unwrap().sessions.is_empty());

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
fn the_server_closes_only_a_device_that_the_user_opened_there() {
    let (mut window, server) = window();
    window.change_devices(DevicesChange::AutoFloat(false));
    window.devices(server, &[("a", "phone"), ("a", "tablet"), ("b", "phone")]);
    window.user_picks("a", "phone", true);
    assert!(window.state.user_opened_device(&id("a"), &device("phone")));
    assert_eq!(window.tabs_now(), tabs(&["phone", "tablet"]));

    assert!(window.closes("tablet").is_empty());
    assert_eq!(window.closes("phone"), ["phone"]);
    assert!(window.tabs_now().is_empty());
    // Once is enough.
    assert!(window.closes("phone").is_empty());

    // Opened on one thread, it is an agent's on another, and nothing is left to close of
    // one that is off.
    window.user_picks("a", "phone", true);
    window.take(select("b"));
    assert!(window.closes("phone").is_empty());
    window.take(select("a"));
    window.devices(server, &[]);
    assert!(window.closes("phone").is_empty());
    assert!(!window.state.user_opened_device(&id("a"), &device("phone")));

    window.take(Input::Select(None));
    assert!(window.closes("phone").is_empty());
}

#[test]
fn the_list_comes_back_for_the_device_the_user_opened_from_it() {
    for by_user in [true, false] {
        let (mut window, server) = window();
        window.change_devices(DevicesChange::AutoFloat(false));
        window.devices(server, &[("a", "phone")]);
        if by_user {
            window.user_picks("a", "phone", true);
        }
        assert_eq!(window.tabs_now(), tabs(&["phone"]));
        window.devices(server, &[]);
        let list: &[PanelTab] = if by_user { &[LIST] } else { &[] };
        assert_eq!(window.tabs_now(), list);
        let panel = &window.state.open().panels[0];
        assert_eq!(panel.device_list, by_user);
        assert_eq!(window.state.panel_owner(), &Owner::Thread(id("a")));
    }
}

#[test]
fn a_device_is_drawn_from_one_thread_to_the_next_that_has_it() {
    let (mut window, server) = window();
    window.change_devices(DevicesChange::AutoFloat(false));
    let has = [("a", "phone"), ("b", "phone"), ("b", "tablet")];
    window.devices(server, &has);
    assert_eq!(window.drawn_now(), [(device("phone"), false)]);

    // The tabs are there with the panel, in which the phone goes on.
    window.take(select("b"));
    assert_eq!(window.tabs_now(), tabs(&["phone", "tablet"]));
    let both = [(device("phone"), false), (device("tablet"), false)];
    assert_eq!(window.drawn_now(), both);
    // On the card it is drawn as before.
    window.change_devices(DevicesChange::Float(screen("phone")));
    assert_eq!(window.tabs_now(), tabs(&["tablet"]));
    assert_eq!(window.drawn_now(), both);

    // One that is off keeps its last picture for as long as its place waits for it.
    window.devices(server, &[]);
    assert!(window.tabs_now().is_empty());
    assert_eq!(window.drawn_now(), [(device("phone"), true)]);
    window.devices(server, &has);
    assert_eq!(window.drawn_now(), both);
    window.take(Input::Select(None));
    assert_eq!(window.drawn_now(), []);
}

#[test]
fn nothing_draws_a_device_of_a_server_that_was_left() {
    let (mut window, server) = window();
    window.devices(server, &[("a", "phone")]);
    assert_eq!(window.drawn_now(), [(device("phone"), false)]);
    window.change_devices(DevicesChange::ToggleWindow(screen("phone")));
    assert!(window.state.open().screen_window.is_some());
    window.take(Input::ServerLeft);
    assert_eq!(window.drawn_now(), []);
    assert_eq!(window.state.open().screen_window, None);
}

/// Worked out from the time of each input, a wait would never end.
#[test]
fn a_device_is_waited_for_until_the_window_wakes_for_it() {
    let (mut window, server) = window();
    window.devices(server, &[]);
    window.devices(server, &[("a", "phone")]);
    assert_eq!(window.card(), Some(screen("phone")));
    window.devices(server, &[]);
    let ends = window.now + RESTART_WAIT;
    assert_eq!(window.state.wakes().device, Some(ends));

    window.now += Duration::from_secs(1);
    window.devices(server, &[]);
    assert_eq!(window.state.wakes().device, Some(ends));
    // Only the wake ends it, and only once it is time.
    window.take(Input::Woke(Timestamp::UNIX_EPOCH));
    assert_eq!(window.card(), Some(screen("phone")));
    window.now = ends;
    window.take(Input::Activated(true));
    assert_eq!(window.card(), Some(screen("phone")));
    window.take(Input::Woke(Timestamp::UNIX_EPOCH));
    assert_eq!((window.card(), window.drawn_now()), (None, vec![]));
    assert_eq!(window.state.wakes().device, None);
}

#[test]
fn an_agents_device_floats_where_the_user_would_not_see_it() {
    let (mut window, server) = window();
    let away = window.follow(AWAY, "token");
    for server in [server, away] {
        window.devices(server, &[]);
    }
    let card_of = |window: &Window, server: &str, thread: &str| {
        let thread = ServerThread::new(key(server), id(thread));
        let card = window.state.window.screens().cards.get(&thread);
        card.map(|card| card.source.clone())
    };
    // On every thread, also of another server.
    window.devices(server, &[("a", "phone"), ("b", "phone")]);
    window.devices(away, &[("there", "tablet")]);
    for (server, thread, name) in [
        (HOME, "a", "phone"),
        (HOME, "b", "phone"),
        (AWAY, "there", "tablet"),
    ] {
        assert_eq!(card_of(&window, server, thread), Some(screen(name)));
    }
    // One that the user had brought to the panel shows there.
    window.presses_card(screen("phone"), CardAct::ToPanel);
    window.devices(server, &[("b", "phone")]);
    window.devices(server, &[("a", "phone"), ("b", "phone")]);
    assert_eq!(window.card(), None);
    assert_eq!(window.tabs_now(), tabs(&["phone"]));
    // With the window taken, or the setting off, another one goes to the panel too.
    window.change_devices(DevicesChange::ToggleWindow(screen("phone")));
    window.devices(server, &[("a", "phone"), ("a", "tablet")]);
    assert_eq!(window.card(), None);
    assert_eq!(window.tabs_now(), tabs(&["phone", "tablet"]));
}

#[test]
fn a_press_is_for_the_card_that_was_drawn() {
    let (mut window, server) = window();
    window.devices(server, &[]);
    window.devices(server, &[("a", "phone"), ("a", "tablet"), ("b", "phone")]);
    window.change_devices(DevicesChange::Float(screen("tablet")));
    window.change_devices(DevicesChange::Float(screen("phone")));
    let acts = [CardAct::ToggleWindow, CardAct::ToPanel, CardAct::Close];
    for act in acts {
        // Another device took the card, or another thread came with a card of the same.
        window.presses_card(screen("tablet"), act);
        let thread = ServerThread::new(key(HOME), id("b"));
        window.change_devices(DevicesChange::OfCard {
            thread,
            source: screen("phone"),
            act,
        });
        assert_eq!(window.card(), Some(screen("phone")), "{act:?}");
        assert_eq!(window.tabs_now(), tabs(&["tablet"]), "{act:?}");
        assert_eq!(window.state.open().screen_window, None, "{act:?}");
    }
    window.presses_card(screen("phone"), CardAct::ToggleWindow);
    assert!(window.state.in_window(&screen("phone")));
    window.presses_card(screen("phone"), CardAct::Close);
    assert_eq!(window.card(), None);
}

#[test]
fn the_panel_put_away_leaves_its_device_in_view_and_keeps_its_tab() {
    let (mut window, server) = window();
    window.devices(server, &[("a", "phone")]);
    let toggle = |window: &mut Window| {
        let slot = window.state.panel().slot();
        window.take(Input::Panel(PanelChange::In(slot, TabChange::Toggle)));
        window.state.panel().tabs().is_shown()
    };
    assert!(!toggle(&mut window));
    assert_eq!(window.card(), Some(screen("phone")));
    window.devices(server, &[("a", "phone")]);
    assert_eq!(window.tabs_now(), tabs(&["phone"]));
    assert!(toggle(&mut window));
    assert!(
        window
            .state
            .panel()
            .tabs()
            .is_active(&device("phone").tab())
    );

    // An agent is about to open a tab beside it, which the one in front stays for.
    let slot = window.state.panel().slot();
    window.change_devices(DevicesChange::AgentOpens(slot));
    assert_eq!(window.tabs_now(), tabs(&["phone"]));
    toggle(&mut window);
    window.change_devices(DevicesChange::AgentOpens(slot));
    assert!(window.tabs_now().is_empty());
    assert_eq!(window.card(), Some(screen("phone")));
}

#[test]
fn a_card_stays_where_it_was_dragged_to_until_its_thread_is_gone() {
    let (mut window, server) = window();
    window.shell(server, listing(&["a", "b"]));
    window.shell(server, json!({ "kind": "synchronized" }));
    window.devices(server, &[]);
    window.devices(server, &[("a", "phone"), ("b", "phone")]);
    let to = Point { x: 30., y: 40. };
    let thread = window.state.thread_key().unwrap();
    // The user may have left the thread by then.
    window.take(select("b"));
    let left = Left::At(to);
    window.change_devices(DevicesChange::Dragged { thread, left });
    assert_eq!(window.state.card().unwrap().position, None);
    window.take(select("a"));
    assert_eq!(window.state.card().unwrap().position, Some(to));

    window.take(select("b"));
    window.shell(server, listing(&["b"]));
    window.shell(server, listing(&["a", "b"]));
    window.take(select("a"));
    assert_eq!(window.card(), None);
}

#[test]
fn the_tools_of_a_floating_device_have_a_tab_and_leave_its_card() {
    let (mut window, server) = window();
    window.devices(server, &[]);
    window.devices(server, &[("a", "phone"), ("b", "tablet")]);
    let card = window.state.card().cloned();
    window.presses_card(screen("phone"), CardAct::ToggleTools);
    assert_eq!(window.tabs_now(), [TOOLS]);
    assert!(window.state.panel().tabs().is_active(&TOOLS));
    assert_eq!(window.state.tools_device(), Some(&device("phone")));
    assert!(window.state.shows_tools(&screen("phone")));
    // The card is drawn still, as the panel does not show the device.
    assert_eq!(window.state.card().cloned(), card);
    assert_eq!(window.state.screen_in_panel(), None);
    // An agent that asks for the device hears where it is, and moves nothing.
    let surface = Surface::Tool(ToolTab::Device);
    let apart = window.state.shows_apart(&id("a"), surface);
    assert_eq!(apart, Some(Apart::Card));

    // Another thread has nothing of it.
    window.take(select("b"));
    assert!(window.tabs_now().is_empty());
    assert_eq!(window.state.tools_device(), None);
    window.take(select("a"));
    assert!(window.state.shows_tools(&screen("phone")));

    // The same button closes it again.
    window.presses_card(screen("phone"), CardAct::ToggleTools);
    assert!(window.tabs_now().is_empty());
    assert_eq!(window.state.card().cloned(), card);

    // In a panel that is put away nobody sees it, so the button brings it back.
    window.presses_card(screen("phone"), CardAct::ToggleTools);
    let slot = window.state.panel().slot();
    window.take(Input::Panel(PanelChange::In(slot, TabChange::Toggle)));
    assert!(!window.state.shows_tools(&screen("phone")));
    window.presses_card(screen("phone"), CardAct::ToggleTools);
    assert!(window.state.panel().tabs().is_active(&TOOLS));
}

#[test]
fn the_tools_of_a_device_that_was_put_away_with_the_panel_leave_it_on_its_card() {
    let (mut window, server) = window();
    window.devices(server, &[("a", "phone")]);
    let slot = window.state.panel().slot();
    window.take(Input::Panel(PanelChange::In(slot, TabChange::Toggle)));
    assert_eq!(window.card(), Some(screen("phone")));
    // The panel comes back for the tools, without the tab it kept for the device.
    window.presses_card(screen("phone"), CardAct::ToggleTools);
    assert_eq!(window.tabs_now(), [TOOLS]);
    window.presses_card(screen("phone"), CardAct::ToggleTools);
    assert!(window.tabs_now().is_empty());
    assert_eq!(window.state.screen_in_panel(), None);
    assert_eq!(window.card(), Some(screen("phone")));
}

#[test]
fn the_tab_of_the_tools_goes_as_its_device_leaves_the_card() {
    let (mut window, server) = window();
    window.devices(server, &[]);
    let open = [("a", "phone"), ("a", "tablet")];
    let float = |window: &mut Window| {
        window.devices(server, &open);
        window.change_devices(DevicesChange::Float(screen("phone")));
        window.presses_card(screen("phone"), CardAct::ToggleTools);
        assert_eq!(window.state.tools_device(), Some(&device("phone")));
    };
    // Back in the panel, where its own tab comes forward.
    float(&mut window);
    window.presses_card(screen("phone"), CardAct::ToPanel);
    assert!(!window.tabs_now().contains(&TOOLS));
    assert_eq!(window.state.screen_in_panel(), Some(screen("phone")));
    // Another device takes the card.
    float(&mut window);
    window.change_devices(DevicesChange::Float(screen("tablet")));
    assert!(!window.tabs_now().contains(&TOOLS));
    window.presses_card(screen("tablet"), CardAct::ToggleTools);
    assert_eq!(window.state.tools_device(), Some(&device("tablet")));
    // It closes, by the user or for good.
    float(&mut window);
    window.presses_card(screen("phone"), CardAct::Close);
    assert!(!window.tabs_now().contains(&TOOLS));
    window.change_devices(DevicesChange::TurnedOff {
        thread: window.state.thread_key().unwrap(),
        device: device("phone"),
    });
    window.devices(server, &[]);

    // While it may restart the tab waits as the card does.
    float(&mut window);
    window.devices(server, &[]);
    assert_eq!(window.state.tools_device(), Some(&device("phone")));
    window.devices(server, &open);
    assert_eq!(window.state.tools_device(), Some(&device("phone")));
    window.devices(server, &[]);
    window.now += RESTART_WAIT;
    window.take(Input::Woke(Timestamp::UNIX_EPOCH));
    assert_eq!(window.card(), None);
    assert!(!window.tabs_now().contains(&TOOLS));
}

/// It is one for every thread and only on macOS, but where it shows is the same everywhere.
#[test]
fn another_mac_app_is_mirrored_while_something_shows_it() {
    let (mut window, _) = window();
    let mirrors = |window: &Window| window.state.open().mac_app;
    let open = |window: &mut Window| {
        let slot = window.state.panel().slot();
        let open = TabChange::Open(PanelTab::MacApp);
        window.take(Input::Panel(PanelChange::In(slot, open)));
    };
    window.change_devices(DevicesChange::Float(Source::MacApp));
    assert!(!mirrors(&window) && window.card().is_none());
    open(&mut window);
    assert!(mirrors(&window));
    window.change_devices(DevicesChange::Float(Source::MacApp));
    assert!(mirrors(&window) && window.tabs_now().is_empty());
    assert_eq!(window.card(), Some(Source::MacApp));
    let apart = window.state.shows_apart(&id("a"), Surface::MacApp);
    assert_eq!(apart, Some(Apart::Card));
    // It is drawn for the other threads too, which have no card of it.
    window.take(select("b"));
    assert!(mirrors(&window) && window.card().is_none());
    window.change_devices(DevicesChange::ToggleWindow(Source::MacApp));
    let apart = window.state.shows_apart(&id("b"), Surface::MacApp);
    assert_eq!(apart, Some(Apart::Window));

    window.take(select("a"));
    window.presses_card(Source::MacApp, CardAct::ToPanel);
    assert_eq!(
        (window.card(), window.tabs_now()),
        (None, &[PanelTab::MacApp][..])
    );
    // Closing one tab of it closes it for all.
    window.take(select("b"));
    open(&mut window);
    window.take(Input::Panel(PanelChange::CloseEverywhere(PanelTab::MacApp)));
    assert!(!mirrors(&window));
    window.take(select("a"));
    assert!(window.tabs_now().is_empty());
    assert_eq!(window.state.open().screen_window, None);

    open(&mut window);
    window.change_devices(DevicesChange::Float(Source::MacApp));
    window.presses_card(Source::MacApp, CardAct::Close);
    assert!(!mirrors(&window) && window.card().is_none());
}

/// The ways in which the user closes the mirrored Mac app, which each close it for every
/// thread.
fn closes_mac_app(window: &mut Window, way: usize) {
    let slot = window.state.panel().slot();
    let open = TabChange::Open(PanelTab::MacApp);
    window.take(Input::Panel(PanelChange::In(slot, open)));
    if way == 1 {
        window.change_devices(DevicesChange::Float(Source::MacApp));
    }
    window.change_devices(DevicesChange::ToggleWindow(Source::MacApp));
    assert!(window.state.in_window(&Source::MacApp));
    match way {
        0 => window.take(Input::Panel(PanelChange::CloseEverywhere(PanelTab::MacApp))),
        1 => window.presses_card(Source::MacApp, CardAct::Close),
        _ => {
            // On another thread than it was opened on.
            window.take(select("b"));
            window.take(Input::Panel(PanelChange::CloseEverywhere(PanelTab::MacApp)))
        }
    };
}

#[test]
fn the_window_of_the_mac_app_closes_with_its_tab_or_its_card() {
    for way in 0..3 {
        let (mut window, server) = window();
        closes_mac_app(&mut window, way);
        assert!(!window.state.open().mac_app, "{way}");
        assert_eq!(window.state.open().screen_window, None, "{way}");

        // The window of a device is another matter.
        window.take(select("a"));
        window.change_devices(DevicesChange::AutoFloat(false));
        window.devices(server, &[("a", "phone")]);
        window.change_devices(DevicesChange::ToggleWindow(screen("phone")));
        let slot = window.state.panel().slot();
        let open = TabChange::Open(PanelTab::MacApp);
        window.take(Input::Panel(PanelChange::In(slot, open)));
        window.take(Input::Panel(PanelChange::CloseEverywhere(PanelTab::MacApp)));
        assert!(window.state.in_window(&screen("phone")), "{way}");
    }
}
