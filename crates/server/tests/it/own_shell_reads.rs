//! Own mode's shell reads: `orchestration.getTurnItem`, `orchestration.getArchivedShellSnapshot`
//! with project enrichment, `orchestration.searchThreads`, and `orchestration.subscribeShell`
//! from the start, resumed and live, before and after commands.
//!
//! `own_mode_matches_the_recorded_upstream` loads the rows recorded in
//! `fixtures/own-shell-reads.json` into a new database, makes the recorded reads of own mode
//! and compares them with the digests of upstream's answers.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tern_server::own;

use crate::common::*;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/own-shell-reads.json"
);

const DISPATCH: &str = "orchestration.dispatchCommand";
const TURN_ITEM: &str = "orchestration.getTurnItem";
const ARCHIVED: &str = "orchestration.getArchivedShellSnapshot";
const SEARCH: &str = "orchestration.searchThreads";
const SHELL: &str = "orchestration.subscribeShell";

/// Each project's folder and the remote its repository has, if it is one.
const PROJECTS: &[(&str, &str, Option<&str>)] = &[
    (
        "p-main",
        "main",
        Some("https://github.com/tern-test/main.git"),
    ),
    // A host no source control CLI claims here, which upstream's refine leaves as it is.
    (
        "p-forge",
        "forge",
        Some("git@code.example.invalid:team/forge.git"),
    ),
    ("p-lab", "lab", Some("https://gitlab.com/tern-test/lab.git")),
    ("p-plain", "plain", None),
    // Renamed and deleted by the commands once its identity is known.
    (
        "p-spare",
        "spare",
        Some("https://github.com/tern-test/spare.git"),
    ),
    ("p-gone", "gone", None),
    // Made by the commands between the two rounds of reads.
    ("p-new", "new", Some("https://github.com/tern-test/new.git")),
    ("p-extra", "extra", None),
];

fn thread_command(id: &str, kind: &str, thread: &str) -> Value {
    json!({ "type": kind, "commandId": id, "threadId": thread })
}

/// The project folders, as Git repositories with their remotes.
fn make_folders(root: &Path) -> std::io::Result<()> {
    for (_, folder, remote) in PROJECTS {
        let path = root.join(folder);
        std::fs::create_dir_all(&path)?;
        if let Some(remote) = remote {
            git(&path, &["init", "-q"])?;
            git(&path, &["remote", "add", "origin", remote])?;
        }
    }
    Ok(())
}

// ---- The reads ----

type Observation = (String, Value);

/// The searches tern could send: words, phrases, prefixes, scripts, filters and limits.
fn searches() -> Vec<Value> {
    let mut searches: Vec<Value> = [
        "sidebar",
        "사이드바",
        "cafe",
        "résumé",
        "\"database migration\"",
        "pars",
        "lighthouse",
        "kettles",
        "replay",
        "the",
        "nothing matches this",
    ]
    .into_iter()
    .map(|query| json!({ "query": query }))
    .collect();
    searches.extend([
        json!({ "query": "the", "limit": 2 }),
        json!({ "query": "the", "projectIds": ["p-main"] }),
        json!({ "query": "sidebar", "titlesOnly": true }),
    ]);
    searches
}

