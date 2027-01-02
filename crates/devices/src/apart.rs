//! Where the screens of the threads show apart from their panels: each thread has one card
//! over its conversation, and one window of its own is open at a time. Only the user moves
//! them, and a device that restarts is back where they had it.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use tern_core::{Instant, Unique};
use tern_protocol::device::DeviceServiceState;
use tern_protocol::ids::ThreadId;

use crate::DeviceKey;
use crate::mini_player::{self, Players, Source};
use crate::seat::Seat;

/// Where a screen shows apart from the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Apart {
    /// Over the conversation.
    Card,
    /// In a window of its own.
    Window,
}

/// What the user does with the card of a thread by the buttons on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardAct {
    /// Shows what the card shows in the panel again.
    ToPanel,
    /// Shows it in a window of its own, or closes that window when it is open.
    ToggleWindow,
    /// Shows the tools of its device in a tab of the panel, or closes that when it is open.
    ToggleTools,
    /// Puts the card away, and lets go of what it shows as closing its tab would.
    Close,
}

/// One window that a screen opened in, also as it closes and opens again with its device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowId(Unique);

/// The window of a screen, for whoever opens it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenWindow {
    pub id: WindowId,
    pub source: Source,
    /// Not while its device is gone. It closed then, and opens where it was once that is
    /// back.
    pub is_open: bool,
}

/// The window, and whether its device is there.
#[derive(Debug)]
struct Separate {
    window: ScreenWindow,
    seat: Seat,
}

impl Separate {
    /// Whether it shows its screen, or is about to again.
    fn shows(&self) -> bool {
        if self.window.is_open {
            self.seat.shows()
        } else {
            self.seat.is_open()
        }
    }
}

/// What shows apart from the panels of every server's threads. `K` names a thread and `S` a
/// server.
#[derive(Debug)]
pub struct Screens<K, S> {
    pub cards: Players<K>,
    window: Option<Separate>,
    /// The devices that each server's threads had open as it said so last, to tell those
    /// opened since. A server that said nothing yet is missing.
    had_open: HashMap<S, HashSet<(ThreadId, DeviceKey)>>,
}

impl<K: Eq + Hash, S: Eq + Hash> Screens<K, S> {
    pub fn none() -> Self {
        Self {
            cards: Players::default(),
            window: None,
            had_open: HashMap::new(),
        }
    }

    /// The window, also while it is closed until its device is back.
    pub fn window(&self) -> Option<&ScreenWindow> {
        self.window.as_ref().map(|separate| &separate.window)
    }

    /// Whether `source` shows in a window of its own.
    pub fn in_window(&self, source: &Source) -> bool {
        self.window()
            .is_some_and(|window| window.is_open && window.source == *source)
    }

    /// The device in the window, also while it may restart, or the one that is back since
    /// its window closed.
    pub fn window_device(&self) -> Option<&DeviceKey> {
        let separate = self.window.as_ref().filter(|separate| separate.shows())?;
        match &separate.window.source {
            Source::Device(device) => Some(device),
            Source::MacApp => None,
        }
    }

    /// Whether the window shows something, waits for a device that starts, or opens again
    /// for one that is back.
    pub fn window_is_taken(&self) -> bool {
        self.window.as_ref().is_some_and(|separate| {
            separate.seat.is_open() || (separate.window.is_open && separate.seat.is_taken())
        })
    }

    /// Whether `device` is on `thread`'s card or in the window as the last of one that
    /// closed and may restart.
    pub fn is_waiting(&self, thread: &K, device: &DeviceKey) -> bool {
        let source = Source::Device(device.clone());
        let card = self.cards.get(thread);
        card.is_some_and(|card| card.source == source && card.is_waiting())
            || (self.in_window(&source)
                && (self.window.as_ref()).is_some_and(|separate| separate.seat.is_waiting()))
    }

    /// Opens a window for `source`, in place of any other.
    pub fn open_window(&mut self, source: Source) {
        let window = ScreenWindow {
            id: WindowId(Unique::fresh()),
            source,
            is_open: true,
        };
        self.window = Some(Separate {
            window,
            seat: Seat::default(),
        });
    }

    pub fn close_window(&mut self) {
        self.window = None;
    }

    /// Another thread comes on screen, or none. The window goes along unless its device is
    /// not there.
    pub fn leave_thread(&mut self) {
        self.window
            .take_if(|separate| !separate.window.is_open || !separate.seat.is_open());
    }

    /// Closes the window of a device that did not come back, and opens it again for one that
    /// did. It is gone for good where nothing draws its screen, as `is_drawn` says, such as
    /// on a thread that does not have it.
    pub fn settle_window(&mut self, is_drawn: impl FnOnce(&Source) -> bool) {
        if let Some(separate) = &mut self.window {
            separate.window.is_open = separate.shows();
        }
        self.window
            .take_if(|separate| separate.window.is_open && !is_drawn(&separate.window.source));
    }

    /// Notes that the user closed `device` on `thread`, the one on screen, as
    /// [`Players::put_away`] does.
    pub fn put_away(&mut self, thread: K, device: DeviceKey, closing: bool) {
        let source = Source::Device(device.clone());
        let in_window = self.window.as_ref();
        let in_window = in_window
            .filter(|separate| separate.window.is_open && separate.window.source == source);
        let seat = in_window.map(|separate| separate.seat.clone());
        self.cards.put_away(thread, device, seat, closing);
    }

