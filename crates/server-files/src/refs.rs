//! `vcs.listRefs`: a folder's branches, as upstream's `GitVcsDriver.listRefs`
//! lists them (`upstream/apps/server/src/vcs/GitVcsDriverCore.ts`), read with
//! `git` on every call.
//!
//! Upstream keeps a snapshot of a repository's refs for up to two minutes and
//! drops it after its own fetches and checkouts. Rust keeps none, and answers
//! what the snapshot stands in for. Rust does not answer what it cannot answer
//! exactly as upstream would: a failing `git`, a relative folder, or a
//! `.tern/vcs.json` that picks the VCS.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde_json::{Map, Value};

use super::collation::SortKey;
use super::wire::{Fields, js_length};
use super::{Outcome, Reads, git, node};

/// Upstream's `GIT_LIST_BRANCHES_DEFAULT_LIMIT`, and the schema's cap.
const DEFAULT_LIMIT: usize = 100;
const MAX_LIMIT: i64 = 200;
/// `Number.MAX_SAFE_INTEGER`, the largest `Schema.Int` takes.
const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;
/// `VcsProcess`'s defaults, and the cap on the listings that can be long.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_MAX_OUTPUT: usize = 1_000_000;
const LISTING_MAX_OUTPUT: usize = 16 * 1024 * 1024;
const SHORT_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq)]
enum RefKind {
    All,
    Local,
    Remote,
}

#[derive(Debug, PartialEq)]
struct Input<'a> {
    cwd: &'a str,
    query: Option<&'a str>,
    cursor: usize,
    limit: usize,
    include_matching_remote_refs: bool,
    ref_kind: RefKind,
}

/// The payload as `VcsListRefsInput` decodes it.
fn input(payload: &Value) -> Option<Input<'_>> {
    let fields = Fields::of(payload)?;
    let cwd = fields.trimmed_non_empty("cwd")?;
    let query = fields.optional_trimmed_non_empty("query")?;
    if query.is_some_and(|query| js_length(query) > 256) {
        return None;
    }
    let cursor = fields.optional_int("cursor", 0, MAX_SAFE_INTEGER)?;
    let include_matching_remote_refs = fields.optional_boolean("includeMatchingRemoteRefs")?;
    let ref_kind = fields.optional_literal("refKind", &["all", "local", "remote"])?;
    fields.optional_boolean("refresh")?;
    let limit = fields.optional_int("limit", 1, MAX_LIMIT)?;
    Some(Input {
        cwd,
        query,
        cursor: usize::try_from(cursor.unwrap_or(0)).ok()?,
        limit: limit.map_or(DEFAULT_LIMIT, |limit| limit as usize),
        include_matching_remote_refs: include_matching_remote_refs.unwrap_or(false),
        ref_kind: match ref_kind {
            Some("local") => RefKind::Local,
            Some("remote") => RefKind::Remote,
            _ => RefKind::All,
        },
    })
}

pub fn answer(_reads: &Reads, payload: &Value) -> Outcome {
    list(payload)
}

/// The answer to a `vcs.listRefs` payload, which needs nothing [`Reads`] shares.
pub fn list(payload: &Value) -> Outcome {
    match input(payload).and_then(|input| list_refs(&input)) {
        Some(value) => Outcome::Value(value),
        None => Outcome::Unanswered,
    }
}

/// A branch as `VcsRef` encodes it.
#[derive(Debug, Clone, PartialEq)]
struct Ref {
    name: String,
    is_remote: bool,
    remote_name: Option<String>,
    upstream_ref: Option<String>,
    current: bool,
    is_default: bool,
    worktree_path: Option<String>,
}

