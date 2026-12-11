//! Links to threads that agents write in their answers, and the thread each
//! one opens.
//!
//! tern's server writes `tern-thread://v1/<thread>` for a thread on the same
//! server, and `tern-thread://v2/<environment>/<thread>` when the server
//! names its machine, so a link still finds its thread when tern follows
//! several servers. Conversations from before tern named its links hold the
//! same links under `t3-thread://`, which read the same way.

use tern_protocol::ids::ThreadId;

use crate::file_links::decode;

/// The schemes a thread link starts with, tern's first.
const SCHEMES: [&str; 2] = ["tern-thread://", "t3-thread://"];

/// The thread a link opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadLink {
    /// The machine of the server the thread is on, as the server's
    /// environment names it, or `None` for the server of the conversation the
    /// link is in.
    pub environment: Option<String>,
    pub thread: ThreadId,
}

/// The thread `href` opens, or `None` when it is not a thread link or names
/// no thread.
pub fn parse(href: &str) -> Option<ThreadLink> {
    let href = href.trim();
    let rest = SCHEMES.iter().find_map(|scheme| {
        href.get(..scheme.len())
            .filter(|start| start.eq_ignore_ascii_case(scheme))
            .map(|_| &href[scheme.len()..])
    })?;
    // A query or hash says nothing about the thread.
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let rest = rest.trim_end_matches('/');
    let (version, rest) = rest.split_once('/')?;
    let (environment, thread) = match version {
        "v1" => (None, rest),
        "v2" => {
            let (environment, thread) = rest.split_once('/')?;
            (Some(decode(environment)?), thread)
        }
        _ => return None,
    };
    let thread = decode(thread)?;
    if thread.trim().is_empty() || thread.contains('/') {
        return None;
    }
    let environment = match environment {
        Some(environment) if environment.trim().is_empty() => return None,
        environment => environment,
    };
    Some(ThreadLink {
        environment,
        thread: ThreadId(thread),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(environment: Option<&str>, thread: &str) -> Option<ThreadLink> {
        Some(ThreadLink {
            environment: environment.map(str::to_owned),
            thread: ThreadId(thread.to_owned()),
        })
    }

    #[test]
    fn reads_a_thread_on_the_same_server() {
        assert_eq!(parse("tern-thread://v1/thread-1"), link(None, "thread-1"));
        assert_eq!(
            parse(" tern-thread://v1/thread-1/ "),
            link(None, "thread-1")
        );
    }

    #[test]
    fn reads_a_thread_on_a_named_machine() {
        assert_eq!(
            parse("tern-thread://v2/env-9/thread-1"),
            link(Some("env-9"), "thread-1")
        );
    }

    #[test]
    fn reads_links_from_older_conversations() {
        assert_eq!(parse("t3-thread://v1/thread-1"), link(None, "thread-1"));
        assert_eq!(
            parse("T3-Thread://v2/env-9/thread-1"),
            link(Some("env-9"), "thread-1")
        );
    }

    #[test]
    fn decodes_an_escaped_thread_id() {
        assert_eq!(parse("tern-thread://v1/a%20b%3Cc%3E"), link(None, "a b<c>"));
        assert_eq!(
            parse("tern-thread://v1/thread-1?x=1#y"),
            link(None, "thread-1")
        );
    }

    #[test]
    fn other_links_and_broken_ones_open_no_thread() {
        for href in [
            "https://example.com/v1/thread-1",
            "file:///tmp/a.rs",
            "src/main.rs:12",
            "tern-thread://",
            "tern-thread://v1/",
            "tern-thread://v1/%20",
            "tern-thread://v2/env-9",
            "tern-thread://v2//thread-1",
            "tern-thread://v2/env-9/a/b",
            "tern-thread://v3/thread-1",
            "tern-thread://v1/%ZZ",
        ] {
            assert_eq!(parse(href), None, "{href}");
        }
    }
}
