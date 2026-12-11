//! Links to threads that agents write in their answers, and the thread each
//! one opens.
//!
//! tern's server writes `tern-thread://v1/<thread>` for a thread on the same
//! server, and `tern-thread://v2/<environment>/<thread>` when the server
//! names its machine, so a link still finds its thread when tern follows
//! several servers. Conversations from before tern named its links hold the
//! same links under `t3-thread://`, which read the same way.

use crate::ids::ThreadId;
use crate::uri::decode;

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

impl ThreadLink {
    /// The URL that opens this thread. An unnamed environment uses v1.
    pub fn href(&self) -> String {
        let thread = encode(self.thread.as_str());
        match self
            .environment
            .as_deref()
            .filter(|id| !id.trim().is_empty())
        {
            Some(environment) => format!("{}v2/{}/{thread}", SCHEMES[0], encode(environment)),
            None => format!("{}v1/{thread}", SCHEMES[0]),
        }
    }

    /// A Markdown link with the title shown literally, on one line.
    pub fn markdown(&self, title: &str) -> String {
        let href = self.href();
        if title.trim().is_empty() {
            return format!("<{href}>");
        }
        let mut label = String::with_capacity(title.len());
        for c in title.replace("\r\n", "\n").chars() {
            match c {
                '\r' | '\n' | '\t' => label.push(' '),
                '\\' | '[' | ']' | '!' | '*' | '_' | '~' | '`' | '&' | '<' | '>' | '$' | '^' => {
                    label.push('\\');
                    label.push(c);
                }
                c => label.push(c),
            }
        }
        format!("[{label}]({href})")
    }
}

/// The length of a supported thread-link scheme at the start of `bytes`.
pub fn scheme_len(bytes: &[u8]) -> Option<usize> {
    SCHEMES.iter().find_map(|scheme| {
        bytes
            .get(..scheme.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(scheme.as_bytes()))
            .then_some(scheme.len())
    })
}

/// Percent-encodes each ID separately. A colon is kept, as in an MCP ID.
fn encode(id: &str) -> String {
    use std::fmt::Write as _;

    let mut encoded = String::with_capacity(id.len());
    for byte in id.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~:".contains(&byte) {
            encoded.push(byte as char);
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

/// The thread `href` opens, or `None` when it is not a thread link or names
/// no thread.
pub fn parse(href: &str) -> Option<ThreadLink> {
    let href = href.trim();
    let rest = &href[scheme_len(href.as_bytes())?..];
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
    fn writes_unnamed_and_named_thread_links_with_encoded_components() {
        let thread = ThreadId("mcp:thread%20 #?(한)".into());
        for environment in [None, Some("lab/a:b #".to_owned())] {
            let link = ThreadLink {
                environment,
                thread: thread.clone(),
            };
            let href = link.href();
            assert_eq!(
                href,
                if link.environment.is_some() {
                    "tern-thread://v2/lab%2Fa:b%20%23/mcp:thread%2520%20%23%3F%28%ED%95%9C%29"
                } else {
                    "tern-thread://v1/mcp:thread%2520%20%23%3F%28%ED%95%9C%29"
                }
            );
            assert_eq!(parse(&href), Some(link));
        }
        assert_eq!(
            parse("tern-thread://v1/mcp%3Athread"),
            link(None, "mcp:thread")
        );
    }

    #[test]
    fn escapes_the_markdown_title_and_falls_back_when_the_environment_is_blank() {
        let link = link(Some(""), "mcp:thread").unwrap();
        assert_eq!(
            link.markdown("Build [UI] \\ *plan* _v2_ &amp; `diff` <x>\r\nnext"),
            r"[Build \[UI\] \\ \*plan\* \_v2\_ \&amp; \`diff\` \<x\> next](tern-thread://v1/mcp:thread)"
        );
        assert_eq!(link.markdown(" "), "<tern-thread://v1/mcp:thread>");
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
