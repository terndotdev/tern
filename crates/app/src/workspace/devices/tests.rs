//! Where a thread's devices show, and that only the user moves them.
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Entity, TestAppContext, VisualTestContext, px, size,
};
use tern_connections::servers::ServerThread;
use tern_core::panel::{PanelTab, ToolTab};
use tern_devices::DeviceKey;
use tern_devices::mini_player::{Frame, Point, Source};
use tern_devices::seat::RESTART_WAIT;
use tern_devices_view::device_panel::ShowDevices;
use tern_devices_view::mini_player::{Apart, Host as _};
use tern_protocol::device::{BootingDevice, DevicePlatform, DeviceServiceState};
use tern_protocol::ids::ThreadId;

use crate::prefs;
use crate::workspace::test_support::{
    self, SERVER, device, devices, open_window, tell_devices, thread,
};
use crate::workspace::{ServerKey, Workspace};

const DEVICE_TAB: PanelTab = PanelTab::Tool(ToolTab::Device);

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

/// Where the thread on screen has its devices.
#[derive(Debug, Clone, PartialEq)]
struct Places {
    card: Option<(DeviceKey, Option<Point>, Option<f32>)>,
    window: Option<(DeviceKey, AnyWindowHandle)>,
    tabs: Vec<PanelTab>,
    active: Option<PanelTab>,
    in_tab: Option<DeviceKey>,
}

fn places(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Places {
    draw(cx);
    workspace.read_with(cx, |this, _| {
        let card = this.floating.players.get(&this.thread_key().unwrap());
        let window = this.floating.window_device().cloned();
        Places {
            card: card.and_then(|card| match &card.source {
                Source::Device(device) => Some((device.clone(), card.position, card.width)),
                Source::MacApp => None,
            }),
            window: window.zip(this.floating.window()),
            tabs: this.panel.tabs.tabs().to_vec(),
            active: this.panel.tabs.active().cloned(),
            in_tab: this.tab_device(),
        }
    })
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn select(workspace: &Entity<Workspace>, id: &str, cx: &mut VisualTestContext) {
    workspace.update(cx, |this, cx| this.select(Some(ThreadId(id.into())), cx));
    draw(cx);
}

/// Whether a device that an agent opens floats on its own.
fn set_auto_float(on: bool, cx: &mut VisualTestContext) {
    cx.update(|_, cx| {
        let mut prefs = prefs::get(cx).clone();
        prefs.auto_float = on;
        prefs::install(prefs, cx);
    });
}

/// Who opened the phone, the setting, and where the user then put it.
#[derive(Debug, Clone, Copy)]
struct Case {
    by_user: bool,
    auto_float: bool,
    apart: Apart,
}

/// Every case, each with a thread of its own.
fn cases() -> impl Iterator<Item = (String, Case)> {
    let by = [true, false].into_iter();
    let cases = by.flat_map(|by_user| {
        [true, false].into_iter().flat_map(move |auto_float| {
            [Apart::Card, Apart::Window].map(|apart| Case {
                by_user,
                auto_float,
                apart,
            })
        })
    });
    cases
        .enumerate()
        .map(|(n, case)| (format!("thread-{n}"), case))
}

/// Shows a thread of its own for `case`, with the phone where it says and the
/// panel put away.
fn put(workspace: &Entity<Workspace>, id: &str, case: Case, cx: &mut VisualTestContext) -> Places {
    set_auto_float(case.auto_float, cx);
    workspace.update(cx, |this, cx| {
        // The one of the case before, whose device this thread opens too.
        this.close_window(cx);
        let server = this.servers.get_mut(&ServerKey(SERVER.into())).unwrap();
        server.shell.threads.push(thread(id));
    });
    select(workspace, id, cx);
    tell_devices(workspace, devices(&[], &["phone", "tablet"]), cx);
    tell_devices(workspace, devices(&[(id, "phone")], &["tablet"]), cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            if case.by_user {
                this.user_picked(&ThreadId(id.into()), &device("phone"), cx);
            }
            let phone = Source::Device(device("phone"));
            match case.apart {
                Apart::Card => {
                    this.float(phone.clone(), cx);
                    let at = Frame {
                        x: 40.,
                        y: 50.,
                        width: 200.,
                        height: 400.,
                    };
                    let thread = this.thread_key().unwrap();
                    this.floating.players.resize(&thread, &phone, at);
                }
                Apart::Window => {
                    this.toggle_window(phone, cx);
                    if this.panel.tabs.is_shown() {
                        this.toggle_right_panel(window, cx);
                    }
                }
            }
        })
    });
    let places = places(workspace, cx);
    match case.apart {
        Apart::Card => assert!(places.card.is_some(), "{case:?}"),
        Apart::Window => assert!(places.window.is_some(), "{case:?}"),
    }
    assert_eq!(places.active, None, "{case:?}");
    places
}

