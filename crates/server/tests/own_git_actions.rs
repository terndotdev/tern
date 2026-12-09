//! Own mode's Git actions against upstream's: `git.runStackedAction` (commit, push and open a
//! pull request, with the link to the thread) and `git.preparePullRequestThread`, in a checkout
//! and in a thread's worktree. Own mode runs upstream's `GitManager` in the bridge
//! (`bridge/src/sourceControl.ts`) and keeps the thread and project reads and the link's write,
//! so this checks what Rust answers it and what it commits.
//!
//! `differential` builds the same workspace twice, each with a forge of its own
//! (`fixtures/fake-forge.mjs`: GitHub's API and Git over HTTPS for `https://127.0.0.1`, and a
//! fake Codex binary that writes the messages), starts a scratch upstream on one and own
//! mode with the bridge on the other, and runs the same steps in both. Neither reaches a forge, a
//! paid model or the developer's logins: a fake `gh` hands out a token for `127.0.0.1`, Git reads
//! a scratch global config, and every home's shell profiles pin `PATH`. Run it with an installed
//! upstream checkout, Node and OpenSSL:
//!
//! Use `scripts/run-harnesses.sh own_git_actions` for both Rust and bridge paths.

#[path = "own_git_actions/commits.rs"]
mod commits;
mod harness;

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tern_server::own;

use harness::*;

const RUN: &str = "git.runStackedAction";
const PREPARE: &str = "git.preparePullRequestThread";
const DISPATCH: &str = "orchestration.dispatchCommand";
const MUTATE: &str = "projects.mutate";

/// When every commit is made, so both workspaces get the same hashes.
const DATE: &str = "2026-12-01T00:00:00Z";

fn run_git(dir: &Path, args: &[&str]) -> String {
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
        ])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_DATE", DATE)
        .env("GIT_COMMITTER_DATE", DATE)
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
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// The forge's `acme/demo` with `main`, the heads of pull requests #12 (`shipping`) and #8
/// (`drafty`) and their pull refs, and the workspace: `demo` on `main` tracking it, with an
/// uncommitted file, and a worktree `demo-wt` on `topic`, which has no upstream, with another.
fn build(root: &Path, forge: &Path) {
    let bare = forge.join("acme/demo.git");
    std::fs::create_dir_all(&bare).unwrap();
    run_git(&bare, &["init", "-q", "--bare"]);
    run_git(&bare, &["config", "http.receivepack", "true"]);
    let demo = root.join("demo");
    std::fs::create_dir_all(&demo).unwrap();
    run_git(&demo, &["init", "-q"]);
    std::fs::write(demo.join("README.md"), "# demo\n").unwrap();
    run_git(&demo, &["add", "README.md"]);
    run_git(&demo, &["commit", "-q", "-m", "first"]);
    for branch in ["shipping", "drafty"] {
        run_git(&demo, &["checkout", "-q", "-b", branch, "main"]);
        std::fs::write(demo.join(format!("{branch}.txt")), format!("{branch}\n")).unwrap();
        run_git(&demo, &["add", "."]);
        run_git(&demo, &["commit", "-q", "-m", branch]);
    }
    run_git(&demo, &["checkout", "-q", "main"]);
    let bare_url = bare.to_string_lossy().into_owned();
    run_git(
        &demo,
        &[
            "push",
            "-q",
            &bare_url,
            "main",
            "shipping",
            "drafty",
            "shipping:refs/pull/12/head",
            "drafty:refs/pull/8/head",
        ],
    );
    run_git(&demo, &["branch", "-q", "-D", "shipping", "drafty"]);
    run_git(
        &demo,
        &["remote", "add", "origin", "https://127.0.0.1/acme/demo.git"],
    );
    run_git(&demo, &["update-ref", "refs/remotes/origin/main", "main"]);
    run_git(
        &demo,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    run_git(
        &demo,
        &["branch", "-q", "--set-upstream-to=origin/main", "main"],
    );
    let worktree = root.join("demo-wt");
    run_git(
        &demo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "topic",
            &worktree.to_string_lossy(),
            "main",
        ],
    );
    std::fs::write(demo.join("notes.txt"), "Notes for the feature.\n").unwrap();
    std::fs::write(worktree.join("wt.txt"), "Work in the worktree.\n").unwrap();
    std::fs::create_dir_all(root.join("outside")).unwrap();
}

fn thread(id: &str, worktree: Option<(&str, &Path)>) -> Value {
    thread_on(
        id,
        worktree,
        json!({ "instanceId": "codex", "model": "gpt-5.5" }),
    )
}

