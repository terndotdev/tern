//! Where a thread's devices show, and that only the user moves them.
use gpui_kit::component::WindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Entity, TestAppContext, VisualTestContext, px, size,
};
use tern_connections::servers::ServerThread;
use tern_core::panel::launcher::Surface;
use tern_core::panel::{PanelTab, ToolTab};
use tern_devices::DeviceKey;
use tern_devices::apart::Apart;
use tern_devices::device_tabs::LIST;
use tern_devices::mini_player::{Frame, Left, Point, Source};
use tern_devices::seat::RESTART_WAIT;
use tern_devices::server::DeviceEvent;
use tern_devices_view::device_list::DeviceListEvent;
use tern_devices_view::device_panel::ShowDevices;
use tern_protocol::device::{BootingDevice, DevicePlatform, DeviceServiceState};
use tern_protocol::ids::ThreadId;

use crate::prefs;
use crate::state::DevicesChange;
use crate::workspace::events::Incoming;
use crate::workspace::test_support::{
    self, SERVER, device, devices, open_window, tell_devices, thread,
};
use crate::workspace::{ServerKey, Workspace};

mod server;
mod stays;

impl Workspace {
    /// The user opened `device` on `thread` from the list.
    fn user_opens(&mut self, thread: &str, name: &str, cx: &mut gpui_kit::Context<Self>) {
        let opened = DevicesChange::Picked {
            thread: ThreadId(thread.into()),
            device: device(name),
            opens: true,
        };
        self.change_devices(opened, cx);
    }

    /// The user turned to `device`, which is open, in the list of `thread`.
    fn user_picks(&mut self, thread: &str, name: &str, cx: &mut gpui_kit::Context<Self>) {
        let picked = DevicesChange::Picked {
            thread: ThreadId(thread.into()),
            device: device(name),
            opens: false,
        };
        self.change_devices(picked, cx);
    }

    /// Whether the user opened `name` on the thread on screen.
    fn user_opened(&self, name: &str) -> bool {
        let thread = self.state.selected().unwrap();
        self.state.user_opened_device(thread, &device(name))
    }

    /// Closes the window of a screen, if there is one.
    fn close_screen_window(&mut self, cx: &mut gpui_kit::Context<Self>) {
        if let Some(window) = self.state.open().screen_window {
            self.change_devices(DevicesChange::WindowClosed(window.id), cx);
        }
    }

    /// Whether `name` shows as the last of a device that may restart.
    fn waits_for(&self, name: &str) -> bool {
        let drawn = self.state.open().devices;
        drawn
            .iter()
            .any(|drawn| drawn.waits && drawn.device == device(name))
            && self.device_panel(&device(name)).is_some()
    }

    /// Closes `name` wherever the thread on screen has it, one place after another.
    fn close_all_of(&mut self, name: &str, cx: &mut gpui_kit::Context<Self>) {
        let source = Source::Device(device(name));
        if self.panel().tabs().contains(&device(name).tab()) {
            // It can float in its place.
            self.close_panel_tab(&device(name).tab(), cx);
        }
        if self.state.floats(&source) {
            self.change_devices(DevicesChange::CloseCard, cx);
        }
        if self.state.in_window(&source) {
            self.change_devices(DevicesChange::ToggleWindow(source), cx);
        }
    }
}

/// The tabs of the devices `ids`.
fn tabs_of(ids: &[&str]) -> Vec<PanelTab> {
    ids.iter().map(|id| device(id).tab()).collect()
}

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
}

