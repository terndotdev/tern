//! Side chats: a thread forked from the one on screen that opens beside it,
//! in the panel, to ask a side question without leaving the main thread.
//!
//! Ported from upstream's `useSideChat`, `SideThreadPane` and the side chat
//! close of `useRightPanelSurfaceClose`. A side chat is kept out of thread
//! lists ([`ThreadLineage::is_listed`]) and shows as a tab of its parent.
//!
//! [`ThreadLineage::is_listed`]: tern_protocol::shell::ThreadLineage::is_listed

use std::collections::HashMap;

use tern_core::command::new_id;
use tern_protocol::command::{Command, CreatedBy, CreationSource, ForkPoint};
use tern_protocol::ids::ThreadId;
use tern_protocol::shell::ThreadShell;
use uuid::Uuid;

/// The title a new side chat takes. The server stores it as the thread's
/// title, which every viewer shares, so it stays in English, as upstream's.
pub const TITLE: &str = "Side chat";

/// The command that forks `source`'s latest stable point into a new side
/// chat, and the side chat's id. It works while `source` runs.
pub fn fork(source: ThreadId) -> (ThreadId, Command) {
    let target = ThreadId(Uuid::new_v4().to_string());
    let command = Command::ThreadFork {
        command_id: new_id(),
        created_by: CreatedBy::User,
        creation_source: CreationSource::Web,
        source_thread_id: source,
        target_thread_id: target.clone(),
        source_point: ForkPoint::LatestStable,
        title: Some(TITLE.to_owned()),
        side_chat: true,
    };
    (target, command)
}

/// Why the thread on screen cannot start a side chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blocked {
    /// The thread is a side chat itself.
    SideChat,
    /// The thread is a subagent's.
    Subagent,
    /// The server's config has not arrived yet, which says whether it
    /// can.
    NotReady,
    /// The server does not fork side chats.
    Unsupported,
    /// The thread has not started yet: there is nothing to fork.
    NotStarted,
}

/// Why `thread`, the thread on screen as the shell lists it, cannot start a
/// side chat on a server that `supported` says can, or `None` when it can.
/// `supported` is `None` until the server's config arrives. A new thread
/// the shell does not list yet has nothing to fork. The reasons go in
/// upstream's order.
pub fn blocked(thread: Option<&ThreadShell>, supported: Option<bool>) -> Option<Blocked> {
    let lineage = thread.map(|thread| &thread.lineage);
    if lineage.is_some_and(|lineage| lineage.side_chat == Some(true)) {
        Some(Blocked::SideChat)
    } else if lineage.is_some_and(|lineage| lineage.is_subagent()) {
        Some(Blocked::Subagent)
    } else if supported.is_none() {
        Some(Blocked::NotReady)
    } else if supported == Some(false) {
        Some(Blocked::Unsupported)
    } else if thread.is_none() {
        Some(Blocked::NotStarted)
    } else {
        None
    }
}

/// Why the thread `open`, listed by the shell as `shell`, cannot start a
/// side chat, or `None` when it can. The pane beside the main view, `pane`,
/// shows a side chat, which the shell lists, or a subagent, and starts none.
pub fn blocked_on_screen(
    open: Option<&ThreadId>,
    shell: Option<&ThreadShell>,
    pane: bool,
    supported: Option<bool>,
) -> Option<Blocked> {
    if pane {
        let side_chat = shell.is_some_and(|shell| shell.lineage.side_chat == Some(true));
        return Some(if side_chat {
            Blocked::SideChat
        } else {
            Blocked::Subagent
        });
    }
    // A thread the shell does not list yet, such as a new one, has nothing
    // to fork.
    blocked(shell.filter(|shell| Some(&shell.id) == open), supported)
}

/// A side chat on its way: forked, and waiting for the shell to list it.
#[derive(Debug, Clone, PartialEq)]
struct Starting<M> {
    parent: ThreadId,
    side: ThreadId,
    message: Option<M>,
}

/// A side chat the shell listed, ready to show: its parent, its id and the
/// message to send it first, if one came with `/side`.
#[derive(Debug, Clone, PartialEq)]
pub struct Started<M> {
    pub parent: ThreadId,
    pub side: ThreadId,
    pub message: Option<M>,
}

