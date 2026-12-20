//! A project's repository identity, as upstream's `RepositoryIdentityResolver`
//! (`apps/server/src/project/RepositoryIdentityResolver.ts`) resolves it and
//! the provider refine in `apps/server/src/server.ts` (`layerRepositoryIdentityResolver`)
//! completes it, without upstream's caches: the caller keeps its own.
//!
//! It answers only where it gives exactly what upstream would send, and says
//! [`Identity::Unsure`] elsewhere, for the caller to settle (`enrich::Settled`):
//!
//! - A refine that reads settings, CLI logins or the network would run.
//!   Upstream refines in driver order (`BUILT_IN_SOURCE_CONTROL_DRIVER_LIST`)
//!   and stops at the first that changes the identity. GitHub's runs for a
//!   remote on an unknown host (GitLab's after it, the same way), and
//!   Forgejo's for a Forgejo remote `parseForgejoRemote` reads; both ask a
//!   CLI login. Cursor Origin's reads nothing else and is ported. Bitbucket,
//!   Azure DevOps, GitCafe and TanStack Source have none.
//! - Git's remotes hold anything but ASCII, where JavaScript's string rules
//!   (`toLowerCase`, `localeCompare`, URL parsing) are not plainly Rust's,
//!   or a punycode host, whose IDNA checks may differ between the `url`
//!   crate and Node's.
//! - The remote picked by name sorts remote names holding something other
//!   than printable ASCII, which `localeCompare` orders by ICU's collation.
//!
//! What it decides from git's and ssh's output is `tern-server-projection-model`'s
//! `identity`; this module runs them and hands their output in.

mod run;

use std::ffi::{OsStr, OsString};
use std::io::ErrorKind;
use std::path::PathBuf;

use tern_server_files::collation::SortKey;
use tern_server_projection_model::identity::{
    Input, Resolved, Unsure, bare_root, build_repository_identity, finish, get, node_join,
    ported_text, refined, settle, ssh_alias, top_level_root,
};

pub use tern_server_projection_model::identity::{
    Identity, Refine, RefineFn, Root, parse_configured_remote_urls, parse_remote_fetch_urls,
    pick_marked_remote, remote,
};

/// Where git and ssh come from, so tests never read the developer's config.
#[derive(Clone, Debug)]
pub struct Tools {
    /// `git` in production.
    pub git: PathBuf,
    /// `ssh` in production.
    pub ssh: PathBuf,
    /// Variables set (`Some`) or removed (`None`) in the environment every
    /// child inherits, as if this process had them, such as `HOME` in tests.
    pub env: Vec<(OsString, Option<OsString>)>,
}

impl Tools {
    /// The `git` and `ssh` on `PATH`, with this process's environment, as
    /// upstream runs them.
    pub fn system() -> Self {
        Self {
            git: PathBuf::from("git"),
            ssh: PathBuf::from("ssh"),
            env: Vec::new(),
        }
    }
}

/// `resolveRepositoryIdentityCacheKey`. `None` is upstream's `null`.
pub fn root(tools: &Tools, cwd: &str) -> Option<Root> {
    // `git -C` cannot enter a missing folder or a file. Upstream goes on
    // after any other failure to stat it.
    match std::fs::metadata(cwd) {
        Ok(info) if !info.is_dir() => return None,
        Err(error) if error.kind() == ErrorKind::NotFound => return None,
        _ => {}
    }
    let env = run::git_env(&run::inherited(tools));
    let git = |args: &[&str]| {
        let mut all: Vec<&OsStr> = vec![OsStr::new("-C"), OsStr::new(cwd)];
        all.extend(args.iter().map(OsStr::new));
        run::run(&tools.git, &all, &env, run::GIT)
    };

    let top_level = git(&["rev-parse", "--show-toplevel"])?;
    if top_level.code? == 0 {
        return top_level_root(&top_level.stdout);
    }

    // Explicit git folders keep `safe.bareRepository=explicit` for both layouts.
    for (git_dir, entry) in [(".", "HEAD"), (".git", ".git")] {
        if !has_entry(&node_join(cwd, entry)) {
            continue;
        }
        let flag = format!("--git-dir={git_dir}");
        let bare = git(&[
            &flag,
            "rev-parse",
            "--is-bare-repository",
            "--absolute-git-dir",
        ])?;
        if bare.code? != 0 {
            continue;
        }
        return bare_root(&bare.stdout);
    }
    None
}

