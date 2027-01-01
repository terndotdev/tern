//! The order of pinned threads, kept in fractional keys.
//!
//! Ported from `upstream/packages/shared/src/pinOrderKey.ts`: keys are
//! strings of `a` to `z` compared as plain strings, a smaller key higher,
//! optionally after a leading `0` tier. A key can always be made between two
//! others, so a move sends one key; when the keys are missing or corrupt, the
//! whole section is given fresh, evenly spread ones.

use jiff::Timestamp;
use tern_protocol::ids::ThreadId;
use tern_protocol::shell::ThreadShell;

use tern_core::Shell;

use crate::sections::pinned_threads;

const DIGITS: &[u8] = b"abcdefghijklmnopqrstuvwxyz";
const TIER: &str = "0";

fn digit_at(key: &str, index: usize) -> Option<u8> {
    key.as_bytes().get(index).copied()
}

fn is_valid(key: &str) -> bool {
    let key = key.strip_prefix(TIER).unwrap_or(key);
    !key.is_empty()
        && key.bytes().all(|byte| DIGITS.contains(&byte))
        // A trailing lowest digit leaves no room to sort right before it.
        && key.as_bytes().last() != Some(&DIGITS[0])
}

fn index_of(byte: u8) -> usize {
    DIGITS.iter().position(|&digit| digit == byte).unwrap_or(0)
}

/// The midpoint of two keys read as fractions in (0, 1), "" an open bound.
fn midpoint(a: &str, b: &str) -> String {
    if !b.is_empty() {
        let mut n = 0;
        while digit_at(a, n).unwrap_or(DIGITS[0]) == digit_at(b, n).unwrap_or(0) && n < b.len() {
            n += 1;
        }
        if n > 0 {
            let rest_a = a.get(n..).unwrap_or("");
            return format!("{}{}", &b[..n], midpoint(rest_a, &b[n..]));
        }
    }
    let digit_a = if a.is_empty() {
        0
    } else {
        index_of(a.as_bytes()[0])
    };
    let digit_b = if b.is_empty() {
        DIGITS.len()
    } else {
        index_of(b.as_bytes()[0])
    };
    if digit_b - digit_a > 1 {
        // `Math.round` of a half rounds up.
        let middle = (digit_a + digit_b).div_ceil(2);
        return (DIGITS[middle] as char).to_string();
    }
    if b.len() > 1 {
        return b[..1].to_owned();
    }
    let rest_a = a.get(1..).unwrap_or("");
    format!("{}{}", DIGITS[digit_a] as char, midpoint(rest_a, ""))
}

/// A key that sorts strictly between `before` and `after`, `None` bounds
/// being the top of the section and the end of its keyed run, or `None`
/// when the keys are corrupt or out of order.
pub fn key_between(before: Option<&str>, after: Option<&str>) -> Option<String> {
    let (a, b) = (before.unwrap_or(""), after.unwrap_or(""));
    if (!a.is_empty() && !is_valid(a)) || (!b.is_empty() && !is_valid(b)) {
        return None;
    }
    if !b.is_empty() && a >= b {
        return None;
    }
    if let Some(b) = b.strip_prefix(TIER) {
        let a = a.strip_prefix(TIER).unwrap_or(a);
        return Some(format!("{TIER}{}", midpoint(a, b)));
    }
    if let Some(a) = a.strip_prefix(TIER) {
        return Some(format!("{TIER}{}", midpoint(a, "")));
    }
    Some(midpoint(a, b))
}

/// `count` keys spread evenly, smallest first.
pub fn spread_keys(count: usize) -> Vec<String> {
    let base = DIGITS.len() as u64;
    let mut width = 2u32;
    let mut space = base.pow(width);
    while space <= (count as u64 + 1) * 2 {
        width += 1;
        space *= base;
    }
    let step = space as f64 / (count as f64 + 1.);
    (1..=count)
        .map(|i| {
            let mut value = (step * i as f64).round() as u64;
            if value.is_multiple_of(base) {
                value += 1;
            }
            let mut key = vec![0u8; width as usize];
            for slot in key.iter_mut().rev() {
                *slot = DIGITS[(value % base) as usize];
                value /= base;
            }
            key.into_iter().map(char::from).collect()
        })
        .collect()
}