/// The side chat open beside each thread, and the one on its way. `M` is
/// the first message, as the UI sends it.
///
/// Each thread shows one side chat at a time. The panel shows the one of the
/// thread on screen, and keeps the others for when their thread comes back.
#[derive(Debug, Clone)]
pub struct SideChats<M> {
    /// The side chat open beside each thread, by the thread.
    open: HashMap<ThreadId, ThreadId>,
    starting: Option<Starting<M>>,
}

impl<M> Default for SideChats<M> {
    fn default() -> Self {
        Self {
            open: HashMap::new(),
            starting: None,
        }
    }
}

/// What closing a side chat's tab asks of the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Closed {
    /// Nothing was open.
    Nothing,
    /// Delete the side chat unless a message was sent to it: one that never
    /// ran is thrown away with its tab, as upstream's.
    DeleteIfUnused(ThreadId),
    /// The side chat is gone already, so there is nothing to delete.
    Gone,
}

impl<M> SideChats<M> {
    /// Notes the side chat `side` forked from `parent`, with the message to
    /// send it once the shell lists it. Returns false, and notes nothing,
    /// while another side chat is still on its way.
    pub fn begin(&mut self, parent: ThreadId, side: ThreadId, message: Option<M>) -> bool {
        if self.starting.is_some() {
            return false;
        }
        self.starting = Some(Starting {
            parent,
            side,
            message,
        });
        true
    }

    /// Whether a side chat is on its way.
    pub fn is_starting(&self) -> bool {
        self.starting.is_some()
    }

    /// The side chat on its way, if there is one.
    pub fn starting(&self) -> Option<&ThreadId> {
        self.starting.as_ref().map(|starting| &starting.side)
    }

    /// Gives up on the side chat on its way, as when its fork failed, and
    /// gives back the message it was to take, to put back where it was
    /// typed.
    pub fn cancel_start(&mut self) -> Option<M> {
        self.starting.take()?.message
    }

    /// The side chat on its way, once `threads`, the shell's, list it. It
    /// opens beside its parent in place of the one open there before, which
    /// is returned to close.
    pub fn take_started(&mut self, threads: &[ThreadShell]) -> Option<(Started<M>, Closed)> {
        let starting = self.starting.as_ref()?;
        if !threads.iter().any(|thread| thread.id == starting.side) {
            return None;
        }
        let Starting {
            parent,
            side,
            message,
        } = self.starting.take()?;
        let replaced = self.close(&parent, threads);
        self.open.insert(parent.clone(), side.clone());
        Some((
            Started {
                parent,
                side,
                message,
            },
            replaced,
        ))
    }

    /// The side chat open beside `parent`, if any.
    pub fn shown(&self, parent: Option<&ThreadId>) -> Option<&ThreadId> {
        self.open.get(parent?)
    }

    /// The thread `side` opened beside, if it is open.
    pub fn parent_of(&self, side: &ThreadId) -> Option<&ThreadId> {
        self.open
            .iter()
            .find_map(|(parent, open)| (open == side).then_some(parent))
    }

    /// Closes the side chat beside `parent`, and says what to ask of the
    /// server: `threads`, the shell's, says whether it still exists.
    pub fn close(&mut self, parent: &ThreadId, threads: &[ThreadShell]) -> Closed {
        let Some(side) = self.open.remove(parent) else {
            return Closed::Nothing;
        };
        if threads.iter().any(|thread| thread.id == side) {
            Closed::DeleteIfUnused(side)
        } else {
            Closed::Gone
        }
    }

    /// Forgets `side`, which the user deleted.
    pub fn deleted(&mut self, side: &ThreadId) {
        self.open.retain(|_, open| open != side);
    }

    /// Forgets the side chats of threads `threads`, the shell's, no longer
    /// list, whose tab cannot show again.
    pub fn prune(&mut self, threads: &[ThreadShell]) {
        self.open
            .retain(|parent, _| threads.iter().any(|thread| &thread.id == parent));
    }