impl Ref {
    fn local(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            is_remote: false,
            remote_name: None,
            upstream_ref: None,
            current: false,
            is_default: false,
            worktree_path: None,
        }
    }

    fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("name".to_owned(), Value::from(self.name.clone()));
        map.insert("isRemote".to_owned(), Value::from(self.is_remote));
        if let Some(remote_name) = &self.remote_name {
            map.insert("remoteName".to_owned(), Value::from(remote_name.clone()));
        }
        if let Some(upstream_ref) = &self.upstream_ref {
            map.insert("upstreamRef".to_owned(), Value::from(upstream_ref.clone()));
        }
        map.insert("current".to_owned(), Value::from(self.current));
        map.insert("isDefault".to_owned(), Value::from(self.is_default));
        map.insert(
            "worktreePath".to_owned(),
            self.worktree_path.clone().map_or(Value::Null, Value::from),
        );
        Value::Object(map)
    }
}

/// What upstream answers for a folder that is no work tree.
fn not_a_repository() -> Value {
    serde_json::json!({
        "refs": [],
        "isRepo": false,
        "hasPrimaryRemote": false,
        "nextCursor": null,
        "totalCount": 0,
    })
}

fn list_refs(input: &Input<'_>) -> Option<Value> {
    // A relative folder resolves against upstream's working directory.
    if !node::is_absolute(input.cwd) || picks_vcs(input.cwd) {
        return None;
    }
    let (work_tree, current_branch) = std::thread::scope(|scope| {
        let current = scope.spawn(|| current_branch(input.cwd));
        (detect(input.cwd), current.join().ok().flatten())
    });
    let Some(layout) = work_tree? else {
        return Some(not_a_repository());
    };
    let paths = repository_paths(input.cwd, &layout)?;
    let snapshot = snapshot(&paths.git_common_dir)?;
    let root = &paths.worktree_root;
    let unlisted = current_branch.as_deref().filter(|current| {
        !snapshot.local.iter().any(|branch| branch.name == *current)
            && branch_exists(input.cwd, current)
    });
    let unlisted = unlisted.map(|current| Ref {
        current: true,
        is_default: snapshot.default_branch.as_deref() == Some(current),
        worktree_path: Some(root.clone()),
        ..Ref::local(current)
    });
    let listed = snapshot.local.into_iter().map(|mut branch| {
        let current = current_branch.as_deref() == Some(branch.name.as_str());
        branch.worktree_path = if current {
            Some(root.clone())
        } else if branch.worktree_path.as_deref() == Some(root.as_str()) {
            None
        } else {
            branch.worktree_path
        };
        branch.current = current;
        branch
    });
    let refs: Vec<Ref> = unlisted
        .into_iter()
        .chain(listed)
        .chain(snapshot.remote)
        .collect();
    let mut value = Map::new();
    if let Some(at_root) = paths.is_at_repository_root {
        value.insert("isAtRepositoryRoot".to_owned(), Value::from(at_root));
    }
    let page = page(refs, input);
    value.insert(
        "refs".to_owned(),
        Value::Array(page.refs.iter().map(Ref::to_value).collect()),
    );
    value.insert("isRepo".to_owned(), Value::from(true));
    value.insert(
        "hasPrimaryRemote".to_owned(),
        Value::from(snapshot.has_primary_remote),
    );
    value.insert(
        "nextCursor".to_owned(),
        page.next_cursor.map_or(Value::Null, Value::from),
    );
    value.insert("totalCount".to_owned(), Value::from(page.total_count));
    Some(Value::Object(value))
}

struct Page {
    refs: Vec<Ref>,
    next_cursor: Option<usize>,
    total_count: usize,
}

/// Orders, filters and pages the branches: the current one, then the
/// default ones, each group in the snapshot's order.
fn page(mut refs: Vec<Ref>, input: &Input<'_>) -> Page {
    if !input.include_matching_remote_refs {
        refs = dedupe_remote_branches_with_local_matches(refs);
    }
    refs.sort_by_key(|branch| {
        if branch.current {
            0
        } else if branch.is_default {
            1
        } else {
            2
        }
    });
    let query = input.query.map(str::to_lowercase);
    let refs: Vec<Ref> = refs
        .into_iter()
        .filter(|branch| match input.ref_kind {
            RefKind::All => true,
            RefKind::Local => !branch.is_remote,
            RefKind::Remote => branch.is_remote,
        })
        .filter(|branch| {
            query
                .as_deref()
                .is_none_or(|query| branch.name.to_lowercase().contains(query))
        })
        .collect();
    let total_count = refs.len();
    let refs: Vec<Ref> = refs
        .into_iter()
        .skip(input.cursor)
        .take(input.limit)
        .collect();
    let end = input.cursor.saturating_add(refs.len());
    Page {
        next_cursor: (end < total_count).then_some(end),
        refs,
        total_count,
    }
}

