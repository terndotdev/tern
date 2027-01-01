use tern_protocol::device::BootingDevice;

use super::*;
use crate::mini_player::{Players, Source};
use crate::testing::fakes::{key, state, thread};

/// An emulator runs as `emulator-5554` or the next free number, and is listed
/// by its name while it is off.
#[test]
fn an_emulator_is_known_by_its_name_when_it_comes_back_with_another_id() {
    let android = DevicePlatform::Android;
    let mut device = key("emulator-5554");
    let mut seat = Seat::default();
    let running = state(android, &[("emulator-5554", "Pixel")], &["emulator-5554"]);
    let now = Instant::now();
    let mut follow = |state: &DeviceServiceState| {
        seat.follow(&mut device, &thread(), state, now);
        (device.clone(), seat.clone())
    };
    let (_, seat) = follow(&running);
    assert!(seat.is_open() && seat.waits_until().is_none());

    let off = state(android, &[("Pixel", "Pixel")], &[]);
    let (_, seat) = follow(&off);
    assert!(seat.waits_until().is_some());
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
    let (_, seat) = follow(&starting);
    assert!(seat.waits_until().is_none() && seat.is_waiting() && seat.is_taken());

    // Another emulator took its number meanwhile.
    let listed = [("emulator-5554", "Tablet"), ("emulator-5556", "Pixel")];
    let other = state(android, &listed, &["emulator-5554"]);
    let (_, seat) = follow(&other);
    assert!(seat.waits_until().is_some() && !seat.is_open());
    let back = state(android, &listed, &["emulator-5554", "emulator-5556"]);
    let (device, seat) = follow(&back);
    assert!(seat.is_open());
    assert_eq!(device, key("emulator-5556"));
}

#[test]
fn simulators_of_one_name_are_told_apart_by_their_ids() {
    let ios = DevicePlatform::Ios;
    let listed = [("one", "iPhone"), ("two", "iPhone")];
    let (mut device, mut seat) = (key("one"), Seat::default());
    for open in ["one", "two"] {
        let said = state(ios, &listed, &[open]);
        seat.follow(&mut device, &thread(), &said, Instant::now());
        assert_eq!(seat.is_open(), open == "one");
    }
    assert!(seat.is_waiting());
}

#[test]
fn a_wait_ends_once_and_only_for_the_restart_it_began_with() {
    let ios = DevicePlatform::Ios;
    let (open, off) = (
        state(ios, &[("phone", "iPhone")], &["phone"]),
        state(ios, &[("phone", "iPhone")], &[]),
    );
    let (mut device, mut seat) = (key("phone"), Seat::default());
    let began = Instant::now();
    let second = Duration::from_secs(1);
    seat.follow(&mut device, &thread(), &off, began);
    // The same news again puts its end off no further.
    seat.follow(&mut device, &thread(), &off, began + second);
    let first = seat.waits_until().unwrap();
    assert_eq!(first, began + RESTART_WAIT);
    seat.follow(&mut device, &thread(), &open, began + second);
    seat.follow(&mut device, &thread(), &off, began + 2 * second);
    assert!(!seat.end_wait(first) && seat.is_waiting());
    let end = first + 2 * second;
    assert!(seat.end_wait(end) && !seat.shows());
    // Later news of it off or starting brings nothing back on its own.
    seat.follow(&mut device, &thread(), &off, end);
    assert!(!seat.shows() && !seat.end_wait(end + RESTART_WAIT));
    seat.follow(&mut device, &thread(), &open, end);
    assert!(seat.is_open());
}

#[test]
fn a_device_the_server_does_not_list_any_more_is_not_waited_for() {
    let (mut device, mut seat) = (key("phone"), Seat::default());
    let none = DeviceServiceState::default();
    seat.follow(&mut device, &thread(), &none, Instant::now());
    assert!(!seat.shows() && seat.waits_until().is_none());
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
    let now = Instant::now();
    players.follow(&state(ios, &listed, &[]), |thread| Some(thread), now);
    assert_eq!(players.waits_until(), Some(now + RESTART_WAIT));
    assert!(players.floats(&thread(), &phone));
    players.offer(thread(), key("tablet"));
    assert!(players.floats(&thread(), &tablet));
    let both = state(ios, &listed, &["phone", "tablet"]);
    players.follow(&both, |thread| Some(thread), now);
    assert!(players.floats(&thread(), &tablet));

    // Another server's news is not about this thread.
    players.follow(&state(ios, &listed, &[]), |_| None, now);
    assert!(players.is_taken(&thread()) && players.waits_until().is_none());
}

/// The user closes a device they opened, which closes on the server too. One
/// that the agent opens right after is there to be seen.
#[test]
fn a_device_that_closes_as_the_user_asked_is_free_to_open_again() {
    let ios = DevicePlatform::Ios;
    let listed = [("phone", "iPhone")];
    let follow = |players: &mut Players<ThreadId>, open: &[&str]| {
        let said = state(ios, &listed, open);
        players.follow(&said, |thread| Some(thread), Instant::now());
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