/// An agent opened other simulators to compare them with the one the user had
/// floated, and closed them once done. The floated one went into the panel,
/// and the card with the others.
#[test]
fn another_device_an_agent_opens_leaves_the_first_where_the_user_put_it() {
    run("another_device_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn another_device_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    for (id, case) in cases() {
        let before = put(&workspace, &id, case, cx);
        let both = [(&*id, "phone"), (&*id, "tablet")];
        tell_devices(&workspace, devices(&both, &[]), cx);
        let with_tablet = places(&workspace, cx);
        assert_eq!(with_tablet.card, before.card, "{case:?}");
        assert_eq!(with_tablet.window, before.window, "{case:?}");
        assert_eq!(with_tablet.active, None, "{case:?}: the panel stays away");
        if case.apart == Apart::Card {
            assert_eq!(with_tablet.in_tab, Some(device("tablet")), "{case:?}");
            assert_eq!(with_tablet.tabs, [DEVICE_TAB], "{case:?}");
        }
        // The server lists a device that opens again last.
        let reopened = [(&*id, "tablet"), (&*id, "phone")];
        tell_devices(&workspace, devices(&reopened, &[]), cx);
        assert_eq!(places(&workspace, cx), with_tablet, "{case:?}");
        tell_devices(&workspace, devices(&[(&id, "phone")], &["tablet"]), cx);
        assert_eq!(places(&workspace, cx), before, "{case:?}");
    }
}

/// A floated emulator went into the panel as an agent turned it off and on.
#[test]
fn a_device_that_restarts_is_back_where_the_user_put_it() {
    run("restart_in_scratch");
}

/// The state while the server starts `id` for `thread`.
fn starting(thread: &str, id: &str) -> DeviceServiceState {
    DeviceServiceState {
        booting_devices: vec![BootingDevice {
            host_id: "local".into(),
            id: id.into(),
            platform: DevicePlatform::Android,
            name: id.into(),
            thread_id: ThreadId(thread.into()),
        }],
        ..devices(&[], &[id])
    }
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn restart_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    for (id, case) in cases() {
        let before = put(&workspace, &id, case, cx);
        let waits = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext| {
            draw(cx);
            workspace.read_with(cx, |this, _| {
                let thread = this.thread_key().unwrap();
                this.floating.is_waiting(&thread, &device("phone"))
                    && this.device_panel(&device("phone")).is_some()
            })
        };
        let bounds = |places: &Places, cx: &mut VisualTestContext| {
            let window = places.window.as_ref().map(|(_, window)| *window);
            window.map(|window| {
                cx.update_window(window, |_, window, _| window.bounds())
                    .unwrap()
            })
        };
        // The user makes the window bigger than it opens.
        if let Some((_, window)) = before.window {
            cx.simulate_window_resize(window, size(px(400.), px(700.)));
        }
        let before_bounds = bounds(&before, cx);
        // It closes, and starts again before the wait is over.
        tell_devices(&workspace, devices(&[], &["phone"]), cx);
        assert!(waits(&workspace, cx), "{case:?}");
        cx.executor().advance_clock(RESTART_WAIT / 2);
        tell_devices(&workspace, starting(&id, "phone"), cx);
        // Starting takes as long as it takes.
        cx.executor().advance_clock(RESTART_WAIT * 10);
        assert!(waits(&workspace, cx), "{case:?}");
        tell_devices(&workspace, devices(&[], &["phone"]), cx);
        assert!(waits(&workspace, cx), "{case:?}");
        tell_devices(&workspace, devices(&[(&id, "phone")], &[]), cx);
        assert!(!waits(&workspace, cx), "{case:?}");
        let after = places(&workspace, cx);
        assert_eq!((&after.card, &after.window), (&before.card, &before.window));
        assert_eq!(after.active, None, "{case:?}: the panel stays away");

        // One that does not come back goes, with no empty card left.
        tell_devices(&workspace, devices(&[], &["phone"]), cx);
        cx.executor().advance_clock(RESTART_WAIT);
        let gone = places(&workspace, cx);
        assert_eq!((gone.card, gone.window), (None, None), "{case:?}");
        workspace.read_with(cx, |this, _| assert!(this.device.is_empty(), "{case:?}"));
        // Its place is there still, should it come back later.
        tell_devices(&workspace, devices(&[(&id, "phone")], &[]), cx);
        let later = places(&workspace, cx);
        assert_eq!(later.card, before.card, "{case:?}");
        let window = |places: &Places| places.window.as_ref().map(|(device, _)| device.clone());
        assert_eq!(window(&later), window(&before), "{case:?}");
        assert_eq!(bounds(&later, cx), before_bounds, "{case:?}");
        assert_eq!(later.active, None, "{case:?}: the panel stays away");
    }
}

