//! A repository's status as `vcs.refreshStatus` answers it: upstream's `statusDetailsLocal`
//! (without the Changes totals), `statusDetailsRemote` and `GitManager.readRemoteStatus`
//! (`upstream/apps/server/src/vcs/GitVcsDriverCore.ts`, `git/GitManager.ts`).

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};

use super::git::{self, Call, Fail, Result};
use super::provider;
use tern_server_files::collation::SortKey;
use tern_server_files::{node, real_path};

/// What a folder's checkout says about itself, as `VcsStatusLocalResult` encodes it.
pub struct Local {
    pub is_repo: bool,
    pub provider: Option<Value>,
    /// The remote the provider was read from, by the name `resolveHostingProvider` asks with
    /// and its URL, so a provider no definition claims can be refined.
    pub provider_remote: Option<(String, String)>,
    pub has_primary_remote: bool,
    pub is_default_ref: bool,
    pub ref_name: Option<String>,
    pub has_working_tree_changes: bool,
    pub root_path: Option<String>,
    pub files: Vec<File>,
    pub insertions: u64,
    pub deletions: u64,
}

pub struct File {
    pub path: String,
    pub insertions: u64,
    pub deletions: u64,
}

impl Local {
    pub fn not_a_repository() -> Self {
        Self {
            is_repo: false,
            provider: None,
            provider_remote: None,
            has_primary_remote: false,
            is_default_ref: false,
            ref_name: None,
            has_working_tree_changes: false,
            root_path: None,
            files: Vec::new(),
            insertions: 0,
            deletions: 0,
        }
    }

    fn write(&self, out: &mut Map<String, Value>) {
        out.insert("isRepo".into(), self.is_repo.into());
        if let Some(provider) = &self.provider {
            out.insert("sourceControlProvider".into(), provider.clone());
        }
        out.insert("hasPrimaryRemote".into(), self.has_primary_remote.into());
        out.insert("isDefaultRef".into(), self.is_default_ref.into());
        out.insert("refName".into(), self.ref_name.clone().into());
        out.insert(
            "hasWorkingTreeChanges".into(),
            self.has_working_tree_changes.into(),
        );
        let mut tree = Map::new();
        if let Some(root) = &self.root_path {
            tree.insert("rootPath".into(), root.clone().into());
        }
        let files: Vec<Value> = self
            .files
            .iter()
            .map(|file| {
                json!({
                    "path": file.path,
                    "insertions": file.insertions,
                    "deletions": file.deletions,
                })
            })
            .collect();
        tree.insert("files".into(), files.into());
        tree.insert("insertions".into(), self.insertions.into());
        tree.insert("deletions".into(), self.deletions.into());
        out.insert("workingTree".into(), Value::Object(tree));
    }
}

/// How the branch stands against its upstream and the default branch, as
/// `VcsStatusRemoteResult` encodes it.
#[derive(Clone)]
pub struct Remote {
    pub has_upstream: bool,
    pub ahead_count: u64,
    pub behind_count: u64,
    pub ahead_of_default_count: u64,
    /// The branch's pull request as `toStatusPr` encodes it, or `null`.
    pub pr: Value,
}

impl Remote {
    /// `EMPTY_GIT_STATUS_REMOTE`, what a status without a remote part carries.
    pub const EMPTY: Self = Self {
        has_upstream: false,
        ahead_count: 0,
        behind_count: 0,
        ahead_of_default_count: 0,
        pr: Value::Null,
    };

    /// `VcsStatusRemoteResult` as the bridge encodes it.
    pub fn from_wire(value: &Value) -> Option<Self> {
        Some(Self {
            has_upstream: value.get("hasUpstream")?.as_bool()?,
            ahead_count: value.get("aheadCount")?.as_u64()?,
            behind_count: value.get("behindCount")?.as_u64()?,
            ahead_of_default_count: value.get("aheadOfDefaultCount")?.as_u64()?,
            pr: value.get("pr")?.clone(),
        })
    }