    /// Takes in what `server` says of its devices. `thread_of` names the thread of a card on
    /// that server, and is `None` for another's. `on_screen` is the thread that the window is
    /// about, if that is on it. Gives the devices opened since the server said so last, each
    /// with its thread.
    pub fn follow(
        &mut self,
        server: S,
        state: &DeviceServiceState,
        thread_of: impl Fn(&K) -> Option<&ThreadId>,
        on_screen: Option<&ThreadId>,
        now: Instant,
    ) -> Vec<(ThreadId, DeviceKey)> {
        self.cards.follow(state, thread_of, now);
        if let (Some(thread), Some(separate)) = (on_screen, &mut self.window)
            && let Source::Device(device) = &mut separate.window.source
        {
            separate.seat.follow(device, thread, state, now);
        }
        let open = state.sessions.iter();
        let open = open.map(|open| (open.thread_id.clone(), DeviceKey::of_session(open)));
        let open: HashSet<_> = open.collect();
        let opened = mini_player::opened(self.had_open.get(&server), &open);
        self.had_open.insert(server, open);
        opened
    }

    /// When the first wait for a device is over, if there is one.
    pub fn waits_until(&self) -> Option<Instant> {
        let window = self.window.as_ref();
        let window = window.and_then(|separate| separate.seat.waits_until());
        self.cards.waits_until().into_iter().chain(window).min()
    }

    /// Ends the waits that are over by `now`, and says whether a card or the window has
    /// nothing to show since.
    pub fn end_waits(&mut self, now: Instant) -> bool {
        let window = self.window.as_mut();
        let window = window.is_some_and(|separate| separate.seat.end_wait(now));
        self.cards.end_waits(now) || window
    }
}

#[cfg(test)]
mod tests {
    use tern_protocol::device::DevicePlatform;

    use super::*;
    use crate::seat::RESTART_WAIT;
    use crate::testing::fakes::{key, state, thread};

    const SERVER: &str = "server";

    fn phone() -> Source {
        Source::Device(key("phone"))
    }

    fn say(screens: &mut Screens<ThreadId, &str>, open: &[&str], now: Instant) {
        let said = state(DevicePlatform::Ios, &[("phone", "iPhone")], open);
        screens.follow(SERVER, &said, |thread| Some(thread), Some(&thread()), now);
    }

    #[test]
    fn a_window_closes_with_its_device_and_is_the_same_once_that_is_back() {
        let now = Instant::now();
        let mut screens = Screens::none();
        say(&mut screens, &["phone"], now);
        screens.open_window(phone());
        let opened = screens.window().unwrap().clone();
        assert!(opened.is_open && screens.window_is_taken());

        // It shows the last of the device for as long as that may restart.
        say(&mut screens, &[], now);
        let later = now + RESTART_WAIT;
        assert_eq!(screens.waits_until(), Some(later));
        assert!(screens.is_waiting(&thread(), &key("phone")));
        assert!(!screens.window_is_taken());
        assert!(!screens.end_waits(later - std::time::Duration::from_millis(1)));
        screens.settle_window(|_| true);
        assert!(screens.in_window(&phone()));
        assert!(screens.end_waits(later) && !screens.end_waits(later));
        screens.settle_window(|_| true);
        assert_eq!(screens.window_device(), None);
        let closed = ScreenWindow {
            is_open: false,
            ..opened.clone()
        };
        assert_eq!(screens.window(), Some(&closed));

        say(&mut screens, &["phone"], later);
        assert_eq!(screens.window_device(), Some(&key("phone")));
        assert!(screens.window_is_taken() && !screens.in_window(&phone()));
        screens.settle_window(|_| true);
        assert_eq!(screens.window(), Some(&opened));

        // Opened anew it is another one.
        screens.open_window(phone());
        assert_ne!(screens.window().unwrap().id, opened.id);
    }

    #[test]
    fn a_window_goes_with_the_thread_that_has_its_device() {
        let now = Instant::now();
        let mut screens = Screens::none();
        say(&mut screens, &["phone"], now);
        // The next thread has it too, or does not.
        screens.open_window(phone());
        screens.leave_thread();
        screens.settle_window(|_| true);
        assert!(screens.in_window(&phone()));
        screens.settle_window(|_| false);
        assert_eq!(screens.window(), None);

        // One that waits for its device is of the thread it was opened on.
        for waited in [false, true] {
            screens.open_window(phone());
            say(&mut screens, &[], now);
            if waited {
                screens.end_waits(now + RESTART_WAIT);
                screens.settle_window(|_| true);
                assert!(screens.window().is_some());
            }
            screens.leave_thread();
            assert_eq!(screens.window(), None);
            say(&mut screens, &["phone"], now);
        }

        // The mirrored Mac app shows with every thread.
        screens.open_window(Source::MacApp);
        say(&mut screens, &[], now);
        screens.leave_thread();
        assert!(screens.in_window(&Source::MacApp) && screens.window_is_taken());
        assert_eq!(screens.waits_until(), None);
    }

    #[test]
    fn the_first_word_of_a_server_opens_nothing() {
        let now = Instant::now();
        let mut screens: Screens<ThreadId, _> = Screens::none();
        let mut opened = |server, open: &[&str]| {
            let listed = [("phone", "iPhone"), ("tablet", "iPad")];
            let said = state(DevicePlatform::Ios, &listed, open);
            screens.follow(server, &said, |_| None, None, now)
        };
        assert_eq!(opened("one", &["phone"]), []);
        assert_eq!(opened("two", &["phone", "tablet"]), []);
        let both = opened("one", &["phone", "tablet"]);
        assert_eq!(both, [(thread(), key("tablet"))]);
        assert_eq!(opened("one", &["phone", "tablet"]), []);
    }
}