fn thread_on(id: &str, worktree: Option<(&str, &Path)>, model_selection: Value) -> Value {
    json!({
        "type": "thread.create",
        "commandId": format!("c-{id}"),
        "threadId": id,
        "projectId": "p-demo",
        "title": format!("Thread {id}"),
        "createdBy": "user",
        "creationSource": "web",
        "modelSelection": model_selection,
        "runtimeMode": "full-access",
        "interactionMode": "default",
        "branch": worktree.map(|(branch, _)| branch),
        "worktreePath": worktree.map(|(_, path)| path.to_string_lossy()),
    })
}

fn steps(root: &Path) -> Vec<(String, &'static str, Value)> {
    let at = |folder: &str| root.join(folder).to_string_lossy().into_owned();
    let action = |id: &str, folder: &str, action: &str, extra: Value| {
        let mut payload = json!({ "actionId": id, "cwd": at(folder), "action": action });
        for (key, value) in extra.as_object().unwrap() {
            payload[key] = value.clone();
        }
        payload
    };
    vec![
        (
            "create project".to_owned(),
            MUTATE,
            json!({ "type": "project.create", "commandId": "c-p-demo", "projectId": "p-demo", "title": "Demo", "workspaceRoot": at("demo") }),
        ),
        (
            "create t-turn".to_owned(),
            DISPATCH,
            thread_on(
                "t-turn",
                None,
                json!({ "instanceId": "devReplay", "model": "command-output" }),
            ),
        ),
        (
            SETTLES.to_owned(),
            DISPATCH,
            harness::replay::message("t-turn", 0),
        ),
        (
            "create t-wt".to_owned(),
            DISPATCH,
            thread("t-wt", Some(("topic", &root.join("demo-wt")))),
        ),
        (
            "commit, push and open a pull request on a new branch, with a written message"
                .to_owned(),
            RUN,
            action(
                "a1",
                "demo",
                "commit_push_pr",
                json!({ "featureBranch": true, "threadId": "t-turn", "projectId": "p-demo" }),
            ),
        ),
        (
            "commit and push in a worktree".to_owned(),
            RUN,
            action(
                "a2",
                "demo-wt",
                "commit_push",
                json!({ "commitMessage": "Work in the worktree", "threadId": "t-wt" }),
            ),
        ),
        (
            "open a pull request from the worktree".to_owned(),
            RUN,
            action("a3", "demo-wt", "create_pr", json!({ "threadId": "t-wt" })),
        ),
        (
            "open it again".to_owned(),
            RUN,
            action("a4", "demo-wt", "create_pr", json!({ "threadId": "t-wt" })),
        ),
        (
            "commit with nothing to commit".to_owned(),
            RUN,
            action("a5", "demo", "commit", json!({})),
        ),
        (
            "push outside Git".to_owned(),
            RUN,
            action("a6", "outside", "push", json!({})),
        ),
        (
            "check out #12 in the checkout".to_owned(),
            PREPARE,
            json!({ "cwd": at("demo"), "reference": "12", "mode": "local" }),
        ),
        (
            "check out #8 in a worktree".to_owned(),
            PREPARE,
            json!({ "cwd": at("demo"), "reference": "#8", "mode": "worktree", "threadId": "t-pr" }),
        ),
        (
            "check out #8 in a worktree again".to_owned(),
            PREPARE,
            json!({ "cwd": at("demo"), "reference": "8", "mode": "worktree" }),
        ),
        (
            "check out a missing pull request".to_owned(),
            PREPARE,
            json!({ "cwd": at("demo"), "reference": "99", "mode": "local" }),
        ),
        (
            "check out outside Git".to_owned(),
            PREPARE,
            json!({ "cwd": at("outside"), "reference": "12", "mode": "local" }),
        ),
    ]
}

/// Sends one request and returns the elements of its stream, each chunk acknowledged, and its
/// exit.
/// Text with the workspace, the server's folder, times, random ids and the random suffix of a
/// new worktree's folder taken out.
fn comparable(value: &Value, root: &Path, base: &Path) -> Value {
    let text = normalize(&value.to_string(), root).replace(&*base.to_string_lossy(), "<base>");
    let text = WORKTREE_SUFFIX.replace_all(&text, "-<suffix>");
    serde_json::from_str(&text).unwrap()
}

static WORKTREE_SUFFIX: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"-[0-9a-f]{16}\b").unwrap());

/// The step whose turn ends before the next one starts.
const SETTLES: &str = "a message to t-turn, whose turn runs a command";

