//! An agent's MCP servers: the server and tool a call names, and signing a
//! server in from the notice that says it needs it.
//!
//! Ported from `McpSignInAction` in
//! `upstream/apps/web/src/components/chat/McpSignInAction.tsx`, the
//! sign-in commands of `upstream/packages/client-runtime/src/state/threadCommands.ts`
//! and `claudeMcpToolName` in `upstream/packages/shared/src/mcpApp.ts`.

use std::collections::{BTreeSet, HashMap};

use jiff::Timestamp;
use tern_protocol::ids::ThreadId;
use tern_protocol::mcp::{McpSignInCompleteResult, McpSignInStartInput, McpSignInStartResult};
use tern_protocol::thread::{
    McpStartupFailure, McpStartupNotice, ProjectedTurnItem, TurnItemContent,
};

/// The server and tool of an MCP tool call, from Claude's
/// `mcp__<server>__<tool>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpTool<'a> {
    pub server: &'a str,
    pub tool: &'a str,
}

/// The server and tool `name` names, when it is Claude's name for an MCP
/// tool. Codex names one `<server>.<tool>`, which reads as it is.
pub fn tool(name: &str) -> Option<McpTool<'_>> {
    let name = name.trim();
    let prefix = name.get(..5)?;
    if !prefix.eq_ignore_ascii_case("mcp__") {
        return None;
    }
    let rest = &name[5..];
    // The server is the shortest part that leaves a tool after it.
    let split = rest
        .match_indices("__")
        .map(|(at, _)| at)
        .find(|&at| at > 0 && at + 2 < rest.len())?;
    Some(McpTool {
        server: &rest[..split],
        tool: &rest[split + 2..],
    })
}

/// Claude's name for `tool` of `server`: `mcp__<server>__<tool>`, each part
/// with characters outside `[a-zA-Z0-9_-]` made `_`. A `claude.ai`
/// connector's name also loses repeated and edge `_`.
pub fn claude_tool_name(server: &str, tool: &str) -> String {
    let part = |name: &str| -> String {
        name.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    };
    let mut server_part = part(server);
    if server.starts_with("claude.ai ") {
        let mut collapsed = String::with_capacity(server_part.len());
        for c in server_part.chars() {
            if !(c == '_' && collapsed.ends_with('_')) {
                collapsed.push(c);
            }
        }
        server_part = collapsed.trim_matches('_').to_owned();
    }
    format!("mcp__{server_part}__{}", part(tool))
}

/// Where a sign-in is. The agent keeps the credential: the user approves in
/// a browser, then pastes back the address it lands on, which is often a
/// localhost page on another machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    /// Asking the server for the page to approve on.
    Starting,
    /// The page to approve on, waiting for the address the browser landed on.
    Ready { url: String },
    /// Handing the address to the server.
    Finishing { url: String },
    /// Why it failed, keeping the page when there was one, so the address can
    /// be pasted again.
    Failed {
        url: Option<String>,
        message: String,
    },
}

/// An attempt at signing in. A result for an attempt since closed or begun
/// again changes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attempt(u64);

/// What a result did to the sign-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The phase changed; show it.
    Changed,
    /// The server is signed in, at the server's time when it says so. The
    /// sign-in has closed.
    SignedIn(Option<String>),
}

/// One sign-in, from the button on a notice to signed in or put away.
#[derive(Debug, Clone, Default)]
pub struct SignIn {
    attempt: u64,
    phase: Option<Phase>,
}

impl SignIn {
    /// Where the sign-in is, or `None` once it closed.
    pub fn phase(&self) -> Option<&Phase> {
        self.phase.as_ref()
    }

    /// The page to approve on, once the server gave one.
    pub fn url(&self) -> Option<&str> {
        match self.phase.as_ref()? {
            Phase::Ready { url } | Phase::Finishing { url } => Some(url),
            Phase::Failed { url, .. } => url.as_deref(),
            Phase::Starting => None,
        }
    }

    /// Starts over: asks the server for the page to approve on.
    pub fn begin(&mut self) -> Attempt {
        self.attempt += 1;
        self.phase = Some(Phase::Starting);
        Attempt(self.attempt)
    }

    /// Takes the server's answer to [`Self::begin`].
    pub fn started(
        &mut self,
        attempt: Attempt,
        result: Result<McpSignInStartResult, String>,
    ) -> Option<Outcome> {
        if attempt.0 != self.attempt {
            return None;
        }
        match result {
            Err(message) => {
                self.phase = Some(Phase::Failed { url: None, message });
                Some(Outcome::Changed)
            }
            Ok(McpSignInStartResult {
                authorization_url: None,
                signed_in_at,
            }) => {
                self.close();
                Some(Outcome::SignedIn(signed_in_at))
            }
            Ok(McpSignInStartResult {
                authorization_url: Some(url),
                ..
            }) => {
                self.phase = Some(Phase::Ready { url });
                Some(Outcome::Changed)
            }
        }
    }

