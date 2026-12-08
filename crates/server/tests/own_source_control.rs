//! Own mode's source control reads against upstream's: the pull request in `vcs.refreshStatus`,
//! the refine of a status provider and of a project's repository identity on a host no
//! definition claims, `git.resolvePullRequest` and `pullRequests.checks`. Own mode asks
//! upstream's providers in the bridge (`bridge/src/sourceControl.ts`), so this checks what Rust
//! hands them and what it does with the answers.
//!
//! `differential` builds the same workspace twice, starts a scratch upstream on one and own mode
//! with the bridge on the other, and makes the same calls of both in order. Neither reaches a
//! forge: a fake `gh` on their `PATH` hands out a token for `127.0.0.1` and `git.corp.test` and
//! refuses other hosts, and `fixtures/fake-github.mjs` serves GitHub's API for
//! `https://127.0.0.1` behind an HTTPS proxy both Node processes use. Run it with an installed
//! upstream checkout, Node and OpenSSL:
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> TERN_HARNESS_DIR=<scratch dir> \
//!   <test binary> --ignored differential --nocapture
//! ```

mod harness;

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tern_server::own;

use harness::*;

const STATUS: &str = "vcs.refreshStatus";
const RESOLVE: &str = "git.resolvePullRequest";
const CHECKS: &str = "pullRequests.checks";
const MUTATE: &str = "projects.mutate";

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

/// A repository whose `origin` is `url`, with `branches` published there (tracking refs written
/// by hand, since nothing can fetch from the fake host), each checked out in its own worktree
/// `<name>-<branch>`.
fn repository_on(root: &Path, name: &str, url: &str, branches: &[&str]) {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    run_git(&dir, &["init", "-q"]);
    run_git(&dir, &["commit", "-q", "--allow-empty", "-m", "first"]);
    run_git(&dir, &["remote", "add", "origin", url]);
    run_git(&dir, &["update-ref", "refs/remotes/origin/main", "main"]);
    run_git(
        &dir,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    for branch in branches {
        let worktree = root.join(format!("{name}-{branch}"));
        run_git(
            &dir,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                branch,
                &worktree.to_string_lossy(),
            ],
        );
        run_git(&worktree, &["commit", "-q", "--allow-empty", "-m", branch]);
        run_git(
            &dir,
            &[
                "update-ref",
                &format!("refs/remotes/origin/{branch}"),
                branch,
            ],
        );
        run_git(
            &dir,
            &["config", &format!("branch.{branch}.remote"), "origin"],
        );
        run_git(
            &dir,
            &[
                "config",
                &format!("branch.{branch}.merge"),
                &format!("refs/heads/{branch}"),
            ],
        );
    }
}

fn build(root: &Path) {
    // Pull requests on the fake API: an open one with a fork's on the same head, a draft, a
    // merged one, and heads with none.
    repository_on(
        root,
        "github",
        "https://127.0.0.1/acme/demo.git",
        &["feature", "drafty", "shipped", "nothing"],
    );
    // A branch never published.
    run_git(
        &root.join("github"),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "local",
            &root.join("github-local").to_string_lossy(),
        ],
    );
    // A host `gh` claims whose API the fake does not serve.
    repository_on(
        root,
        "corp",
        "https://git.corp.test/acme/tools.git",
        &["topic"],
    );
    // A host no CLI claims.
    repository_on(
        root,
        "unclaimed",
        "https://unclaimed.example/acme/x.git",
        &["topic"],
    );
    std::fs::create_dir_all(root.join("outside")).unwrap();
}