/// Upstream's `dedupeRemoteBranchesWithLocalMatches`: drops an `origin`
/// branch whose local branch is listed.
fn dedupe_remote_branches_with_local_matches(refs: Vec<Ref>) -> Vec<Ref> {
    let local: HashSet<String> = refs
        .iter()
        .filter(|branch| !branch.is_remote)
        .map(|branch| branch.name.clone())
        .collect();
    refs.into_iter()
        .filter(|branch| {
            if !branch.is_remote || branch.remote_name.as_deref() != Some("origin") {
                return true;
            }
            let local_name = local_branch_name_of_remote_ref(&branch.name);
            local_name.is_empty() || !local.contains(local_name)
        })
        .collect()
}

/// `deriveLocalBranchNameFromRemoteRef` without a remote name: everything
/// after the first `/`, unless that leaves nothing on either side.
fn local_branch_name_of_remote_ref(name: &str) -> &str {
    match name.find('/') {
        Some(index) if index > 0 && index + 1 < name.len() => &name[index + 1..],
        _ => name,
    }
}

/// Runs `git -C <cwd> …`, as upstream's driver runs every Git command.
fn git_in(
    cwd: &str,
    args: &[&str],
    timeout: Duration,
    max_output_bytes: usize,
    env: &[(&str, &str)],
) -> Option<git::Output> {
    let mut all = vec!["-C", cwd];
    all.extend_from_slice(args);
    git::run(git::Run {
        args: &all,
        cwd: "/",
        stdin: None,
        timeout,
        max_output_bytes,
        allow_non_zero_exit: true,
        env,
    })
}

/// Where a folder says which VCS it uses, today's first and then the one from before #910.
const VCS_FILES: [[&str; 2]; 2] = [[".tern", "vcs.json"], [".t3code", "vcs.json"]];

/// Whether a `.tern/vcs.json` in the folder or above it picks the VCS,
/// found as `VcsProjectConfig` looks for it.
pub fn picks_vcs(cwd: &str) -> bool {
    let mut current = cwd.to_owned();
    loop {
        if VCS_FILES.iter().any(|[folder, file]| {
            std::path::Path::new(&node::join(&[&current, folder, file])).exists()
        }) {
            return true;
        }
        let parent = node::dirname(&current);
        if parent == current {
            return false;
        }
        current = parent;
    }
}

/// The folder's work tree, as `VcsDriverRegistry.detect` finds one: any
/// refusal of `git rev-parse` reads as none. The outer `None` when Git could
/// not run.
pub fn detect(cwd: &str) -> Option<Option<Layout>> {
    let output = git_in(
        cwd,
        &[
            "rev-parse",
            "--is-inside-work-tree",
            "--show-toplevel",
            "--git-common-dir",
        ],
        SHORT_TIMEOUT,
        16_384,
        &[("LC_ALL", "C")],
    )?;
    if output.exit_code != 0 {
        return Some(None);
    }
    if output.stdout_truncated {
        return None;
    }
    let stdout = output.stdout.strip_suffix('\n').unwrap_or(&output.stdout);
    let lines: Vec<&str> = stdout.split('\n').collect();
    if super::wire::js_trim(lines[0]) != "true" {
        return Some(None);
    }
    // A newline in a path takes upstream through separate reads.
    let [_, root, common_dir] = lines[..] else {
        return None;
    };
    (!root.is_empty() && !common_dir.is_empty()).then(|| {
        Some(Layout {
            root: root.to_owned(),
            common_dir: common_dir.to_owned(),
        })
    })
}

