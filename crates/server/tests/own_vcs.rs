//! Own mode's Git methods against upstream's: `vcs.refreshStatus`, `vcs.listRefs`,
//! `vcs.switchRef` and `vcs.createRef` in repositories that cover what a status reads (changes,
//! renames, untracked and binary files, an unborn and a detached HEAD, a branch ahead and behind
//! its upstream after a fetch, one without an upstream, one whose upstream is gone, forges a
//! definition names and one none does, a locked index, a subfolder, a symlink, no repository).
//!
//! `differential` builds the same workspace twice, with fixed commit dates, starts a scratch
//! upstream server on one and own mode on the other, makes the same calls of both in order and
//! compares every answer as text, the workspace root taken out. Run it with no source control CLI
//! on `PATH` and a scratch `HOME`, so neither server asks a forge or reads the developer's Git
//! config:
//!
//! ```sh
//! HOME=<scratch home> PATH=/usr/bin:/bin TERN_UPSTREAM_DIR=<installed checkout> \
//!   TERN_NODE=<node 26.13.1> TERN_HARNESS_DIR=<scratch dir> [TERN_RECORD=1] \
//!   <test binary> --ignored differential --nocapture
//! ```
//!
//! `TERN_RECORD=1` records upstream's answers into `fixtures/own-vcs.json`;
//! `own_mode_matches_the_recorded_upstream` builds the workspace again and checks own mode's
//! answers against them, with the output lengths in Git's errors taken out, since those depend on
//! the Git that runs.

mod harness;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use serde_json::{Value, json};

use harness::*;

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/own-vcs.json");

const STATUS: &str = "vcs.refreshStatus";
const REFS: &str = "vcs.listRefs";
const SWITCH: &str = "vcs.switchRef";
const CREATE: &str = "vcs.createRef";

/// Runs Git in `dir` with fixed names and dates, so both workspaces get the same commits.
fn run_git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=tern",
            "-c",
            "user.email=tern@example.invalid",
            "-c",
            "init.defaultBranch=main",
            "-c",
            "advice.detachedHead=false",
        ])
        .args(args)
        .env("GIT_AUTHOR_DATE", "2026-12-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2026-12-01T00:00:00Z")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?} in {}: {}",
        dir.display(),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn commit_file(dir: &Path, file: &str, text: &str, message: &str) {
    write(&dir.join(file), text);
    run_git(dir, &["add", "--", file]);
    run_git(dir, &["commit", "-q", "-m", message]);
}

fn clone(root: &Path, remote: &str, into: &str) -> PathBuf {
    let path = root.join(into);
    run_git(
        root,
        &[
            "clone",
            "-q",
            &root.join("remotes").join(remote).to_string_lossy(),
            into,
        ],
    );
    path
}