    fn write(&self, out: &mut Map<String, Value>) {
        out.insert("hasUpstream".into(), self.has_upstream.into());
        out.insert("aheadCount".into(), self.ahead_count.into());
        out.insert("behindCount".into(), self.behind_count.into());
        out.insert(
            "aheadOfDefaultCount".into(),
            self.ahead_of_default_count.into(),
        );
        out.insert("pr".into(), self.pr.clone());
    }
}

/// `mergeGitStatusParts`.
pub fn merge(local: &Local, remote: Option<&Remote>) -> Value {
    let mut out = Map::new();
    local.write(&mut out);
    remote.unwrap_or(&Remote::EMPTY).write(&mut out);
    Value::Object(out)
}

/// `statusDetailsLocal` with `includeDivergence: false`, and the hosting provider
/// `GitManager.readLocalStatus` adds.
pub fn local(cwd: &str) -> Result<Local> {
    local_with_numstat(cwd, read_numstat)
}

fn local_with_numstat(
    cwd: &str,
    read: impl FnOnce(&str) -> Result<Vec<NumstatEntry>> + Send,
) -> Result<Local> {
    let hidden = git::config_value(cwd, "status.showUntrackedFiles")
        .ok()
        .flatten()
        .is_some_and(|value| untracked_files_hidden(&value));
    let args = [
        "rev-parse",
        "--path-format=absolute",
        "--git-path",
        "index",
        "--git-common-dir",
        "--show-toplevel",
    ];
    let paths = Call::new("GitVcsDriver.statusDetails.indexPath", cwd, &args).run()?;
    if paths.exit_code != 0 && git::is_non_repository_stderr(&paths.stderr) {
        return Ok(Local::not_a_repository());
    }
    if paths.exit_code != 0 {
        return Err(Fail::Git(git::exit_error(
            "GitVcsDriver.statusDetails.indexPath",
            cwd,
            args.len(),
            git::classify_failure(&paths.stderr),
            "Could not read repository paths. Check the repository and retry.",
            &paths,
        )));
    }
    let printed = paths.stdout.strip_suffix('\n').unwrap_or(&paths.stdout);
    let fields: Vec<&str> = printed.split('\n').collect();
    let [index, common_dir, root] = fields[..] else {
        return Err(Fail::Unported(
            "a repository whose paths Git prints apart".to_owned(),
        ));
    };
    if !fields.iter().all(|field| node::is_absolute(field)) {
        return Err(Fail::Unported(
            "a repository whose paths Git prints apart".to_owned(),
        ));
    }
    let lock = format!(
        "{}.lock",
        node::resolve(&[cwd, index]).unwrap_or_else(|| index.to_owned())
    );
    if std::path::Path::new(&lock).exists() {
        return Err(Fail::Git(git::error(
            "GitVcsDriver.statusDetails.indexPath",
            "git",
            cwd,
            &[(
                "detail",
                "Git index is locked. Status will resume when the index lock is removed.".into(),
            )],
        )));
    }
    let worktree_root = node::normalize(root);
    let mut args = vec!["status", "--porcelain=2", "--branch", "-z"];
    if hidden {
        args.push("--untracked-files=normal");
    }
    args.push("--no-ahead-behind");
    let (status, numstat, remote) = std::thread::scope(|scope| {
        let numstat = std::thread::Builder::new().spawn_scoped(scope, || read(cwd));
        let remote = std::thread::Builder::new().spawn_scoped(scope, || {
            let has_remote = primary_remote_exists(common_dir);
            let default_branch = if has_remote {
                primary_default_branch(cwd).ok().flatten()
            } else {
                None
            };
            (has_remote, default_branch)
        });
        let status = Call::new("GitVcsDriver.statusDetails.status", cwd, &args)
            .max_output(git::LARGE_MAX_OUTPUT)
            .run();
        (
            status,
            reader_result(cwd, "file changes", numstat),
            reader_result(cwd, "remote information", remote),
        )
    });
    let status = status?;
    if status.exit_code != 0 {
        if git::is_non_repository_stderr(&status.stderr) {
            return Ok(Local::not_a_repository());
        }
        return Err(Fail::Git(git::exit_error(
            "GitVcsDriver.statusDetails.status",
            cwd,
            args.len(),
            None,
            "Git status failed.",
            &status,
        )));
    }
    let numstat = numstat??;
    let (has_remote, default_branch) = remote?;

    let mut ref_name: Option<String> = None;
    let mut has_working_tree_changes = false;
    let mut changed: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let records: Vec<&str> = status.stdout.split('\0').collect();
    let mut at = 0;
    while at < records.len() {
        let line = records[at];
        if let Some(value) = line.strip_prefix("# branch.head ") {
            let value = git::trim(value);
            ref_name = (value != "(detached)" && value != "(unknown)").then(|| value.to_owned());
        } else if !line.is_empty() && !line.starts_with('#') {
            has_working_tree_changes = true;
            if let Some(path) = porcelain_path(line)
                && seen.insert(path.clone())
            {
                changed.push(path);
            }
            if line.starts_with("2 ") {
                at += 1;
                if let Some(original) = records.get(at).filter(|path| !path.is_empty())
                    && seen.insert((*original).to_owned())
                {
                    changed.push((*original).to_owned());
                }
            }
        }
        at += 1;
    }

    let is_default_ref = ref_name.as_deref().is_some_and(|name| {
        Some(name) == default_branch.as_deref()
            || (default_branch.is_none() && (name == "main" || name == "master"))
    });

    // Insertion order, as a JavaScript `Map` keeps it.
    let mut stats: Vec<File> = Vec::new();
    let mut by_path: HashMap<String, usize> = HashMap::new();
    for entry in numstat {
        match by_path.get(&entry.path) {
            Some(&index) => {
                stats[index].insertions += entry.additions;
                stats[index].deletions += entry.deletions;
            }
            None => {
                by_path.insert(entry.path.clone(), stats.len());
                stats.push(File {
                    path: entry.path,
                    insertions: entry.additions,
                    deletions: entry.deletions,
                });
            }
        }
    }
    let insertions = stats.iter().map(|file| file.insertions).sum();
    let deletions = stats.iter().map(|file| file.deletions).sum();
    for path in changed {
        if !by_path.contains_key(&path) {
            stats.push(File {
                path,
                insertions: 0,
                deletions: 0,
            });
        }
    }
    stats.sort_by_cached_key(|file| SortKey::new(&file.path, false));

    let (provider, provider_remote) = if has_remote {
        match hosting_provider(cwd, ref_name.as_deref()) {
            Some((provider, remote)) => (Some(provider), Some(remote)),
            None => (None, None),
        }
    } else {
        (None, None)
    };
    Ok(Local {
        is_repo: true,
        provider,
        provider_remote,
        has_primary_remote: has_remote,
        is_default_ref,
        ref_name,
        has_working_tree_changes,
        root_path: Some(worktree_root),
        files: stats,
        insertions,
        deletions,
    })
}