/// What `git rev-parse --show-toplevel --git-common-dir` printed for a
/// folder in a work tree. Upstream asks Git for both again when it lists
/// refs (`resolveRepositoryPaths`); the same Git in the same folder prints
/// the same paths, so they are read once.
pub struct Layout {
    pub root: String,
    pub(crate) common_dir: String,
}

pub struct RepositoryPaths {
    pub git_common_dir: String,
    pub(crate) worktree_root: String,
    is_at_repository_root: Option<bool>,
}

/// Upstream's `resolveRepositoryPaths` for a folder in a work tree.
pub fn repository_paths(cwd: &str, layout: &Layout) -> Option<RepositoryPaths> {
    let (common_dir, root) = (layout.common_dir.as_str(), layout.root.as_str());
    // Git names a relative common dir from the physical folder.
    let physical_cwd = super::real_path(cwd).ok();
    let resolved = if node::is_absolute(common_dir) {
        node::normalize(common_dir)
    } else {
        node::resolve(&[physical_cwd.as_deref().unwrap_or(cwd), common_dir])?
    };
    let git_common_dir = super::real_path(&resolved).unwrap_or(resolved);
    let worktree_root = if node::is_absolute(root) {
        node::normalize(root)
    } else {
        node::resolve(&[cwd, root])?
    };
    let is_at_repository_root =
        physical_cwd.map(|physical| node::relative(&worktree_root, &physical).is_empty());
    Some(RepositoryPaths {
        git_common_dir,
        worktree_root,
        is_at_repository_root,
    })
}

struct Snapshot {
    default_branch: Option<String>,
    /// Newest first, then by name.
    local: Vec<Ref>,
    remote: Vec<Ref>,
    has_primary_remote: bool,
}

const REF_FORMAT: &str = "--format=%(refname)%09%(committerdate:unix)%09%(symref)%09%(upstream)";

/// Upstream's `readGitRefsSnapshot`: the repository's branches, which
/// worktree each local one is checked out in, and its default branch.
fn snapshot(git_common_dir: &str) -> Option<Snapshot> {
    let fetch_cwd = if node::basename(git_common_dir) == ".git" {
        node::dirname(git_common_dir)
    } else {
        git_common_dir.to_owned()
    };
    let fetch_cwd = fetch_cwd.as_str();
    let with_dir = |args: &[&'static str]| -> Vec<&str> {
        let mut all = vec!["--git-dir", git_common_dir];
        all.extend_from_slice(args);
        all
    };
    let (worktrees, refs, origin_head, remotes) = std::thread::scope(|scope| {
        let worktrees = scope.spawn(|| worktree_branch_paths(fetch_cwd, git_common_dir));
        let refs = scope.spawn(|| {
            git_in(
                fetch_cwd,
                &with_dir(&["for-each-ref", REF_FORMAT, "refs/heads", "refs/remotes"]),
                DEFAULT_TIMEOUT,
                LISTING_MAX_OUTPUT,
                &[],
            )
        });
        let origin_head = scope.spawn(|| remote_head(fetch_cwd, &with_dir(&[]), "origin"));
        let remotes = git_in(
            fetch_cwd,
            &with_dir(&["remote"]),
            SHORT_TIMEOUT,
            DEFAULT_MAX_OUTPUT,
            &[],
        );
        (
            worktrees.join().ok().flatten(),
            refs.join().ok().flatten(),
            origin_head.join().ok().flatten(),
            remotes,
        )
    });
    let (worktrees, refs, origin_head, remotes) = (worktrees?, refs?, origin_head?, remotes?);
    if refs.exit_code != 0 || refs.stdout_truncated {
        return None;
    }
    let remote_names_in_order = if remotes.exit_code == 0 {
        parse_remote_names(&remotes.stdout)
    } else {
        Vec::new()
    };
    let mut remote_names = remote_names_in_order.clone();
    remote_names.sort_by_key(|name| std::cmp::Reverse(js_length(name)));

    // Without an origin, the first remote is the primary one.
    let fallback_remote = match (&origin_head, remote_names_in_order.first()) {
        (None, Some(first)) if !remote_names_in_order.iter().any(|name| name == "origin") => {
            Some(first.as_str())
        }
        _ => None,
    };
    let default_branch = match fallback_remote {
        None => origin_head,
        Some(remote) => remote_head(fetch_cwd, &with_dir(&[]), remote)?,
    };
    let default_remote = fallback_remote.unwrap_or("origin");

    let mut local = Vec::new();
    let mut remote = Vec::new();
    for line in refs.stdout.split('\n') {
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split('\t');
        let full_name = parts.next().unwrap_or_default();
        let last_commit = js_parse_int(parts.next().unwrap_or("0"));
        let symbolic_target = parts.next().unwrap_or_default();
        let upstream_ref = parts.next().unwrap_or_default();
        if full_name.is_empty() || !symbolic_target.is_empty() {
            continue;
        }
        if let Some(name) = full_name.strip_prefix("refs/heads/") {
            local.push((
                Ref {
                    is_default: default_branch.as_deref() == Some(name),
                    worktree_path: worktrees
                        .as_ref()
                        .and_then(|paths| paths.get(name).cloned()),
                    upstream_ref: (!upstream_ref.is_empty()).then(|| upstream_ref.to_owned()),
                    ..Ref::local(name)
                },
                last_commit,
            ));
        } else if let Some(name) = full_name.strip_prefix("refs/remotes/") {
            let parsed = parse_remote_ref(name, &remote_names);
            remote.push((
                Ref {
                    is_remote: true,
                    is_default: parsed.is_some_and(|(remote_name, branch)| {
                        remote_name == default_remote && Some(branch) == default_branch.as_deref()
                    }),
                    remote_name: parsed.map(|(remote_name, _)| remote_name.to_owned()),
                    ..Ref::local(name)
                },
                last_commit,
            ));
        }
    }
    Some(Snapshot {
        default_branch,
        local: by_recency_then_name(local),
        remote: by_recency_then_name(remote),
        has_primary_remote: !remote_names.is_empty(),
    })
}