/// The workspace: bare remotes under `remotes/` and one folder per case.
fn build(root: &Path) {
    std::fs::create_dir_all(root.join("remotes")).unwrap();
    for bare in ["origin.git", "gone.git"] {
        run_git(&root.join("remotes"), &["init", "-q", "--bare", bare]);
    }
    let seed = root.join("seed");
    std::fs::create_dir_all(&seed).unwrap();
    run_git(&seed, &["init", "-q"]);
    commit_file(&seed, "a.txt", "one\ntwo\nthree\n", "first");
    let origin = root.join("remotes/origin.git");
    run_git(
        &seed,
        &["remote", "add", "origin", &origin.to_string_lossy()],
    );
    run_git(&seed, &["push", "-q", "origin", "main"]);
    run_git(&seed, &["checkout", "-q", "-b", "topic"]);
    commit_file(&seed, "topic.txt", "topic\n", "topic");
    run_git(&seed, &["push", "-q", "origin", "topic"]);
    run_git(&seed, &["checkout", "-q", "main"]);

    // Changes of every kind, on a branch with no remote.
    let plain = root.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    run_git(&plain, &["init", "-q"]);
    commit_file(&plain, "a.txt", "one\ntwo\nthree\n", "first");
    commit_file(&plain, "old name.txt", "kept\n", "second");
    commit_file(&plain, "bin.dat", "\0\x01\x02", "binary");
    commit_file(&plain, "z.txt", "last\n", "third");
    write(&plain.join("a.txt"), "one\nTWO\nthree\nfour\nfive\n");
    run_git(&plain, &["mv", "old name.txt", "new name.txt"]);
    write(&plain.join("bin.dat"), "\0\x03");
    std::fs::remove_file(plain.join("z.txt")).unwrap();
    write(&plain.join("Über.txt"), "untracked\n");
    write(&plain.join("b dir/c.txt"), "untracked too\n");
    write(&plain.join("nested/sub/keep.txt"), "x\n");
    run_git(&plain, &["add", "nested/sub/keep.txt"]);
    run_git(&plain, &["commit", "-q", "-m", "nested"]);
    #[cfg(unix)]
    std::os::unix::fs::symlink(&plain, root.join("link")).unwrap();

    // Ahead by two and, after a fetch, behind by one.
    let tracked = clone(root, "origin.git", "tracked");
    commit_file(&tracked, "mine.txt", "1\n", "mine 1");
    commit_file(&tracked, "mine.txt", "1\n2\n", "mine 2");
    commit_file(&seed, "b.txt", "later\n", "later");
    run_git(&seed, &["push", "-q", "origin", "main"]);

    // A branch with no upstream, ahead of the default branch.
    let feature = clone(root, "origin.git", "feature");
    run_git(&feature, &["checkout", "-q", "-b", "feature/x"]);
    commit_file(&feature, "f.txt", "f\n", "feature");

    // A branch whose upstream was deleted.
    let gone_seed = root.join("gone-seed");
    std::fs::create_dir_all(&gone_seed).unwrap();
    run_git(&gone_seed, &["init", "-q"]);
    commit_file(&gone_seed, "g.txt", "g\n", "g");
    let gone_remote = root.join("remotes/gone.git");
    run_git(
        &gone_seed,
        &["remote", "add", "origin", &gone_remote.to_string_lossy()],
    );
    run_git(
        &gone_seed,
        &["push", "-q", "origin", "main", "main:shipped"],
    );
    let gone = clone(root, "gone.git", "gone");
    run_git(
        &gone,
        &[
            "checkout",
            "-q",
            "-b",
            "shipped",
            "--track",
            "origin/shipped",
        ],
    );
    run_git(&gone_seed, &["push", "-q", "origin", "--delete", "shipped"]);

    // Remotes on forges, never fetched: their branches track nothing.
    for (folder, url) in [
        ("github", "https://github.com/tern-test/demo.git"),
        ("forge", "git@code.example.invalid:team/forge.git"),
        ("codeberg", "https://codeberg.org/tern-test/berg.git"),
        ("lab", "git@gitlab.example.com:team/lab.git"),
    ] {
        let path = root.join(folder);
        std::fs::create_dir_all(&path).unwrap();
        run_git(&path, &["init", "-q"]);
        commit_file(&path, "r.txt", "r\n", "first");
        run_git(&path, &["remote", "add", "origin", url]);
    }

    let detached = clone(root, "origin.git", "detached");
    run_git(&detached, &["checkout", "-q", "--detach", "HEAD"]);

    let unborn = root.join("unborn");
    std::fs::create_dir_all(&unborn).unwrap();
    run_git(&unborn, &["init", "-q"]);
    write(&unborn.join("staged.txt"), "s\n");
    run_git(&unborn, &["add", "staged.txt"]);

    let locked = clone(root, "origin.git", "locked");
    write(&locked.join(".git/index.lock"), "");

    std::fs::create_dir_all(root.join("not-a-repo")).unwrap();

    // Folders the branch commands change.
    let switching = clone(root, "origin.git", "switching");
    run_git(&switching, &["branch", "-q", "local-only"]);
    let dirty = clone(root, "origin.git", "dirty");
    run_git(&dirty, &["checkout", "-q", "-b", "other"]);
    commit_file(&dirty, "a.txt", "changed on other\n", "other");
    run_git(&dirty, &["checkout", "-q", "main"]);
    write(&dirty.join("a.txt"), "local edit\n");
    clone(root, "origin.git", "creating");
}