    /// Whether `callback`, the address the browser landed on, can be handed
    /// to the server now.
    pub fn can_finish(&self, callback: &str) -> bool {
        !callback.trim().is_empty()
            && self.url().is_some()
            && !matches!(self.phase, Some(Phase::Finishing { .. }))
    }

    /// Hands `callback` to the server, returning the attempt and the address
    /// to send, or `None` when it cannot go yet.
    pub fn finish(&mut self, callback: &str) -> Option<(Attempt, String)> {
        if !self.can_finish(callback) {
            return None;
        }
        let url = self.url()?.to_owned();
        self.phase = Some(Phase::Finishing { url });
        Some((Attempt(self.attempt), callback.trim().to_owned()))
    }

    /// Takes the server's answer to [`Self::finish`].
    pub fn finished(
        &mut self,
        attempt: Attempt,
        result: Result<McpSignInCompleteResult, String>,
    ) -> Option<Outcome> {
        if attempt.0 != self.attempt {
            return None;
        }
        match result {
            Err(message) => {
                let url = self.url().map(str::to_owned);
                self.phase = Some(Phase::Failed { url, message });
                Some(Outcome::Changed)
            }
            Ok(result) => {
                self.close();
                Some(Outcome::SignedIn(Some(result.signed_in_at)))
            }
        }
    }

    /// Puts the sign-in away. A result still on its way then changes nothing.
    pub fn close(&mut self) {
        self.attempt += 1;
        self.phase = None;
    }
}

/// When each MCP server was last signed in, by thread, until the app quits,
/// so the notices that asked for it say it is done.
#[derive(Debug, Clone, Default)]
pub struct SignedIn {
    at: HashMap<(ThreadId, String), Timestamp>,
}

impl SignedIn {
    /// Notes that `server` signed in for `thread` at the server's time `at`.
    pub fn mark(&mut self, thread: &ThreadId, server: &str, at: &str) {
        let Ok(at) = at.parse::<Timestamp>() else {
            return;
        };
        let latest = self
            .at
            .entry((thread.clone(), server.to_owned()))
            .or_insert(at);
        *latest = (*latest).max(at);
    }

    /// Whether the notice raised at `notice_at` asking `server` of `thread`
    /// to sign in came before its last sign-in. A later notice means it needs
    /// one again.
    pub fn covers(&self, thread: &ThreadId, server: &str, notice_at: Option<&str>) -> bool {
        let Some(signed_in) = self.at.get(&(thread.clone(), server.to_owned())) else {
            return false;
        };
        notice_at
            .and_then(|at| at.parse::<Timestamp>().ok())
            .is_some_and(|notice| notice <= *signed_in)
    }
}

/// What a sign-in notice shows: whether the server still needs a sign-in,
/// one is under way, the last one failed, or it is done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoticeState {
    Needed,
    Running,
    /// Why the last attempt failed.
    Failed(String),
    SignedIn,
}

/// The sign-ins of the notices the user has seen: those under way or failed,
/// when each server last signed in, and the latest notice that asked for
/// each server, which the settings offer a sign-in from.
#[derive(Debug, Clone, Default)]
pub struct Notices {
    signed_in: SignedIn,
    /// Sign-ins under way, `None`, or failed, with why.
    open: HashMap<(ThreadId, String), Option<String>>,
    /// The latest notice asking each MCP server, by its name, to sign in.
    asked: HashMap<String, Asked>,
}

/// A notice that asked an MCP server to sign in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    /// What signing in from it sends.
    pub target: McpSignInStartInput,
    /// ISO 8601, the server's time: when the notice was raised.
    pub at: Option<String>,
}

/// The MCP startup notices the user chose not to see, by server and the kind
/// of failure, so a hidden server that later fails another way shows again.
/// tern keeps them in its settings; the thread keeps its notices.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MutedNotices(BTreeSet<(String, McpStartupFailure)>);

impl MutedNotices {
    /// Hides `server`'s notices of `failure`. Whether it was shown.
    pub fn mute(&mut self, server: &str, failure: McpStartupFailure) -> bool {
        self.0.insert((server.to_owned(), failure))
    }

    /// Shows `server`'s notices of `failure` again. Whether it was hidden.
    pub fn unmute(&mut self, server: &str, failure: McpStartupFailure) -> bool {
        self.0.remove(&(server.to_owned(), failure))
    }

