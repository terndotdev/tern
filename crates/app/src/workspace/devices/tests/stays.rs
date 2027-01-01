//! What stays as it is while the devices, the thread on screen or the window change under it:
//! the picture of a device, its card, its window and a drag on the card.

use gpui_kit::{EntityId, Modifiers, MouseButton, point};
use tern_devices_view::mini_player::RELEASE_DELAY;

use super::*;
use crate::workspace::test_support::cards;

/// What draws the phone, while something shows it.
fn picture(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<EntityId> {
    workspace.read_with(cx, |this, _| {
        this.device_panel(&device("phone")).map(Entity::entity_id)
    })
}

/// Has the server say each of `states`, all in one update of the window.
fn tell_at_once(
    workspace: &Entity<Workspace>,
    states: impl IntoIterator<Item = DeviceServiceState>,
    cx: &mut VisualTestContext,
) {
    workspace.update(cx, |this, cx| {
        let server = this.id_of(&ServerKey(SERVER.into()));
        for state in states {
            this.take_in(server, Incoming::Device(DeviceEvent::State(state)), cx);
        }
    });
    cx.run_until_parked();
}

#[test]
fn a_device_that_is_back_within_one_update_goes_on_where_it_was() {
    run("stays::at_once_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn at_once_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let off = || devices(&[], &["phone"]);
    for (id, case) in cases() {
        let before = put(&workspace, &id, case, cx);
        let drawn = picture(&workspace, cx);
        assert!(drawn.is_some(), "{case:?}");
        let on = devices(&[(&id, "phone")], &[]);
        tell_at_once(&workspace, [off(), on], cx);
        assert_eq!(places(&workspace, cx), before, "{case:?}");
        assert_eq!(picture(&workspace, cx), drawn, "{case:?}");
    }

    // The same in its tab alone, where nothing waits for it.
    set_auto_float(false, cx);
    workspace.update(cx, |this, cx| {
        this.close_screen_window(cx);
        this.change_shell(|shell| shell.threads.push(thread("tab")), cx);
    });
    let on = || devices(&[("tab", "phone")], &[]);
    select(&workspace, "tab", cx);
    tell_devices(&workspace, on(), cx);
    let before = places(&workspace, cx);
    assert_eq!(before.active, Some(device("phone").tab()));
    tell_at_once(&workspace, [off(), on()], cx);
    assert_eq!(places(&workspace, cx), before);
    assert!(picture(&workspace, cx).is_some());
}

#[test]
fn a_look_at_another_thread_within_one_update_leaves_the_places() {
    run("stays::over_and_back_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn over_and_back_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    for (id, case) in cases() {
        let before = put(&workspace, &id, case, cx);
        workspace.update(cx, |this, cx| {
            for thread in ["a", &id] {
                this.select(Some(ThreadId(thread.into())), cx);
            }
        });
        let after = places(&workspace, cx);
        assert_eq!(after.card, before.card, "{case:?}");
        // A window is of the thread it was opened on, which the user left.
        assert_eq!(after.window, None, "{case:?}");
        assert_eq!(after.tabs, before.tabs, "{case:?}");
    }
}

/// What comes in meanwhile, such as the clock, neither ends the wait nor puts its end off.
#[test]
fn a_device_is_waited_for_until_the_wait_is_over_and_no_longer() {
    run("stays::wait_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn wait_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let step = std::time::Duration::from_secs(1);
    for (id, case) in cases() {
        put(&workspace, &id, case, cx);
        let shows = |workspace: &Entity<Workspace>, cx: &mut VisualTestContext| {
            let places = places(workspace, cx);
            (places.card.is_some(), places.window.is_some())
        };
        let before = shows(&workspace, cx);
        tell_devices(&workspace, devices(&[], &["phone"]), cx);
        cx.executor().advance_clock(step);
        // The server says it again, and the user looks at another thread.
        tell_devices(&workspace, devices(&[], &["phone"]), cx);
        if case.apart == Apart::Card {
            select(&workspace, "a", cx);
            select(&workspace, &id, cx);
        }
        cx.executor()
            .advance_clock(RESTART_WAIT - step - step / 1000);
        assert_eq!(shows(&workspace, cx), before, "{case:?}");
        cx.executor().advance_clock(step / 1000);
        assert_eq!(shows(&workspace, cx), (false, false), "{case:?}");
    }
}

/// Unless the device is on a card too, it closes with the window, which was all there was of
/// it.
#[test]
fn a_window_the_user_closes_while_its_device_restarts_does_not_come_back() {
    run("stays::closed_window_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn closed_window_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    for (id, case) in cases().filter(|(_, case)| case.apart == Apart::Window) {
        let before = put(&workspace, &id, case, cx);
        let (_, window) = before.window.unwrap();
        tell_devices(&workspace, devices(&[], &["phone"]), cx);
        // By the button of the window itself, as the system asks it to close.
        assert!(VisualTestContext::from_window(window, cx).simulate_close());
        cx.executor().advance_clock(RELEASE_DELAY);
        tell_devices(&workspace, devices(&[(&id, "phone")], &[]), cx);
        let after = places(&workspace, cx);
        assert_eq!(after.window, None, "{case:?}");
        let tabs = match (&before.card, case.by_user) {
            (Some(_), _) => before.tabs,
            // The user had picked it in the list, which took its place as it was gone.
            (None, true) => vec![LIST],
            (None, false) => vec![],
        };
        assert_eq!((after.card, after.tabs), (before.card, tabs), "{case:?}");
    }
}

#[test]
fn a_device_the_user_closed_stays_closed_while_the_server_still_has_it() {
    run("stays::closed_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn closed_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    set_auto_float(false, cx);
    for (n, by_user) in [true, false].into_iter().enumerate() {
        let id = format!("closes-{n}");
        workspace.update(cx, |this, cx| {
            this.change_shell(|shell| shell.threads.push(thread(&id)), cx);
        });
        select(&workspace, &id, cx);
        tell_devices(&workspace, devices(&[], &["phone", "tablet"]), cx);
        let on = || devices(&[(&id, "phone")], &["tablet"]);
        tell_devices(&workspace, on(), cx);
        workspace.update(cx, |this, cx| {
            if by_user {
                let id = ThreadId(id.as_str().into());
                this.user_opens(id.as_str(), "phone", cx);
                this.user_picked(&id, &device("phone"), cx);
            }
            this.close_panel_tab(&device("phone").tab(), cx);
        });
        assert_eq!(places(&workspace, cx).tabs, [], "{by_user}");
        // Said again before the server has closed it, and as another one opens beside it.
        tell_devices(&workspace, on(), cx);
        assert_eq!(places(&workspace, cx).tabs, [], "{by_user}");
        let both = [(&*id, "phone"), (&*id, "tablet")];
        tell_devices(&workspace, devices(&both, &[]), cx);
        let tabs = places(&workspace, cx).tabs;
        assert_eq!(tabs, tabs_of(&["tablet"]), "{by_user}");
    }
}

/// An agent restarted the emulator that the user was moving the card of, the user left tern,
/// or another thread came on screen: the card is where the drag had it.
#[test]
fn a_card_stays_where_a_drag_that_ends_by_itself_had_it() {
    run("stays::dragged_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn dragged_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    cx.simulate_resize(size(px(1400.), px(900.)));
    cx.update(|window, _| window.activate_window());
    let running = |id: &str| {
        let mut state = devices(&[("a", id)], &[]);
        state.devices[0].name = "Pixel".into();
        state
    };
    select(&workspace, "a", cx);
    tell_devices(&workspace, devices(&[], &["Pixel"]), cx);
    tell_devices(&workspace, running("emulator-1"), cx);
    draw(cx);
    draw(cx);
    let by = point(px(-60.), px(-40.));
    for (n, ends) in ["let go", "restarts", "leaves tern", "another thread"]
        .into_iter()
        .enumerate()
    {
        let before = cards::corner(cx);
        let at = cards::drag(by, cx);
        assert_eq!(
            cards::corner(cx),
            before + by,
            "{ends}: it follows the pointer"
        );
        match n {
            0 => cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::default()),
            1 => tell_devices(&workspace, running("emulator-2"), cx),
            2 => {
                cx.deactivate_window();
                draw(cx);
                cx.update(|window, _| window.activate_window());
            }
            _ => {
                select(&workspace, "b", cx);
                select(&workspace, "a", cx);
            }
        }
        draw(cx);
        cards::go_on(at, cx);
        assert_eq!(cards::corner(cx), before + by, "{ends}: and stays there");
    }
}