/// Waits until a snapshot names the identity of every project with a remote, whose lookups a read
/// or their creation asked for.
async fn warm(socket: &mut Socket) -> TestResult {
    let started = Instant::now();
    loop {
        let exit = call(socket, 1, ARCHIVED, &json!({})).await?;
        let projects = exit["value"]["projects"]
            .as_array()
            .ok_or_else(|| format!("no projects: {exit}"))?;
        let unknown = projects.iter().any(|shell| {
            let has_remote = PROJECTS
                .iter()
                .any(|(id, _, remote)| shell["id"] == *id && remote.is_some());
            has_remote && shell["repositoryIdentity"].is_null()
        });
        if !unknown {
            return Ok(());
        }
        assert!(started.elapsed() < PATIENCE, "no identity: {exit}");
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Opens a shell stream on a new socket and reads it until it is synchronized or ends.
async fn shell_stream(address: &str, payload: &Value) -> TestResult<(Socket, Streamed)> {
    let mut socket = open(address).await?;
    let mut streamed = Streamed::default();
    start_stream(&mut socket, 1, SHELL, payload).await?;
    collect(&mut socket, 1, &mut streamed, synchronized).await?;
    Ok((socket, streamed))
}

fn synchronized(items: &[Value]) -> bool {
    items.iter().any(|item| item["kind"] == "synchronized")
}

fn observed(streamed: &Streamed) -> Value {
    json!({ "items": streamed.items, "exit": streamed.exit })
}

/// Waits until a shell stream opens with every project's lookup fresh, so the streams compared
/// next do not depend on when each server last looked. The lookups stay fresh from then on, since
/// the test stops the clock they age by.
async fn fresh(address: &str) -> TestResult {
    let started = Instant::now();
    loop {
        let (_, streamed) =
            shell_stream(address, &json!({ "requestCompletionMarker": true })).await?;
        let roots: Vec<&Value> = streamed
            .items
            .first()
            .and_then(|item| item["snapshot"]["projects"].as_array())
            .into_iter()
            .flatten()
            .map(|project| &project["workspaceRoot"])
            .collect();
        let resolved: Vec<&Value> = streamed
            .items
            .iter()
            .filter_map(|item| item["resolvedRepositoryIdentityRoots"].as_array())
            .flatten()
            .collect();
        if !roots.is_empty() && roots.iter().all(|root| resolved.contains(root)) {
            return Ok(());
        }
        assert!(
            started.elapsed() < PATIENCE,
            "lookups did not finish: {:?}",
            streamed.items.first()
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

/// The shell from the start and resumed from a few cursors; returns the latest sequence.
async fn shells(address: &str, round: &str, also: &[i64]) -> TestResult<(Vec<Observation>, i64)> {
    fresh(address).await?;
    let (_, opened) = shell_stream(address, &json!({ "requestCompletionMarker": true })).await?;
    let high = opened
        .items
        .first()
        .and_then(|item| item["snapshot"]["snapshotSequence"].as_i64())
        .ok_or("the stream must open with a snapshot")?;
    let mut observations = vec![(format!("{round}: shell"), observed(&opened))];
    let mut cursors = vec![high - 40, high - 3, high];
    cursors.extend(also);
    for after in cursors {
        let payload = json!({ "afterSequence": after, "requestCompletionMarker": true });
        let (_, resumed) = shell_stream(address, &payload).await?;
        observations.push((format!("{round}: shell after {after}"), observed(&resumed)));
    }
    Ok((observations, high))
}

/// Every read, then the same reads after commands change threads and projects, which a shell
/// stream watches.
async fn reads(
    address: &str,
    db: &Path,
    root: &Path,
    items: &[(String, String, bool)],
) -> TestResult<Vec<Observation>> {
    let mut socket = open(address).await?;
    warm(&mut socket).await?;
    let mut observations = Vec::new();
    let mut id = 10;
    let mut next = || {
        id += 1;
        id
    };
    let mut seeded_high = 0;
    for round in ["seeded", "after commands"] {
        if round == "after commands" {
            warm(&mut socket).await?;
        }
        let exit = call(&mut socket, next(), ARCHIVED, &json!({})).await?;
        observations.push((format!("{round}: archived"), exit));
        for query in searches() {
            let exit = call(&mut socket, next(), SEARCH, &query).await?;
            observations.push((format!("{round}: search {query}"), exit));
        }
        if round == "after commands" {
            let (shells, _) = shells(address, round, &[seeded_high]).await?;
            observations.extend(shells);
            break;
        }
        for (thread, item, ported) in items.iter().filter(|(.., ported)| *ported) {
            let exit = call(
                &mut socket,
                next(),
                TURN_ITEM,
                &json!({ "threadId": thread, "itemId": item }),
            )
            .await?;
            observations.push((format!("turn item {thread} {item} {ported}"), exit));
        }
        for (name, thread, item) in [
            ("missing item", "t-show", "missing"),
            ("missing thread", "t-missing", "missing"),
        ] {
            let exit = call(
                &mut socket,
                next(),
                TURN_ITEM,
                &json!({ "threadId": thread, "itemId": item }),
            )
            .await?;
            observations.push((format!("turn item: {name}"), exit));
        }
        // The whole history, half of it, and a cursor past the end, which gets a snapshot.
        let (shells, high) = shells(address, round, &[0, 200, 100_000]).await?;
        observations.extend(shells);
        seeded_high = high;
        for payload in creates(root) {
            let exit = call(&mut socket, next(), "projects.mutate", &payload).await?;
            observations.push((format!("command {}", payload["commandId"]), exit));
        }
        fresh(address).await?;
        // A stream watches the commands. What each sends is read and acknowledged before the next
        // one, so no item waits to be coalesced with a later one.
        let (mut watcher, mut watched) =
            shell_stream(address, &json!({ "requestCompletionMarker": true })).await?;
        let opened = watched.items.len();
        let mut sent = opened;
        for payload in commands() {
            let method = if payload["type"]
                .as_str()
                .is_some_and(|kind| kind.starts_with("project."))
            {
                "projects.mutate"
            } else {
                DISPATCH
            };
            let exit = call(&mut socket, next(), method, &payload).await?;
            // Each command that is not refused sends one item.
            if exit["_tag"] == "Success" {
                sent += 1;
                collect(&mut watcher, 1, &mut watched, |items| items.len() >= sent).await?;
            }
            observations.push((format!("command {}", payload["commandId"]), exit));
        }
        // A deleted thread's content goes after its command is answered.
        replay::all_effects_done(db).await;
        collect_more(&mut watcher, 1, &mut watched).await?;
        observations.push((
            "live shell after commands".to_owned(),
            json!({ "items": watched.items[opened..], "exit": watched.exit }),
        ));
    }
    Ok(observations)
}

/// The projects made before a stream watches the other commands: a project's first item races
/// the lookup its creation asks for, upstream's as much as own mode's.
fn creates(root: &Path) -> Vec<Value> {
    vec![
        json!({ "type": "project.create", "commandId": "c-create-new", "projectId": "p-new", "title": "New", "workspaceRoot": root.join("new") }),
        json!({ "type": "project.create", "commandId": "c-create-extra", "projectId": "p-extra", "title": "Extra", "workspaceRoot": root.join("extra") }),
    ]
}

/// What changes the threads and projects between the two rounds of reads, while a shell stream
/// watches. Own mode leaves detaching a provider session to PR 9a, so the archived thread is one
/// that never ran.
fn commands() -> Vec<Value> {
    vec![
        thread_command("c-archive-idle", "thread.archive", "t-idle"),
        thread_command("c-unarchive-todo", "thread.unarchive", "t-todo"),
        thread_command("c-pin-old", "thread.pin", "t-old"),
        thread_command("c-delete-quiet", "thread.delete", "t-quiet"),
        json!({ "type": "thread.metadata.update", "commandId": "c-rename-old", "threadId": "t-old", "title": "Kettles" }),
        json!({ "type": "project.update", "commandId": "c-rename-forge", "projectId": "p-forge", "title": "Forge" }),
        json!({ "type": "project.update", "commandId": "c-rename-extra", "projectId": "p-extra", "title": "Extra 2" }),
        json!({ "type": "project.delete", "commandId": "c-delete-extra", "projectId": "p-extra", "force": true }),
        json!({ "type": "project.update", "commandId": "c-rename-spare", "projectId": "p-spare", "title": "Spare" }),
        json!({ "type": "project.delete", "commandId": "c-delete-spare", "projectId": "p-spare", "force": true }),
    ]
}

fn differences(upstream: &[Observation], own: &[Observation]) -> Vec<String> {
    let mut differences = Vec::new();
    if upstream.len() != own.len() {
        differences.push(format!(
            "upstream made {} observations, own mode {}",
            upstream.len(),
            own.len()
        ));
    }
    for ((name, upstream), (own_name, own)) in upstream.iter().zip(own) {
        if name != own_name {
            differences.push(format!("{name}: own mode observed {own_name} in its place"));
        } else if !same_text(upstream, own) {
            differences.push(format!(
                "{name}:\n    upstream {}\n    own mode {}",
                first_difference(upstream, own),
                first_difference(own, upstream)
            ));
        }
    }
    differences
}

/// The part of `left` around where it first differs from `right`.
fn first_difference(left: &Value, right: &Value) -> String {
    let (left, right) = (left.to_string(), right.to_string());
    let at = left
        .bytes()
        .zip(right.bytes())
        .position(|(left, right)| left != right)
        .unwrap_or(left.len().min(right.len()));
    let start = left.floor_char_boundary(at.saturating_sub(120));
    let end = left.ceil_char_boundary((at + 240).min(left.len()));
    format!("…{}… ({} bytes)", &left[start..end], left.len())
}

fn normalized(
    observations: Vec<Observation>,
    root: &Path,
    home: &Path,
) -> serde_json::Result<Vec<Observation>> {
    observations
        .into_iter()
        .map(|(name, value)| {
            let text = paths::hide(&value.to_string(), &home.to_string_lossy(), "/HOME");
            Ok((name, serde_json::from_str(&normalize(&text, root))?))
        })
        .collect()
}

fn digests(observations: &[Observation]) -> Vec<Observation> {
    observations
        .iter()
        .map(|(name, value)| (name.clone(), digest(&value.to_string())))
        .collect()
}

// ---- The recorded comparison ----

#[tokio::test(flavor = "multi_thread")]
async fn own_mode_matches_the_recorded_upstream() -> TestResult {
    let recorded: Value = serde_json::from_str(&std::fs::read_to_string(FIXTURE)?)?;
    let dir = tempfile::tempdir()?;
    let dir = tern_server_files::canonicalize(dir.path())?;
    let root = dir.join("workspace");
    let home = dir.join("home");
    std::fs::create_dir_all(&home)?;
    make_folders(&root)?;
    let base = dir.join("own");
    {
        let db = own::db::Database::open(&base.join("userdata"))?;
        let path = db.path().to_owned();
        drop(db);
        let seed: BTreeMap<String, Vec<Value>> = serde_json::from_value(recorded["seed"].clone())?;
        load_rows(&path, &root, &seed)?;
    }
    let items: Vec<(String, String, bool)> = serde_json::from_value(recorded["items"].clone())?;
    let (own, address) = start_own_with(&base, scratch_tools(&home)).await?;
    // A lookup is asked for again once it is a minute old, which a stream shows.
    static STARTED: LazyLock<Instant> = LazyLock::new(Instant::now);
    own.shell.enrichment.set_clock(|| *STARTED);
    let observations = normalized(
        reads(&address, own.db.path(), &root, &items).await?,
        &root,
        &home,
    )?;
    let recorded: Vec<Observation> = serde_json::from_value(recorded["observations"].clone())?;
    let differences = differences(&recorded, &digests(&observations));
    assert!(
        differences.is_empty(),
        "own mode differs from the recording:\n{}",
        differences.join("\n")
    );
    Ok(())
}
