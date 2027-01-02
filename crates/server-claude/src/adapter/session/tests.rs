use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tern_server_provider::AdapterError;
use tern_server_provider::mcp_sessions::{McpSessionConfig, McpSessions, NoMcpSessions};

use super::Session;
use crate::adapter::host::ClaudeHost;
use crate::adapter::instance;
use crate::adapter::shared::Shared;
use crate::homes::Homes;
use crate::model::ModelCatalog;
use crate::pipe::ClaudeSdk;
use crate::pipe::fake::FakeSdk;
use crate::usage::limits::ScopedLimitNames;

struct Host {
    home: PathBuf,
    sdk: FakeSdk,
    reports: Reports,
    entry: Entry,
    homes: Arc<Homes>,
    mcp: Arc<dyn McpSessions>,
}

/// Every thread has tern's MCP server.
struct TernMcp;

impl McpSessions for TernMcp {
    fn read(&self, thread_id: &str) -> Option<McpSessionConfig> {
        Some(McpSessionConfig {
            thread_id: thread_id.to_owned(),
            endpoint: "http://127.0.0.1:1/mcp".into(),
            authorization_header: "Bearer token".into(),
            capabilities: Vec::new(),
        })
    }
}

/// Where a test that is about the retry budget writes it in its [`Entry`].
pub(super) const RETRY_MINUTES: &str = "retryMinutes";

/// The instance's settings as the server holds them now, which a test may
/// change, as a Claude account switch does.
pub(super) type Entry = Arc<std::sync::Mutex<Value>>;

/// The usage reports a session sent its host.
pub(super) type Reports = Arc<std::sync::Mutex<Vec<Value>>>;

impl ClaudeHost for Host {
    fn instance(&self, _instance_id: &str) -> Option<Value> {
        Some(self.entry.lock().unwrap().clone())
    }

    fn environment(&self) -> HashMap<String, String> {
        HashMap::from([("HOME".to_owned(), self.home.display().to_string())])
    }

    fn sdk(&self) -> Arc<dyn ClaudeSdk> {
        Arc::new(self.sdk.clone())
    }

    fn homes(&self) -> Arc<Homes> {
        self.homes.clone()
    }

    fn mcp(&self) -> Arc<dyn McpSessions> {
        self.mcp.clone()
    }

    fn model_catalog(&self, _instance_id: &str) -> ModelCatalog {
        ModelCatalog::default()
    }

    fn attachments_dir(&self) -> PathBuf {
        self.home.join("attachments")
    }

    fn resolve_attachment_path(&self, attachment: &Value) -> Option<String> {
        let id = attachment["id"].as_str()?;
        Some(self.home.join("attachments").join(id).display().to_string())
    }

    fn skills(&self, _instance_id: &str, _cwd: Option<&str>) -> Vec<Value> {
        vec![json!({ "name": "review", "path": "/skills/review/SKILL.md", "enabled": true })]
    }

    fn idle_compaction(&self, _instance_id: &str) -> String {
        "onReturn".into()
    }

    fn retry_budget(&self) -> Duration {
        let minutes = self.entry.lock().unwrap()[RETRY_MINUTES].as_u64();
        Duration::from_secs(60 * minutes.unwrap_or(10))
    }

    fn usage_limits(&self, _instance_id: &str, report: Value) {
        self.reports.lock().unwrap().push(report);
    }

    fn scoped_limit_names(&self, _instance_id: &str) -> ScopedLimitNames {
        ScopedLimitNames {
            overage_included: Some("Opus 5.5".into()),
        }
    }
}

/// A session on a scripted SDK, with its events.
pub(super) struct Harness {
    pub session: Arc<Session>,
    pub sdk: FakeSdk,
    pub events: tokio::sync::mpsc::Receiver<tern_server_provider::event::SessionEvent>,
    pub home: tempfile::TempDir,
    pub reports: Reports,
    pub entry: Entry,
}

impl Harness {
    /// Whether the account in Claude home `home` cannot be probed, as Claude works there.
    pub fn works_in(&self, home: &str) -> bool {
        use futures_util::FutureExt as _;
        let homes = self.session.host.homes();
        let probe = homes.account(home).now_or_never();
        probe.expect("nothing else probes").is_err()
    }
}