fn reader_result<T>(
    cwd: &str,
    what: &str,
    worker: std::io::Result<std::thread::ScopedJoinHandle<'_, T>>,
) -> Result<T> {
    worker
        .ok()
        .and_then(|worker| worker.join().ok())
        .ok_or_else(|| {
            Fail::Git(git::error(
                "GitVcsDriver.statusDetails.status",
                "git",
                cwd,
                &[(
                    "detail",
                    format!("Could not read {what}. Refresh Git status and try again.").into(),
                )],
            ))
        })
}

/// `untrackedFilesHiddenByConfig`.
fn untracked_files_hidden(value: &str) -> bool {
    !["normal", "all", "true", "yes", "on", "1"].contains(&value.to_lowercase().as_str())
}

/// Space-separated fields before the path in each porcelain v2 record type.
fn porcelain_path(record: &str) -> Option<String> {
    let before = match record.chars().next()? {
        '1' => 8,
        '2' => 9,
        'u' => 10,
        '?' | '!' => 1,
        _ => return None,
    };
    let path = record.split(' ').skip(before).collect::<Vec<_>>().join(" ");
    (!path.is_empty()).then_some(path)
}

pub struct NumstatEntry {
    pub path: String,
    pub additions: u64,
    pub deletions: u64,
}

/// `parseReviewNumstat` without `--raw` records.
pub fn parse_numstat(stdout: &str) -> Vec<NumstatEntry> {
    let fields: Vec<&str> = stdout.split('\0').collect();
    let mut files = Vec::new();
    let mut at = 0;
    while at < fields.len() {
        let field = fields[at];
        let mut parts = field.splitn(3, '\t');
        let (Some(added), Some(deleted), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            at += 1;
            continue;
        };
        let count = |value: &str| -> Option<u64> {
            if value == "-" {
                Some(0)
            } else if !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()) {
                value.parse().ok()
            } else {
                None
            }
        };
        let (Some(additions), Some(deletions)) = (count(added), count(deleted)) else {
            at += 1;
            continue;
        };
        let path = if path.is_empty() {
            // A rename: the old path, then the new one, as separate fields.
            at += 2;
            fields.get(at).copied().unwrap_or_default()
        } else {
            path
        };
        files.push(NumstatEntry {
            path: path.to_owned(),
            additions,
            deletions,
        });
        at += 1;
    }
    files
}

