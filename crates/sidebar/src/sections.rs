//! The threads that the sidebar lists apart from their projects: the pinned, the snoozed
//! and the settled ones of every project, each in its order.

use jiff::Timestamp;
use tern_core::Shell;
use tern_core::shell::{Section, section};
use tern_protocol::shell::ThreadShell;

/// The listed threads `section` holds at `now`.
fn in_section(
    shell: &Shell,
    wanted: Section,
    now: Timestamp,
) -> impl Iterator<Item = &ThreadShell> {
    shell
        .threads
        .iter()
        .filter(move |thread| thread.lineage.is_listed() && section(thread, now) == wanted)
}

/// The pinned threads of every project: those arranged by hand in their
/// order, then the rest, most recently created first.
///
/// Ported from `sortPinnedThreadsByOrderKey` in
/// `upstream/packages/client-runtime/src/state/threadSort.ts`.
pub fn pinned_threads(shell: &Shell, now: Timestamp) -> Vec<&ThreadShell> {
    let (mut keyed, mut keyless): (Vec<&ThreadShell>, Vec<&ThreadShell>) =
        in_section(shell, Section::Pinned, now).partition(|thread| thread.pin_order_key.is_some());
    keyed.sort_by(|a, b| (&a.pin_order_key, &a.id).cmp(&(&b.pin_order_key, &b.id)));
    // The timestamps are UTC in one fixed-width format, so text order is time order.
    keyless.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    keyed.extend(keyless);
    keyed
}

/// The snoozed threads of every project, the soonest to wake first.
pub fn snoozed_threads(shell: &Shell, now: Timestamp) -> Vec<&ThreadShell> {
    let mut threads: Vec<&ThreadShell> = in_section(shell, Section::Snoozed, now).collect();
    // The timestamps are UTC in one fixed-width format, so text order is time order.
    threads.sort_by(|a, b| {
        a.snoozed_until
            .cmp(&b.snoozed_until)
            .then_with(|| b.updated_at.cmp(&a.updated_at))
    });
    threads
}

/// The settled threads of every project, most recently settled first.
pub fn settled_threads(shell: &Shell, now: Timestamp) -> Vec<&ThreadShell> {
    let mut threads: Vec<&ThreadShell> = in_section(shell, Section::Settled, now).collect();
    // The timestamps are UTC in one fixed-width format, so text order is time order.
    threads.sort_by(|a, b| {
        b.settled_at
            .cmp(&a.settled_at)
            .then_with(|| b.updated_at.cmp(&a.updated_at))
    });
    threads
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocol::ids::ThreadId;
    use tern_protocol::rpc::{ServerMessage, decode_frame};
    use tern_protocol::shell::{SettledOverride, ShellStreamItem};

    /// A fixed moment, before any snooze in these tests ends.
    fn now() -> Timestamp {
        "2026-11-30T03:00:00Z".parse().unwrap()
    }

    /// A project with two threads, which `tern-protocol` records from an upstream server.
    fn recorded() -> ShellStreamItem {
        let mut messages = include_str!("../../protocol/tests/fixtures/shell-stream.jsonl")
            .lines()
            .flat_map(|frame| decode_frame(frame).unwrap());
        let Some(ServerMessage::Chunk { mut values, .. }) = messages.next() else {
            panic!("the recording starts with a chunk");
        };
        serde_json::from_value(values.remove(0)).unwrap()
    }

    #[test]
    fn pinned_threads_leave_their_project_for_the_pinned_list() {
        let mut shell = Shell::default();
        shell.apply(recorded());
        assert!(pinned_threads(&shell, now()).is_empty());

        shell.threads[0].pinned_at = Some("2026-11-30T01:00:00.000Z".into());
        let titles = |threads: Vec<&ThreadShell>| {
            threads
                .into_iter()
                .map(|thread| thread.title.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(titles(pinned_threads(&shell, now())), ["First thread"]);
        assert_eq!(section(&shell.threads[0], now()), Section::Pinned);
        assert_eq!(section(&shell.threads[1], now()), Section::Active);
    }

    #[test]
    fn arranged_pins_come_first_then_the_newest() {
        let mut shell = Shell::default();
        shell.apply(recorded());
        let mut third = shell.threads[0].clone();
        third.id = ThreadId("third".into());
        third.title = "Third thread".into();
        shell.threads.push(third);
        for thread in &mut shell.threads {
            thread.pinned_at = Some("2026-11-30T01:00:00.000Z".into());
        }
        shell.threads[0].created_at = "2026-11-30T01:00:00.000Z".into();
        shell.threads[2].created_at = "2026-11-30T02:00:00.000Z".into();
        // Only the second thread was arranged by hand.
        shell.threads[1].pin_order_key = Some("m".into());

        let titles: Vec<&str> = pinned_threads(&shell, now())
            .into_iter()
            .map(|thread| thread.title.as_str())
            .collect();
        assert_eq!(titles, ["Second thread", "Third thread", "First thread"]);
    }

    #[test]
    fn a_settled_thread_leaves_pinned_and_its_project_for_settled() {
        let mut shell = Shell::default();
        shell.apply(recorded());
        let (first, second) = (shell.threads[0].id.clone(), shell.threads[1].id.clone());
        shell.threads[0].pinned_at = Some("2026-11-30T01:00:00.000Z".into());
        for thread in &mut shell.threads {
            thread.settled_override = Some(SettledOverride::Settled);
        }
        shell.threads[0].settled_at = Some("2026-11-30T01:00:00.000Z".into());
        shell.threads[1].settled_at = Some("2026-11-30T02:00:00.000Z".into());
        assert!(pinned_threads(&shell, now()).is_empty());
        assert!(
            shell
                .threads
                .iter()
                .all(|thread| section(thread, now()) == Section::Settled)
        );
        let ids = |threads: Vec<&ThreadShell>| {
            threads
                .into_iter()
                .map(|thread| thread.id.clone())
                .collect::<Vec<_>>()
        };
        // The most recently settled comes first.
        assert_eq!(
            ids(settled_threads(&shell, now())),
            [second.clone(), first.clone()]
        );
        // A snooze outranks Settled; once it ends the thread is settled again.
        shell.threads[1].snoozed_until = Some("2026-11-30T04:00:00Z".into());
        assert_eq!(
            ids(snoozed_threads(&shell, now())),
            std::slice::from_ref(&second)
        );
        assert_eq!(
            ids(settled_threads(&shell, now())),
            std::slice::from_ref(&first)
        );
        let later: Timestamp = "2026-11-30T05:00:00Z".parse().unwrap();
        assert!(snoozed_threads(&shell, later).is_empty());
        assert_eq!(ids(settled_threads(&shell, later)).len(), 2);
        shell.threads[1].snoozed_until = None;

        // Brought back, a thread returns to where it was.
        shell.threads[0].settled_override = Some(SettledOverride::Active);
        assert_eq!(ids(pinned_threads(&shell, now())), [first]);
    }
}
