use tern_protocol::device::{BootingDevice, DeviceSession, DeviceSummary};

use super::*;
use crate::mini_player::{Players, Source};

fn key(id: &str) -> DeviceKey {
    DeviceKey {
        host_id: "local".into(),
        device_id: id.into(),
    }
}

fn thread() -> ThreadId {
    ThreadId("thread".into())
}

/// A server that lists `devices`, as pairs of an id and a name, and has those
/// of the ids in `open` open on the thread.
fn state(platform: DevicePlatform, devices: &[(&str, &str)], open: &[&str]) -> DeviceServiceState {
    DeviceServiceState {
        devices: devices
            .iter()
            .map(|(id, name)| DeviceSummary {
                host_id: "local".into(),
                id: (*id).into(),
                platform,
                name: (*name).into(),
                version: String::new(),
                booted: open.contains(id),
                physical: false,
            })
            .collect(),
        sessions: open
            .iter()
            .map(|id| DeviceSession {
                thread_id: thread(),
                host_id: "local".into(),
                device_id: (*id).into(),
                platform,
            })
            .collect(),
        ..DeviceServiceState::default()
    }
}

/// An emulator runs as `emulator-5554` or the next free number, and is listed
/// by its name while it is off.
#[test]
fn an_emulator_is_known_by_its_name_when_it_comes_back_with_another_id() {
    let android = DevicePlatform::Android;
    let mut device = key("emulator-5554");
    let mut seat = Seat::default();
    let running = state(android, &[("emulator-5554", "Pixel")], &["emulator-5554"]);
    assert_eq!(seat.follow(&mut device, &thread(), &running), None);

    let off = state(android, &[("Pixel", "Pixel")], &[]);
    assert!(seat.follow(&mut device, &thread(), &off).is_some());
    let starting = DeviceServiceState {
        booting_devices: vec![BootingDevice {
            host_id: "local".into(),
            id: "Pixel".into(),
            platform: android,
            name: "Pixel".into(),
            thread_id: thread(),
        }],
        ..off
    };
    assert_eq!(seat.follow(&mut device, &thread(), &starting), None);
    assert!(seat.is_waiting() && seat.is_taken());

    // Another emulator took its number meanwhile.
    let listed = [("emulator-5554", "Tablet"), ("emulator-5556", "Pixel")];
    let other = state(android, &listed, &["emulator-5554"]);
    assert!(seat.follow(&mut device, &thread(), &other).is_some());
    assert!(!seat.is_open());
    let back = state(android, &listed, &["emulator-5554", "emulator-5556"]);
    assert_eq!(seat.follow(&mut device, &thread(), &back), None);
    assert!(seat.is_open());
    assert_eq!(device, key("emulator-5556"));
}

#[test]
fn simulators_of_one_name_are_told_apart_by_their_ids() {
    let ios = DevicePlatform::Ios;
    let listed = [("one", "iPhone"), ("two", "iPhone")];
    let (mut device, mut seat) = (key("one"), Seat::default());
    seat.follow(&mut device, &thread(), &state(ios, &listed, &["one"]));
    let wait = seat.follow(&mut device, &thread(), &state(ios, &listed, &["two"]));
    assert!(wait.is_some() && !seat.is_open());
}

#[test]
fn a_wait_ends_once_and_only_for_the_restart_it_began_with() {
    let ios = DevicePlatform::Ios;
    let (open, off) = (
        state(ios, &[("phone", "iPhone")], &["phone"]),
        state(ios, &[("phone", "iPhone")], &[]),
    );
    let (mut device, mut seat) = (key("phone"), Seat::default());
    let first = seat.follow(&mut device, &thread(), &off).unwrap();
    // The same news again begins no new wait.
    assert_eq!(seat.follow(&mut device, &thread(), &off), None);
    seat.follow(&mut device, &thread(), &open);
    let second = seat.follow(&mut device, &thread(), &off).unwrap();
    assert!(!seat.give_up(first) && seat.is_waiting());
    assert!(seat.give_up(second) && !seat.shows());
    // Later news of it off or starting brings nothing back on its own.
    assert_eq!(seat.follow(&mut device, &thread(), &off), None);
    assert!(!seat.shows());
    seat.follow(&mut device, &thread(), &open);
    assert!(seat.is_open());
}

#[test]
fn a_device_the_server_does_not_list_any_more_is_not_waited_for() {
    let (mut device, mut seat) = (key("phone"), Seat::default());
    let none = DeviceServiceState::default();
    assert_eq!(seat.follow(&mut device, &thread(), &none), None);
    assert!(!seat.shows());
}

#[test]
fn a_card_gives_way_to_another_device_only_while_its_own_is_gone() {
    let ios = DevicePlatform::Ios;
    let listed = [("phone", "iPhone"), ("tablet", "iPad")];
    let (phone, tablet) = (Source::Device(key("phone")), Source::Device(key("tablet")));
    let mut players = Players::default();
    players.offer(thread(), key("phone"));
    players.offer(thread(), key("tablet"));
    assert!(players.floats(&thread(), &phone));

    // The agent closed the phone, and opens the tablet in its place.
    let waits = players.follow(&state(ios, &listed, &[]), |thread| Some(thread));
    assert_eq!(waits.len(), 1);
    assert!(players.floats(&thread(), &phone));
    players.offer(thread(), key("tablet"));
    assert!(players.floats(&thread(), &tablet));
    players.follow(&state(ios, &listed, &["phone", "tablet"]), |thread| {
        Some(thread)
    });
    assert!(players.floats(&thread(), &tablet));

    // Another server's news is not about this thread.
    assert!(
        players
            .follow(&state(ios, &listed, &[]), |_| None)
            .is_empty()
    );
    assert!(players.is_taken(&thread()));
}

/// The user closes a device they opened, which closes on the server too. One
/// that the agent opens right after is there to be seen.
#[test]
fn a_device_that_closes_as_the_user_asked_is_free_to_open_again() {
    let ios = DevicePlatform::Ios;
    let listed = [("phone", "iPhone")];
    let follow = |players: &mut Players<ThreadId>, open: &[&str]| {
        players.follow(&state(ios, &listed, open), |thread| Some(thread));
        players.is_put_away(&thread(), &key("phone"))
    };
    for closing in [true, false] {
        let mut players = Players::default();
        players.open(thread(), Source::Device(key("phone")));
        players.put_away(thread(), key("phone"), None, closing);
        assert!(players.get(&thread()).is_none());
        assert!(follow(&mut players, &["phone"]));
        assert_eq!(follow(&mut players, &[]), !closing);
        assert_eq!(follow(&mut players, &["phone"]), !closing);
    }
}
