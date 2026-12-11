//! How a user message shows: who sent it, and how it folds.
//!
//! Ported from `resolveUserMessagePresentation` and
//! `resolveUserMessageGrouping` in
//! `upstream/packages/client-runtime/src/userMessage.ts`, and the fold rules of
//! `TimelineUserMessageRow.tsx` and `useTallEnoughToFold.ts` in
//! `upstream/apps/web/src/components/chat`.

use tern_protocol::ids::ThreadId;
use tern_protocol::thread::LinkedSender;

pub use tern_conversation_interface::{Attribution, Sender};

/// What a message's start says when an older server sent it for a schedule,
/// ahead of the prompt.
const LEGACY_AUTOMATION_PREFIX: &str = "[Triggered by schedule task: ";

/// Who sent a user message, and the text to show for it.
///
/// `created_by` and `creation_source` are the stored message's; `scheduled`
/// whether a schedule's task id came with it. An older server marked a
/// schedule's message by a prefix on its text, which is left out of the text
/// shown.
pub fn presentation<'a>(
    text: &'a str,
    message_id: &str,
    created_by: Option<&str>,
    creation_source: Option<&str>,
    scheduled: bool,
) -> (&'a str, Option<Attribution>) {
    if scheduled {
        return (text, Some(Attribution::Automation));
    }
    if let Some(rest) = legacy_automation(text)
        && (legacy_automation_id(message_id) || created_by == Some("agent"))
    {
        return (rest, Some(Attribution::Automation));
    }
    let attribution = (created_by == Some("agent")).then_some(match creation_source {
        Some("server") => Attribution::Server,
        _ => Attribution::Agent,
    });
    (text, attribution)
}

/// The thread whose agent sent a message: one on a linked server, with the
/// title the message carries, or one of this server.
pub fn sender<'a>(
    linked: Option<&'a LinkedSender>,
    thread: Option<&'a ThreadId>,
) -> Option<Sender<'a>> {
    match (linked, thread) {
        (Some(linked), _) => Some(Sender {
            thread: &linked.thread_id,
            title: Some(linked.title.as_str()).filter(|title| !title.trim().is_empty()),
            linked: true,
        }),
        (None, Some(thread)) => Some(Sender {
            thread,
            title: None,
            linked: false,
        }),
        (None, None) => None,
    }
}

/// `text` past an older server's schedule prefix, when it starts with one:
/// `[Triggered by schedule task: …]` and a blank line.
fn legacy_automation(text: &str) -> Option<&str> {
    let rest = text.strip_prefix(LEGACY_AUTOMATION_PREFIX)?;
    let (name, rest) = rest.split_once(']')?;
    if name.is_empty() || name.contains(['\r', '\n']) {
        return None;
    }
    rest.strip_prefix("\r\n\r\n")
        .or_else(|| rest.strip_prefix("\n\n"))
        .or_else(|| rest.strip_prefix("\r\n\n"))
        .or_else(|| rest.strip_prefix("\n\r\n"))
}

/// Whether an older server named the message for a schedule's run:
/// `scheduled-task-message:<task>:<n>:scheduled` or `…:manual`.
fn legacy_automation_id(message_id: &str) -> bool {
    let Some(rest) = message_id.strip_prefix("scheduled-task-message:") else {
        return false;
    };
    let mut parts = rest.rsplitn(3, ':');
    let (Some(kind), Some(count), Some(task)) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    matches!(kind, "scheduled" | "manual")
        && !count.is_empty()
        && count.chars().all(|c| c.is_ascii_digit())
        && !task.is_empty()
}

/// How a message another sender sent folds to one line, as upstream's
/// `FoldedMessageHeader`, so the user's own messages stay easy to find.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fold {
    /// An agent in another thread sent it.
    Agent,
    /// A scheduled task sent it.
    Automation,
    /// A long message the server sent.
    Server,
}

/// How a message with `attribution` folds, if it does: a schedule's
/// prompt, which `scheduled` marks when a task id came with it, or another
/// agent's message. Server messages fold when they have at least three
/// nonblank lines or more than 160 characters. The user's own messages keep
/// their separate height-based fold.
pub fn fold(attribution: Option<Attribution>, scheduled: bool, text: &str) -> Option<Fold> {
    match (attribution, scheduled) {
        (_, true) | (Some(Attribution::Automation), _) => Some(Fold::Automation),
        (Some(Attribution::Agent), _) => Some(Fold::Agent),
        (Some(Attribution::Server), _) => {
            let text = text.trim();
            (text
                .lines()
                .filter(|line| !line.trim().is_empty())
                .nth(2)
                .is_some()
                || text.chars().nth(160).is_some())
            .then_some(Fold::Server)
        }
        _ => None,
    }
}

/// What a folded message says after its sender: its first line with words
/// on it, trimmed.
pub fn fold_summary(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
}

/// How tall a long message is while folded, in rems: upstream's `max-h-44`.
pub const FOLDED_HEIGHT_REMS: f32 = 11.;

/// How much of a folded message's foot fades out, in rems.
pub const FOLD_FADE_REMS: f32 = 1.75;

