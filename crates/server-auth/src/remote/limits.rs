//! How often a client on another computer may try. Anyone can knock on a public address, so
//! what it takes to check a pairing code or a credential is rationed by where it came from:
//!
//! - **Pairing** is refused before the code is looked at, once an address has tried too often
//!   or has failed too many times in a row. Each further failure doubles the wait.
//! - **Credentials**, for a ticket, a socket or a route, are looked at first, so a device that
//!   holds one is never kept out by what others on its network tried. An address that keeps
//!   failing is told to wait instead of why it failed.
//! - **Everyone together** may try only so many codes, since each one asks the database, and
//!   one visitor can come from many addresses.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Mutex, PoisonError};

/// Pairing attempts an address may make at once, and how long until it has another.
const PAIRING: Rate = Rate::new(10, 6_000);
/// The same for every address together.
const PAIRING_EVERYONE: Rate = Rate::new(120, 500);
/// Tickets an address may take at once, and how long until it has another. A device takes one
/// for each connection, and several can share an address.
const TICKETS: Rate = Rate::new(120, 500);

/// How many failures in a row pass before an address must wait.
const FREE_PAIRING_FAILURES: u32 = 5;
const FREE_CREDENTIAL_FAILURES: u32 = 20;
/// The first wait, which doubles with each failure after it up to the longest.
const FIRST_WAIT_MS: i64 = 30_000;
const LONGEST_WAIT_MS: i64 = 60 * 60 * 1000;

/// How many addresses are remembered, and how long one is after it last tried.
const MAX_SOURCES: usize = 4096;
const REMEMBER_MS: i64 = 2 * LONGEST_WAIT_MS;

/// A bucket's size and how long one token takes to come back.
#[derive(Clone, Copy)]
struct Rate {
    burst: f64,
    every_ms: f64,
}

impl Rate {
    const fn new(burst: u32, every_ms: u32) -> Self {
        Self {
            burst: burst as f64,
            every_ms: every_ms as f64,
        }
    }
}

/// Tokens left, as of a time.
#[derive(Clone, Copy)]
struct Bucket {
    tokens: f64,
    at_ms: i64,
}

impl Bucket {
    fn full(rate: Rate, now_ms: i64) -> Self {
        Self {
            tokens: rate.burst,
            at_ms: now_ms,
        }
    }

    /// Takes a token, or says how long until there is one.
    fn take(&mut self, rate: Rate, now_ms: i64) -> Result<(), Limited> {
        // The clock may have been set back.
        let passed = (now_ms - self.at_ms).max(0) as f64;
        self.tokens = (self.tokens + passed / rate.every_ms).min(rate.burst);
        self.at_ms = now_ms;
        if self.tokens < 1.0 {
            let wait_ms = (1.0 - self.tokens) * rate.every_ms;
            return Err(Limited {
                wait_ms: wait_ms.ceil() as i64,
            });
        }
        self.tokens -= 1.0;
        Ok(())
    }
}

/// Failures in a row, and the wait they brought.
#[derive(Clone, Copy, Default)]
struct Failures {
    count: u32,
    until_ms: i64,
}

impl Failures {
    fn add(&mut self, free: u32, now_ms: i64) {
        self.count = self.count.saturating_add(1);
        if let Some(over) = self.count.checked_sub(free) {
            let wait_ms = FIRST_WAIT_MS
                .saturating_mul(1 << over.min(20))
                .min(LONGEST_WAIT_MS);
            self.until_ms = now_ms + wait_ms;
        }
    }

    fn wait(&self, now_ms: i64) -> Option<Limited> {
        // No wait is longer than the longest, even when the clock was set back.
        let wait_ms = (self.until_ms - now_ms).min(LONGEST_WAIT_MS);
        (wait_ms > 0).then_some(Limited { wait_ms })
    }
}

