//! When tern holds itself to its start screen for want of Node (#1550).
//!
//! Without a Node it can use, tern cannot start the server on this computer,
//! and nothing past the start screen works without a server. This is the one
//! place that says when that is so. What the lock closes and turns off is the
//! app's (`docs/server.md`, "Without Node").

use crate::front::{Plan, Situation, plan};
use crate::node::NoNode;

/// Whether tern holds itself to its start screen: `no_node` says why the server
/// on this computer cannot start, and that server is the only one tern
/// follows.
///
/// Only the lack of Node does it. A server that waits to start again after it
/// stopped, or that failed to start for another reason, has no [`NoNode`].
///
/// A server on another computer runs its agents there, so tern works without
/// Node here. It counts as soon as the user added it, connected or not, so a
/// network that comes and goes does not lock and unlock tern. The server that
/// `TERN_SERVER` names counts the same way.
pub fn locks<'a>(
    no_node: Option<&NoNode>,
    followed: impl IntoIterator<Item = Situation<'a>>,
) -> bool {
    let mut followed = followed.into_iter().map(|server| plan(&server)).peekable();
    // With no server at all, the start screen is the connect form, and tern
    // has not looked for Node.
    no_node.is_some() && followed.peek().is_some() && followed.all(|plan| plan == Plan::Own)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::node::NodeError;

    const HERE: &str = "ws://127.0.0.1:3773";
    const ELSEWHERE: &str = "wss://studio.example";

    fn followed<'a>(origins: &'a [&'a str]) -> impl Iterator<Item = Situation<'a>> {
        origins.iter().map(|origin| Situation {
            overridden: false,
            origin,
            home_port: 3773,
        })
    }

    #[test]
    fn a_missing_or_old_node_locks_tern_while_it_has_only_the_server_here() {
        let old = NoNode::Unfit(
            PathBuf::from("/usr/bin/node"),
            NodeError::TooOld("v16.20.2".into()),
        );
        for no_node in [NoNode::NotFound, old] {
            assert!(locks(Some(&no_node), followed(&[HERE])));
        }
        // It runs, starts again or failed for another reason.
        assert!(!locks(None, followed(&[HERE])));
    }

    #[test]
    fn a_server_elsewhere_keeps_tern_open_without_node() {
        let no_node = Some(&NoNode::NotFound);
        assert!(!locks(no_node, followed(&[HERE, ELSEWHERE])));
        assert!(!locks(no_node, followed(&[ELSEWHERE])));
        // The connect form shows, where the user has yet to choose a server.
        assert!(!locks(no_node, followed(&[])));
    }

    #[test]
    fn a_server_named_for_development_keeps_tern_open_without_node() {
        let named = followed(&[HERE]).map(|server| Situation {
            overridden: true,
            ..server
        });
        assert!(!locks(Some(&NoNode::NotFound), named));
    }
}