/// Newest commit first, then by name as `localeCompare` orders them.
fn by_recency_then_name(mut refs: Vec<(Ref, i64)>) -> Vec<Ref> {
    refs.sort_by_cached_key(|(branch, last_commit)| {
        (
            std::cmp::Reverse(*last_commit),
            SortKey::new(&branch.name, false),
        )
    });
    refs.into_iter().map(|(branch, _)| branch).collect()
}

/// The branch `refs/remotes/<remote>/HEAD` names. The outer `None` when Git
/// could not run.
fn remote_head(cwd: &str, git_dir: &[&str], remote: &str) -> Option<Option<String>> {
    let head = format!("refs/remotes/{remote}/HEAD");
    let mut args = git_dir.to_vec();
    args.extend_from_slice(&[
        "rev-parse",
        "--verify",
        "--quiet",
        "--symbolic-full-name",
        &head,
    ]);
    let timeout = if remote == "origin" {
        SHORT_TIMEOUT
    } else {
        DEFAULT_TIMEOUT
    };
    let output = git_in(cwd, &args, timeout, DEFAULT_MAX_OUTPUT, &[])?;
    Some(
        (output.exit_code == 0)
            .then(|| default_branch_of_remote_head(&output.stdout, remote))
            .flatten(),
    )
}

/// Upstream's `parseDefaultBranchFromRemoteHeadRef`.
fn default_branch_of_remote_head(value: &str, remote: &str) -> Option<String> {
    let name = trim_ascii_whitespace(value).strip_prefix(&format!("refs/remotes/{remote}/"))?;
    (!name.is_empty() && name != "HEAD").then(|| name.to_owned())
}