fn calls(root: &Path) -> Vec<(String, &'static str, Value)> {
    let at = |folder: &str| root.join(folder).to_string_lossy().into_owned();
    let mut calls = Vec::new();
    for (project, folder) in [
        ("p-gh", "github"),
        ("p-corp", "corp"),
        ("p-unclaimed", "unclaimed"),
    ] {
        calls.push((
            format!("create {project}"),
            MUTATE,
            json!({ "type": "project.create", "commandId": format!("c-{project}"), "projectId": project, "title": project, "workspaceRoot": at(folder) }),
        ));
    }
    for folder in [
        "github-feature",
        "github-drafty",
        "github-shipped",
        "github-nothing",
        "github",
        "github-local",
        "corp-topic",
        "unclaimed-topic",
    ] {
        calls.push((
            format!("status {folder}"),
            STATUS,
            json!({ "cwd": at(folder) }),
        ));
    }
    calls.push((
        "status github-feature, local only".to_owned(),
        STATUS,
        json!({ "cwd": at("github-feature"), "localOnly": true }),
    ));
    for (cwd, reference) in [
        ("github", "#12"),
        ("github", " 12 "),
        ("github", "https://127.0.0.1/acme/demo/pull/8"),
        ("github", "feature"),
        ("github", "99"),
        ("unclaimed", "1"),
        ("outside", "1"),
    ] {
        calls.push((
            format!("resolve {reference} in {cwd}"),
            RESOLVE,
            json!({ "cwd": at(cwd), "reference": reference }),
        ));
    }
    for (project, host, repository, number) in [
        ("p-gh", Some("127.0.0.1"), "acme/demo", 12),
        ("p-gh", Some("127.0.0.1"), "acme/demo", 5),
        ("p-gh", None, "acme/demo", 8),
        ("p-gh", Some("127.0.0.1"), "acme/demo", 99),
        ("p-gh", Some("127.0.0.1"), "acme/other", 1),
        ("p-gh", Some("github.com"), "acme/demo", 12),
        ("p-unclaimed", None, "acme/x", 1),
        ("p-none", None, "acme/demo", 12),
    ] {
        let mut payload =
            json!({ "projectId": project, "repository": repository, "number": number });
        if let Some(host) = host {
            payload["host"] = json!(host);
        }
        calls.push((
            format!("checks {project} {host:?} {repository}#{number}"),
            CHECKS,
            payload,
        ));
    }
    // The projects' repository identities, refined by now: GitHub's on the hosts `gh` claims.
    calls.push((
        "archived shell snapshot".to_owned(),
        "orchestration.getArchivedShellSnapshot",
        json!({}),
    ));
    calls
}

async fn answers(address: &str, root: &Path) -> Vec<Value> {
    let mut socket = open(address).await;
    let mut answers = Vec::new();
    for (id, (label, method, payload)) in calls(root).into_iter().enumerate() {
        let exit = call(&mut socket, id as u64 + 1, method, &payload).await;
        answers.push(json!({ "step": label, "exit": normalize_value(&comparable(&exit), root) }));
    }
    answers
}

/// An answer without when the checks were observed, which differs between any two reads, and
/// what own mode leaves out of a status ("Git in own mode"): the Changes totals and refs digest.
fn comparable(exit: &Value) -> Value {
    let mut exit = exit.clone();
    if let Some(value) = exit.pointer_mut("/value").and_then(Value::as_object_mut) {
        if value.contains_key("observedAt") {
            value.insert("observedAt".to_owned(), json!("<observed>"));
        }
        value.shift_remove("branchChanges");
        value.shift_remove("refsDigest");
    }
    exit
}

/// `gh` as the harness's servers find it: a token for the hosts it claims, none for others.
const FAKE_GH: &str = r#"#!/bin/sh
echo "$*" >> "$(dirname "$0")/gh.log"
case "$1 $2" in
  "auth token")
    case "$4" in
      127.0.0.1|git.corp.test) echo "fake-token-$4"; exit 0 ;;
      *) echo "no oauth token found for $4" >&2; exit 1 ;;
    esac ;;
  "auth status") echo '{"hosts":{"127.0.0.1":[{"state":"success","active":true,"host":"127.0.0.1","login":"octo","tokenSource":"keyring"}]}}'; exit 0 ;;
esac
case "$1" in
  --version) echo "gh version 2.80.0 (harness)"; exit 0 ;;
esac
exit 1
"#;

async fn probe_rust_github(client: &tern_server::own::source_control::github::Client) {
    use tern_server::own::source_control::github::Host;

    let host = Host::parse("127.0.0.1").unwrap();
    let user = client.get(&host, "/user").await.unwrap();
    assert_eq!(user.status, 200);
    assert_eq!(user.body["login"], "octo");
    let pr = client
        .graphql(
            &host,
            "query PullRequestByNumber($owner:String! $name:String! $number:Int!){repository(owner:$owner name:$name){pullRequest(number:$number){number}}}",
            json!({"owner": "acme", "name": "demo", "number": 12}),
        )
        .await
        .unwrap();
    assert_eq!(pr.status, 200);
    assert_eq!(pr.headers["x-ratelimit-remaining"], "4999");
    assert_eq!(pr.body["data"]["repository"]["pullRequest"]["number"], 12);
}