/// The keys to send to move the pinned thread at `index` of `pinned`, in the
/// order the sidebar lists them, one place up or down. `reserved` holds the
/// keys other, unlisted threads keep, which a new key must not take. Empty
/// when it cannot move that way. One key when the neighbors' keys leave room;
/// else every listed thread whose key changes under fresh, evenly spread keys.
///
/// Ported from `planPinnedReorder` in
/// `upstream/packages/client-runtime/src/state/threadSort.ts`.
pub fn move_pinned(
    pinned: &[&ThreadShell],
    reserved: &[&str],
    index: usize,
    up: bool,
) -> Vec<(ThreadId, String)> {
    let target = if up {
        index.checked_sub(1)
    } else {
        Some(index + 1)
    };
    let Some(target) = target.filter(|&target| target < pinned.len()) else {
        return Vec::new();
    };
    let mut order: Vec<&ThreadShell> = pinned.to_vec();
    let moved = order.remove(index);
    order.insert(target, moved);
    let before = target.checked_sub(1).map(|at| order[at]);
    let after = order.get(target + 1).copied();
    // A neighbor without a key sorts after every keyed one, so a key between
    // the neighbors only works when each one is keyed or absent.
    let usable = |row: Option<&ThreadShell>| row.is_none_or(|row| row.pin_order_key.is_some());
    if usable(before) && usable(after) {
        let after_key = after.and_then(|row| row.pin_order_key.as_deref());
        let mut key = key_between(
            before.and_then(|row| row.pin_order_key.as_deref()),
            after_key,
        );
        while let Some(taken) = key.take_if(|key| reserved.contains(&key.as_str())) {
            key = key_between(Some(&taken), after_key);
        }
        if let Some(key) = key {
            return vec![(moved.id.clone(), key)];
        }
    }
    let keys = spread_keys(order.len() + reserved.len())
        .into_iter()
        .filter(|key| !reserved.contains(&key.as_str()));
    order
        .iter()
        .zip(keys)
        .filter(|(thread, key)| thread.pin_order_key.as_deref() != Some(key.as_str()))
        .map(|(thread, key)| (thread.id.clone(), key))
        .collect()
}

/// The key that puts a newly pinned thread at the top of the pinned list,
/// before the smallest key a pinned thread has. `None` when that key is
/// corrupt; the thread is then pinned without one.
///
/// Ported from `topOfPinnedRunOrderKey` in
/// `upstream/packages/shared/src/pinOrderKey.ts`.
pub fn top_key(shell: &Shell) -> Option<String> {
    let first = shell
        .threads
        .iter()
        .filter(|row| row.pinned_at.is_some())
        .filter_map(|row| row.pin_order_key.as_deref())
        .min();
    key_between(None, first)
}