/// `git remote`'s names in Git's order.
fn parse_remote_names(stdout: &str) -> Vec<String> {
    stdout
        .split('\n')
        .map(trim_ascii_whitespace)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Upstream's `parseRemoteRefWithRemoteNames`: the remote and branch of
/// `<remote>/<branch>`, trying the longest remote names first.
fn parse_remote_ref<'a>(name: &'a str, remote_names: &'a [String]) -> Option<(&'a str, &'a str)> {
    let name = trim_ascii_whitespace(name);
    if name.is_empty() {
        return None;
    }
    let remote = remote_names
        .iter()
        .find(|remote| name.starts_with(&format!("{remote}/")))?;
    let branch = &name[remote.len() + 1..];
    (!branch.is_empty()).then_some((remote.as_str(), branch))
}

/// Upstream's `readWorktreeBranchPaths`: where each branch is checked out,
/// leaving out pruned worktrees and folders that are gone. The inner `None`
/// when Git refuses the listing; the outer one when Git could not run.
fn worktree_branch_paths(
    cwd: &str,
    git_common_dir: &str,
) -> Option<Option<HashMap<String, String>>> {
    let args = [
        "--git-dir",
        git_common_dir,
        "worktree",
        "list",
        "--porcelain",
    ];
    let mut nul_separated = args.to_vec();
    nul_separated.push("-z");
    let output = git_in(
        cwd,
        &nul_separated,
        DEFAULT_TIMEOUT,
        LISTING_MAX_OUTPUT,
        &[],
    )?;
    let stdout = if output.exit_code == 0 {
        output.stdout
    } else {
        // Git before 2.36 has no `-z`.
        let lines = git_in(cwd, &args, DEFAULT_TIMEOUT, LISTING_MAX_OUTPUT, &[])?;
        if lines.exit_code != 0 {
            return Some(None);
        }
        lines.stdout.replace('\n', "\0")
    };
    // Without `core.worktree`, Git lists a separate git dir as the main checkout.
    let common_dir = node::resolve(&[git_common_dir])?;
    let mut paths = HashMap::new();
    for (branch, path) in parse_worktree_branch_paths(&stdout) {
        let path = node::resolve(&[path.as_str()])?;
        if path != common_dir && std::fs::metadata(&path).is_ok() {
            paths.insert(branch, path);
        }
    }
    Some(Some(paths))
}

/// Upstream's `parseWorktreeBranchPaths` over NUL-separated porcelain.
fn parse_worktree_branch_paths(stdout: &str) -> HashMap<String, String> {
    let mut paths = HashMap::new();
    let mut path: Option<&str> = None;
    let mut branch: Option<&str> = None;
    let mut prunable = false;
    let mut flush = |path: &mut Option<&str>, branch: &mut Option<&str>, prunable: &mut bool| {
        if let (Some(path), Some(branch), false) = (*path, *branch, *prunable) {
            paths.insert(branch.to_owned(), path.to_owned());
        }
        *path = None;
        *branch = None;
        *prunable = false;
    };
    for field in stdout.split('\0') {
        if field.is_empty() {
            flush(&mut path, &mut branch, &mut prunable);
        } else if let Some(worktree) = field.strip_prefix("worktree ") {
            path = Some(worktree);
        } else if let Some(name) = field.strip_prefix("branch refs/heads/") {
            branch = Some(name);
        } else if field == "prunable" || field.starts_with("prunable ") {
            prunable = true;
        }
    }
    flush(&mut path, &mut branch, &mut prunable);
    paths
}

