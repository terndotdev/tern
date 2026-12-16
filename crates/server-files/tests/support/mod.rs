//! The workspace the recorded read fixtures were taken from.
//!
//! `seed` builds it under a folder: `demo/` is a Git repository with tracked,
//! untracked, ignored, binary, large and linked files, and `outside/` sits
//! beside it for links that leave the workspace. The fixtures name the folder
//! `/SEED` and the home directory `/HOME`; tests put the real ones back.
//!
//! To record again, seed a folder with
//! `TERN_SEED_DIR=<dir> cargo test -p tern-server --test reads -- --ignored seed_for_recording`
//! and point the recorder at it.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};
use std::{fs, io};

/// Text files, by path under the seed folder.
const TEXT: &[(&str, &str)] = &[
    ("demo/.gitignore", "dist/\n*.log\nsecret.env\n.worktrees/\n"),
    ("demo/.ignore", "vendor/\n"),
    ("demo/README.md", "# Demo\n\nSearch fixtures for tern.\n"),
    ("demo/Makefile", "build:\n\tcargo build\n"),
    (
        "demo/src/main.rs",
        "fn main() {\n    println!(\"hello world\");\n}\n",
    ),
    (
        "demo/src/lib.rs",
        "pub mod search;\n\npub fn greet(name: &str) -> String {\n    format!(\"Hello, {name}!\")\n}\n",
    ),
    ("demo/src/search/mod.rs", "pub mod fuzzy;\n"),
    (
        "demo/src/search/fuzzy.rs",
        "/// Scores a fuzzy match.\npub fn score(query: &str, path: &str) -> i32 {\n    // TODO: rank by word boundaries\n    let hello = query.len();\n    hello as i32 + path.len() as i32\n}\n",
    ),
    (
        "demo/src/components/Button.tsx",
        "export function Button() {\n  return <button>Hello</button>;\n}\n",
    ),
    (
        "demo/src/components/button.css",
        ".button { color: red; }\n",
    ),
    (
        "demo/src/[id]/page.tsx",
        "export default function Page() {\n  return null;\n}\n",
    ),
    (
        "demo/src/unicode.txt",
        "naïve café — hello 세계\r\nsecond line hello\r\n",
    ),
    (
        "demo/docs/guide.md",
        "# Guide\n\nSay hello to the world. HELLO again, hello_world and helloWorld.\n(hello) [hello] hello-there\n",
    ),
    ("demo/docs/한글.md", "# 한글 문서\n\n안녕 hello\n"),
    (
        "demo/assets/icon.svg",
        "<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>\n",
    ),
    ("demo/dist/bundle.js", "console.log('hello');\n"),
    ("demo/app.log", "hello log\n"),
    ("demo/secret.env", "TOKEN=hello\n"),
    ("demo/vendor/lib.js", "// hello vendor\n"),
    ("demo/untracked.txt", "hello untracked\n"),
    ("outside/notes.txt", "outside hello\n"),
];

/// The first bytes of a PNG image.
const PNG: &[u8] =
    b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89";

/// Builds the workspace under `root` and returns the `demo` folder.
pub fn seed(root: &Path) -> io::Result<PathBuf> {
    for (path, contents) in TEXT {
        write(root, path, contents.as_bytes())?;
    }
    write(root, "demo/assets/logo.png", PNG)?;
    write(root, "demo/noext", PNG)?;
    write(root, "demo/binary.bin", b"hello\0world\n")?;
    write(root, "demo/latin1.txt", b"caf\xe9 hello\n")?;
    // Larger than the 1 MiB a read returns, with a multi-byte character
    // across the cut.
    let mut big = "hello big line\n".repeat(69_905).into_bytes();
    big.truncate(1024 * 1024 - 1);
    big.extend_from_slice("é and the rest\n".repeat(1_000).as_bytes());
    write(root, "demo/big.txt", &big)?;
    let demo = root.join("demo");
    link("src", &demo.join("link-src"))?;
    link("README.md", &demo.join("link-readme"))?;
    link("../outside", &demo.join("link-out"))?;
    link("missing-target", &demo.join("link-dangling"))?;
    git(&demo, &["init", "-q", "-b", "main"])?;
    git(&demo, &["add", "-A", "--", ".", ":!untracked.txt"])?;
    git(
        &demo,
        &[
            "-c",
            "user.name=tern",
            "-c",
            "user.email=tern@example.com",
            "commit",
            "-q",
            "-m",
            "seed",
        ],
    )?;
    // A worktree in an ignored folder, as agents make them.
    git(
        &demo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature",
            ".worktrees/feature",
        ],
    )?;
    write(
        root,
        "demo/.worktrees/feature/only-here/notes.md",
        b"hello\n",
    )?;
    Ok(demo)
}