async fn answers(address: &str, root: &Path, base: &Path, db: &Path) -> Vec<Value> {
    let mut socket = open(address).await;
    let mut answers = Vec::new();
    for (id, (label, method, payload)) in steps(root).into_iter().enumerate() {
        let (items, exit) = call_stream(&mut socket, id as u64 + 1, method, &payload).await;
        if label == SETTLES {
            harness::replay::settle(db, "t-turn", 1).await;
            harness::replay::effects_done(db, "t-turn").await;
        }
        answers.push(json!({
            "step": label,
            "items": comparable(&Value::Array(items), root, base),
            "exit": comparable(&exit, root, base),
        }));
    }
    answers
}

/// The threads' rows, their events and receipts, as both servers store them.
fn stored(db: &Path, root: &Path, base: &Path) -> std::collections::BTreeMap<String, Vec<String>> {
    dump(
        db,
        root,
        Some(&[
            "orchestration_v2_projection_threads",
            "orchestration_command_receipts",
        ]),
    )
    .into_iter()
    .map(|(table, rows)| {
        let rows = rows
            .iter()
            .map(|row| {
                let row = row.replace(&*base.to_string_lossy(), "<base>");
                WORKTREE_SUFFIX.replace_all(&row, "-<suffix>").into_owned()
            })
            .collect();
        (table, rows)
    })
    .collect()
}

/// What the model was asked and the pull requests opened, in order, and the forge's refs. Reads
/// are left out: upstream also reads after an action, for the status it broadcasts and the pull
/// request sync, which own mode has no subscriber for or does not port.
fn forge_record(forge: &Path, log: &Path, root: &Path) -> Vec<String> {
    let mut record: Vec<String> = std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|entry| {
            entry.get("prompt").is_some()
                || entry["method"] == "POST"
                    && entry["url"]
                        .as_str()
                        .is_some_and(|url| url.ends_with("/pulls"))
        })
        .map(|entry| normalize(&entry.to_string(), root))
        .collect();
    record.extend(
        run_git(
            &forge.join("acme/demo.git"),
            &[
                "for-each-ref",
                "--format=%(refname) %(objectname) %(subject)",
            ],
        )
        .lines()
        .map(str::to_owned),
    );
    record
}

struct Fake(Child);

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A fake `gh`: a token for `127.0.0.1`, none for other hosts.
const FAKE_GH: &str = r#"#!/bin/sh
case "$1 $2" in
  "auth token")
    case "$4" in
      127.0.0.1) echo "fake-token-$4"; exit 0 ;;
      *) echo "no oauth token found for $4" >&2; exit 1 ;;
    esac ;;
  "auth status") echo '{"hosts":{"127.0.0.1":[{"state":"success","active":true,"host":"127.0.0.1","login":"octo","tokenSource":"keyring"}]}}'; exit 0 ;;
esac
case "$1" in
  --version) echo "gh version 2.80.0 (harness)"; exit 0 ;;
esac
exit 1
"#;

// The provider's version probe must use the same isolated tools as its writer.
const FAKE_NPM: &str = r#"#!/bin/sh
if [ "$1" = view ] && [ "$4" = '@openai/codex@latest' ]; then
  echo '"0.130.0"'
  exit 0
fi
exit 1
"#;