struct Fake(Child);

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout, Node and OpenSSL; see the file's comment"]
async fn differential() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let tls = scratch.join("tls");
    certificates(&tls);
    let bin = scratch.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("gh"), FAKE_GH).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(bin.join("gh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let (api_port, proxy_port) = (free_port(), free_port());
    let fake = Fake(
        Command::new(&node)
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/fake-github.mjs"
            ))
            .args([api_port.to_string(), proxy_port.to_string()])
            .arg(tls.join("cert.pem"))
            .arg(tls.join("key.pem"))
            .arg(scratch.join("github.log"))
            .spawn()
            .unwrap(),
    );
    for _ in 0..50 {
        if std::net::TcpStream::connect(("127.0.0.1", proxy_port)).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let path = format!(
        "{}:{}:/usr/bin:/bin",
        bin.display(),
        node.parent().unwrap().display()
    );
    let env = vec![
        ("PATH", path.clone()),
        ("SHELL", "/bin/zsh".to_owned()),
        (
            "NODE_EXTRA_CA_CERTS",
            tls.join("ca.pem").to_string_lossy().into_owned(),
        ),
        ("NODE_USE_ENV_PROXY", "1".to_owned()),
        ("HTTPS_PROXY", format!("http://127.0.0.1:{proxy_port}")),
        ("NO_PROXY", String::new()),
    ];

    let probe_home = scratch.join("github-client-home");
    std::fs::create_dir(&probe_home).unwrap();
    probe_rust_github(&fake_github_client(&probe_home, &tls, &path, proxy_port)).await;

    let upstream_root = scratch.join("upstream-workspace/workspace");
    let own_root = scratch.join("own-workspace/workspace");
    build(&upstream_root);
    build(&own_root);
    // Upstream puts its login shell's PATH before its own, which on a Mac with Homebrew holds
    // the real `gh`. The shell runs with the scratch home, whose profiles keep only this one.
    let upstream_home = scratch.join("upstream-home");
    std::fs::create_dir_all(&upstream_home).unwrap();
    for profile in [
        ".zshenv",
        ".zprofile",
        ".zshrc",
        ".bash_profile",
        ".bashrc",
        ".profile",
    ] {
        std::fs::write(
            upstream_home.join(profile),
            format!("export PATH='{path}'\n"),
        )
        .unwrap();
    }
    let upstream = start_upstream_with(&checkout, &node, &scratch, &env);
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    let home = scratch.join("own-home");
    std::fs::create_dir_all(&home).unwrap();
    let (own, own_address) = start_own_with(&scratch.join("own"), scratch_tools(&home)).await;
    let mut command = own::source_bridge(&node, &checkout)
        .env("HOME", &home)
        .env("TMPDIR", scratch.join("own"));
    for (name, value) in &env {
        command = command.env(name, value);
    }
    command.clear_env = true;
    if rust_source_control() {
        own.source_control
            .enable_github(fake_github_client(&home, &tls, &path, proxy_port));
    }
    own.attach_bridge(command);

    let started = Instant::now();
    let upstream_answers = answers(&upstream_address, &upstream_root).await;
    let upstream_time = started.elapsed();
    let started = Instant::now();
    let own_answers = answers(&own_address, &own_root).await;
    let own_time = started.elapsed();
    if rust_source_control() {
        // Both branches have a newer open PR from a fork on the same head name.
        let mut socket = open(&own_address).await;
        for (id, (branch, number)) in [("shared-head", 13), ("closed-head", 15)]
            .into_iter()
            .enumerate()
        {
            let resolved = call(
                &mut socket,
                id as u64 + 1,
                RESOLVE,
                &json!({ "cwd": own_root.join("github"), "reference": branch }),
            )
            .await;
            assert_eq!(
                resolved["value"]["pullRequest"]["number"], number,
                "{resolved}"
            );
        }
    }
    for (name, answers) in [("upstream", &upstream_answers), ("own", &own_answers)] {
        let lines: Vec<String> = answers.iter().map(Value::to_string).collect();
        std::fs::write(scratch.join(format!("{name}.jsonl")), lines.join("\n")).unwrap();
    }
    let differences = reply_differences(&upstream_answers, &own_answers);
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
    drop(fake);
    assert!(differences.is_empty(), "{} differences", differences.len());
}

/// Own mode started without a bridge has no source control provider to ask: a status carries no
/// pull request, as upstream's does when no CLI answers, and the pull request reads say why they
/// cannot answer.
#[tokio::test(flavor = "multi_thread")]
async fn without_a_bridge_no_pull_request_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(dir.path()).unwrap();
    let root = dir.join("workspace");
    build(&root);
    let (_own, address) = start_own(&dir.join("own")).await;
    let mut socket = open(&address).await;
    let feature = root.join("github-feature").to_string_lossy().into_owned();
    let status = call(
        &mut socket,
        1,
        STATUS,
        &json!({ "cwd": feature, "localOnly": true }),
    )
    .await;
    assert_eq!(status["value"]["pr"], Value::Null);
    assert_eq!(status["value"]["sourceControlProvider"]["kind"], "unknown");
    let resolved = call(
        &mut socket,
        2,
        RESOLVE,
        &json!({ "cwd": feature, "reference": "12" }),
    )
    .await;
    assert_eq!(resolved["_tag"], "Failure");
    assert_eq!(resolved["cause"][0]["error"]["_tag"], "GitCommandError");
    let checks = call(
        &mut socket,
        3,
        CHECKS,
        &json!({ "projectId": "p", "repository": "acme/demo", "number": 12 }),
    )
    .await;
    assert_eq!(
        checks["cause"][0]["error"]["_tag"],
        "PullRequestOperationError"
    );
}