fn read_numstat(cwd: &str) -> Result<Vec<NumstatEntry>> {
    let run = |base: &str| {
        let args = ["diff-index", "-M", "--numstat", "-z", base, "--"];
        Call::new("GitVcsDriver.statusDetails.numstat", cwd, &args)
            .max_output(git::LARGE_MAX_OUTPUT)
            .run()
    };
    let mut out = run("HEAD")?;
    if out.exit_code != 0 && git::is_unborn_head_stderr(&out.stderr) {
        out = run(&empty_tree(cwd)?)?;
    }
    if out.exit_code != 0 {
        return Err(Fail::Git(git::exit_error(
            "GitVcsDriver.statusDetails.numstat",
            cwd,
            6,
            None,
            "git diff-index HEAD --numstat failed.",
            &out,
        )));
    }
    Ok(parse_numstat(&out.stdout))
}

fn empty_tree(cwd: &str) -> Result<String> {
    Call::new(
        "GitVcsDriver.review.emptyTree",
        cwd,
        &["hash-object", "-t", "tree", "/dev/null"],
    )
    .stdout()
    .map(|stdout| stdout.trim().to_owned())
}

/// The folder Git runs in for a common dir, as upstream's caches pick it.
fn fetch_cwd(git_common_dir: &str) -> String {
    if node::basename(git_common_dir) == ".git" {
        node::dirname(git_common_dir)
    } else {
        git_common_dir.to_owned()
    }
}

/// `primaryRemoteExistsCache`'s lookup. Upstream keeps a hit for five minutes; own mode reads it
/// on every call, so a remote removed outside shows at once.
fn primary_remote_exists(common_dir: &str) -> bool {
    let common_dir = real_path(common_dir).unwrap_or_else(|_| node::normalize(common_dir));
    let cwd = fetch_cwd(&common_dir);
    Call::new(
        "GitVcsDriver.statusDetails.primaryRemoteExists",
        &cwd,
        &["--git-dir", &common_dir, "remote"],
    )
    .run()
    .is_ok_and(|out| out.exit_code == 0 && !out.stdout.trim().is_empty())
}

/// `hasAnyRemote`.
fn has_any_remote(cwd: &str) -> Result<bool> {
    git::list_remote_names(cwd).map(|names| !names.is_empty())
}

/// `resolveDefaultBranchName`: the branch a remote's HEAD names.
pub fn default_branch_of(cwd: &str, remote: &str) -> Result<Option<String>> {
    let head = format!("refs/remotes/{remote}/HEAD");
    let out = Call::new(
        "GitVcsDriver.resolveDefaultBranchName",
        cwd,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--symbolic-full-name",
            &head,
        ],
    )
    .run()?;
    if out.exit_code != 0 {
        return Ok(None);
    }
    let prefix = format!("refs/remotes/{remote}/");
    Ok(git::trim(&out.stdout)
        .strip_prefix(prefix.as_str())
        .filter(|name| !name.is_empty() && *name != "HEAD")
        .map(str::to_owned))
}