/// One server's forge and the environment that reaches it.
struct Forge {
    _process: Fake,
    dir: PathBuf,
    log: PathBuf,
    writer: PathBuf,
    proxy_port: u16,
    env: Vec<(&'static str, String)>,
}

fn start_forge(node: &Path, scratch: &Path, name: &str, path: &str) -> Forge {
    let dir = scratch.join(format!("{name}-forge"));
    std::fs::create_dir_all(&dir).unwrap();
    let tls = scratch.join("tls");
    let log = scratch.join(format!("{name}-forge.log"));
    let (api_port, proxy_port, model_port) = (free_port(), free_port(), free_port());
    let process = Fake(
        Command::new(node)
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/fake-forge.mjs"
            ))
            .args([
                api_port.to_string(),
                proxy_port.to_string(),
                model_port.to_string(),
            ])
            .arg(tls.join("cert.pem"))
            .arg(tls.join("key.pem"))
            .arg(&log)
            .arg(&dir)
            .env("PATH", path)
            .spawn()
            .unwrap(),
    );
    for port in [api_port, proxy_port, model_port] {
        for _ in 0..50 {
            if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    use std::os::unix::fs::PermissionsExt;
    let writer = scratch.join(format!("{name}-codex"));
    let source = include_str!("fixtures/fake-git-writer.cjs");
    let script = format!(
        "#!{}\nconst LOG = {};\n{source}",
        node.display(),
        json!(log)
    );
    std::fs::write(&writer, script).unwrap();
    std::fs::set_permissions(&writer, std::fs::Permissions::from_mode(0o755)).unwrap();
    let git_config = scratch.join("gitconfig");
    let ca = tls.join("ca.pem").to_string_lossy().into_owned();
    let env = vec![
        ("PATH", path.to_owned()),
        ("SHELL", "/bin/zsh".to_owned()),
        ("NODE_EXTRA_CA_CERTS", ca.clone()),
        ("NODE_USE_ENV_PROXY", "1".to_owned()),
        ("HTTPS_PROXY", format!("http://127.0.0.1:{proxy_port}")),
        ("NO_PROXY", String::new()),
        ("GIT_SSL_CAINFO", ca),
        (
            "GIT_CONFIG_GLOBAL",
            git_config.to_string_lossy().into_owned(),
        ),
        ("GIT_CONFIG_NOSYSTEM", "1".to_owned()),
        ("GIT_TERMINAL_PROMPT", "0".to_owned()),
        ("GIT_AUTHOR_DATE", DATE.to_owned()),
        ("GIT_COMMITTER_DATE", DATE.to_owned()),
    ];
    Forge {
        _process: process,
        dir,
        log,
        writer,
        proxy_port,
        env,
    }
}

/// Settings whose Git writing runs the fake Codex, with dev Replay for turns.
fn settings(node: &Path, checkout: &Path, writer: &Path) -> Value {
    let mut settings = harness::replay::settings(node, checkout);
    settings["providerInstances"]["codex"] =
        json!({ "driver": "codex", "config": { "binaryPath": writer } });
    settings["textGenerationModelSelection"] = json!({ "instanceId": "codex", "model": "gpt-5.5" });
    settings
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout, Node and OpenSSL; see the file's comment"]
async fn differential() {
    compare(false).await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout, Node and OpenSSL; see the file's comment"]
async fn differential_rust() {
    compare(true).await;
}

async fn compare(native: bool) {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    certificates(&scratch.join("tls"));
    let bin = scratch.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    for (name, source) in [("gh", FAKE_GH), ("npm", FAKE_NPM)] {
        use std::os::unix::fs::PermissionsExt;
        let script = bin.join(name);
        std::fs::write(&script, source).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(
        scratch.join("gitconfig"),
        format!(
            "[user]\n\tname = tern\n\temail = tern@example.invalid\n[init]\n\tdefaultBranch = main\n[http]\n\tsslCAInfo = {}\n",
            scratch.join("tls/ca.pem").display()
        ),
    )
    .unwrap();
    let path = format!(
        "{}:{}:/usr/bin:/bin",
        bin.display(),
        node.parent().unwrap().display()
    );
    let upstream_forge = start_forge(&node, &scratch, "upstream", &path);
    let own_forge = start_forge(&node, &scratch, "own", &path);
    let upstream_root = scratch.join("upstream-workspace");
    let own_root = scratch.join("own-workspace");
    build(&upstream_root, &upstream_forge.dir);
    build(&own_root, &own_forge.dir);

    // Upstream puts its login shell's PATH before its own; the scratch home's profiles keep it.
    pinned_home(&scratch.join("upstream-home"), &path);
    let upstream_base = scratch.join("upstream");
    std::fs::create_dir_all(upstream_base.join("userdata")).unwrap();
    std::fs::write(
        upstream_base.join("userdata/settings.json"),
        settings(&node, &checkout, &upstream_forge.writer).to_string(),
    )
    .unwrap();
    let env: Vec<(&str, String)> = upstream_forge.env.clone();
    let upstream = start_upstream_with(&checkout, &node, &scratch, &env);
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );

    let own_base = scratch.join("own");
    std::fs::create_dir_all(own_base.join("userdata")).unwrap();
    std::fs::write(
        own_base.join("userdata/settings.json"),
        settings(&node, &checkout, &own_forge.writer).to_string(),
    )
    .unwrap();
    let home = scratch.join("own-home");
    pinned_home(&home, &path);
    let (own, own_address) = start_own_with(&own_base, scratch_tools(&home)).await;
    if native && std::env::var("TERN_RUST_GIT_ACTIONS").as_deref() != Ok("1") {
        own.vcs.enable_rust_git_actions();
    }
    for action in [
        "commit",
        "push",
        "commit_push",
        "create_pr",
        "commit_push_pr",
    ] {
        assert_eq!(own.vcs.runs_git_action(&json!({"action": action})), native);
    }
    if native {
        own.source_control.enable_github(fake_github_client(
            &home,
            &scratch.join("tls"),
            &path,
            own_forge.proxy_port,
        ));
        let repo = own_root.join("demo");
        for (key, value) in [
            (
                "http.proxy",
                format!("http://127.0.0.1:{}", own_forge.proxy_port),
            ),
            (
                "http.sslCAInfo",
                scratch.join("tls/ca.pem").to_string_lossy().into_owned(),
            ),
            ("user.name", "tern".into()),
            ("user.email", "tern@example.invalid".into()),
        ] {
            run_git(&repo, &["config", "--local", key, &value]);
        }
    }
    let tmp = scratch.join("own-tmp");
    std::fs::create_dir_all(&tmp).unwrap();
    let mut command = own::source_bridge(&node, &checkout)
        .env("HOME", &home)
        .env("TMPDIR", &tmp);
    for (name, value) in &own_forge.env {
        command = command.env(name, value);
    }
    command.clear_env = true;
    own.attach_bridge(command);

    let started = Instant::now();
    let upstream_answers = answers(
        &upstream_address,
        &upstream_root,
        &upstream_base,
        &upstream_base.join("userdata/statev2.sqlite"),
    )
    .await;
    let upstream_time = started.elapsed();
    let started = Instant::now();
    let own_answers = answers(&own_address, &own_root, &own_base, own.db.path()).await;
    let own_time = started.elapsed();
    for (name, answers) in [("upstream", &upstream_answers), ("own", &own_answers)] {
        let lines: Vec<String> = answers.iter().map(Value::to_string).collect();
        std::fs::write(scratch.join(format!("{name}.jsonl")), lines.join("\n")).unwrap();
    }
    let expected = commits::run(&upstream_address, &upstream_root).await;
    let actual = commits::run(&own_address, &own_root).await;
    assert_eq!(
        expected, actual,
        "standalone commit streams and resulting repositories"
    );

    let mut differences = reply_differences(&upstream_answers, &own_answers);
    for (upstream, own) in upstream_answers.iter().zip(&own_answers) {
        if !same_text(&upstream["items"], &own["items"]) {
            differences.push(format!(
                "{}: upstream streamed {}, own mode {}",
                upstream["step"], upstream["items"], own["items"]
            ));
        }
    }
    // Upstream links the new PRs after the answer. Compare the projections once both writes land.
    let sql = "SELECT COUNT(*) FROM orchestration_v2_projection_threads \
        WHERE thread_id IN ('t-turn', 't-wt') AND json_array_length(payload_json, '$.pullRequests') > 0";
    let linked = Instant::now();
    loop {
        let count = rusqlite::Connection::open_with_flags(
            upstream.base_dir.join("userdata/statev2.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .and_then(|db| db.query_row(sql, [], |row| row.get::<_, i64>(0)));
        if count.is_ok_and(|count| count == 2) {
            break;
        }
        assert!(
            linked.elapsed() < Duration::from_secs(10),
            "upstream did not link both created PRs"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    differences.extend(table_differences(
        &stored(
            &upstream.base_dir.join("userdata/statev2.sqlite"),
            &upstream_root,
            &upstream_base,
        ),
        &stored(own.db.path(), &own_root, &own_base),
    ));
    let upstream_record = forge_record(&upstream_forge.dir, &upstream_forge.log, &upstream_root);
    let own_record = forge_record(&own_forge.dir, &own_forge.log, &own_root);
    for line in upstream_record
        .iter()
        .filter(|line| !own_record.contains(line))
    {
        differences.push(format!("only upstream's forge has {line}"));
    }
    for line in own_record
        .iter()
        .filter(|line| !upstream_record.contains(line))
    {
        differences.push(format!("only own mode's forge has {line}"));
    }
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
    drop(upstream);
    assert!(differences.is_empty(), "{} differences", differences.len());
}

/// Own mode started without a bridge has no one to run a Git action: both methods say so.
#[tokio::test(flavor = "multi_thread")]
async fn without_a_bridge_git_actions_say_why() {
    let dir = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(dir.path()).unwrap();
    let (_own, address) = start_own(&dir.join("own")).await;
    let mut socket = open(&address).await;
    let cwd = dir.to_string_lossy().into_owned();
    let (items, exit) = call_stream(
        &mut socket,
        1,
        RUN,
        &json!({ "actionId": "a", "cwd": cwd, "action": "commit" }),
    )
    .await;
    assert!(items.is_empty());
    assert_eq!(exit["cause"][0]["error"]["_tag"], "GitCommandError");
    let prepared = call(
        &mut socket,
        2,
        PREPARE,
        &json!({ "cwd": cwd, "reference": "1", "mode": "worktree" }),
    )
    .await;
    assert_eq!(prepared["cause"][0]["error"]["_tag"], "GitCommandError");
}