    /// Whether the user hid notices like `notice`.
    pub fn hides(&self, notice: &McpStartupNotice) -> bool {
        self.0.contains(&(notice.server.clone(), notice.failure))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The hidden notices, by server name.
    pub fn iter(&self) -> impl Iterator<Item = (&str, McpStartupFailure)> {
        self.0
            .iter()
            .map(|(server, failure)| (server.as_str(), *failure))
    }

    /// The list as the settings file keeps it. An entry tern cannot read,
    /// such as a kind a later version added, is left out.
    pub fn read(value: Option<&serde_json::Value>) -> Self {
        let entries = value.and_then(serde_json::Value::as_array);
        Self(
            entries
                .into_iter()
                .flatten()
                .filter_map(|entry| {
                    let server = entry.get("server")?.as_str()?;
                    let failure = McpStartupFailure::from_key(entry.get("failure")?.as_str()?)?;
                    Some((server.to_owned(), failure))
                })
                .collect(),
        )
    }

    /// The list for the settings file.
    pub fn write(&self) -> serde_json::Value {
        self.iter()
            .map(|(server, failure)| serde_json::json!({ "server": server, "failure": failure.key() }))
            .collect()
    }
}

/// The notices among `items` that ask an MCP server to sign in.
pub fn sign_in_requests(items: &[ProjectedTurnItem]) -> impl Iterator<Item = Asked> + '_ {
    items.iter().filter_map(|projected| {
        let item = &projected.item;
        match (&item.content, &item.provider_thread_id) {
            (
                TurnItemContent::SystemNotice {
                    mcp_sign_in: Some(notice),
                    ..
                },
                Some(provider_thread),
            ) => Some(Asked {
                target: McpSignInStartInput {
                    thread_id: item.thread_id.clone(),
                    provider_thread_id: provider_thread.clone(),
                    server: notice.server.clone(),
                },
                at: item.updated_at.clone(),
            }),
            _ => None,
        }
    })
}

fn time(at: Option<&str>) -> Option<Timestamp> {
    at.and_then(|at| at.parse().ok())
}

impl Notices {
    /// Keeps `request` as the one to sign in from for its server when it is
    /// the latest yet. Returns whether that changed anything.
    pub fn ask(&mut self, request: Asked) -> bool {
        match self.asked.get(&request.target.server) {
            Some(kept) if *kept == request => false,
            Some(kept) if time(kept.at.as_deref()) > time(request.at.as_deref()) => false,
            _ => {
                self.asked.insert(request.target.server.clone(), request);
                true
            }
        }
    }

    /// The latest notice that asked `server` to sign in, and what it shows.
    pub fn request(&self, server: &str) -> Option<(&Asked, NoticeState)> {
        let asked = self.asked.get(server)?;
        let target = &asked.target;
        Some((
            asked,
            self.state(&target.thread_id, &target.server, asked.at.as_deref()),
        ))
    }

    /// A sign-in of `server` for `thread` started, or started over.
    pub fn started(&mut self, thread: &ThreadId, server: &str) {
        self.open.insert((thread.clone(), server.to_owned()), None);
    }

    /// The sign-in failed, with why.
    pub fn failed(&mut self, thread: &ThreadId, server: &str, message: &str) {
        self.open.insert(
            (thread.clone(), server.to_owned()),
            Some(message.to_owned()),
        );
    }

    /// The user put the sign-in away. A failure stays to say why; one under
    /// way goes back to needing a sign-in.
    pub fn closed(&mut self, thread: &ThreadId, server: &str) {
        let key = (thread.clone(), server.to_owned());
        if matches!(self.open.get(&key), Some(None)) {
            self.open.remove(&key);
        }
    }

    /// The server signed in at the server's time `at`, or, when the server
    /// gave no time, as of the notice the user answered, raised at
    /// `notice_at`.
    pub fn signed_in(
        &mut self,
        thread: &ThreadId,
        server: &str,
        at: Option<&str>,
        notice_at: Option<&str>,
    ) {
        self.open.remove(&(thread.clone(), server.to_owned()));
        if let Some(at) = at.or(notice_at) {
            self.signed_in.mark(thread, server, at);
        }
    }