/// Upstream's check that an explicit `--git-dir` can work: Effect's
/// `exists` (an `access` call where only `ENOENT` means no), then a symlink
/// that `readLink` reads even when its target is missing.
#[cfg(unix)]
fn has_entry(target: &str) -> bool {
    match rustix::fs::access(target, rustix::fs::Access::EXISTS) {
        Ok(()) => true,
        Err(rustix::io::Errno::NOENT) => std::fs::read_link(target).is_ok(),
        Err(_) => true,
    }
}

/// The same check on Windows: anything at `target`, a link to nothing
/// included, unless the system says nothing is there.
#[cfg(windows)]
fn has_entry(target: &str) -> bool {
    !matches!(std::fs::symlink_metadata(target), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
}

/// `resolveRepositoryIdentityFromCacheKey`, then the provider refine.
pub fn identity(tools: &Tools, root: &Root) -> Identity {
    refined(resolve(tools, root))
}

/// The identity own mode sends, which has no upstream to ask
/// (`docs/server-orchestration.md`, "The shell in own mode"); the model's
/// `settle` says what it is.
pub fn settled(tools: &Tools, root: &Root, ask: Option<&RefineFn>) -> Identity {
    settle(resolve(tools, root), ask)
}

/// `resolveRepositoryIdentityFromCacheKey` alone, with upstream's default
/// `refine`, which keeps the identity. Unsure only where the resolution
/// itself is. For tests that compare it with upstream's resolver run alone.
#[doc(hidden)]
pub fn unrefined(tools: &Tools, root: &Root) -> Identity {
    finish(resolve(tools, root))
}

fn resolve(tools: &Tools, root: &Root) -> Resolved {
    let inherited = run::inherited(tools);
    let env = run::git_env(&inherited);
    let git = |args: &[&str]| {
        let mut all: Vec<&OsStr> = vec![OsStr::new("-C"), OsStr::new(&root.path)];
        if root.bare {
            all.push(OsStr::new("--git-dir=."));
        }
        all.extend(args.iter().map(OsStr::new));
        run::run(&tools.git, &all, &env, run::GIT)
    };
    let (remote, config) = std::thread::scope(|scope| {
        let config = std::thread::Builder::new()
            .spawn_scoped(scope, || git(&["config", "--get-regexp", r"^remote\..*\.(url|gh-resolved)$"]))
            .map_err(|error| {
                tracing::warn!(%error, "Could not start Git configuration lookup. Retry the repository lookup.");
                Unsure
            })?;
        let remote = git(&["remote", "-v"]);
        let config = config.join().map_err(|_| {
            tracing::warn!("Git configuration lookup interrupted. Retry the repository lookup.");
            Unsure
        })?;
        Ok((remote, config))
    })?;
    let Some(remote) = remote.filter(|remote| remote.code == Some(0)) else {
        return Ok(None);
    };
    // Exits 1 when no key matches.
    let resolved = config
        .filter(|config| config.code == Some(0))
        .map_or_else(String::new, |config| config.stdout);
    if !ported_text(&remote.stdout) || !ported_text(&resolved) {
        return Err(Unsure);
    }

    let remotes = parse_remote_fetch_urls(&remote.stdout, &parse_configured_remote_urls(&resolved));
    let Some((remote_name, remote_url)) = pick_primary_remote(&remotes, &resolved)? else {
        return Ok(None);
    };
    let origin_url = get(&remotes, "origin").map(str::to_owned);
    let key_url = ssh_resolved_remote_url(tools, &inherited, &remote_url);
    let origin_key_url = match &origin_url {
        Some(origin_url) if *origin_url != remote_url => {
            ssh_resolved_remote_url(tools, &inherited, origin_url)
        }
        _ => key_url.clone(),
    };
    if !ported_text(&key_url) || !ported_text(&origin_key_url) {
        return Err(Unsure);
    }
    Ok(Some(build_repository_identity(Input {
        remote_name,
        remote_url,
        key_url,
        origin_url,
        origin_key_url,
        root_path: root.path.clone(),
    })))
}

/// `pickPrimaryRemote`, with names in `localeCompare` order.
fn pick_primary_remote(
    remotes: &[(String, String)],
    resolved: &str,
) -> Result<Option<(String, String)>, Unsure> {
    tern_server_projection_model::identity::pick_primary_remote(remotes, resolved, |left, right| {
        SortKey::new(left, false).cmp(&SortKey::new(right, false))
    })
}

/// `sshResolvedRemoteUrl`: an SSH remote keyed by the host its ssh config
/// alias (`Host github.com-personal`) points at, as the model's `SshAlias`
/// decides. `ssh -G` prints the configuration and opens no connection.
fn ssh_resolved_remote_url(
    tools: &Tools,
    inherited: &[(OsString, OsString)],
    remote_url: &str,
) -> String {
    let unchanged = || remote_url.to_owned();
    let Some(alias) = ssh_alias(remote_url) else {
        return unchanged();
    };
    let target = alias.target();
    let args = [OsStr::new("-G"), OsStr::new(&target)];
    // ssh inherits the server's environment as it is.
    let Some(ran) = run::run(&tools.ssh, &args, inherited, run::SSH) else {
        return unchanged();
    };
    if ran.code != Some(0) {
        return unchanged();
    }
    alias.resolved(&ran.stdout).unwrap_or_else(unchanged)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remotes(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(name, url)| ((*name).to_owned(), (*url).to_owned()))
            .collect()
    }

    fn picked(remotes: &[(String, String)], resolved: &str) -> Option<String> {
        pick_primary_remote(remotes, resolved)
            .expect("names upstream orders")
            .map(|(name, _)| name)
    }

    #[test]
    fn unnamed_remotes_sort_as_locale_compare_does() {
        let named = remotes(&[
            ("mirror", "https://h/a/b"),
            ("Backup", "https://h/a/b"),
            ("a-b", "https://h/a/b"),
            ("_old", "https://h/a/b"),
        ]);
        assert_eq!(picked(&named, "").as_deref(), Some("_old"));
        let case = remotes(&[("Mirror", "https://h/a/b"), ("mirror", "https://h/a/b")]);
        assert_eq!(picked(&case, "").as_deref(), Some("mirror"));
        assert!(picked(&[], "").is_none());
        let control = remotes(&[("a\u{1}", "https://h/a/b"), ("b", "https://h/a/b")]);
        assert!(pick_primary_remote(&control, "").is_err());
    }

    // The stand-in ssh is a shell script.
    #[cfg(unix)]
    fn ssh_tools(dir: &std::path::Path, script: &str) -> Tools {
        use std::os::unix::fs::PermissionsExt;
        let ssh = dir.join("ssh");
        std::fs::write(&ssh, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
        Tools {
            git: PathBuf::from("git"),
            ssh,
            env: vec![("HOME".into(), Some(dir.as_os_str().to_owned()))],
        }
    }

    // The stand-in ssh is a shell script.
    #[cfg(unix)]
    #[test]
    fn ssh_aliases_resolve_to_public_forges_only() {
        let dir = tempfile::tempdir().unwrap();
        let tools = ssh_tools(
            dir.path(),
            r#"case "$2" in
  git@github.com-me) printf 'user git\nhostname GitHub.com\n' ;;
  git@work) printf 'hostname git.corp.example\n' ;;
  git@github.com-corp) printf 'hostname git.corp.example\n' ;;
  git@github.com-ip) printf 'hostname 10.0.0.1\n' ;;
  *) exit 255 ;;