#[test]
fn a_card_of_a_thread_that_is_not_on_screen_is_kept_too() {
    run("off_screen_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn off_screen_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    for (id, case) in cases().filter(|(_, case)| case.apart == Apart::Card) {
        let before = put(&workspace, &id, case, cx);
        select(&workspace, "a", cx);
        let elsewhere = places(&workspace, cx);
        let both = [(&*id, "phone"), (&*id, "tablet")];
        for state in [
            devices(&both, &[]),
            devices(&[(&id, "tablet")], &["phone"]),
            devices(&both, &[]),
            devices(&[(&id, "phone")], &["tablet"]),
        ] {
            tell_devices(&workspace, state, cx);
            assert_eq!(places(&workspace, cx), elsewhere, "{case:?}");
        }
        select(&workspace, &id, cx);
        assert_eq!(places(&workspace, cx), before, "{case:?}");
    }
}

#[test]
fn a_device_the_user_closed_stays_closed_through_a_restart() {
    run("closed_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn closed_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let nothing = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext| {
        let places = places(workspace, cx);
        (places.card, places.window, places.tabs) == (None, None, Vec::new())
    };
    // Closed while it is there, or while tern waits for it.
    for closed_first in [true, false] {
        for (n, case) in cases().filter(|(_, case)| !case.by_user) {
            let id = format!("{n}-{closed_first}");
            put(&workspace, &id, case, cx);
            let close = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext| {
                workspace.update(cx, |this, cx| {
                    let phone = Source::Device(device("phone"));
                    if this.floats_now(&phone) {
                        this.close_player(&phone, cx);
                    }
                    if this.in_window(&phone) {
                        this.toggle_window(phone, cx);
                    }
                    if this.panel.tabs.contains(&DEVICE_TAB) {
                        this.let_go(&DEVICE_TAB, cx);
                    }
                });
            };
            if closed_first {
                close(&workspace, cx);
                assert!(nothing(&workspace, cx), "{case:?}");
            }
            tell_devices(&workspace, devices(&[], &["phone"]), cx);
            if !closed_first {
                close(&workspace, cx);
                assert!(nothing(&workspace, cx), "{case:?}");
            }
            tell_devices(&workspace, devices(&[(&id, "phone")], &[]), cx);
            assert!(nothing(&workspace, cx), "{case:?} {closed_first}");
            // One the agent opens later is another matter.
            tell_devices(&workspace, devices(&[], &["phone"]), cx);
            cx.executor().advance_clock(RESTART_WAIT);
            tell_devices(&workspace, devices(&[(&id, "phone")], &[]), cx);
            assert!(!nothing(&workspace, cx), "{case:?} {closed_first}");
        }
    }
}

