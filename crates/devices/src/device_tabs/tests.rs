use tern_protocol::device::DevicePlatform;

use super::*;
use crate::testing::fakes::{key, state, thread};

fn tabs_of(ids: &[&str]) -> Vec<PanelTab> {
    ids.iter().map(|id| key(id).tab()).collect()
}

/// A panel with `tabs`, the last in front.
fn panel(open: &[PanelTab]) -> Tabs {
    let mut tabs = Tabs::default();
    for tab in open {
        tabs.open(tab.clone(), &ToolLayout::default());
    }
    tabs
}

fn follow(known: &mut DeviceTabs, tabs: &mut Tabs, devices: &[&str], may_show_panel: bool) {
    let devices: Vec<_> = devices.iter().map(|id| key(id)).collect();
    let opening = Opening {
        layout: &ToolLayout::default(),
        may_show_panel,
    };
    // The user opened the devices called theirs.
    known.follow(tabs, &devices, opening, |device| {
        device.device_id.starts_with("theirs")
    });
}

fn file() -> PanelTab {
    PanelTab::File("a.rs".into())
}

#[test]
fn a_device_comes_forward_only_as_the_first_one() {
    let (mut known, mut tabs) = (DeviceTabs::default(), panel(&[file()]));
    follow(&mut known, &mut tabs, &["phone"], true);
    assert!(tabs.is_active(&key("phone").tab()));
    follow(&mut known, &mut tabs, &["phone", "tablet"], true);
    assert!(tabs.is_active(&key("phone").tab()));
    assert_eq!(tabs.tabs()[1..], tabs_of(&["phone", "tablet"]));
    // The server lists them in another order after one opens again.
    let before = tabs.clone();
    follow(&mut known, &mut tabs, &["tablet", "phone"], true);
    assert_eq!(tabs, before);
}

#[test]
fn a_panel_that_is_put_away_stays_so_where_a_device_shows_elsewhere() {
    let (mut known, mut tabs) = (DeviceTabs::default(), Tabs::default());
    follow(&mut known, &mut tabs, &["phone"], false);
    assert!(!tabs.is_shown());
    assert_eq!(tabs.tabs(), tabs_of(&["phone"]));
    tabs.close(&key("phone").tab());
    follow(&mut known, &mut tabs, &["phone"], true);
    assert!(tabs.is_active(&key("phone").tab()));
}

#[test]
fn a_hidden_tool_gives_no_device_a_tab() {
    let mut layout = ToolLayout::default();
    layout.hide(ToolTab::Device);
    for may_show_panel in [true, false] {
        let mut tabs = Tabs::default();
        let opening = Opening {
            layout: &layout,
            may_show_panel,
        };
        DeviceTabs::default().follow(&mut tabs, &[key("phone")], opening, |_| false);
        assert!(tabs.is_empty());
    }
}

#[test]
fn a_device_picked_in_the_list_opens_in_its_tab() {
    let empty = state(DevicePlatform::Ios, &[], &[]);
    let mut known = DeviceTabs::default();
    let mut tabs = panel(&[key("phone").tab(), LIST, file()]);
    // The answer can come before the state with its session.
    known.want(Known::of(&key("tablet"), &thread(), &empty), true);
    follow(&mut known, &mut tabs, &["phone"], true);
    assert!(tabs.contains(&LIST));
    follow(&mut known, &mut tabs, &["phone", "tablet"], true);
    assert_eq!(tabs.tabs()[..2], tabs_of(&["phone", "tablet"]));
    assert!(tabs.is_active(&key("tablet").tab()));
    assert!(!tabs.contains(&LIST));

    // One that has a tab keeps it, and the list goes.
    tabs.open(LIST, &ToolLayout::default());
    known.want(Known::of(&key("phone"), &thread(), &empty), true);
    follow(&mut known, &mut tabs, &["phone", "tablet"], true);
    assert_eq!(tabs.tabs()[..2], tabs_of(&["phone", "tablet"]));
    assert!(tabs.is_active(&key("phone").tab()));
    assert!(!tabs.contains(&LIST));
}

#[test]
fn a_device_that_restarts_in_front_is_in_front_again() {
    let both = ["phone", "tablet"];
    let restart = |turned: bool| {
        let mut tabs = panel(&tabs_of(&["tablet", "phone"]));
        let mut known = DeviceTabs::default();
        follow(&mut known, &mut tabs, &["tablet"], true);
        assert!(tabs.is_active(&key("tablet").tab()));
        if turned {
            // The user went to another tab meanwhile.
            known.turned_to_tab();
        }
        follow(&mut known, &mut tabs, &both, true);
        tabs.active().cloned()
    };
    assert_eq!(restart(false), Some(key("phone").tab()));
    assert_eq!(restart(true), Some(key("tablet").tab()));
}