/// When every seeded file was last modified. fff ranks files that score alike newest first, so
/// a seed that crossed a second while writing (`big.txt` is over a megabyte) put its last files
/// ahead of the order upstream recorded.
const MODIFIED: Duration = Duration::from_secs(1_796_083_200); // 2026-12-01T00:00:00Z

fn write(root: &Path, path: &str, contents: &[u8]) -> io::Result<()> {
    let path = root.join(path);
    fs::create_dir_all(
        path.parent()
            .ok_or_else(|| io::Error::other("missing seed parent"))?,
    )?;
    fs::write(&path, contents)?;
    fs::File::options()
        .write(true)
        .open(&path)?
        .set_modified(SystemTime::UNIX_EPOCH + MODIFIED)?;
    Ok(())
}

fn link(target: &str, at: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, at)?;
    Ok(())
}

fn git(cwd: &Path, args: &[&str]) -> io::Result<()> {
    let status = Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_DATE", "2026-12-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2026-12-01T00:00:00Z")
        .status()?;
    assert!(status.success(), "git {args:?} failed");
    Ok(())
}

/// Builds the repositories the recorded `vcs.listRefs` fixture was taken
/// from, under `root`:
///
/// - `app/` has local branches of several ages and names, `main` tracking
///   `origin/main`, two remotes (`origin` with its `HEAD`, and `fork`), a
///   linked worktree `app-wt/` on `fix-typo` and a pruned one on `Zeta`;
/// - `solo/` has no `origin`, only an `upstream` remote whose `HEAD` names
///   the default branch;
/// - `empty/` is a repository with no commit yet, `plain/` is no repository.
pub fn seed_refs(root: &Path) -> io::Result<()> {
    let origin = root.join("origin.git");
    fs::create_dir_all(&origin)?;
    git(&origin, &["init", "-q", "--bare", "-b", "main"])?;

    let app = root.join("app");
    write(root, "app/src/lib.rs", b"pub fn one() {}\n")?;
    git(&app, &["init", "-q", "-b", "main"])?;
    git(&app, &["add", "-A"])?;
    commit_at(&app, "2026-11-01T00:00:00Z", "one")?;
    for branch in ["alpha", "Zeta", "beta_2", "Beta-1"] {
        git(&app, &["branch", branch])?;
    }
    git(&app, &["checkout", "-q", "-b", "feature/login"])?;
    commit_at(&app, "2026-11-05T00:00:00Z", "login")?;
    git(&app, &["checkout", "-q", "-b", "fix-typo", "main"])?;
    commit_at(&app, "2026-11-10T00:00:00Z", "typo")?;
    git(&app, &["checkout", "-q", "-b", "remote-only", "main"])?;
    commit_at(&app, "2026-11-15T00:00:00Z", "remote")?;
    git(&app, &["checkout", "-q", "main"])?;
    commit_at(&app, "2026-11-20T00:00:00Z", "two")?;

    let origin_url = origin
        .to_str()
        .ok_or_else(|| io::Error::other("non-UTF-8 origin"))?;
    git(&app, &["remote", "add", "origin", origin_url])?;
    git(
        &app,
        &[
            "push",
            "-q",
            "origin",
            "main",
            "feature/login",
            "remote-only",
        ],
    )?;
    git(&app, &["branch", "-q", "-D", "remote-only"])?;
    git(&app, &["remote", "add", "fork", origin_url])?;
    git(&app, &["fetch", "-q", "origin"])?;
    git(&app, &["fetch", "-q", "fork"])?;
    git(&app, &["remote", "set-head", "origin", "main"])?;
    git(&app, &["branch", "-q", "-u", "origin/main", "main"])?;
    git(&app, &["worktree", "add", "-q", "../app-wt", "fix-typo"])?;
    git(&app, &["worktree", "add", "-q", "../gone", "Zeta"])?;
    fs::remove_dir_all(root.join("gone"))?;

    let solo = root.join("solo");
    write(root, "solo/README.md", b"solo\n")?;
    git(&solo, &["init", "-q", "-b", "trunk"])?;
    git(&solo, &["add", "-A"])?;
    commit_at(&solo, "2026-11-02T00:00:00Z", "solo")?;
    git(&solo, &["remote", "add", "upstream", origin_url])?;
    git(&solo, &["fetch", "-q", "upstream"])?;
    git(&solo, &["remote", "set-head", "upstream", "main"])?;

    let empty = root.join("empty");
    fs::create_dir_all(&empty)?;
    git(&empty, &["init", "-q", "-b", "trunk"])?;
    write(root, "plain/notes.txt", b"not a repository\n")?;
    Ok(())
}

fn commit_at(cwd: &Path, date: &str, message: &str) -> io::Result<()> {
    let status = Command::new("git")
        .args([
            "-c",
            "user.name=tern",
            "-c",
            "user.email=tern@example.com",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            message,
        ])
        .current_dir(cwd)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .status()?;
    assert!(status.success(), "commit {message} failed");
    Ok(())
}