#[test]
fn what_the_user_does_with_a_device_moves_it() {
    run("user_moves_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn user_moves_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let case = Case {
        by_user: false,
        auto_float: true,
        apart: Apart::Card,
    };
    let phone = Source::Device(device("phone"));
    let both = [("moves", "phone"), ("moves", "tablet")];
    put(&workspace, "moves", case, cx);
    tell_devices(&workspace, devices(&both, &[]), cx);

    // Back to the panel, which had the tablet.
    workspace.update(cx, |this, cx| this.player_to_panel(&phone, cx));
    let in_panel = places(&workspace, cx);
    assert_eq!(in_panel.card, None);
    assert_eq!(in_panel.active, Some(DEVICE_TAB));
    assert_eq!(in_panel.in_tab, Some(device("phone")));
    // It is the panel's then, also through a restart.
    tell_devices(&workspace, devices(&[("moves", "tablet")], &["phone"]), cx);
    tell_devices(&workspace, devices(&both, &[]), cx);
    assert_eq!(places(&workspace, cx), in_panel);

    // Floated, it leaves its tab to the tablet, and the tablet floated takes
    // the card from it.
    workspace.update(cx, |this, cx| this.float(phone.clone(), cx));
    let floated = places(&workspace, cx);
    assert_eq!(floated.card.unwrap().0, device("phone"));
    assert_eq!(floated.active, Some(DEVICE_TAB));
    assert_eq!(floated.in_tab, Some(device("tablet")));
    let tablet = Source::Device(device("tablet"));
    workspace.update(cx, |this, cx| this.float(tablet, cx));
    let swapped = places(&workspace, cx);
    assert_eq!(swapped.card.unwrap().0, device("tablet"));
    assert_eq!(swapped.active, Some(DEVICE_TAB));
    assert_eq!(swapped.in_tab, Some(device("phone")));

    // With the card taken, closing the tab closes it.
    workspace.update(cx, |this, cx| this.close_panel_tab(&DEVICE_TAB, cx));
    let closed = places(&workspace, cx);
    assert_eq!(closed.card.unwrap().0, device("tablet"));
    assert_eq!((closed.tabs, closed.in_tab), (Vec::new(), None));

    // One the user turns off in the list goes at once.
    workspace.update(cx, |this, cx| this.forget_stopped(&device("tablet"), cx));
    tell_devices(&workspace, devices(&[("moves", "phone")], &["tablet"]), cx);
    assert_eq!(places(&workspace, cx).card, None);

    // One picked in the list shows in the panel, whatever it was before.
    let moves = ThreadId("moves".into());
    workspace.update(cx, |this, cx| {
        this.user_picked(&moves, &device("phone"), cx)
    });
    let picked = places(&workspace, cx);
    assert_eq!(picked.in_tab, Some(device("phone")));
    assert_eq!(picked.active, Some(DEVICE_TAB));
}

#[test]
fn a_panel_put_away_keeps_its_device_until_the_user_brings_it_back() {
    run("put_away_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn put_away_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    select(&workspace, "a", cx);
    let state = || devices(&[("a", "phone")], &[]);
    tell_devices(&workspace, devices(&[], &["phone"]), cx);
    tell_devices(&workspace, state(), cx);
    let toggle = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| this.toggle_right_panel(window, cx))
        });
    };
    workspace.update(cx, |this, cx| this.show_devices(cx));
    let in_panel = places(&workspace, cx);
    assert_eq!(
        (&in_panel.card, &in_panel.active),
        (&None, &Some(DEVICE_TAB))
    );

    // The device floats while the panel is away, whatever the server says
    // meanwhile, and the panel comes back with it.
    toggle(&workspace, cx);
    let away = places(&workspace, cx);
    assert_eq!(away.card.as_ref().unwrap().0, device("phone"));
    tell_devices(&workspace, state(), cx);
    assert_eq!(places(&workspace, cx), away);
    toggle(&workspace, cx);
    let back = places(&workspace, cx);
    assert_eq!(
        (&back.active, &back.in_tab),
        (&in_panel.active, &in_panel.in_tab)
    );
    tell_devices(&workspace, state(), cx);
    assert_eq!(places(&workspace, cx), back);
}