struct Source {
    pairing: Bucket,
    tickets: Bucket,
    pairing_failures: Failures,
    credential_failures: Failures,
    seen_ms: i64,
}

impl Source {
    fn new(now_ms: i64) -> Self {
        Self {
            pairing: Bucket::full(PAIRING, now_ms),
            tickets: Bucket::full(TICKETS, now_ms),
            pairing_failures: Failures::default(),
            credential_failures: Failures::default(),
            seen_ms: now_ms,
        }
    }

    fn waits(&self, now_ms: i64) -> bool {
        self.pairing_failures.wait(now_ms).is_some()
            || self.credential_failures.wait(now_ms).is_some()
    }
}

/// A client has to wait before it may try again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limited {
    pub wait_ms: i64,
}

impl Limited {
    /// Whole seconds to wait, as `Retry-After` counts them.
    pub fn seconds(self) -> i64 {
        (self.wait_ms + 999).div_euclid(1000).max(1)
    }
}

#[derive(Default)]
struct State {
    sources: HashMap<IpAddr, Source>,
    everyone: Option<Bucket>,
}

/// The attempts a listener remembers.
#[derive(Default)]
pub struct Limits(Mutex<State>);

/// The address attempts are counted by. A person's IPv6 network is a /64, so one visitor has
/// all of its addresses. In a tailnet all devices share one, and each has an address of its own.
/// The helper in front of the listener counts connections the same way (`tailnet/internal/caps`).
fn counted(source: IpAddr) -> IpAddr {
    match source.to_canonical() {
        IpAddr::V6(address) if !of_a_tailnet(address) => {
            let [a, b, c, d, ..] = address.segments();
            Ipv6Addr::new(a, b, c, d, 0, 0, 0, 0).into()
        }
        address => address,
    }
}

/// Whether `address` is of `fd7a:115c:a1e0::/48`, which Tailscale gives the devices of its
/// tailnets. Nobody on the public internet has such an address.
fn of_a_tailnet(address: Ipv6Addr) -> bool {
    address.segments().starts_with(&[0xfd7a, 0x115c, 0xa1e0])
}

impl State {
    fn source(&mut self, source: IpAddr, now_ms: i64) -> &mut Source {
        let source = counted(source);
        if self.sources.len() >= MAX_SOURCES && !self.sources.contains_key(&source) {
            self.forget(now_ms);
        }
        let entry = self
            .sources
            .entry(source)
            .or_insert_with(|| Source::new(now_ms));
        entry.seen_ms = now_ms;
        entry
    }

    /// Makes room: drops the addresses that have not tried for long, else the one that tried
    /// longest ago, one that need not wait if there is any.
    fn forget(&mut self, now_ms: i64) {
        self.sources
            .retain(|_, source| now_ms - source.seen_ms < REMEMBER_MS);
        if self.sources.len() < MAX_SOURCES {
            return;
        }
        let oldest = self
            .sources
            .iter()
            .min_by_key(|(_, source)| (source.waits(now_ms), source.seen_ms))
            .map(|(address, _)| *address);
        if let Some(oldest) = oldest {
            self.sources.remove(&oldest);
        }
    }
}