/// `resolvePrimaryDefaultBranchName`.
pub fn primary_default_branch(cwd: &str) -> Result<Option<String>> {
    if let Some(branch) = default_branch_of(cwd, "origin")? {
        return Ok(Some(branch));
    }
    let names = git::list_remote_names(cwd)?;
    match names.first() {
        Some(first) if !names.iter().any(|name| name == "origin") => default_branch_of(cwd, first),
        _ => Ok(None),
    }
}

/// `findPrimaryRemoteName`.
fn primary_remote_name(cwd: &str) -> Result<Option<String>> {
    if !has_any_remote(cwd)? {
        return Ok(None);
    }
    let origin = Call::new(
        "GitVcsDriver.remoteExists",
        cwd,
        &["remote", "get-url", "--", "origin"],
    )
    .run()?;
    if origin.exit_code == 0 {
        return Ok(Some("origin".to_owned()));
    }
    Ok(git::list_remote_names(cwd)?.into_iter().next())
}

/// `resolveHostingProvider`: what forge the branch's remote, else `origin`, is on. A host no
/// definition claims is sent as it is, as upstream sends it when no CLI claims it.
fn hosting_provider(cwd: &str, branch: Option<&str>) -> Option<(Value, (String, String))> {
    let preferred = match branch {
        None => "origin".to_owned(),
        Some(branch) => git::config_value(cwd, &format!("branch.{branch}.remote"))
            .ok()
            .flatten()
            .unwrap_or_else(|| "origin".to_owned()),
    };
    let url = remote_url(cwd, &preferred).or_else(|| remote_url(cwd, "origin"))?;
    Some((provider::recognize(&url)?, (preferred, url)))
}

/// `GitManager.readRemoteUrl`, with failures read as none.
fn remote_url(cwd: &str, remote: &str) -> Option<String> {
    let key = format!("remote.{remote}.url");
    let out = Call::new(
        "GitManager.readRemoteUrl",
        cwd,
        &["config", "--get-all", &key],
    )
    .run()
    .ok()?;
    let first = out.stdout.split('\n').next().unwrap_or_default();
    let first = tern_server_files::wire::js_trim(first);
    (!first.is_empty()).then(|| first.to_owned())
}

/// What `statusDetailsRemote` reads, before the pull request lookup.
pub struct RemoteDetails {
    pub is_repo: bool,
    pub remote: Remote,
    /// `GitRemoteStatusDetails`, which the pull request lookup reads.
    pub details: Value,
}