/// The panel's ✕ on the tab of a device that is in the window too, while an
/// agent restarts it, hung tern. So did the list in the ⋯ menu.
#[test]
fn a_device_in_its_window_can_be_closed_in_the_panel_while_it_restarts() {
    run("closed_beside_window_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn closed_beside_window_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    for list in [false, true] {
        for (n, case) in cases().filter(|(_, case)| case.apart == Apart::Window) {
            let id = format!("{n}-{list}");
            put(&workspace, &id, case, cx);
            // The panel comes back with the device's tab, beside the window.
            workspace.update(cx, |this, cx| this.show_devices(cx));
            assert_eq!(
                places(&workspace, cx).in_tab,
                Some(device("phone")),
                "{case:?}"
            );
            for state in [devices(&[], &["phone"]), starting(&id, "phone")] {
                tell_devices(&workspace, state, cx);
            }
            workspace.update(cx, |this, cx| {
                if list {
                    let panel = this.tab_device_panel().unwrap().clone();
                    panel.update(cx, |_, cx| cx.emit(ShowDevices));
                } else {
                    this.close_panel_tab(&DEVICE_TAB, cx);
                }
            });
            let closed = places(&workspace, cx);
            assert_eq!(closed.in_tab, None, "{case:?} {list}");
            // Closing one the user opened closes it, with its window. The
            // list and closing an agent's put only the tab away.
            let stays = list || !case.by_user;
            assert_eq!(closed.window.is_some(), stays, "{case:?} {list}");
            tell_devices(&workspace, devices(&[(&id, "phone")], &[]), cx);
            let back = places(&workspace, cx);
            assert_eq!(back.window, closed.window, "{case:?} {list}");
            assert_eq!((back.card, back.in_tab), (None, None), "{case:?} {list}");
        }
    }
}

/// The window of a device stayed as the user went to a thread that does not
/// have it, and said that it was reconnecting.
#[test]
fn a_window_closes_on_a_thread_that_does_not_have_its_device() {
    run("window_leaves_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn window_leaves_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    for (id, case) in cases().filter(|(_, case)| case.apart == Apart::Window) {
        let window = put(&workspace, &id, case, cx).window;
        // The next thread has the same device open.
        let both = [(&*id, "phone"), ("a", "phone")];
        tell_devices(&workspace, devices(&both, &[]), cx);
        select(&workspace, "a", cx);
        assert_eq!(places(&workspace, cx).window, window, "{case:?}");
        select(&workspace, "b", cx);
        assert_eq!(places(&workspace, cx).window, None, "{case:?}");
        tell_devices(&workspace, devices(&both, &[]), cx);
        assert_eq!(places(&workspace, cx).window, None, "{case:?}");
        workspace.read_with(cx, |this, _| assert!(this.device.is_empty(), "{case:?}"));
    }
}