/// The keys to send to move pinned `thread` one place up or down the
/// sidebar's pinned list; empty when it is not there or cannot move.
pub fn move_in(
    shell: &Shell,
    thread: &ThreadId,
    up: bool,
    now: Timestamp,
) -> Vec<(ThreadId, String)> {
    let pinned = pinned_threads(shell, now);
    let Some(index) = pinned.iter().position(|row| &row.id == thread) else {
        return Vec::new();
    };
    let reserved: Vec<&str> = shell
        .threads
        .iter()
        .filter(|row| !pinned.iter().any(|listed| listed.id == row.id))
        .filter_map(|row| row.pin_order_key.as_deref())
        .collect();
    move_pinned(&pinned, &reserved, index, up)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_between_sorts_between() {
        for (before, after) in [
            (None, None),
            (None, Some("n")),
            (Some("n"), None),
            (Some("b"), Some("c")),
            (Some("az"), Some("b")),
            (Some("mz"), Some("n")),
            (None, Some("0n")),
        ] {
            let key = key_between(before, after).unwrap();
            assert!(is_valid(&key), "{key:?} from {before:?}..{after:?}");
            if let Some(before) = before {
                assert!(before < key.as_str(), "{before} < {key}");
            }
            if let Some(after) = after {
                assert!(key.as_str() < after, "{key} < {after}");
            }
        }
    }

    #[test]
    fn corrupt_or_crossed_keys_give_none() {
        assert_eq!(key_between(Some("n"), Some("b")), None);
        assert_eq!(key_between(Some("N"), None), None);
        assert_eq!(key_between(None, Some("ba")), None);
    }

    #[test]
    fn spread_keys_are_valid_and_ordered() {
        let keys = spread_keys(30);
        assert_eq!(keys.len(), 30);
        assert!(keys.iter().all(|key| is_valid(key)));
        assert!(keys.windows(2).all(|pair| pair[0] < pair[1]));
    }

    fn thread(id: &str, key: Option<&str>) -> ThreadShell {
        let mut shell = Shell::default();
        include_str!("../../protocol/tests/fixtures/shell-stream.jsonl")
            .lines()
            .flat_map(|frame| tern_protocol::rpc::decode_frame(frame).unwrap())
            .flat_map(|message| match message {
                tern_protocol::rpc::ServerMessage::Chunk { values, .. } => values,
                other => panic!("expected only chunks, got {other:?}"),
            })
            .take(1)
            .for_each(|value| {
                shell.apply(serde_json::from_value(value).unwrap());
            });
        let mut row = shell.threads.remove(0);
        row.id = ThreadId(id.into());
        row.pin_order_key = key.map(str::to_owned);
        row
    }

    /// The order the sidebar lists `threads` in after `moves`.
    fn after(threads: &[ThreadShell], moves: &[(ThreadId, String)]) -> Vec<String> {
        let mut rows: Vec<ThreadShell> = threads.to_vec();
        for (id, key) in moves {
            let row = rows.iter_mut().find(|row| &row.id == id).unwrap();
            row.pin_order_key = Some(key.clone());
        }
        let (mut keyed, keyless): (Vec<_>, Vec<_>) = rows
            .into_iter()
            .partition(|row| row.pin_order_key.is_some());
        keyed.sort_by(|a, b| a.pin_order_key.cmp(&b.pin_order_key));
        keyed
            .into_iter()
            .chain(keyless)
            .map(|row| row.id.0)
            .collect()
    }

    #[test]
    fn moving_between_keyed_threads_sends_one_key() {
        let threads = [
            thread("a", Some("d")),
            thread("b", Some("h")),
            thread("c", Some("p")),
        ];
        let pinned: Vec<&ThreadShell> = threads.iter().collect();
        let moves = move_pinned(&pinned, &[], 2, true);
        assert_eq!(moves.len(), 1);
        assert_eq!(after(&threads, &moves), ["a", "c", "b"]);
        let moves = move_pinned(&pinned, &[], 0, false);
        assert_eq!(after(&threads, &moves), ["b", "a", "c"]);
    }

    #[test]
    fn moving_among_unkeyed_threads_rewrites_the_section() {
        let threads = [thread("a", Some("n")), thread("b", None), thread("c", None)];
        let pinned: Vec<&ThreadShell> = threads.iter().collect();
        let moves = move_pinned(&pinned, &[], 2, true);
        assert_eq!(after(&threads, &moves), ["a", "c", "b"]);
    }

    #[test]
    fn a_new_key_skips_keys_unlisted_threads_keep() {
        let threads = [thread("a", Some("d")), thread("b", Some("h"))];
        let pinned: Vec<&ThreadShell> = threads.iter().collect();
        let free = move_pinned(&pinned, &[], 1, true);
        let taken = free[0].1.clone();
        let moves = move_pinned(&pinned, &[&taken], 1, true);
        assert_ne!(moves[0].1, taken);
        assert_eq!(after(&threads, &moves), ["b", "a"]);
    }

    #[test]
    fn a_new_pin_goes_above_every_keyed_pin() {
        let mut shell = Shell::default();
        let mut pinned = thread("a", Some("d"));
        pinned.pinned_at = Some("2026-11-30T01:00:00.000Z".into());
        let unpinned = thread("b", Some("b"));
        shell.threads = vec![pinned, unpinned];
        let key = top_key(&shell).unwrap();
        assert!(key.as_str() < "d");
        shell.threads.clear();
        assert!(top_key(&shell).is_some());
    }

    #[test]
    fn the_ends_do_not_move_further() {
        let threads = [thread("a", Some("d")), thread("b", Some("h"))];
        let pinned: Vec<&ThreadShell> = threads.iter().collect();
        assert!(move_pinned(&pinned, &[], 0, true).is_empty());
        assert!(move_pinned(&pinned, &[], 1, false).is_empty());
    }
}