/// `statusDetailsRemote` with `includeAheadOfDefault`, after `fetch` brought the branch's
/// upstream up to date when the setting asks for it.
pub fn remote(cwd: &str, fetch: impl FnOnce(&str, &str) -> Result<()>) -> Result<RemoteDetails> {
    let not_a_repository = RemoteDetails {
        is_repo: false,
        remote: Remote::EMPTY,
        details: Value::Null,
    };
    let head_args = ["rev-parse", "--symbolic-full-name", "HEAD"];
    let head = Call::new("GitVcsDriver.statusDetailsRemote.branch", cwd, &head_args).run()?;
    let (branch, head_ref) = if head.exit_code != 0 {
        if git::is_non_repository_stderr(&head.stderr) {
            return Ok(not_a_repository);
        }
        if !git::is_unborn_head_stderr(&head.stderr) {
            return Err(Fail::Git(git::exit_error(
                "GitVcsDriver.statusDetailsRemote.branch",
                cwd,
                head_args.len(),
                None,
                "Git branch lookup failed.",
                &head,
            )));
        }
        let symbolic = Call::new(
            "GitVcsDriver.statusDetailsRemote.unbornBranch",
            cwd,
            &["symbolic-ref", "--quiet", "HEAD"],
        )
        .stdout()?;
        (branch_of_head_ref(&symbolic), String::new())
    } else {
        (
            branch_of_head_ref(&head.stdout),
            git::trim(&head.stdout).to_owned(),
        )
    };
    let upstream_remote = if head_ref.starts_with("refs/") {
        upstream_remote_name(cwd, &head_ref)
    } else {
        None
    };
    if let Some(remote) = upstream_remote.as_deref().filter(|remote| *remote != ".") {
        fetch(cwd, remote)?;
    }
    let upstream_ref = if upstream_remote.as_deref() == Some("") {
        None
    } else {
        current_upstream_ref(cwd)?
    };
    if upstream_ref
        .as_deref()
        .is_some_and(|name| name.starts_with('/'))
    {
        return Err(Fail::Unported(
            "an upstream whose remote name starts with whitespace".to_owned(),
        ));
    }
    let mut ahead_count = 0;
    let mut behind_count = 0;
    if upstream_ref.is_some() {
        let out = Call::new(
            "GitVcsDriver.statusDetailsRemote.divergence",
            cwd,
            &["rev-list", "--left-right", "--count", "HEAD...@{upstream}"],
        )
        .run()?;
        if out.exit_code == 0 {
            let mut counts = out.stdout.split_whitespace();
            ahead_count = parse_count(counts.next());
            behind_count = parse_count(counts.next());
        }
    } else if let Some(branch) = branch.as_deref() {
        ahead_count = ahead_against_base(cwd, branch).unwrap_or(0);
    }
    let has_primary_remote = has_any_remote(cwd)?;
    let default_branch = if has_primary_remote {
        primary_default_branch(cwd)?
    } else {
        None
    };
    let is_default_branch = branch.as_deref().is_some_and(|name| {
        Some(name) == default_branch.as_deref()
            || (default_branch.is_none() && (name == "main" || name == "master"))
    });
    let ahead_of_default_count = match branch.as_deref() {
        Some(branch) if !is_default_branch => {
            if upstream_ref.is_none() {
                ahead_count
            } else {
                ahead_against_base(cwd, branch).unwrap_or(0)
            }
        }
        _ => 0,
    };
    let details = serde_json::json!({
        "isRepo": true,
        "hasPrimaryRemote": has_primary_remote,
        "defaultBranch": default_branch,
        "isDefaultBranch": is_default_branch,
        "branch": branch,
        "upstreamRef": upstream_ref,
        "hasUpstream": upstream_ref.is_some(),
        "aheadCount": ahead_count,
        "behindCount": behind_count,
        "aheadOfDefaultCount": ahead_of_default_count,
    });
    Ok(RemoteDetails {
        is_repo: true,
        remote: Remote {
            has_upstream: upstream_ref.is_some(),
            ahead_count,
            behind_count,
            ahead_of_default_count,
            pr: Value::Null,
        },
        details,
    })
}

/// `Number.parseInt` of a count, with upstream's floor at 0.
fn parse_count(value: Option<&str>) -> u64 {
    let value = value.unwrap_or("0");
    let digits: String = value.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().unwrap_or(0)
}