    /// What the notice raised at `notice_at` asking `server` of `thread` to
    /// sign in shows. A sign-in since the notice settles it; a notice raised
    /// after the last sign-in needs another.
    pub fn state(&self, thread: &ThreadId, server: &str, notice_at: Option<&str>) -> NoticeState {
        if self.signed_in.covers(thread, server, notice_at) {
            return NoticeState::SignedIn;
        }
        match self.open.get(&(thread.clone(), server.to_owned())) {
            Some(None) => NoticeState::Running,
            Some(Some(message)) => NoticeState::Failed(message.clone()),
            None => NoticeState::Needed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn started(url: Option<&str>, at: Option<&str>) -> Result<McpSignInStartResult, String> {
        Ok(McpSignInStartResult {
            authorization_url: url.map(str::to_owned),
            signed_in_at: at.map(str::to_owned),
        })
    }

    #[test]
    fn reads_the_server_and_tool_of_claudes_names() {
        assert_eq!(
            tool("mcp__notion__search"),
            Some(McpTool {
                server: "notion",
                tool: "search"
            })
        );
        assert_eq!(
            tool("mcp__claude_ai_Notion__notion-fetch"),
            Some(McpTool {
                server: "claude_ai_Notion",
                tool: "notion-fetch"
            })
        );
        assert_eq!(
            tool("mcp__t3-code__t3_thread_read"),
            Some(McpTool {
                server: "t3-code",
                tool: "t3_thread_read"
            })
        );
        assert_eq!(tool("Bash"), None);
        assert_eq!(tool("notion.search"), None);
        assert_eq!(tool("mcp__notion"), None);
    }

    #[test]
    fn names_tools_as_claude_does() {
        assert_eq!(claude_tool_name("notion", "search"), "mcp__notion__search");
        assert_eq!(
            claude_tool_name("my server", "do.it"),
            "mcp__my_server__do_it"
        );
        assert_eq!(
            claude_tool_name("claude.ai Google Drive", "search"),
            "mcp__claude_ai_Google_Drive__search"
        );
    }

    #[test]
    fn a_sign_in_goes_from_the_page_to_signed_in() {
        let mut sign_in = SignIn::default();
        let attempt = sign_in.begin();
        assert_eq!(sign_in.phase(), Some(&Phase::Starting));
        assert!(!sign_in.can_finish("http://localhost/cb"));

        let outcome = sign_in.started(attempt, started(Some("https://auth.example/a"), None));
        assert_eq!(outcome, Some(Outcome::Changed));
        assert_eq!(sign_in.url(), Some("https://auth.example/a"));
        assert!(!sign_in.can_finish("   "));
        assert!(sign_in.finish("  ").is_none());

        let (attempt, callback) = sign_in.finish("  http://localhost:1/cb?code=x ").unwrap();
        assert_eq!(callback, "http://localhost:1/cb?code=x");
        assert!(matches!(sign_in.phase(), Some(Phase::Finishing { .. })));
        // A second press while it finishes sends nothing.
        assert!(sign_in.finish("http://localhost:1/cb").is_none());

        let outcome = sign_in.finished(
            attempt,
            Ok(McpSignInCompleteResult {
                signed_in_at: "2026-12-01T10:00:00Z".into(),
            }),
        );
        assert_eq!(
            outcome,
            Some(Outcome::SignedIn(Some("2026-12-01T10:00:00Z".into())))
        );
        assert_eq!(sign_in.phase(), None);
    }

    #[test]
    fn a_server_already_signed_in_needs_no_page() {
        let mut sign_in = SignIn::default();
        let attempt = sign_in.begin();
        let outcome = sign_in.started(attempt, started(None, Some("2026-12-01T10:00:00Z")));
        assert_eq!(
            outcome,
            Some(Outcome::SignedIn(Some("2026-12-01T10:00:00Z".into())))
        );
        assert_eq!(sign_in.phase(), None);
    }

    #[test]
    fn a_failed_finish_keeps_the_page_and_a_failed_start_offers_another_try() {
        let mut sign_in = SignIn::default();
        let attempt = sign_in.begin();
        sign_in.started(attempt, Err("unreachable".into()));
        assert_eq!(
            sign_in.phase(),
            Some(&Phase::Failed {
                url: None,
                message: "unreachable".into()
            })
        );
        assert!(!sign_in.can_finish("http://localhost/cb"));

        let attempt = sign_in.begin();
        sign_in.started(attempt, started(Some("https://auth.example/a"), None));
        let (attempt, _) = sign_in.finish("http://localhost/cb").unwrap();
        sign_in.finished(attempt, Err("state mismatch".into()));
        assert_eq!(sign_in.url(), Some("https://auth.example/a"));
        assert!(sign_in.can_finish("http://localhost/cb2"));
    }

    #[test]
    fn a_result_after_closing_or_starting_over_changes_nothing() {
        let mut sign_in = SignIn::default();
        let first = sign_in.begin();
        sign_in.close();
        assert_eq!(
            sign_in.started(first, started(Some("https://a"), None)),
            None
        );
        assert_eq!(sign_in.phase(), None);

        let second = sign_in.begin();
        let third = sign_in.begin();
        assert_eq!(sign_in.started(second, Err("late".into())), None);
        assert_eq!(sign_in.phase(), Some(&Phase::Starting));
        assert_eq!(
            sign_in.started(third, started(Some("https://b"), None)),
            Some(Outcome::Changed)
        );
    }

    #[test]
    fn a_notice_after_the_last_sign_in_asks_again() {
        let thread = ThreadId("t".into());
        let mut signed_in = SignedIn::default();
        assert!(!signed_in.covers(&thread, "notion", Some("2026-12-01T09:00:00Z")));

        signed_in.mark(&thread, "notion", "2026-12-01T10:00:00Z");
        // An earlier sign-in arriving late does not move it back.
        signed_in.mark(&thread, "notion", "2026-12-01T08:00:00Z");
        assert!(signed_in.covers(&thread, "notion", Some("2026-12-01T09:00:00Z")));
        assert!(signed_in.covers(&thread, "notion", Some("2026-12-01T10:00:00Z")));
        assert!(!signed_in.covers(&thread, "notion", Some("2026-12-01T11:00:00Z")));
        assert!(!signed_in.covers(&thread, "linear", Some("2026-12-01T09:00:00Z")));
        assert!(!signed_in.covers(
            &ThreadId("u".into()),
            "notion",
            Some("2026-12-01T09:00:00Z")
        ));
    }

    #[test]
    fn a_notice_shows_its_sign_in_from_needed_to_done() {
        let thread = ThreadId("t".into());
        let at = Some("2026-12-01T09:00:00Z");
        let mut notices = Notices::default();
        assert_eq!(notices.state(&thread, "notion", at), NoticeState::Needed);

        notices.started(&thread, "notion");
        assert_eq!(notices.state(&thread, "notion", at), NoticeState::Running);
        // Putting it away mid-way asks again.
        notices.closed(&thread, "notion");
        assert_eq!(notices.state(&thread, "notion", at), NoticeState::Needed);

        notices.started(&thread, "notion");
        notices.failed(&thread, "notion", "denied");
        notices.closed(&thread, "notion");
        assert_eq!(
            notices.state(&thread, "notion", at),
            NoticeState::Failed("denied".into())
        );

        notices.started(&thread, "notion");
        notices.signed_in(&thread, "notion", Some("2026-12-01T10:00:00Z"), at);
        notices.closed(&thread, "notion");
        assert_eq!(notices.state(&thread, "notion", at), NoticeState::SignedIn);
        // A later notice needs another sign-in.
        assert_eq!(
            notices.state(&thread, "notion", Some("2026-12-01T11:00:00Z")),
            NoticeState::Needed
        );
    }

    #[test]
    fn a_server_already_signed_in_settles_the_notice_it_answered() {
        let thread = ThreadId("t".into());
        let at = Some("2026-12-01T09:00:00Z");
        let mut notices = Notices::default();
        notices.started(&thread, "notion");
        notices.signed_in(&thread, "notion", None, at);
        assert_eq!(notices.state(&thread, "notion", at), NoticeState::SignedIn);
    }

    #[test]
    fn the_settings_sign_in_from_the_latest_notice_for_each_server() {
        let asked = |thread: &str, at: Option<&str>| Asked {
            target: McpSignInStartInput {
                thread_id: ThreadId(thread.into()),
                provider_thread_id: tern_protocol::ids::ProviderThreadId("p".into()),
                server: "notion".into(),
            },
            at: at.map(str::to_owned),
        };
        let mut notices = Notices::default();
        assert!(notices.request("notion").is_none());
        assert!(notices.ask(asked("a", Some("2026-12-01T09:00:00Z"))));
        // The same notice again, or an older one, changes nothing.
        assert!(!notices.ask(asked("a", Some("2026-12-01T09:00:00Z"))));
        assert!(!notices.ask(asked("b", Some("2026-12-01T08:00:00Z"))));
        assert!(notices.ask(asked("b", Some("2026-12-01T10:00:00Z"))));
        let (request, state) = notices.request("notion").unwrap();
        assert_eq!(request.target.thread_id, ThreadId("b".into()));
        assert_eq!(state, NoticeState::Needed);

        let thread = ThreadId("b".into());
        notices.signed_in(&thread, "notion", Some("2026-12-01T10:30:00Z"), None);
        assert_eq!(notices.request("notion").unwrap().1, NoticeState::SignedIn);
    }
}