    /// Forgets every side chat, as when the window leaves the server.
    pub fn clear(&mut self) {
        self.open.clear();
        self.starting = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(name: &str) -> ThreadId {
        ThreadId(name.to_owned())
    }

    /// A shell row for `name`, with `lineage` as the server sends it.
    fn row(name: &str, lineage: &str) -> ThreadShell {
        serde_json::from_value(serde_json::json!({
            "id": name, "projectId": "p", "title": name,
            "modelSelection": {"instanceId": "codex", "model": "gpt-5"},
            "runtimeMode": "full-access", "interactionMode": "default",
            "lineage": serde_json::from_str::<serde_json::Value>(lineage).unwrap(),
            "status": "idle", "pendingRuntimeRequest": null, "latestVisibleMessage": null,
            "createdAt": "2026-12-11T00:00:00.000Z", "updatedAt": "2026-12-11T00:00:00.000Z",
            "archivedAt": null, "deletedAt": null,
        }))
        .expect("a fake thread reads as the server's")
    }

    fn main(name: &str) -> ThreadShell {
        row(
            name,
            r#"{"parentThreadId":null,"relationshipToParent":null}"#,
        )
    }

    fn side(name: &str, parent: &str) -> ThreadShell {
        row(
            name,
            &format!(
                r#"{{"parentThreadId":"{parent}","relationshipToParent":"fork","sideChat":true}}"#
            ),
        )
    }

    #[test]
    fn a_side_chat_forks_the_latest_stable_point_as_a_side_chat() {
        let (target, command) = fork(id("main"));
        let Command::ThreadFork {
            source_thread_id,
            target_thread_id,
            source_point,
            title,
            side_chat,
            ..
        } = command
        else {
            panic!("expected a fork");
        };
        assert_eq!(source_thread_id, id("main"));
        assert_eq!(target_thread_id, target);
        assert_eq!(source_point, ForkPoint::LatestStable);
        assert_eq!(title.as_deref(), Some(TITLE));
        assert!(side_chat);
    }

    #[test]
    fn only_a_started_top_level_thread_starts_a_side_chat() {
        let can = Some(true);
        assert_eq!(blocked(Some(&main("a")), can), None);
        assert_eq!(blocked(Some(&side("s", "a")), can), Some(Blocked::SideChat));
        let subagent = row(
            "sub",
            r#"{"parentThreadId":"a","relationshipToParent":"subagent"}"#,
        );
        assert_eq!(blocked(Some(&subagent), can), Some(Blocked::Subagent));
        assert_eq!(blocked(None, can), Some(Blocked::NotStarted));
    }

    #[test]
    fn a_server_without_side_chats_starts_none() {
        assert_eq!(blocked(Some(&main("a")), None), Some(Blocked::NotReady));
        assert_eq!(
            blocked(Some(&main("a")), Some(false)),
            Some(Blocked::Unsupported)
        );
        assert_eq!(blocked(None, Some(false)), Some(Blocked::Unsupported));
        // What the thread is says more than what the server can do.
        assert_eq!(
            blocked(Some(&side("s", "a")), Some(false)),
            Some(Blocked::SideChat)
        );
    }

    #[test]
    fn side_chats_stay_out_of_thread_lists() {
        assert!(main("a").lineage.is_listed());
        assert!(!side("s", "a").lineage.is_listed());
        assert_eq!(side("s", "a").lineage.side_chat_parent(), Some(&id("a")));
        assert_eq!(main("a").lineage.side_chat_parent(), None);
    }

    #[test]
    fn a_side_chat_opens_once_the_shell_lists_it() {
        let mut chats = SideChats::default();
        assert!(chats.begin(id("a"), id("s"), Some("why?")));
        assert!(chats.is_starting());
        // Not listed yet: nothing opens.
        assert_eq!(chats.take_started(&[main("a")]), None);
        assert_eq!(chats.shown(Some(&id("a"))), None);

        let (started, replaced) = chats
            .take_started(&[main("a"), side("s", "a")])
            .expect("listed");
        assert_eq!(
            started,
            Started {
                parent: id("a"),
                side: id("s"),
                message: Some("why?"),
            }
        );
        assert_eq!(replaced, Closed::Nothing);
        assert!(!chats.is_starting());
        assert_eq!(chats.shown(Some(&id("a"))), Some(&id("s")));
        assert_eq!(chats.parent_of(&id("s")), Some(&id("a")));
        // Another thread has none.
        assert_eq!(chats.shown(Some(&id("b"))), None);
        assert_eq!(chats.shown(None), None);
    }

    #[test]
    fn giving_up_on_a_side_chat_gives_its_message_back() {
        let mut chats = SideChats::default();
        chats.begin(id("a"), id("s"), Some("why?"));
        assert_eq!(chats.cancel_start(), Some("why?"));
        assert!(!chats.is_starting());
        // Listed late, it no longer opens.
        assert_eq!(chats.take_started(&[main("a"), side("s", "a")]), None);
        assert_eq!(chats.cancel_start(), None);
    }

    #[test]
    fn a_second_side_chat_waits_for_the_first() {
        let mut chats = SideChats::<()>::default();
        assert!(chats.begin(id("a"), id("s1"), None));
        assert!(!chats.begin(id("a"), id("s2"), None));
        assert_eq!(chats.cancel_start(), None);
        assert!(chats.begin(id("a"), id("s2"), None));
    }

    #[test]
    fn a_new_side_chat_replaces_the_one_open_beside_its_thread() {
        let mut chats = SideChats::<()>::default();
        let threads = [main("a"), side("s1", "a"), side("s2", "a")];
        chats.begin(id("a"), id("s1"), None);
        chats.take_started(&threads);
        chats.begin(id("a"), id("s2"), None);
        let (_, replaced) = chats.take_started(&threads).expect("listed");
        assert_eq!(replaced, Closed::DeleteIfUnused(id("s1")));
        assert_eq!(chats.shown(Some(&id("a"))), Some(&id("s2")));
    }

    #[test]
    fn closing_deletes_a_side_chat_unless_it_is_gone() {
        let mut chats = SideChats::<()>::default();
        chats.begin(id("a"), id("s"), None);
        chats.take_started(&[main("a"), side("s", "a")]);
        assert_eq!(
            chats.close(&id("a"), &[main("a"), side("s", "a")]),
            Closed::DeleteIfUnused(id("s"))
        );
        assert_eq!(chats.shown(Some(&id("a"))), None);
        assert_eq!(chats.close(&id("a"), &[main("a")]), Closed::Nothing);

        // Deleted elsewhere: closing has nothing left to delete.
        chats.begin(id("a"), id("s"), None);
        chats.take_started(&[main("a"), side("s", "a")]);
        assert_eq!(chats.close(&id("a"), &[main("a")]), Closed::Gone);
    }

    #[test]
    fn deleting_forgets_the_side_chat() {
        let mut chats = SideChats::<()>::default();
        chats.begin(id("a"), id("s"), None);
        chats.take_started(&[main("a"), side("s", "a")]);
        chats.deleted(&id("s"));
        assert_eq!(chats.shown(Some(&id("a"))), None);
        assert_eq!(chats.parent_of(&id("s")), None);
    }

    #[test]
    fn a_side_chat_stays_with_its_thread_until_the_thread_is_gone() {
        let mut chats = SideChats::<()>::default();
        let threads = [main("a"), main("b"), side("s", "a")];
        chats.begin(id("a"), id("s"), None);
        chats.take_started(&threads);
        // Another thread on screen leaves it for when "a" comes back.
        chats.prune(&threads);
        assert_eq!(chats.shown(Some(&id("a"))), Some(&id("s")));
        chats.prune(&[main("b")]);
        assert_eq!(chats.shown(Some(&id("a"))), None);
    }

    #[test]
    fn leaving_the_server_forgets_everything() {
        let mut chats = SideChats::<()>::default();
        chats.begin(id("a"), id("s"), None);
        chats.take_started(&[main("a"), side("s", "a")]);
        chats.begin(id("a"), id("t"), None);
        chats.clear();
        assert!(!chats.is_starting());
        assert_eq!(chats.shown(Some(&id("a"))), None);
    }
}