pub(super) fn harness() -> Harness {
    harness_on(Arc::new(NoMcpSessions))
}

/// [`harness`], for a thread with tern's MCP server.
pub(super) fn harness_with_tern_mcp() -> Harness {
    harness_on(Arc::new(TernMcp))
}

fn harness_on(mcp: Arc<dyn McpSessions>) -> Harness {
    let home = tempfile::tempdir().unwrap();
    let sdk = FakeSdk::default();
    let reports = Reports::default();
    let entry = Entry::default();
    let (session, events) = open(
        home.path(),
        sdk.clone(),
        reports.clone(),
        entry.clone(),
        mcp,
    );
    Harness {
        session,
        sdk,
        events,
        home,
        reports,
        entry,
    }
}

fn session(home: &Path) -> Arc<Session> {
    let (session, events) = open(
        home,
        FakeSdk::default(),
        Reports::default(),
        Entry::default(),
        Arc::new(NoMcpSessions),
    );
    std::mem::forget(events);
    session
}

fn open(
    home: &Path,
    sdk: FakeSdk,
    reports: Reports,
    entry: Entry,
    mcp: Arc<dyn McpSessions>,
) -> (
    Arc<Session>,
    tokio::sync::mpsc::Receiver<tern_server_provider::event::SessionEvent>,
) {
    *entry.lock().unwrap() = json!({ "driver": "claudeAgent", "config": {} });
    let host = Host {
        home: home.to_owned(),
        sdk,
        reports,
        entry: entry.clone(),
        homes: Arc::default(),
        mcp,
    };
    let instance =
        instance::resolve("claudeAgent", &entry.lock().unwrap(), &host.environment()).unwrap();
    let (sink, events) = tokio::sync::mpsc::channel(256);
    let session = Session::new(
        Arc::new(instance),
        json!({
            "providerSessionId": "provider-session:claude",
            "threadId": "thread-1",
            "runtimePolicy": { "cwd": "/work" },
            "modelSelection": { "instanceId": "claudeAgent", "model": "claude-opus-5-5" },
        }),
        Arc::new(host),
        Arc::new(Shared::default()),
        sink,
        super::McpTools::default(),
    );
    (session, events)
}

fn transcript(home: &Path, native_id: &str, lines: &[&str]) {
    let project = home.join(".claude/projects/-work");
    std::fs::create_dir_all(&project).unwrap();
    std::fs::write(project.join(format!("{native_id}.jsonl")), lines.join("\n")).unwrap();
}