#[test]
fn a_device_the_user_closed_does_not_come_forward_as_it_opens_again() {
    let mut tabs = panel(&tabs_of(&["tablet", "phone"]));
    let mut known = DeviceTabs::default();
    known.close(&key("phone"), &mut tabs);
    follow(&mut known, &mut tabs, &["tablet"], true);
    follow(&mut known, &mut tabs, &["tablet", "phone"], true);
    assert_eq!(tabs.tabs(), tabs_of(&["tablet", "phone"]));
    assert!(tabs.is_active(&key("tablet").tab()));
}

#[test]
fn the_list_takes_the_place_of_the_last_device_picked_there() {
    let start = || {
        let mut tabs = panel(&[file(), key("theirs").tab()]);
        let mut known = DeviceTabs::default();
        follow(&mut known, &mut tabs, &[], true);
        assert_eq!(tabs.tabs(), [file(), LIST]);
        (known, tabs)
    };
    // It is back.
    let (mut known, mut tabs) = start();
    follow(&mut known, &mut tabs, &["theirs"], true);
    assert_eq!(tabs.tabs(), [file(), key("theirs").tab()]);
    // The user had turned it off.
    let (mut known, mut tabs) = start();
    known.close(&key("theirs"), &mut tabs);
    assert_eq!(tabs.tabs(), [file()]);

    // Beside another device it only closes, and so does an agent's.
    let mut tabs = panel(&tabs_of(&["theirs", "phone"]));
    follow(&mut DeviceTabs::default(), &mut tabs, &["phone"], true);
    assert_eq!(tabs.tabs(), tabs_of(&["phone"]));
    follow(&mut DeviceTabs::default(), &mut tabs, &[], true);
    assert!(tabs.is_empty());
}

#[test]
fn going_back_to_the_devices_goes_to_the_one_shown_last() {
    let mut tabs = panel(&tabs_of(&["phone", "tablet", "tv"]));
    let mut known = DeviceTabs::default();
    assert_eq!(known.last(&tabs), Some(key("tv")));
    tabs.activate(&key("phone").tab());
    known.note_shown(&tabs);
    tabs.open(file(), &ToolLayout::default());
    known.note_shown(&tabs);
    assert_eq!(known.last(&tabs), Some(key("phone")));
    tabs.close(&key("phone").tab());
    assert_eq!(known.last(&tabs), Some(key("tv")));
}

#[test]
fn an_emulator_the_user_wants_in_the_panel_is_known_with_another_id() {
    let running = |id| state(DevicePlatform::Android, &[(id, "Pixel")], &[id]);
    let mut known = DeviceTabs::default();
    let emulator = Known::of(&key("emulator-5554"), &thread(), &running("emulator-5554"));
    known.want(emulator, false);
    known.know_again(&thread(), &running("emulator-5556"));
    assert!(known.is_wanted(&key("emulator-5556")));
    assert!(!known.is_wanted(&key("emulator-5554")));
}

#[test]
fn the_tools_have_one_tab_for_the_device_asked_about_last() {
    let (mut known, mut tabs) = (DeviceTabs::default(), panel(&[file()]));
    let layout = ToolLayout::default();
    let running = |id| state(DevicePlatform::Android, &[(id, "Pixel")], &[id]);
    let on = running("emulator-5554");
    let phone = Known::of(&key("emulator-5554"), &thread(), &on);
    known.show_tools(Known::of(&key("other"), &thread(), &on), &mut tabs, &layout);
    known.show_tools(phone, &mut tabs, &layout);
    assert_eq!(tabs.tabs(), [file(), TOOLS]);
    assert_eq!(known.tools(&tabs), Some(&key("emulator-5554")));

    // An emulator that is back with another id has its tab still.
    known.know_again(&thread(), &running("emulator-5556"));
    let floats = |device: &DeviceKey| *device == key("emulator-5556");
    known.follow_tools(&mut tabs, floats);
    assert_eq!(known.tools(&tabs), Some(&key("emulator-5556")));
    known.follow_tools(&mut tabs, |_| false);
    assert_eq!((tabs.tabs(), known.tools(&tabs)), (&[file()][..], None));

    // One that the user closed by itself is about no device any more.
    known.show_tools(
        Known::of(&key("emulator-5556"), &thread(), &on),
        &mut tabs,
        &layout,
    );
    tabs.close(&TOOLS);
    assert_eq!(known.tools(&tabs), None);
}