/// The calls, in order: reads, then the branch commands and the reads after them.
fn calls(root: &Path) -> Vec<(String, &'static str, Value)> {
    let at = |folder: &str| root.join(folder).to_string_lossy().into_owned();
    let mut calls: Vec<(String, &'static str, Value)> = Vec::new();
    let mut push = |label: &str, method: &'static str, payload: Value| {
        calls.push((label.to_owned(), method, payload));
    };
    for folder in [
        "plain",
        "plain/nested/sub",
        "link",
        "tracked",
        "feature",
        "gone",
        "github",
        "forge",
        "codeberg",
        "lab",
        "detached",
        "unborn",
        "locked",
        "not-a-repo",
    ] {
        push(
            &format!("status {folder}"),
            STATUS,
            json!({ "cwd": at(folder) }),
        );
    }
    push(
        "status padded",
        STATUS,
        json!({ "cwd": format!("  {}  ", at("plain")) }),
    );
    push(
        "status local only",
        STATUS,
        json!({ "cwd": at("tracked"), "localOnly": true }),
    );
    push("status no cwd", STATUS, json!({}));
    push(
        "refs tracked",
        REFS,
        json!({ "cwd": at("tracked"), "limit": 200 }),
    );

    push(
        "switch to a remote branch",
        SWITCH,
        json!({ "cwd": at("switching"), "refName": "origin/topic" }),
    );
    push(
        "status after switch",
        STATUS,
        json!({ "cwd": at("switching") }),
    );
    push(
        "switch back",
        SWITCH,
        json!({ "cwd": at("switching"), "refName": " main\t" }),
    );
    push(
        "switch to a local branch",
        SWITCH,
        json!({ "cwd": at("switching"), "refName": "local-only" }),
    );
    push(
        "switch to the remote branch again",
        SWITCH,
        json!({ "cwd": at("switching"), "refName": "origin/topic" }),
    );
    push(
        "switch to a missing ref",
        SWITCH,
        json!({ "cwd": at("switching"), "refName": "nope" }),
    );
    push(
        "switch over local edits",
        SWITCH,
        json!({ "cwd": at("dirty"), "refName": "other" }),
    );
    push(
        "switch outside a repository",
        SWITCH,
        json!({ "cwd": at("not-a-repo"), "refName": "main" }),
    );
    push(
        "switch to an option",
        SWITCH,
        json!({ "cwd": at("switching"), "refName": "-q" }),
    );
    push(
        "switch to a blank name",
        SWITCH,
        json!({ "cwd": at("switching"), "refName": " " }),
    );
    push(
        "create and switch",
        CREATE,
        json!({ "cwd": at("creating"), "refName": "made", "switchRef": true }),
    );
    push(
        "create without switching",
        CREATE,
        json!({ "cwd": at("creating"), "refName": "also-made" }),
    );
    push(
        "create an existing branch",
        CREATE,
        json!({ "cwd": at("creating"), "refName": "made", "switchRef": true }),
    );
    push(
        "status after create",
        STATUS,
        json!({ "cwd": at("creating") }),
    );
    push(
        "refs after create",
        REFS,
        json!({ "cwd": at("creating"), "limit": 200 }),
    );
    calls
}

async fn answers(address: &str, root: &Path) -> Vec<Value> {
    let mut socket = open(address).await;
    let mut answers = Vec::new();
    for (id, (label, method, payload)) in calls(root).into_iter().enumerate() {
        let exit = call(&mut socket, id as u64 + 1, method, &payload).await;
        answers.push(json!({ "call": label, "exit": normalize_value(&exit, root) }));
    }
    answers
}

/// Upstream's answer without what own mode leaves out: the Changes totals and the refs digest
/// of a status, which only upstream's web client reads, and the words of a schema refusal.
fn comparable(answer: &Value) -> Value {
    let mut answer = answer.clone();
    if let Some(value) = answer
        .pointer_mut("/exit/value")
        .and_then(Value::as_object_mut)
    {
        value.shift_remove("branchChanges");
        value.shift_remove("refsDigest");
    }
    if let Some(defect) = answer.pointer_mut("/exit/cause/0/defect") {
        *defect = json!("<schema refusal>");
    }
    answer
}

/// An answer with the output lengths of Git's errors taken out.
fn without_lengths(answer: &Value) -> Value {
    let mut answer = answer.clone();
    if let Some(error) = answer
        .pointer_mut("/exit/cause/0/error")
        .and_then(Value::as_object_mut)
    {
        for key in ["stdoutLength", "stderrLength"] {
            if error.contains_key(key) {
                error.insert(key.to_owned(), json!("<length>"));
            }
        }
    }
    answer
}