fn failure_tag(error: AdapterError) -> (String, String) {
    let AdapterError::Failed(failure) = error else {
        panic!("a failure");
    };
    let data = failure.data.unwrap();
    (
        data["_tag"].as_str().unwrap().to_owned(),
        data["cause"]["detail"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
    )
}

#[tokio::test]
async fn a_new_thread_gets_a_fresh_native_session_with_its_title() {
    let home = tempfile::tempdir().unwrap();
    let session = session(home.path());
    let thread = session
        .ensure_thread(json!({ "threadId": "thread-1", "title": "  Fix the build " }))
        .await
        .unwrap();
    let native = thread["nativeThreadRef"]["nativeId"].as_str().unwrap();
    assert_eq!(
        thread["id"],
        tern_server_provider::ids::provider_thread("claudeAgent", native)
    );
    assert_eq!(thread["providerSessionId"], "provider-session:claude");
    assert_eq!(
        thread["nativeMetadata"],
        json!({ "title": "Fix the build" })
    );
    assert_eq!(thread["status"], "idle");
    let other = session
        .ensure_thread(json!({ "threadId": "thread-1" }))
        .await
        .unwrap();
    assert_ne!(
        other["nativeThreadRef"]["nativeId"],
        thread["nativeThreadRef"]["nativeId"]
    );
    assert!(other.get("nativeMetadata").is_none());
}

#[tokio::test]
async fn only_a_session_whose_transcript_holds_a_conversation_resumes() {
    let home = tempfile::tempdir().unwrap();
    let session = session(home.path());
    let resume = |native: &str| resume_input(native, "running");

    transcript(
        home.path(),
        "talked",
        &[r#"{"type":"summary"}"#, r#"{"type":"user"}"#],
    );
    let thread = session.resume_thread(resume("talked")).await.unwrap();
    assert_eq!(thread["status"], "idle");
    assert_eq!(thread["providerSessionId"], "provider-session:claude");
    assert_eq!(thread["nativeMetadata"]["title"], "Recorded");
    assert!(session.lock().opened_native_threads.contains("talked"));

    transcript(home.path(), "empty", &[r#"{"type":"summary"}"#, "not json"]);
    let (tag, detail) = failure_tag(session.resume_thread(resume("empty")).await.unwrap_err());
    assert_eq!(tag, "ProviderAdapterResumeThreadError");
    assert_eq!(
        detail,
        "Claude session empty has no conversation to resume."
    );

    // A missing session is the CLI's to look for.
    assert!(session.resume_thread(resume("never-saved")).await.is_ok());
    assert!(!session.lock().opened_native_threads.contains("never-saved"));

    session
        .lock()
        .missing_native_threads
        .insert("gone".to_owned());
    let (_, detail) = failure_tag(session.resume_thread(resume("gone")).await.unwrap_err());
    assert_eq!(detail, "Claude Code has no conversation gone to resume.");
}

/// What the server sends to load `native` again, on a provider thread stored as `status`.
fn resume_input(native: &str, status: &str) -> Value {
    json!({
        "providerThread": {
            "id": format!("provider-thread:claudeAgent:{native}"),
            "nativeThreadRef": { "driver": "claudeAgent", "nativeId": native, "strength": "strong" },
            "status": status,
            "nativeMetadata": { "title": "Recorded" },
        },
    })
}

#[tokio::test]
async fn a_thread_that_broke_or_came_in_a_backup_file_never_resumes_its_old_session() {
    let home = tempfile::tempdir().unwrap();
    let session = session(home.path());
    // The other computer's `~/.claude` may have come along, under the folders it had there.
    transcript(home.path(), "talked", &[r#"{"type":"user"}"#]);
    transcript(home.path(), "empty", &[r#"{"type":"summary"}"#]);
    session.lock().live_native_thread = Some("live".to_owned());
    for native in ["talked", "empty", "on-the-other-computer", "live"] {
        let refused = session.resume_thread(resume_input(native, "error")).await;
        let (tag, detail) = failure_tag(refused.unwrap_err());
        assert_eq!(tag, "ProviderAdapterResumeThreadError", "{native}");
        assert_eq!(detail, "The native session history is unusable.");
        assert!(!session.lock().opened_native_threads.contains(native));
    }
    // The session that takes over is another one.
    let fresh = session
        .ensure_thread(json!({ "threadId": "thread-1", "forceNewNativeThread": true }))
        .await
        .unwrap();
    assert_eq!(fresh["status"], "idle");
    assert!(
        session
            .resume_thread(json!({ "providerThread": fresh }))
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn the_context_window_falls_back_to_what_results_reported() {
    let home = tempfile::tempdir().unwrap();
    let session = session(home.path());
    let selection = json!({ "instanceId": "claudeAgent", "model": "claude-opus-5-5" });
    assert_eq!(session.context_window(&selection), None);
    session
        .shared
        .lock()
        .reported_context_windows
        .insert("claude-opus-5-5".into(), 200_000.0);
    assert_eq!(session.context_window(&selection), Some(200_000.0));
}

#[tokio::test]
async fn a_snapshot_is_refused_as_upstream_refuses_it() {
    let home = tempfile::tempdir().unwrap();
    let session = session(home.path());
    let error = session.read_thread_snapshot(&json!({ "providerThread": { "id": "pt" } }));
    let AdapterError::Failed(failure) = error else {
        panic!("a failure");
    };
    let data = failure.data.unwrap();
    assert_eq!(data["_tag"], "ProviderAdapterReadThreadSnapshotError");
    assert_eq!(
        data["cause"],
        "Claude V2 adapter does not implement snapshots."
    );
}