/// `branchNameFromHeadRef`.
fn branch_of_head_ref(value: &str) -> Option<String> {
    git::trim(value)
        .strip_prefix("refs/heads/")
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

/// The branch's upstream remote, as `refreshStatusUpstreamIfStale` reads it: empty for none, `.`
/// for a local branch. `None` when Git could not say.
fn upstream_remote_name(cwd: &str, head_ref: &str) -> Option<String> {
    let out = Call::new(
        "GitVcsDriver.refreshStatusUpstreamIfStale.upstreamRemote",
        cwd,
        &["for-each-ref", "--format=%(upstream:remotename)", head_ref],
    )
    .run()
    .ok()?;
    (out.exit_code == 0).then(|| git::trim(&out.stdout).to_owned())
}

/// `readCurrentUpstreamRef`.
fn current_upstream_ref(cwd: &str) -> Result<Option<String>> {
    let out = Call::new(
        "GitVcsDriver.resolveCurrentUpstream",
        cwd,
        &["rev-parse", "--symbolic-full-name", "@{upstream}"],
    )
    .run()?;
    let trimmed = git::trim(&out.stdout);
    let name = trimmed
        .strip_prefix("refs/remotes/")
        .or_else(|| trimmed.strip_prefix("refs/heads/"))
        .unwrap_or(trimmed);
    Ok((!name.is_empty() && name != "@{upstream}").then(|| name.to_owned()))
}

/// `computeAheadCountAgainstBase`.
fn ahead_against_base(cwd: &str, branch: &str) -> Result<u64> {
    let Some(base) = base_for_no_upstream(cwd, branch)? else {
        return Ok(0);
    };
    let range = format!("{}..HEAD", base.comparison_ref);
    let out = Call::new(
        "GitVcsDriver.computeAheadCountAgainstBase",
        cwd,
        &["rev-list", "--count", "--end-of-options", &range],
    )
    .run()?;
    if out.exit_code != 0 {
        return Ok(0);
    }
    Ok(parse_count(Some(out.stdout.trim())))
}

struct Base {
    comparison_ref: String,
}

/// `resolveComparisonBaseRef`.
fn comparison_base(cwd: &str, base_ref: &str) -> Result<Option<Base>> {
    let comparison_ref =
        if base_ref.starts_with("refs/heads/") || base_ref.starts_with("refs/remotes/") {
            base_ref.to_owned()
        } else if base_ref.contains('/') && !base_ref.starts_with("refs/") {
            format!("refs/remotes/{base_ref}")
        } else {
            return Ok(None);
        };
    let exists = git::ref_exists(
        "GitVcsDriver.resolveComparisonBaseRef",
        cwd,
        &comparison_ref,
        git::DEFAULT_TIMEOUT,
    )?;
    Ok(exists.then_some(Base { comparison_ref }))
}

/// `resolveTrackedRemoteBaseRef`.
fn tracked_remote_base(cwd: &str, branch: &str) -> Result<Option<Base>> {
    let spec = format!("{branch}@{{upstream}}");
    let out = Call::new(
        "GitVcsDriver.resolveTrackedRemoteBaseRef",
        cwd,
        &["rev-parse", "--symbolic-full-name", &spec],
    )
    .run()?;
    let comparison_ref = git::trim(&out.stdout);
    if out.exit_code != 0 || !comparison_ref.starts_with("refs/remotes/") {
        return Ok(None);
    }
    Ok(Some(Base {
        comparison_ref: comparison_ref.to_owned(),
    }))
}

fn remote_branch_exists(cwd: &str, remote: &str, branch: &str) -> Result<bool> {
    let reference = format!("refs/remotes/{remote}/{branch}");
    git::ref_exists(
        "GitVcsDriver.remoteBranchExists",
        cwd,
        &reference,
        git::DEFAULT_TIMEOUT,
    )
}

/// `readBranchBase`.
fn branch_base(cwd: &str, branch: &str) -> Result<Option<String>> {
    match git::branch_value(cwd, branch, "merge-base")? {
        Some(base) => Ok(Some(base)),
        None => git::config_value(cwd, &format!("branch.{branch}.gh-merge-base")),
    }
}

/// `findBaseBranchForNoUpstream` without `allowRemoteOfCurrent`, which status never asks for.
/// Upstream keeps the answer while the inputs it read stay the same; own mode reads it again.
fn base_for_no_upstream(cwd: &str, branch: &str) -> Result<Option<Base>> {
    let configured_ref = git::branch_value(cwd, branch, "merge-base-ref")?;
    if let Some(configured) = configured_ref
        .as_deref()
        .filter(|name| name.starts_with("refs/heads/") || name.starts_with("refs/remotes/"))
        && let Some(base) = comparison_base(cwd, configured)?
    {
        return Ok(Some(base));
    }
    let configured_branch = branch_base(cwd, branch)?.unwrap_or_default();
    let configured = comparison_base(cwd, &configured_branch)?;
    if configured.is_some()
        && configured_branch.contains('/')
        && !configured_branch.starts_with("refs/")
        && git::branch_exists(cwd, &configured_branch)?
    {
        return Ok(Some(Base {
            comparison_ref: format!("refs/heads/{configured_branch}"),
        }));
    }
    if configured.is_some() {
        return Ok(configured);
    }
    if !configured_branch.is_empty()
        && configured_branch != branch
        && let Some(tracked) = tracked_remote_base(cwd, &configured_branch)?
    {
        return Ok(Some(tracked));
    }
    let primary = primary_remote_name(cwd).unwrap_or(None);
    let mut candidates: Vec<Option<String>> = vec![Some(configured_branch)];
    candidates.push(match primary.as_deref() {
        Some(remote) => default_branch_of(cwd, remote)?,
        None => None,
    });
    candidates.push(Some("main".to_owned()));
    candidates.push(Some("master".to_owned()));
    for candidate in candidates.into_iter().flatten() {
        if candidate.is_empty() {
            continue;
        }
        let remote_prefix = primary
            .as_deref()
            .filter(|remote| *remote != "origin")
            .map(|remote| format!("{remote}/"));
        let normalized = if let Some(rest) = candidate.strip_prefix("origin/") {
            rest
        } else if let Some(rest) = remote_prefix
            .as_deref()
            .and_then(|prefix| candidate.strip_prefix(prefix))
        {
            rest
        } else {
            candidate.as_str()
        };
        if normalized.is_empty() || normalized == branch {
            continue;
        }
        if let Some(remote) = primary.as_deref()
            && remote_branch_exists(cwd, remote, normalized)?
        {
            return Ok(Some(Base {
                comparison_ref: format!("refs/remotes/{remote}/{normalized}"),
            }));
        }
        if git::branch_exists(cwd, normalized)? {
            return Ok(Some(Base {
                comparison_ref: format!("refs/heads/{normalized}"),
            }));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Not on Windows: no name there holds a newline.
    #[cfg(unix)]
    #[test]
    fn ambiguous_repository_paths_stop_status_before_readers_start() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("two\nlines");
        std::fs::create_dir(&repo).unwrap();
        let cwd = repo.to_str().unwrap();
        Call::new("test", cwd, &["init", "-b", "main"])
            .stdout()
            .unwrap();
        let note = repo.join("note");
        std::fs::write(&note, "local edit").unwrap();
        let result = local_with_numstat(cwd, |_| panic!("unexpected status worker"));
        assert!(matches!(result, Err(Fail::Unported(_))));
        assert_eq!(std::fs::read_to_string(note).unwrap(), "local edit");
        let moved = dir.path().join("repo");
        std::fs::rename(repo, &moved).unwrap();
        assert!(local(moved.to_str().unwrap()).is_ok());
    }

    #[test]
    fn stopped_reader_fails_status_without_changing_the_worktree() {
        let repo = tempfile::tempdir().unwrap();
        let cwd = repo.path().to_str().unwrap();
        Call::new("test", cwd, &["init", "-b", "main"])
            .stdout()
            .unwrap();
        let path = repo.path().join("note");
        std::fs::write(&path, "edit").unwrap();
        let Err(Fail::Git(error)) = local_with_numstat(cwd, |_| panic!("private payload")) else {
            panic!("reader failure was lost")
        };
        assert_eq!(
            error["detail"],
            "Could not read file changes. Refresh Git status and try again."
        );
        assert_eq!(std::fs::read_to_string(path).unwrap(), "edit");
        assert!(local(cwd).is_ok());
    }

    #[test]
    fn reads_porcelain_paths_with_spaces() {
        assert_eq!(
            porcelain_path("1 .M N... 100644 100644 100644 abc abc my file.txt").as_deref(),
            Some("my file.txt")
        );
        assert_eq!(
            porcelain_path("? new dir/a b").as_deref(),
            Some("new dir/a b")
        );
        assert_eq!(porcelain_path("# branch.head main"), None);
    }

    #[test]
    fn reads_numstat_with_renames_and_binaries() {
        let parsed = parse_numstat("3\t1\ta.txt\0-\t-\tbin.png\0".to_owned().as_str());
        assert_eq!(parsed.len(), 2);
        assert_eq!((parsed[0].additions, parsed[0].deletions), (3, 1));
        assert_eq!((parsed[1].additions, parsed[1].deletions), (0, 0));
        let renamed = parse_numstat("2\t0\t\0old.txt\0new.txt\0");
        assert_eq!(renamed.len(), 1);
        assert_eq!(renamed[0].path, "new.txt");
    }

    #[test]
    fn untracked_files_hide_only_for_values_git_reads_as_no() {
        assert!(untracked_files_hidden("no"));
        assert!(!untracked_files_hidden("Normal"));
        assert!(!untracked_files_hidden("all"));
    }
}