/// Whether a message `height` tall, with the rem `rem`, folds: only when it
/// is at least twice the folded height, so opening it always at least
/// doubles what shows.
pub fn tall_enough_to_fold(height: f32, rem: f32) -> bool {
    height >= FOLDED_HEIGHT_REMS * 2. * rem
}

/// The mark over a message that steered a running turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SteerMark {
    /// It was queued first, then sent into the turn.
    pub promoted: bool,
    /// The agent has not read it yet. It reads steers between steps.
    pub unread: bool,
}

/// Whether the user's own message `this` follows one of theirs, `previous`,
/// that steered too: the mark then shows only over the first of them.
/// Each is the message's attribution and whether it steered, or `None` for
/// what is not a user message.
pub fn continues_steer(
    previous: Option<(Option<Attribution>, bool)>,
    this: (Option<Attribution>, bool),
) -> bool {
    let own = |message: (Option<Attribution>, bool)| message.0.is_none();
    match previous {
        Some(previous) => own(previous) && own(this) && previous.1 && this.1,
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_an_agent_sent_is_the_agents_unless_the_server_sent_it() {
        assert_eq!(
            presentation("hi", "m", Some("agent"), Some("web"), false),
            ("hi", Some(Attribution::Agent))
        );
        assert_eq!(
            presentation("hi", "m", Some("agent"), None, false),
            ("hi", Some(Attribution::Agent))
        );
        assert_eq!(
            presentation("hi", "m", Some("agent"), Some("server"), false),
            ("hi", Some(Attribution::Server))
        );
        assert_eq!(
            presentation("hi", "m", Some("user"), Some("web"), false),
            ("hi", None)
        );
        assert_eq!(presentation("hi", "m", None, None, false), ("hi", None));
    }

    #[test]
    fn a_schedules_message_is_an_automation_whoever_sent_it() {
        assert_eq!(
            presentation("run", "m", Some("user"), None, true),
            ("run", Some(Attribution::Automation))
        );
    }

    #[test]
    fn an_older_servers_schedule_prefix_marks_an_automation_and_is_left_out() {
        let text = "[Triggered by schedule task: Daily]\n\nCheck the build";
        assert_eq!(
            presentation(
                text,
                "scheduled-task-message:task-1:3:scheduled",
                None,
                None,
                false
            ),
            ("Check the build", Some(Attribution::Automation))
        );
        assert_eq!(
            presentation(text, "m", Some("agent"), None, false),
            ("Check the build", Some(Attribution::Automation))
        );
        // Typed by the user, the same words are just text.
        assert_eq!(
            presentation(text, "m", Some("user"), None, false),
            (text, None)
        );
        // Without the blank line, it is no prefix.
        let text = "[Triggered by schedule task: Daily]\nCheck";
        assert_eq!(
            presentation(text, "scheduled-task-message:t:1:manual", None, None, false),
            (text, None)
        );
    }

    #[test]
    fn a_schedules_or_another_agents_message_folds_and_the_users_does_not() {
        assert_eq!(fold(None, true, "hi"), Some(Fold::Automation));
        assert_eq!(
            fold(Some(Attribution::Automation), false, "hi"),
            Some(Fold::Automation)
        );
        assert_eq!(
            fold(Some(Attribution::Agent), false, "hi"),
            Some(Fold::Agent)
        );
        assert_eq!(
            fold(Some(Attribution::Agent), true, "hi"),
            Some(Fold::Automation)
        );
        assert_eq!(fold(None, false, "hi"), None);
    }

    #[test]
    fn only_long_server_messages_get_a_server_summary() {
        let server = |text: &str| fold(Some(Attribution::Server), false, text);
        assert_eq!(server("Checks passed.\n\nReady to review."), None);
        assert_eq!(
            server("Checks passed.\n\nBuild: passed\nTests: passed"),
            Some(Fold::Server)
        );
        assert_eq!(server(&"한".repeat(160)), None);
        assert_eq!(server(&"한".repeat(161)), Some(Fold::Server));
        assert_eq!(fold(None, false, &"x".repeat(161)), None);
    }

    #[test]
    fn a_folded_message_sums_up_with_its_first_line_with_words() {
        assert_eq!(
            fold_summary("\n  \n  Fix the build  \nthen test"),
            "Fix the build"
        );
        assert_eq!(fold_summary(" \n "), "");
    }

    #[test]
    fn a_message_folds_only_at_twice_the_folded_height() {
        assert!(!tall_enough_to_fold(351., 16.));
        assert!(tall_enough_to_fold(352., 16.));
        // The text size setting moves the rem, and the fold with it.
        assert!(!tall_enough_to_fold(352., 18.));
    }

    #[test]
    fn a_run_of_the_users_steers_marks_only_its_first() {
        let steer = (None, true);
        assert!(!continues_steer(None, steer));
        assert!(continues_steer(Some(steer), steer));
        assert!(!continues_steer(Some((None, false)), steer));
        assert!(!continues_steer(
            Some((Some(Attribution::Agent), true)),
            steer
        ));
        assert!(!continues_steer(
            Some(steer),
            (Some(Attribution::Agent), true)
        ));
    }
}