impl Limits {
    fn with<T>(&self, act: impl FnOnce(&mut State) -> T) -> T {
        // Counts are plain numbers, so a panic elsewhere leaves none of them half written.
        act(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Counts an attempt to pair from `source`, before its code is looked at.
    pub fn pair(&self, source: IpAddr, now_ms: i64) -> Result<(), Limited> {
        self.with(|state| {
            let entry = state.source(source, now_ms);
            if let Some(limited) = entry.pairing_failures.wait(now_ms) {
                return Err(limited);
            }
            entry.pairing.take(PAIRING, now_ms)?;
            state
                .everyone
                .get_or_insert_with(|| Bucket::full(PAIRING_EVERYONE, now_ms))
                .take(PAIRING_EVERYONE, now_ms)
        })
    }

    /// `source` presented a code that pairs nothing.
    pub fn pairing_failed(&self, source: IpAddr, now_ms: i64) {
        self.with(|state| {
            let failures = &mut state.source(source, now_ms).pairing_failures;
            failures.add(FREE_PAIRING_FAILURES, now_ms);
            if failures.wait(now_ms).is_some() {
                tracing::warn!(%source, failures = failures.count, "limiting pairing attempts");
            }
        });
    }

    /// `source` paired, so its earlier failures were a person's typing.
    pub fn paired(&self, source: IpAddr, now_ms: i64) {
        self.with(|state| state.source(source, now_ms).pairing_failures = Failures::default());
    }

    /// Counts a ticket for a session that may have one.
    pub fn ticket(&self, source: IpAddr, now_ms: i64) -> Result<(), Limited> {
        self.with(|state| state.source(source, now_ms).tickets.take(TICKETS, now_ms))
    }

    /// `source` presented a credential that is not good. The wait when it keeps doing so.
    pub fn credential_failed(&self, source: IpAddr, now_ms: i64) -> Option<Limited> {
        self.with(|state| {
            let failures = &mut state.source(source, now_ms).credential_failures;
            // While it waits it is not asked to wait longer for trying.
            if let Some(limited) = failures.wait(now_ms) {
                return Some(limited);
            }
            failures.add(FREE_CREDENTIAL_FAILURES, now_ms);
            let limited = failures.wait(now_ms);
            if limited.is_some() {
                tracing::warn!(%source, failures = failures.count, "limiting refused credentials");
            }
            limited
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000_000;

    fn address(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn wrong_codes_are_refused_for_longer_each_time() {
        let limits = Limits::default();
        let visitor = address("203.0.113.7");
        let mut now = NOW;
        for _ in 0..FREE_PAIRING_FAILURES {
            assert_eq!(limits.pair(visitor, now), Ok(()));
            limits.pairing_failed(visitor, now);
        }
        let mut last = 0;
        for _ in 0..12 {
            let wait = limits.pair(visitor, now).unwrap_err().wait_ms;
            assert!(wait >= last && wait <= LONGEST_WAIT_MS, "{wait} {last}");
            last = wait;
            assert!(limits.pair(visitor, now + wait - 1).is_err());
            now += wait;
            assert_eq!(limits.pair(visitor, now), Ok(()));
            limits.pairing_failed(visitor, now);
        }
        assert_eq!(last, LONGEST_WAIT_MS);
        assert_eq!(limits.pair(address("203.0.113.8"), now), Ok(()));
    }

    #[test]
    fn pairing_forgives_earlier_mistakes() {
        let limits = Limits::default();
        let visitor = address("203.0.113.7");
        for _ in 0..FREE_PAIRING_FAILURES - 1 {
            limits.pairing_failed(visitor, NOW);
        }
        limits.paired(visitor, NOW);
        limits.pairing_failed(visitor, NOW);
        assert_eq!(limits.pair(visitor, NOW), Ok(()));
    }

    #[test]
    fn attempts_come_back_with_time() {
        let limits = Limits::default();
        let visitor = address("203.0.113.7");
        for _ in 0..10 {
            assert_eq!(limits.pair(visitor, NOW), Ok(()));
        }
        assert_eq!(
            limits.pair(visitor, NOW),
            Err(Limited { wait_ms: 6_000 }),
            "ten at once"
        );
        assert_eq!(limits.pair(visitor, NOW + 6_000), Ok(()));
        assert!(limits.pair(visitor, NOW + 6_000).is_err());
    }

    #[test]
    fn many_addresses_share_one_allowance_for_codes() {
        let limits = Limits::default();
        let tried = (0..=255)
            .filter(|last| {
                limits
                    .pair(address(&format!("203.0.113.{last}")), NOW)
                    .is_ok()
            })
            .count();
        assert_eq!(tried, 120);
    }

    #[test]
    fn one_ipv6_network_is_one_visitor() {
        let limits = Limits::default();
        for host in 0..FREE_PAIRING_FAILURES {
            limits.pairing_failed(address(&format!("2001:db8:1:2::{host:x}")), NOW);
        }
        assert!(limits.pair(address("2001:db8:1:2:ffff::1"), NOW).is_err());
        assert_eq!(limits.pair(address("2001:db8:1:3::1"), NOW), Ok(()));
        // The same IPv4 address however it is written.
        for _ in 0..FREE_PAIRING_FAILURES {
            limits.pairing_failed(address("203.0.113.7"), NOW);
        }
        assert!(limits.pair(address("::ffff:203.0.113.7"), NOW).is_err());
    }

    /// One phone that guessed codes kept every other device of the tailnet from pairing.
    #[test]
    fn each_device_of_a_tailnet_is_a_visitor_of_its_own() {
        let limits = Limits::default();
        let guessing = address("fd7a:115c:a1e0::1");
        for _ in 0..FREE_PAIRING_FAILURES {
            limits.pairing_failed(guessing, NOW);
        }
        assert!(limits.pair(guessing, NOW).is_err());
        assert_eq!(limits.pair(address("fd7a:115c:a1e0::2"), NOW), Ok(()));
        // The network beside Tailscale's is anyone's.
        for host in 0..FREE_PAIRING_FAILURES {
            limits.pairing_failed(address(&format!("fd7a:115c:a1e1::{host:x}")), NOW);
        }
        assert!(limits.pair(address("fd7a:115c:a1e1::ffff"), NOW).is_err());
    }

    #[test]
    fn refused_credentials_do_not_keep_a_good_one_out() {
        let limits = Limits::default();
        let network = address("203.0.113.7");
        let waits = (0..FREE_CREDENTIAL_FAILURES)
            .filter(|_| limits.credential_failed(network, NOW).is_some())
            .count();
        assert_eq!(waits, 1, "the last one brings a wait");
        assert_eq!(
            limits.credential_failed(network, NOW + 1),
            Some(Limited {
                wait_ms: FIRST_WAIT_MS - 1
            }),
            "trying while it waits does not lengthen it"
        );
        assert_eq!(limits.ticket(network, NOW), Ok(()));
        assert_eq!(limits.pair(network, NOW), Ok(()));
    }

    #[test]
    fn a_clock_set_back_does_not_keep_a_visitor_out() {
        let limits = Limits::default();
        let visitor = address("203.0.113.7");
        for _ in 0..FREE_PAIRING_FAILURES {
            limits.pairing_failed(visitor, NOW);
        }
        let earlier = NOW - 30 * 24 * 60 * 60 * 1000;
        let wait = limits.pair(visitor, earlier).unwrap_err().wait_ms;
        assert!(wait <= LONGEST_WAIT_MS, "{wait}");
    }

    #[test]
    fn a_flood_of_addresses_does_not_free_the_ones_that_wait() {
        let limits = Limits::default();
        let waiting = address("203.0.113.7");
        for _ in 0..FREE_PAIRING_FAILURES {
            limits.pairing_failed(waiting, NOW);
        }
        for visitor in 0..(MAX_SOURCES as u32 + 100) {
            let visitor = std::net::Ipv4Addr::from(0x0a00_0000 + visitor);
            let _ = limits.ticket(visitor.into(), NOW + 1);
        }
        assert!(limits.pair(waiting, NOW + 2).is_err());
        assert!(limits.0.lock().unwrap().sources.len() <= MAX_SOURCES);
    }

    #[test]
    fn a_wait_reads_in_whole_seconds() {
        assert_eq!(Limited { wait_ms: 1 }.seconds(), 1);
        assert_eq!(Limited { wait_ms: 30_000 }.seconds(), 30);
        assert_eq!(Limited { wait_ms: 30_001 }.seconds(), 31);
    }
}