fn differences(upstream: &[Value], own: &[Value]) -> Vec<String> {
    let mut differences = Vec::new();
    for (left, right) in upstream.iter().zip(own) {
        if !same_text(left, right) {
            differences.push(format!(
                "{}:\n    upstream {}\n    own      {}",
                left["call"], left["exit"], right["exit"]
            ));
        }
    }
    if upstream.len() != own.len() {
        differences.push(format!("{} answers against {}", upstream.len(), own.len()));
    }
    differences
}

#[tokio::test(flavor = "multi_thread")]
async fn own_mode_matches_the_recorded_upstream() {
    let recorded: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(FIXTURE).unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(dir.path()).unwrap();
    let root = dir.join("workspace");
    build(&root);
    let (_own, address) = start_own(&dir.join("own")).await;
    let own: Vec<Value> = answers(&address, &root)
        .await
        .iter()
        .map(|answer| without_lengths(&comparable(answer)))
        .collect();
    let recorded: Vec<Value> = recorded.iter().map(without_lengths).collect();
    let differences = differences(&recorded, &own);
    assert!(
        differences.is_empty(),
        "own mode differs from the recording:\n{}",
        differences.join("\n")
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn differential() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let upstream_root = scratch.join("upstream-workspace/workspace");
    let own_root = scratch.join("own-workspace/workspace");
    build(&upstream_root);
    build(&own_root);
    let upstream = start_upstream(&checkout, &node, &scratch);
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    let (own, own_address) = start_own(&scratch.join("own")).await;
    if rust_source_control() {
        use hyper_util::client::proxy::matcher::Matcher;
        use tern_server::own::source_control::github::{Client, Credentials, Http, load_roots};

        // This harness uses file remotes. Even an unexpected GitHub lookup
        // cannot see a gh executable or the developer's environment.
        let empty_bin = scratch.join("no-github");
        std::fs::create_dir(&empty_bin).unwrap();
        let credentials = Credentials::new(
            [
                ("PATH".into(), empty_bin.as_os_str().into()),
                ("HOME".into(), scratch.as_os_str().into()),
            ],
            Some(scratch.clone()),
        );
        let http = Http::new(load_roots(None).unwrap(), Matcher::builder().build());
        own.source_control
            .enable_github(Client::new(http, credentials));
    }

    let started = Instant::now();
    let upstream_answers: Vec<Value> = answers(&upstream_address, &upstream_root)
        .await
        .iter()
        .map(comparable)
        .collect();
    let upstream_time = started.elapsed();
    let started = Instant::now();
    let own_answers: Vec<Value> = answers(&own_address, &own_root)
        .await
        .iter()
        .map(comparable)
        .collect();
    let own_time = started.elapsed();
    for (name, answers) in [("upstream", &upstream_answers), ("own", &own_answers)] {
        let lines: Vec<String> = answers.iter().map(Value::to_string).collect();
        std::fs::write(scratch.join(format!("{name}.jsonl")), lines.join("\n")).unwrap();
    }
    let differences = differences(&upstream_answers, &own_answers);
    eprintln!(
        "{} answers, {} differences; upstream took {:.0} ms, own mode {:.0} ms",
        upstream_answers.len(),
        differences.len(),
        upstream_time.as_secs_f64() * 1000.0,
        own_time.as_secs_f64() * 1000.0,
    );
    for difference in &differences {
        eprintln!("  {difference}");
    }
    if std::env::var_os("TERN_RECORD").is_some() {
        std::fs::write(
            FIXTURE,
            serde_json::to_string_pretty(&upstream_answers).unwrap() + "\n",
        )
        .unwrap();
        eprintln!("recorded {FIXTURE}");
    }
    drop(upstream);
    assert!(differences.is_empty(), "{} differences", differences.len());
}

/// A project rooted at `root` and a thread in it whose run is `status`.
fn seed_thread(own: &tern_server::own::Own, root: &Path, worktree: Option<&Path>, status: &str) {
    let payload = json!({ "worktreePath": worktree });
    own.db
        .write(|transaction| -> rusqlite::Result<()> {
            transaction.execute(
                "INSERT OR IGNORE INTO projection_projects
                   (project_id, title, workspace_root, scripts_json, created_at, updated_at)
                 VALUES ('p', 'Project', ?1, '[]', 't', 't')",
                [root.to_string_lossy()],
            )?;
            transaction.execute(
                "INSERT OR REPLACE INTO orchestration_v2_projection_threads
                   (thread_id, project_id, title, default_provider, runtime_mode, interaction_mode,
                    created_at, updated_at, payload_json)
                 VALUES ('t', 'p', 'Busy thread', 'replay', 'full-access', 'default', 't', 't', ?1)",
                [payload.to_string()],
            )?;
            transaction.execute(
                "INSERT OR REPLACE INTO orchestration_v2_projection_runs
                   (run_id, thread_id, ordinal, provider, status, requested_at, payload_json)
                 VALUES ('r', 't', 1, 'replay', ?1, 't', '{}')",
                [status],
            )?;
            Ok(())
        })
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_checkout_a_thread_works_in_keeps_its_branch() {
    let dir = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(dir.path()).unwrap();
    let root = dir.join("workspace");
    build(&root);
    let repo = root.join("switching");
    let (own, address) = start_own(&dir.join("own")).await;
    let mut socket = open(&address).await;
    let switch = json!({ "cwd": repo, "refName": "local-only" });

    seed_thread(&own, &repo, None, "running");
    let refused = call(&mut socket, 1, SWITCH, &switch).await;
    let error = &refused["cause"][0]["error"];
    assert_eq!(error["command"], "git checkout", "{refused}");
    assert_eq!(
        error["detail"],
        "'Busy thread' is still working in this checkout. Wait for it to finish, or use a worktree for a separate branch."
    );
    // Creating a branch without checking it out moves nothing.
    let created = call(
        &mut socket,
        2,
        CREATE,
        &json!({ "cwd": repo, "refName": "side" }),
    )
    .await;
    assert_eq!(created["_tag"], "Success", "{created}");

    // A thread in a worktree elsewhere does not hold this checkout.
    seed_thread(&own, &repo, Some(&root.join("elsewhere")), "running");
    let switched = call(&mut socket, 3, SWITCH, &switch).await;
    assert_eq!(switched["value"]["refName"], "local-only", "{switched}");

    // Nor does a thread whose run finished.
    seed_thread(&own, &repo, None, "completed");
    let back = call(
        &mut socket,
        4,
        SWITCH,
        &json!({ "cwd": repo, "refName": "main" }),
    )
    .await;
    assert_eq!(back["value"]["refName"], "main", "{back}");
}

/// The median of `rounds` calls of `method` on one socket, after three warmups, in ms.
async fn median_ms(address: &str, method: &str, payload: &Value, rounds: usize) -> f64 {
    let mut socket = open(address).await;
    let mut times = Vec::new();
    for round in 0..rounds + 3 {
        let started = Instant::now();
        let exit = call(&mut socket, round as u64 + 1, method, payload).await;
        assert_eq!(exit["_tag"], "Success", "{exit}");
        if round >= 3 {
            times.push(started.elapsed().as_secs_f64() * 1000.0);
        }
    }
    times.sort_by(f64::total_cmp);
    times[times.len() / 2]
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn measure() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let upstream_root = scratch.join("upstream-workspace/workspace");
    let own_root = scratch.join("own-workspace/workspace");
    build(&upstream_root);
    build(&own_root);
    let upstream = start_upstream(&checkout, &node, &scratch);
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    let (_own, own_address) = start_own(&scratch.join("own")).await;
    for (label, method, folder) in [
        ("status, changes", STATUS, "plain"),
        ("status, tracking a remote", STATUS, "tracked"),
        ("status, no repository", STATUS, "not-a-repo"),
        ("refs", REFS, "tracked"),
    ] {
        let up = median_ms(
            &upstream_address,
            method,
            &json!({ "cwd": upstream_root.join(folder) }),
            30,
        )
        .await;
        let own = median_ms(
            &own_address,
            method,
            &json!({ "cwd": own_root.join(folder) }),
            30,
        )
        .await;
        eprintln!("{label}: upstream {up:.1} ms, own mode {own:.1} ms");
    }
    eprintln!(
        "RSS: upstream {} KB, tern-server test process {} KB",
        rss_kb(upstream.pid()),
        rss_kb(std::process::id())
    );
}