/// The branch checked out in the folder, if any.
fn current_branch(cwd: &str) -> Option<String> {
    let output = git_in(
        cwd,
        &["symbolic-ref", "--quiet", "HEAD"],
        SHORT_TIMEOUT,
        DEFAULT_MAX_OUTPUT,
        &[],
    )?;
    if output.exit_code != 0 {
        return None;
    }
    let head = trim_ascii_whitespace(&output.stdout);
    head.strip_prefix("refs/heads/")
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

fn branch_exists(cwd: &str, branch: &str) -> bool {
    let reference = format!("refs/heads/{branch}");
    git_in(
        cwd,
        &["show-ref", "--verify", "--quiet", &reference],
        SHORT_TIMEOUT,
        DEFAULT_MAX_OUTPUT,
        &[],
    )
    .is_some_and(|output| output.exit_code == 0)
}

/// `trimAsciiWhitespace`: Git's own whitespace, keeping Unicode spaces that
/// are valid in ref names.
pub fn trim_ascii_whitespace(value: &str) -> &str {
    value.trim_matches(|c: char| c == ' ' || ('\t'..='\r').contains(&c))
}

/// `Number.parseInt(value, 10)` for the integers Git prints, with upstream's
/// fallback to 0.
fn js_parse_int(value: &str) -> i64 {
    let value = super::wire::js_trim(value);
    let (sign, digits) = match value.as_bytes().first() {
        Some(b'-') => (-1, &value[1..]),
        Some(b'+') => (1, &value[1..]),
        _ => (1, value),
    };
    let end = digits
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(digits.len());
    digits[..end]
        .parse::<i64>()
        .map_or(0, |number| sign * number)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn local(name: &str, current: bool, is_default: bool) -> Ref {
        Ref {
            current,
            is_default,
            ..Ref::local(name)
        }
    }

    fn remote(name: &str, remote_name: &str) -> Ref {
        Ref {
            is_remote: true,
            remote_name: Some(remote_name.to_owned()),
            ..Ref::local(name)
        }
    }

    fn names(refs: &[Ref]) -> Vec<&str> {
        refs.iter().map(|branch| branch.name.as_str()).collect()
    }

    fn listing(payload: Value) -> Input<'static> {
        let payload: &'static Value = Box::leak(Box::new(payload));
        input(payload).unwrap()
    }

    #[test]
    fn payloads_upstream_would_refuse_are_left_to_it() {
        for payload in [
            json!({}),
            json!({"cwd": "  "}),
            json!({"cwd": "/a", "query": " "}),
            json!({"cwd": "/a", "query": "x".repeat(257)}),
            json!({"cwd": "/a", "limit": 0}),
            json!({"cwd": "/a", "limit": 201}),
            json!({"cwd": "/a", "limit": 1.5}),
            json!({"cwd": "/a", "cursor": -1}),
            json!({"cwd": "/a", "cursor": 9_007_199_254_740_992_i64}),
            json!({"cwd": "/a", "refKind": "tags"}),
            json!({"cwd": "/a", "refresh": "yes"}),
            json!({"cwd": "/a", "includeMatchingRemoteRefs": null}),
            json!([]),
        ] {
            assert_eq!(answer_of(&payload), Outcome::Unanswered, "{payload}");
        }
    }

    fn answer_of(payload: &Value) -> Outcome {
        answer(&Reads::with_paths("/home", None), payload)
    }

    #[test]
    fn a_relative_folder_or_a_chosen_vcs_goes_upstream() {
        assert_eq!(answer_of(&json!({"cwd": "app"})), Outcome::Unanswered);
        let dir = tempfile::tempdir().unwrap();
        let inner = dir.path().join("repo/src");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::create_dir_all(dir.path().join(".t3code")).unwrap();
        std::fs::write(
            dir.path().join(".t3code/vcs.json"),
            r#"{"vcs":{"kind":"git"}}"#,
        )
        .unwrap();
        let cwd = inner.to_str().unwrap();
        assert_eq!(answer_of(&json!({ "cwd": cwd })), Outcome::Unanswered);
    }

    #[test]
    fn origin_branches_with_a_local_match_are_dropped_unless_asked_for() {
        let refs = vec![
            local("main", true, true),
            local("feature/x", false, false),
            remote("origin/main", "origin"),
            remote("origin/feature/x", "origin"),
            remote("origin/only-remote", "origin"),
            remote("fork/main", "fork"),
        ];
        let input = listing(json!({"cwd": "/a"}));
        assert_eq!(
            names(&page(refs.clone(), &input).refs),
            ["main", "feature/x", "origin/only-remote", "fork/main"]
        );
        let input = listing(json!({"cwd": "/a", "includeMatchingRemoteRefs": true}));
        assert_eq!(page(refs, &input).refs.len(), 6);
    }

    #[test]
    fn the_current_then_default_branches_lead_in_their_order() {
        let refs = vec![
            local("a", false, false),
            remote("origin/main", "origin"),
            local("b", false, true),
            local("c", true, false),
            Ref {
                is_default: true,
                ..remote("upstream/main", "upstream")
            },
        ];
        let input = listing(json!({"cwd": "/a"}));
        assert_eq!(
            names(&page(refs, &input).refs),
            ["c", "b", "upstream/main", "a", "origin/main"]
        );
    }

    #[test]
    fn kind_query_and_cursor_pick_a_page() {
        let refs: Vec<Ref> = ["Fix-1", "fix-2", "feat", "fix-3"]
            .into_iter()
            .map(|name| local(name, false, false))
            .chain([remote("fork/FIX-4", "fork")])
            .collect();
        let page_of = |payload| {
            let page = page(refs.clone(), &listing(payload));
            (
                names(&page.refs).join(","),
                page.next_cursor,
                page.total_count,
            )
        };
        assert_eq!(
            page_of(json!({"cwd": "/a", "query": "FIX", "limit": 2})),
            ("Fix-1,fix-2".to_owned(), Some(2), 4)
        );
        assert_eq!(
            page_of(json!({"cwd": "/a", "query": "fix", "cursor": 2, "limit": 2})),
            ("fix-3,fork/FIX-4".to_owned(), None, 4)
        );
        assert_eq!(
            page_of(json!({"cwd": "/a", "refKind": "remote"})),
            ("fork/FIX-4".to_owned(), None, 1)
        );
        assert_eq!(
            page_of(json!({"cwd": "/a", "refKind": "local", "cursor": 9})),
            (String::new(), None, 4)
        );
    }

    #[test]
    fn remote_refs_take_the_longest_remote_name_that_fits() {
        let remotes = vec!["origin/mirror".to_owned(), "origin".to_owned()];
        assert_eq!(
            parse_remote_ref("origin/mirror/main", &remotes),
            Some(("origin/mirror", "main"))
        );
        assert_eq!(
            parse_remote_ref("origin/main", &remotes),
            Some(("origin", "main"))
        );
        assert_eq!(parse_remote_ref("origin/", &remotes), None);
        assert_eq!(parse_remote_ref("other/main", &remotes), None);
    }

    #[test]
    fn pruned_and_detached_worktrees_name_no_branch() {
        let stdout = "worktree /r\0HEAD 1\0branch refs/heads/main\0\0\
            worktree /r-wt\0HEAD 2\0branch refs/heads/fix\0\0\
            worktree /gone\0HEAD 3\0branch refs/heads/old\0prunable gitdir file points to non-existent location\0\0\
            worktree /detached\0HEAD 4\0detached\0\0";
        let paths = parse_worktree_branch_paths(stdout);
        assert_eq!(paths.len(), 2);
        assert_eq!(paths["main"], "/r");
        assert_eq!(paths["fix"], "/r-wt");
    }

    #[test]
    fn remote_heads_name_a_branch_other_than_head() {
        assert_eq!(
            default_branch_of_remote_head("refs/remotes/origin/main\n", "origin").as_deref(),
            Some("main")
        );
        assert_eq!(
            default_branch_of_remote_head("refs/remotes/origin/HEAD\n", "origin"),
            None
        );
        assert_eq!(
            default_branch_of_remote_head("refs/remotes/fork/main\n", "origin"),
            None
        );
    }

    #[test]
    fn commit_times_parse_as_parse_int_does() {
        assert_eq!(js_parse_int("1795132800"), 1_795_132_800);
        assert_eq!(js_parse_int("12abc"), 12);
        assert_eq!(js_parse_int(""), 0);
        assert_eq!(js_parse_int("x"), 0);
    }

    #[test]
    fn local_branch_names_drop_the_first_segment() {
        assert_eq!(local_branch_name_of_remote_ref("origin/a/b"), "a/b");
        assert_eq!(local_branch_name_of_remote_ref("/a"), "/a");
        assert_eq!(local_branch_name_of_remote_ref("origin/"), "origin/");
        assert_eq!(local_branch_name_of_remote_ref("main"), "main");
    }
}