fn places(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Places {
    draw(cx);
    workspace.read_with(cx, |this, _| {
        let card = this.state.card();
        let window = this.state.open().screen_window;
        let window = window.and_then(|window| match window.source {
            Source::Device(device) => Some(device),
            Source::MacApp => None,
        });
        Places {
            card: card.and_then(|card| match &card.source {
                Source::Device(device) => Some((device.clone(), card.position, card.width)),
                Source::MacApp => None,
            }),
            window: window.zip(this.stage.devices.player.window()),
            tabs: this.panel().tabs().tabs().to_vec(),
            active: this.panel().tabs().active().cloned(),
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
        this.close_screen_window(cx);
        this.change_shell(|shell| shell.threads.push(thread(id)), cx);
    });
    select(workspace, id, cx);
    tell_devices(workspace, devices(&[], &["phone", "tablet"]), cx);
    tell_devices(workspace, devices(&[(id, "phone")], &["tablet"]), cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            if case.by_user {
                this.user_opens(id, "phone", cx);
            }
            let phone = Source::Device(device("phone"));
            match case.apart {
                Apart::Card => {
                    this.change_devices(DevicesChange::Float(phone.clone()), cx);
                    let at = Frame {
                        x: 40.,
                        y: 50.,
                        width: 200.,
                        height: 400.,
                    };
                    let thread = this.state.thread_key().unwrap();
                    let left = Left::Resized(at);
                    this.change_devices(DevicesChange::Dragged { thread, left }, cx);
                }
                Apart::Window => {
                    this.change_devices(DevicesChange::ToggleWindow(phone), cx);
                    if this.panel().tabs().is_shown() {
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
        let tablet = with_tablet.tabs.last().cloned();
        assert_eq!(tablet, Some(device("tablet").tab()), "{case:?}");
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
            workspace.read_with(cx, |this, _| this.waits_for("phone"))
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
        workspace.read_with(cx, |this, _| {
            assert!(this.stage.devices.shown.is_empty(), "{case:?}")
        });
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
                workspace.update(cx, |this, cx| this.close_all_of("phone", cx));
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
    workspace.update(cx, |this, cx| {
        this.change_devices(DevicesChange::ToPanel(phone.clone()), cx)
    });
    let in_panel = places(&workspace, cx);
    assert_eq!(in_panel.card, None);
    assert_eq!(in_panel.active, Some(device("phone").tab()));
    assert_eq!(in_panel.tabs, tabs_of(&["tablet", "phone"]));
    // It is the panel's then, also through a restart.
    tell_devices(&workspace, devices(&[("moves", "tablet")], &["phone"]), cx);
    tell_devices(&workspace, devices(&both, &[]), cx);
    assert_eq!(places(&workspace, cx), in_panel);

    // Floated, it leaves the panel to the tablet, and the tablet floated takes
    // the card from it.
    workspace.update(cx, |this, cx| {
        this.change_devices(DevicesChange::Float(phone.clone()), cx)
    });
    let floated = places(&workspace, cx);
    assert_eq!(floated.card.unwrap().0, device("phone"));
    assert_eq!(floated.active, Some(device("tablet").tab()));
    assert_eq!(floated.tabs, tabs_of(&["tablet"]));
    let tablet = Source::Device(device("tablet"));
    workspace.update(cx, |this, cx| {
        this.change_devices(DevicesChange::Float(tablet), cx)
    });
    let swapped = places(&workspace, cx);
    assert_eq!(swapped.card.unwrap().0, device("tablet"));
    assert_eq!(swapped.active, Some(device("phone").tab()));
    assert_eq!(swapped.tabs, tabs_of(&["phone"]));

    // With the card taken, closing the tab closes it.
    let tab = device("phone").tab();
    workspace.update(cx, |this, cx| this.close_panel_tab(&tab, cx));
    let closed = places(&workspace, cx);
    assert_eq!(closed.card.unwrap().0, device("tablet"));
    assert_eq!(closed.tabs, []);

    // One the user turns off in the list goes at once.
    workspace.update(cx, |this, cx| {
        this.change_devices(DevicesChange::Stopped(device("tablet")), cx)
    });
    tell_devices(&workspace, devices(&[("moves", "phone")], &["tablet"]), cx);
    assert_eq!(places(&workspace, cx).card, None);

    // One picked in the list shows in the panel, whatever it was before.
    workspace.update(cx, |this, cx| this.user_picks("moves", "phone", cx));
    let picked = places(&workspace, cx);
    assert_eq!(picked.tabs, tabs_of(&["phone"]));
    assert_eq!(picked.active, Some(tab));
}

/// "Emulator" in the "+" menu went to the device that was open, and there was
/// no way to a second one.
#[test]
fn another_device_can_be_added_beside_the_one_that_is_open() {
    run("add_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn add_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let a = ThreadId("a".into());
    let add = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                this.open_surface(Surface::Tool(ToolTab::Device), window, cx)
            })
        });
    };
    let emit = |workspace: &Entity<Workspace>, event, cx: &mut VisualTestContext| {
        workspace.update(cx, |this, cx| {
            let list = this.views().unwrap().devices.as_ref().unwrap().0.clone();
            list.update(cx, |_, cx| cx.emit(event));
        });
    };
    let closes = |workspace: &Entity<Workspace>, id: &str, cx: &mut VisualTestContext| {
        workspace.read_with(cx, |this, _| this.user_opened(id))
    };
    select(&workspace, "a", cx);
    tell_devices(&workspace, devices(&[], &["phone", "tablet"]), cx);

    // Without a device it shows the list, and never a second one.
    add(&workspace, cx);
    add(&workspace, cx);
    assert_eq!(places(&workspace, cx).tabs, [LIST]);
    // The device picked there opens in its tab, as its state comes first.
    tell_devices(&workspace, devices(&[("a", "phone")], &["tablet"]), cx);
    emit(
        &workspace,
        DeviceListEvent::Opened(a.clone(), device("phone")),
        cx,
    );
    let one = places(&workspace, cx);
    assert_eq!((one.card, one.tabs), (None, tabs_of(&["phone"])));

    // With one open it shows the list beside it, and the next opens there.
    add(&workspace, cx);
    let listed = places(&workspace, cx);
    assert_eq!(listed.tabs, [device("phone").tab(), LIST]);
    assert_eq!(listed.active, Some(LIST));
    emit(
        &workspace,
        DeviceListEvent::Opened(a.clone(), device("tablet")),
        cx,
    );
    let both = devices(&[("a", "phone"), ("a", "tablet")], &[]);
    tell_devices(&workspace, both.clone(), cx);
    let two = places(&workspace, cx);
    assert_eq!(two.tabs, tabs_of(&["phone", "tablet"]));
    assert_eq!(two.active, Some(device("tablet").tab()));

    // Each keeps its tab while another thread shows.
    select(&workspace, "b", cx);
    assert_eq!(places(&workspace, cx).tabs, []);
    tell_devices(&workspace, both.clone(), cx);
    select(&workspace, "a", cx);
    assert_eq!(places(&workspace, cx), two);

    // Picking one that is open goes to its tab.
    add(&workspace, cx);
    emit(
        &workspace,
        DeviceListEvent::Shown(a.clone(), device("phone")),
        cx,
    );
    let back = places(&workspace, cx);
    assert_eq!(back.tabs, two.tabs);
    assert_eq!(back.active, Some(device("phone").tab()));

    // Closing one closes it on the server, and leaves the other.
    let tab = device("phone").tab();
    workspace.update(cx, |this, cx| this.close_panel_tab(&tab, cx));
    let left = places(&workspace, cx);
    assert_eq!((left.card, left.tabs), (None, tabs_of(&["tablet"])));
    assert!(!closes(&workspace, "phone", cx) && closes(&workspace, "tablet", cx));
    tell_devices(&workspace, devices(&[("a", "tablet")], &["phone"]), cx);

    // An agent's gets a tab that stays behind, and is not the user's to close
    // on the server because they went to it. Closing it floats it.
    tell_devices(&workspace, both, cx);
    let phone = Source::Device(device("phone"));
    workspace.update(cx, |this, cx| {
        assert!(this.state.floats(&phone));
        this.change_devices(DevicesChange::ToPanel(phone.clone()), cx);
    });
    add(&workspace, cx);
    emit(&workspace, DeviceListEvent::Shown(a, device("phone")), cx);
    assert_eq!(places(&workspace, cx).active, Some(tab.clone()));
    assert!(!closes(&workspace, "phone", cx));
    workspace.update(cx, |this, cx| this.close_panel_tab(&tab, cx));
    let floats = places(&workspace, cx);
    assert_eq!(floats.card.unwrap().0, device("phone"));
    assert_eq!(floats.tabs, tabs_of(&["tablet"]));
}

/// With the setting off an agent's devices all go to the panel, and only the
/// first comes forward.
#[test]
fn an_agent_that_opens_a_second_device_adds_a_tab() {
    run("agents_second_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn agents_second_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    set_auto_float(false, cx);
    select(&workspace, "a", cx);
    tell_devices(&workspace, devices(&[("a", "phone")], &["tablet"]), cx);
    let one = places(&workspace, cx);
    assert_eq!(one.active, Some(device("phone").tab()));
    let both = devices(&[("a", "phone"), ("a", "tablet")], &[]);
    tell_devices(&workspace, both, cx);
    let two = places(&workspace, cx);
    assert_eq!(two.active, one.active);
    assert_eq!(two.tabs, tabs_of(&["phone", "tablet"]));

    // The command goes back to the one shown last, and closes that one.
    let toggle = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext| {
        cx.update(|window, cx| workspace.update(cx, |this, cx| this.toggle_devices(window, cx)));
    };
    workspace.update(cx, |this, cx| this.open_changes(None, cx));
    toggle(&workspace, cx);
    assert_eq!(places(&workspace, cx).active, one.active);
    toggle(&workspace, cx);
    assert!(!places(&workspace, cx).tabs.contains(&device("phone").tab()));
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
    workspace.update(cx, |this, cx| this.change_devices(DevicesChange::Show, cx));
    let in_panel = places(&workspace, cx);
    assert_eq!(in_panel.card, None);
    assert_eq!(in_panel.active, Some(device("phone").tab()));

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
        (&back.active, &back.tabs),
        (&in_panel.active, &in_panel.tabs)
    );
    tell_devices(&workspace, state(), cx);
    assert_eq!(places(&workspace, cx), back);
}

/// The user brought a card to the panel as an agent restarted its device, which
/// had no tab yet. It was back on the card.
#[test]
fn a_card_brought_to_the_panel_while_its_device_restarts_comes_back_there() {
    run("restarting_card_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn restarting_card_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    // An emulator is listed by its name while it is off, and can be back with
    // another id.
    for (thread, before, off, after) in [
        ("a", "phone", "phone", "phone"),
        ("b", "emulator-5554", "Pixel", "emulator-5556"),
    ] {
        let running = |id: &str| {
            let mut state = devices(&[(thread, id)], &[]);
            state.devices[0].name = off.into();
            state
        };
        select(&workspace, thread, cx);
        tell_devices(&workspace, devices(&[], &[off]), cx);
        for _ in 0..2 {
            tell_devices(&workspace, running(before), cx);
        }
        tell_devices(&workspace, devices(&[], &[off]), cx);
        assert!(places(&workspace, cx).card.is_some(), "{before}");
        workspace.update(cx, |this, cx| {
            this.change_devices(DevicesChange::ToPanel(Source::Device(device(before))), cx)
        });
        let waiting = places(&workspace, cx);
        assert_eq!((waiting.card, waiting.active), (None, Some(LIST)));
        tell_devices(&workspace, running(after), cx);
        let back = places(&workspace, cx);
        assert_eq!(back.card, None, "{before}");
        assert_eq!(back.active, Some(device(after).tab()), "{before}");
        assert_eq!(
            back.tabs,
            tabs_of(&[after]),
            "{before}: in the list's place"
        );
    }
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
            workspace.update(cx, |this, cx| this.change_devices(DevicesChange::Show, cx));
            let phone = device("phone").tab();
            assert!(places(&workspace, cx).tabs.contains(&phone), "{case:?}");
            for state in [devices(&[], &["phone"]), starting(&id, "phone")] {
                tell_devices(&workspace, state, cx);
            }
            workspace.update(cx, |this, cx| {
                if list {
                    let panel = this.device_panel(&device("phone")).unwrap().clone();
                    panel.update(cx, |_, cx| cx.emit(ShowDevices));
                } else {
                    this.close_panel_tab(&phone, cx);
                }
            });
            let closed = places(&workspace, cx);
            let tabs = if list { vec![phone, LIST] } else { Vec::new() };
            assert_eq!(closed.tabs, tabs, "{case:?} {list}");
            // Closing one the user opened closes it, with its window. Closing
            // an agent's puts only the tab away.
            let stays = list || !case.by_user;
            assert_eq!(closed.window.is_some(), stays, "{case:?} {list}");
            tell_devices(&workspace, devices(&[(&id, "phone")], &[]), cx);
            assert_eq!(places(&workspace, cx), closed, "{case:?} {list}");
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
        workspace.read_with(cx, |this, _| {
            assert!(this.stage.devices.shown.is_empty(), "{case:?}")
        });
    }
}

/// Turning a device off closed the one beside it, or hid it, by whether the
/// server's word that it was gone came before its answer.
#[test]
fn turning_a_device_off_leaves_the_one_beside_it() {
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
    for by_user in [false, true] {
        for off_screen in [true, false] {
            let after = [true, false].map(|state_first| {
                select(&workspace, "a", cx);
                tell_devices(&workspace, both.clone(), cx);
                workspace.update(cx, |this, cx| {
                    if by_user {
                        this.user_opens("a", "tablet", cx);
                    }
                    this.user_picks("a", "phone", cx);
                });
                assert_eq!(places(&workspace, cx).active, Some(device("phone").tab()));
                if off_screen {
                    select(&workspace, "b", cx);
                }
                let state = |cx: &mut VisualTestContext| {
                    tell_devices(&workspace, tablet_alone.clone(), cx);
                };
                if state_first {
                    state(cx);
                }
                workspace.update(cx, |this, cx| {
                    let (thread, device) = (thread.clone(), device("phone"));
                    this.change_devices(DevicesChange::TurnedOff { thread, device }, cx);
                });
                if !state_first {
                    state(cx);
                }
                select(&workspace, "a", cx);
                let opened = workspace.read_with(cx, |this, _| this.user_opened("tablet"));
                assert_eq!(opened, by_user);
                let after = places(&workspace, cx);
                // One the agent opens after that shows.
                tell_devices(&workspace, both.clone(), cx);
                assert!(places(&workspace, cx).tabs.contains(&device("phone").tab()));
                after
            });
            assert_eq!(
                after[0].tabs,
                tabs_of(&["tablet"]),
                "{by_user} {off_screen}"
            );
            assert_eq!(after[0], after[1], "{by_user} {off_screen}");
        }
    }
}

/// The list that took the tab of the only device, as the server said that it
/// was gone, closes with it.
#[test]
fn turning_the_only_device_off_closes_its_tab() {
    run("only_power_off_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn only_power_off_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let a = ThreadId("a".into());
    let thread = ServerThread::new(ServerKey(SERVER.into()), a.clone());
    select(&workspace, "a", cx);
    for state_first in [true, false] {
        tell_devices(&workspace, devices(&[("a", "phone")], &[]), cx);
        workspace.update(cx, |this, cx| {
            this.user_opens("a", "phone", cx);
        });
        let off = devices(&[], &["phone"]);
        if state_first {
            tell_devices(&workspace, off.clone(), cx);
            assert_eq!(places(&workspace, cx).tabs, [LIST]);
        }
        workspace.update(cx, |this, cx| {
            let (thread, device) = (thread.clone(), device("phone"));
            this.change_devices(DevicesChange::TurnedOff { thread, device }, cx);
        });
        tell_devices(&workspace, off, cx);
        assert_eq!(places(&workspace, cx).tabs, [], "{state_first}");
    }
}

/// An emulator that the user had opened, or brought to the panel, came back
/// from a restart with another id, and floated as one of the agent's.
#[test]
fn an_emulator_that_comes_back_with_another_id_is_still_where_the_user_had_it() {
    run("other_id_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn other_id_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let running = |thread: &str, id: &str| {
        let mut state = devices(&[(thread, id)], &[]);
        state.devices[0].name = "Pixel".into();
        state
    };
    // Also on a thread that the user left meanwhile.
    for (thread, by_user, off_screen) in [
        ("a", true, false),
        ("b", false, false),
        ("a", false, true),
        ("b", true, true),
    ] {
        let case = format!("by the user {by_user}, off screen {off_screen}");
        select(&workspace, thread, cx);
        tell_devices(&workspace, devices(&[], &["Pixel"]), cx);
        cx.executor().advance_clock(RESTART_WAIT);
        tell_devices(&workspace, running(thread, "emulator-5554"), cx);
        workspace.update(cx, |this, cx| {
            let emulator = device("emulator-5554");
            if by_user {
                this.user_opens(thread, "emulator-5554", cx);
            } else {
                this.change_devices(DevicesChange::ToPanel(Source::Device(emulator)), cx);
            }
        });
        tell_devices(&workspace, running(thread, "emulator-5554"), cx);
        if off_screen {
            select(&workspace, if thread == "a" { "b" } else { "a" }, cx);
        }
        tell_devices(&workspace, devices(&[], &["Pixel"]), cx);
        tell_devices(&workspace, running(thread, "emulator-5556"), cx);
        select(&workspace, thread, cx);
        // The setting would float an agent's.
        let back = places(&workspace, cx);
        assert_eq!(back.card, None, "{case}");
        assert_eq!(back.active, Some(device("emulator-5556").tab()), "{case}");
        workspace.update(cx, |this, cx| {
            assert_eq!(this.user_opened("emulator-5556"), by_user, "{case}");
            this.close_all_of("emulator-5556", cx);
        });
    }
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
                .stage
                .devices
                .shown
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
    workspace.update(cx, |this, cx| this.change_devices(DevicesChange::Show, cx));
    assert_eq!(drawn(&workspace, cx), ["phone", "tablet"]);
    workspace.update(cx, |this, cx| this.open_changes(None, cx));
    assert_eq!(drawn(&workspace, cx), ["phone"]);
    // In a window of its own it is drawn whatever the panel shows.
    let tablet = Source::Device(device("tablet"));
    workspace.update(cx, |this, cx| {
        this.change_devices(DevicesChange::ToggleWindow(tablet), cx)
    });
    assert_eq!(drawn(&workspace, cx), ["phone", "tablet"]);
}

#[test]
fn a_failed_paste_says_so_once_over_the_window() {
    run("failed_paste_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn failed_paste_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let case = Case {
        by_user: true,
        auto_float: true,
        apart: Apart::Window,
    };
    put(&workspace, "thread-paste", case, cx);
    for _ in 0..2 {
        workspace.update(cx, |this, cx| {
            let event = DeviceEvent::PasteFailed("phone".into());
            this.take_in(
                this.id_of(&ServerKey(SERVER.into())),
                Incoming::Device(event),
                cx,
            );
        });
        cx.run_until_parked();
        assert_eq!(cx.update(|window, cx| window.notifications(cx).len()), 1);
    }
}