esac"#,
        );
        let resolve = |url: &str| ssh_resolved_remote_url(&tools, &run::inherited(&tools), url);
        assert_eq!(
            resolve("git@github.com-me:o/r.git"),
            "git@github.com:o/r.git"
        );
        assert_eq!(
            resolve("ssh://git@github.com-me/o/r.git"),
            "ssh://git@github.com/o/r.git"
        );
        // A dotless alias may name any host.
        assert_eq!(resolve("git@work:o/r.git"), "git@git.corp.example:o/r.git");
        // A dotted one only a public forge, and never an address.
        assert_eq!(
            resolve("git@github.com-corp:o/r.git"),
            "git@github.com-corp:o/r.git"
        );
        assert_eq!(
            resolve("git@github.com-ip:o/r.git"),
            "git@github.com-ip:o/r.git"
        );
        // A failing ssh, a public host and an HTTP remote keep the URL.
        assert_eq!(
            resolve("git@other.example:o/r.git"),
            "git@other.example:o/r.git"
        );
        assert_eq!(resolve("git@github.com:o/r.git"), "git@github.com:o/r.git");
        assert_eq!(
            resolve("https://github.com-me/o/r"),
            "https://github.com-me/o/r"
        );
        assert_eq!(resolve("git@-oProxyCommand:o/r"), "git@-oProxyCommand:o/r");
    }
}