/// Turning a device off closed the one beside it, as the server's word that it
/// was gone came before its answer.
#[test]
fn turning_a_device_off_leaves_the_one_that_shows_next() {
    run("power_off_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn power_off_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    set_auto_float(false, cx);
    let a = ThreadId("a".into());
    let thread = ServerThread::new(ServerKey(SERVER.into()), a.clone());
    let both = devices(&[("a", "phone"), ("a", "tablet")], &[]);
    let tablet_alone = devices(&[("a", "tablet")], &["phone"]);
    let phone = |this: &Workspace| {
        let players = &this.floating.players;
        players.is_put_away(&thread, &device("phone"))
    };
    for (off_screen, state_first) in [(false, true), (true, true), (false, false), (true, false)] {
        let case = format!("off screen {off_screen}, the state first {state_first}");
        select(&workspace, "a", cx);
        tell_devices(&workspace, both.clone(), cx);
        workspace.update(cx, |this, cx| {
            this.user_devices.open(&a, &device("tablet"));
            this.user_picked(&a, &device("phone"), cx);
        });
        assert_eq!(places(&workspace, cx).in_tab, Some(device("phone")));
        if state_first {
            tell_devices(&workspace, tablet_alone.clone(), cx);
            assert_eq!(places(&workspace, cx).in_tab, Some(device("tablet")));
        }
        if off_screen {
            select(&workspace, "b", cx);
        }
        workspace.update(cx, |this, cx| {
            this.powered_off(&thread, &device("phone"), cx);
            assert_eq!(phone(this), !state_first, "{case}");
        });
        select(&workspace, "a", cx);
        if state_first {
            assert_eq!(places(&workspace, cx).in_tab, Some(device("tablet")));
            workspace.read_with(cx, |this, _| assert!(this.user_opened(&device("tablet"))));
        }
        // It goes with its tab, and one the agent opens after that shows.
        tell_devices(&workspace, tablet_alone.clone(), cx);
        tell_devices(&workspace, both.clone(), cx);
        workspace.read_with(cx, |this, _| assert!(!phone(this), "{case}"));
    }
}

/// An emulator that the user had opened came back from a restart with another
/// id, and tern took it for the agent's.
#[test]
fn an_emulator_that_comes_back_with_another_id_is_still_the_users() {
    run("other_id_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn other_id_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let a = ThreadId("a".into());
    select(&workspace, "a", cx);
    let running = |id: &str| {
        let mut state = devices(&[("a", id)], &[]);
        state.devices[0].name = "Pixel".into();
        state
    };
    tell_devices(&workspace, running("emulator-5554"), cx);
    workspace.update(cx, |this, cx| {
        this.user_devices.open(&a, &device("emulator-5554"));
        this.user_picked(&a, &device("emulator-5554"), cx);
    });
    tell_devices(&workspace, running("emulator-5554"), cx);
    let mut off = devices(&[], &["Pixel"]);
    off.devices[0].name = "Pixel".into();
    tell_devices(&workspace, off, cx);
    tell_devices(&workspace, running("emulator-5556"), cx);
    // The setting would float an agent's.
    let back = places(&workspace, cx);
    assert_eq!(back.card, None);
    assert_eq!(back.in_tab, Some(device("emulator-5556")));
    workspace.read_with(cx, |this, _| {
        assert!(this.user_opened(&device("emulator-5556")));
    });
}

#[test]
fn only_the_devices_that_are_drawn_take_video() {
    run("drawn_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn drawn_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let drawn = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext| {
        // The first draw places the panel and the card.
        draw(cx);
        draw(cx);
        workspace.read_with(cx, |this, cx| {
            let drawn = this
                .device
                .iter()
                .filter(|shown| shown.panel.read(cx).is_drawn());
            let mut drawn: Vec<_> = drawn.map(|shown| shown.device.device_id.clone()).collect();
            drawn.sort();
            drawn
        })
    };
    let case = Case {
        by_user: false,
        auto_float: true,
        apart: Apart::Card,
    };
    put(&workspace, "drawn", case, cx);
    assert_eq!(drawn(&workspace, cx), ["phone"]);
    let both = [("drawn", "phone"), ("drawn", "tablet")];
    tell_devices(&workspace, devices(&both, &[]), cx);
    // The tablet waits in the panel that is put away.
    assert_eq!(drawn(&workspace, cx), ["phone"]);
    workspace.update(cx, |this, cx| this.show_devices(cx));
    assert_eq!(drawn(&workspace, cx), ["phone", "tablet"]);
    workspace.update(cx, |this, cx| this.open_changes(None, cx));
    assert_eq!(drawn(&workspace, cx), ["phone"]);
    // In a window of its own it is drawn whatever the panel shows.
    let tablet = Source::Device(device("tablet"));
    workspace.update(cx, |this, cx| this.toggle_window(tablet, cx));
    assert_eq!(drawn(&workspace, cx), ["phone", "tablet"]);
}
