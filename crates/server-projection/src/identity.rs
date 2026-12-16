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

pub mod remote;
mod run;

use std::ffi::{OsStr, OsString};
use std::io::ErrorKind;
use std::path::PathBuf;

use regex::Regex;
use serde_json::{Map, Value};

use remote::{
    CURSOR_ORIGIN_WEB_BASE_URL, canonical_repository_path, is_forgejo_remote, is_public_host,
    is_ssh_remote_url, normalize_git_remote_url, parse_git_remote_host, recognize_remote,
    repository_key_from_remote, repository_path_from_remote_url, without_remote_url_credentials,
};
use tern_server_files::collation::SortKey;
use tern_server_wire::schema::{
    Field, Kind, Stage, TRIMMED, encode_struct, js_trim, optional, required,
};

/// JavaScript's `\s`: its white space and line terminators.
const WS: &str = r"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// JavaScript's `.` without the `s` flag: anything but a line terminator.
const DOT: &str = r"[^\n\r\x{2028}\x{2029}]";

/// A pattern with `{ws}` for JavaScript's `\s` class and `{dot}` for its `.`.
fn js_regex(pattern: &str) -> Regex {
    #[expect(
        clippy::expect_used,
        reason = "pattern! builds each static regex solely from literals and the PATH, WS and DOT constants"
    )]
    Regex::new(&pattern.replace("{ws}", WS).replace("{dot}", DOT))
        .expect("a pattern written in this module compiles")
}

macro_rules! pattern {
    ($pattern:expr) => {{
        static PATTERN: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| $crate::identity::js_regex($pattern));
        &*PATTERN
    }};
}
use pattern;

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

/// `resolveRepositoryIdentityCacheKey`: the repository root a folder belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Root {
    /// The work tree's root, or the git folder of a bare repository.
    pub path: String,
    pub bare: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Identity {
    /// Upstream's `null`: no repository, or none of its remotes names one.
    None,
    /// The identity as the `RepositoryIdentity` schema encodes it.
    Found(Map<String, Value>),
    /// Upstream could answer otherwise; see the module's notes.
    Unsure,
}

/// Rust cannot be sure of upstream's answer.
#[derive(Debug)]
struct Unsure;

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
        // Git appends LF on every platform; a preceding CR belongs to the path.
        let path = top_level
            .stdout
            .strip_suffix('\n')
            .unwrap_or(&top_level.stdout);
        return (!path.is_empty()).then(|| Root {
            path: path.to_owned(),
            bare: false,
        });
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
        let (is_bare, rest) = bare.stdout.split_once('\n').unwrap_or((&bare.stdout, ""));
        let path = rest.strip_suffix('\n').unwrap_or(rest);
        // A checkout's .git folder holds remotes but is not a project root.
        return (is_bare == "true" && !path.is_empty()).then(|| Root {
            path: path.to_owned(),
            bare: true,
        });
    }
    None
}

/// Upstream's check that an explicit `--git-dir` can work: Effect's
/// `exists` (an `access` call where only `ENOENT` means no), then a symlink
/// that `readLink` reads even when its target is missing.
fn has_entry(target: &str) -> bool {
    match rustix::fs::access(target, rustix::fs::Access::EXISTS) {
        Ok(()) => true,
        Err(rustix::io::Errno::NOENT) => std::fs::read_link(target).is_ok(),
        Err(_) => true,
    }
}

/// Node's `path.join` on POSIX: the parts joined with `/` and normalized
/// lexically, so `a/../HEAD` is `HEAD` whatever `a` links to.
fn node_join(base: &str, entry: &str) -> String {
    let joined = if base.is_empty() {
        entry.to_owned()
    } else {
        format!("{base}/{entry}")
    };
    let absolute = joined.starts_with('/');
    let trailing = joined.ends_with('/');
    let mut segments: Vec<&str> = Vec::new();
    for segment in joined.split('/') {
        match segment {
            "" | "." => {}
            ".." if segments.last().is_some_and(|last| *last != "..") => {
                segments.pop();
            }
            ".." if absolute => {}
            segment => segments.push(segment),
        }
    }
    let mut path = segments.join("/");
    if path.is_empty() && !absolute {
        path.push('.');
    }
    if trailing && !path.is_empty() {
        path.push('/');
    }
    if absolute { format!("/{path}") } else { path }
}

/// `resolveRepositoryIdentityFromCacheKey`, then the provider refine.
pub fn identity(tools: &Tools, root: &Root) -> Identity {
    finish(resolve(tools, root).and_then(|found| found.map(refine).transpose()))
}

/// Upstream's providers' refine of an encoded identity, which own mode asks of the bridge;
/// `None` when it could not answer.
pub type Refine = std::sync::Arc<RefineFn>;
pub type RefineFn = dyn Fn(&Value) -> Option<Value> + Send + Sync;

/// The identity own mode sends, which has no upstream to ask
/// (`docs/server-orchestration.md`, "The shell in own mode"). Where only a
/// provider's refine could change it, the identity `ask` refines, or before
/// the refine without one, which is what upstream sends when no source
/// control CLI claims the host; where Rust cannot read the remotes exactly,
/// `None`, which is what upstream sends for a lookup that failed.
pub fn settled(tools: &Tools, root: &Root, ask: Option<&RefineFn>) -> Identity {
    let identity = match resolve(tools, root) {
        Err(Unsure) | Ok(None) => return Identity::None,
        Ok(Some(found)) => match refine(found.clone()) {
            Ok(refined) => finish(Ok(Some(refined))),
            Err(Unsure) => match (finish(Ok(Some(found))), ask) {
                (Identity::Found(encoded), Some(ask)) => {
                    let encoded = Value::Object(encoded);
                    match ask(&encoded).unwrap_or(encoded) {
                        Value::Object(refined) => Identity::Found(refined),
                        _ => Identity::None,
                    }
                }
                (identity, _) => identity,
            },
        },
    };
    match identity {
        Identity::Unsure => Identity::None,
        identity => identity,
    }
}

/// `resolveRepositoryIdentityFromCacheKey` alone, with upstream's default
/// `refine`, which keeps the identity. Unsure only where the resolution
/// itself is. For tests that compare it with upstream's resolver run alone.
#[doc(hidden)]
pub fn unrefined(tools: &Tools, root: &Root) -> Identity {
    finish(resolve(tools, root))
}

fn finish(resolved: Result<Option<RepositoryIdentity>, Unsure>) -> Identity {
    match resolved {
        Err(Unsure) => Identity::Unsure,
        Ok(None) => Identity::None,
        // A value the schema refuses fails upstream's encoding.
        Ok(Some(identity)) => identity.encode().map_or(Identity::Unsure, Identity::Found),
    }
}

/// `RepositoryIdentity` before encoding, with the fields upstream sets.
#[derive(Debug, Clone, PartialEq)]
struct RepositoryIdentity {
    canonical_key: String,
    remote_name: String,
    remote_url: String,
    web_url: Option<String>,
    root_path: String,
    display_name: Option<String>,
    provider: Option<&'static str>,
    owner: Option<String>,
    name: Option<String>,
    origin: Option<RepositoryOrigin>,
}

#[derive(Debug, Clone, PartialEq)]
struct RepositoryOrigin {
    canonical_key: String,
    remote_url: String,
    display_name: Option<String>,
}

/// `RepositoryIdentityLocator` (`packages/contracts/src/environment.ts`).
const LOCATOR: &[Field] = &[
    required("source", Kind::Literal(&["git-remote"])),
    required("remoteName", TRIMMED),
    required("remoteUrl", TRIMMED),
];

/// `RepositoryOrigin`.
const ORIGIN: &[Field] = &[
    required("canonicalKey", TRIMMED),
    optional("remoteUrl", TRIMMED),
    optional("displayName", TRIMMED),
];

/// `RepositoryIdentity`, whose order the wire keeps.
const IDENTITY: &[Field] = &[
    required("canonicalKey", TRIMMED),
    required("locator", Kind::Struct(LOCATOR)),
    optional("webUrl", TRIMMED),
    optional("rootPath", TRIMMED),
    optional("displayName", TRIMMED),
    optional("provider", Kind::Slug),
    optional("owner", TRIMMED),
    optional("name", TRIMMED),
    optional("origin", Kind::Struct(ORIGIN)),
];

impl RepositoryIdentity {
    fn encode(&self) -> Option<Map<String, Value>> {
        let text = |value: &str| Value::String(value.to_owned());
        let mut object = Map::new();
        let mut put = |key: &str, value: Option<Value>| {
            if let Some(value) = value {
                object.insert(key.to_owned(), value);
            }
        };
        put("canonicalKey", Some(text(&self.canonical_key)));
        let mut locator = Map::new();
        locator.insert("source".to_owned(), text("git-remote"));
        locator.insert("remoteName".to_owned(), text(&self.remote_name));
        locator.insert("remoteUrl".to_owned(), text(&self.remote_url));
        put("locator", Some(Value::Object(locator)));
        put("webUrl", self.web_url.as_deref().map(text));
        put("rootPath", Some(text(&self.root_path)));
        put("displayName", self.display_name.as_deref().map(text));
        put("provider", self.provider.map(text));
        put("owner", self.owner.as_deref().map(text));
        put("name", self.name.as_deref().map(text));
        put(
            "origin",
            self.origin.as_ref().map(|origin| {
                let mut object = Map::new();
                object.insert("canonicalKey".to_owned(), text(&origin.canonical_key));
                object.insert("remoteUrl".to_owned(), text(&origin.remote_url));
                if let Some(display_name) = &origin.display_name {
                    object.insert("displayName".to_owned(), text(display_name));
                }
                Value::Object(object)
            }),
        );
        encode_struct(IDENTITY, &object, Stage::Decode)
    }
}

/// The provider refine `layerRepositoryIdentityResolver` runs, in driver
/// order: GitHub, Cursor Origin, GitLab, GitCafe, TanStack Source, Forgejo,
/// Bitbucket, Azure DevOps.
fn refine(mut identity: RepositoryIdentity) -> Result<RepositoryIdentity, Unsure> {
    match identity.provider {
        // GitHub's refine asks `gh` whether an unknown host is GitHub
        // Enterprise. A provider is unset only when the remote names no host,
        // and then no refine runs.
        Some("unknown") => Err(Unsure),
        // Origin's browser pages live on cursor.com, not on the git host.
        Some("cursor-origin") => {
            if let Some(path) = repository_path_from_remote_url(&identity.remote_url) {
                identity.web_url = Some(format!("{CURSOR_ORIGIN_WEB_BASE_URL}/{path}"));
            }
            Ok(identity)
        }
        // Forgejo's refine asks the signed-in login for the web URL.
        Some("forgejo") if is_forgejo_remote(&identity.remote_url) => Err(Unsure),
        _ => Ok(identity),
    }
}

fn resolve(tools: &Tools, root: &Root) -> Result<Option<RepositoryIdentity>, Unsure> {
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

/// Text whose JavaScript reading this port matches: ASCII, without a
/// punycode label.
fn ported_text(text: &str) -> bool {
    text.is_ascii() && !text.to_ascii_lowercase().contains("xn--")
}

/// Remotes in the order `git remote -v` lists them, as upstream's `Map` keeps them.
type Remotes = Vec<(String, String)>;

fn get<'a>(remotes: &'a [(String, String)], name: &str) -> Option<&'a str> {
    remotes
        .iter()
        .find(|(remote, _)| remote == name)
        .map(|(_, url)| url.as_str())
}

fn set(remotes: &mut Remotes, name: &str, url: String) {
    match remotes.iter_mut().find(|(remote, _)| remote == name) {
        Some(entry) => entry.1 = url,
        None => remotes.push((name.to_owned(), url)),
    }
}

/// `isLocalRemoteUrl`: local paths such as GitButler's `gb-local=.` would
/// give unrelated repositories the same identity.
fn is_local_remote_url(url: &str) -> bool {
    if pattern!(r"(?i)^file:").is_match(url) {
        return true;
    }
    if pattern!(r"(?i)^[a-z][a-z0-9+.-]*://").is_match(url) {
        return false;
    }
    if pattern!(r"(?i)^[a-z]:[\\/]").is_match(url) {
        return true;
    }
    // Git treats `host:path` as SCP-style only when the colon precedes any slash.
    match url.find(':') {
        None => true,
        Some(colon) => url.find(['\\', '/']).is_some_and(|slash| slash < colon),
    }
}

/// Parse each remote's first configured URL from `git config --get-regexp`.
pub fn parse_configured_remote_urls(config: &str) -> Vec<(String, String)> {
    let mut urls = Remotes::new();
    for line in config.split('\n') {
        let Some(captures) = pattern!(r"^remote\.([^{ws}]+)\.url ({dot}+)$").captures(line) else {
            continue;
        };
        let (name, url) = (&captures[1], &captures[2]);
        if get(&urls, name).is_none() {
            urls.push((name.to_owned(), url.to_owned()));
        }
    }
    urls
}

/// Parse the fetch remotes from `git remote -v`, without embedded credentials.
pub fn parse_remote_fetch_urls(
    stdout: &str,
    configured: &[(String, String)],
) -> Vec<(String, String)> {
    let mut remotes = Remotes::new();
    for line in stdout.split('\n') {
        // `split(/\r?\n/)`.
        let line = line.strip_suffix('\r').unwrap_or(line);
        // Partial clones append the promisor filter, e.g. `(fetch) [blob:none]`.
        let Some(captures) =
            pattern!(r"^([^{ws}]+)\t({dot}+) \((fetch|push)\)(?:[{ws}]+\[[^\]]+\])?$")
                .captures(line)
        else {
            continue;
        };
        let (name, fetch_url, direction) = (&captures[1], &captures[2], &captures[3]);
        let remote_url = match get(configured, name) {
            Some(url) if recognize_remote(url).unwrap_or("unknown") != "unknown" => url,
            _ => fetch_url,
        };
        if direction != "fetch"
            || name.is_empty()
            || remote_url.is_empty()
            || is_local_remote_url(remote_url)
        {
            continue;
        }
        // The identity names the remote, not the login used to reach it.
        set(
            &mut remotes,
            name,
            without_remote_url_credentials(remote_url),
        );
    }
    remotes
}

/// `pickMarkedRemote`: the remote `gh repo set-default` marked, with `base`
/// or with OWNER/REPO when that names a repository a remote fetches.
pub fn pick_marked_remote(
    remotes: &[(String, String)],
    resolved: &str,
) -> Option<(String, String)> {
    let marks: Vec<(&str, &str, &str)> = resolved
        .split('\n')
        .filter_map(|line| {
            let captures = pattern!(r"^remote\.({dot}+)\.gh-resolved[{ws}]+([^{ws}]+)$")
                .captures(js_trim(line))?;
            let (name, value) = (captures.get(1)?.as_str(), captures.get(2)?.as_str());
            let url = get(remotes, name).filter(|url| !url.is_empty())?;
            (!name.is_empty() && !value.is_empty()).then_some((name, url, value))
        })
        .collect();
    // gh's choice is ambiguous with several marks.
    let [(name, url, value)] = marks[..] else {
        return None;
    };
    if value == "base" {
        return Some((name.to_owned(), url.to_owned()));
    }
    // Hosts compare with HTTP ports kept; two hosts without one compare equal.
    let host = parse_git_remote_host(url).map(|remote| remote.host);
    let marked_path = value.to_lowercase();
    remotes
        .iter()
        .find(|(_, url)| {
            parse_git_remote_host(url).map(|remote| remote.host) == host
                && normalize_git_remote_url(url)
                    .split('/')
                    .skip(1)
                    .collect::<Vec<_>>()
                    .join("/")
                    == marked_path
        })
        .filter(|(name, url)| !name.is_empty() && !url.is_empty())
        .cloned()
}

/// `pickPrimaryRemote`: the marked remote, else `upstream`, else `origin`,
/// else the first name in `localeCompare` order.
fn pick_primary_remote(
    remotes: &Remotes,
    resolved: &str,
) -> Result<Option<(String, String)>, Unsure> {
    if let Some(marked) = pick_marked_remote(remotes, resolved) {
        return Ok(Some(marked));
    }
    for preferred in ["upstream", "origin"] {
        if let Some(url) = get(remotes, preferred).filter(|url| !url.is_empty()) {
            return Ok(Some((preferred.to_owned(), url.to_owned())));
        }
    }
    // ICU ignores control characters, which `SortKey` does not port.
    let printable = |name: &str| name.chars().all(|c| ('!'..='~').contains(&c));
    if remotes.len() > 1 && !remotes.iter().all(|(name, _)| printable(name)) {
        return Err(Unsure);
    }
    Ok(remotes
        .iter()
        .min_by(|(left, _), (right, _)| SortKey::new(left, false).cmp(&SortKey::new(right, false)))
        .filter(|(name, url)| !name.is_empty() && !url.is_empty())
        .cloned())
}

/// `sshResolvedRemoteUrl`: an SSH remote keyed by the host its ssh config
/// alias (`Host github.com-personal`) points at. A dotted host may be a
/// forge whose SSH endpoint has another name, so only a public forge
/// replaces it. `ssh -G` prints the configuration and opens no connection.
fn ssh_resolved_remote_url(
    tools: &Tools,
    inherited: &[(OsString, OsString)],
    remote_url: &str,
) -> String {
    let unchanged = || remote_url.to_owned();
    if !is_ssh_remote_url(remote_url) {
        return unchanged();
    }
    // A leading `-` on the user or host would be read by ssh as an option.
    let Some(captures) =
        pattern!(r"(?s)^((?:ssh://)?)((?:[^-@/:][^@/:]*@)?)([A-Za-z0-9][A-Za-z0-9._-]*)([:/].*)$")
            .captures(js_trim(remote_url))
    else {
        return unchanged();
    };
    let (scheme, user, host, rest) = (&captures[1], &captures[2], &captures[3], &captures[4]);
    if is_public_host(host) {
        return unchanged();
    }
    let target = format!("{user}{host}");
    let args = [OsStr::new("-G"), OsStr::new(&target)];
    // ssh inherits the server's environment as it is.
    let Some(ran) = run::run(&tools.ssh, &args, inherited, run::SSH) else {
        return unchanged();
    };
    if ran.code != Some(0) {
        return unchanged();
    }
    let Some(hostname) = ran
        .stdout
        .split('\n')
        .find_map(|line| line.strip_prefix("hostname "))
        .map(|hostname| js_trim(hostname).to_lowercase())
    else {
        return unchanged();
    };
    if !pattern!(r"^[a-z0-9][a-z0-9.-]*$").is_match(&hostname)
        || pattern!(r"^[0-9.]+$").is_match(&hostname)
        || hostname == host.to_lowercase()
        || (host.contains('.') && !is_public_host(&hostname))
    {
        return unchanged();
    }
    format!("{scheme}{user}{hostname}{rest}")
}

/// `repositoryPathOf`: the path as the remote writes it when it is the
/// key's, keeping a `.git` a host names repositories with literally.
fn repository_path_of(canonical_key: &str, remote_url: &str) -> String {
    let canonical_path = canonical_key
        .split('/')
        .skip(1)
        .collect::<Vec<_>>()
        .join("/");
    let Some(display_path) = repository_path_from_remote_url(remote_url) else {
        return canonical_path;
    };
    let canonical = canonical_repository_path(&canonical_path);
    [display_path.clone(), format!("{display_path}.git")]
        .into_iter()
        .find(|path| canonical_repository_path(path) == canonical)
        .unwrap_or(canonical_path)
}

struct Input {
    remote_name: String,
    remote_url: String,
    key_url: String,
    origin_url: Option<String>,
    origin_key_url: String,
    root_path: String,
}

/// `buildRepositoryOrigin`: the fork `origin` names, when it is another repository.
fn build_repository_origin(input: &Input, canonical_key: &str) -> Option<RepositoryOrigin> {
    let origin_url = input.origin_url.as_ref().filter(|url| !url.is_empty())?;
    let origin_key = repository_key_from_remote(&input.origin_key_url);
    if origin_key == canonical_key {
        return None;
    }
    let display_name = repository_path_of(&origin_key, origin_url);
    Some(RepositoryOrigin {
        canonical_key: origin_key,
        remote_url: origin_url.clone(),
        display_name: (!display_name.is_empty()).then_some(display_name),
    })
}

/// `buildRepositoryIdentity`.
fn build_repository_identity(input: Input) -> RepositoryIdentity {
    let canonical_key = repository_key_from_remote(&input.key_url);
    let provider = recognize_remote(&input.remote_url);
    let repository_path = repository_path_of(&canonical_key, &input.remote_url);
    let segments: Vec<&str> = repository_path
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    let owner = segments.first().map(|owner| (*owner).to_owned());
    let name = segments.last().map(|name| (*name).to_owned());
    let origin = build_repository_origin(&input, &canonical_key);
    RepositoryIdentity {
        canonical_key,
        remote_name: input.remote_name,
        remote_url: input.remote_url,
        web_url: None,
        root_path: input.root_path,
        display_name: (!repository_path.is_empty()).then_some(repository_path),
        provider,
        owner,
        name,
        origin,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remotes(pairs: &[(&str, &str)]) -> Remotes {
        pairs
            .iter()
            .map(|(name, url)| ((*name).to_owned(), (*url).to_owned()))
            .collect()
    }

    fn picked(remotes: &Remotes, resolved: &str) -> Option<String> {
        pick_primary_remote(remotes, resolved)
            .expect("names upstream orders")
            .map(|(name, _)| name)
    }

    #[test]
    fn fetch_urls_skip_local_remotes_and_drop_logins() {
        let stdout = "gb-local\t. (fetch)\n\
                      gb-local\t. (push)\n\
                      origin\thttps://me:secret@github.com/o/r.git?x=1 (fetch) [blob:none]\r\n\
                      origin\thttps://me:secret@github.com/o/r.git?x=1 (push)\n\
                      drive\tc:/repos/x (fetch)\n\
                      odd\turl with spaces (fetch)\n\
                      pushonly\tgit@github.com:p/q.git (push)\n";
        assert_eq!(
            parse_remote_fetch_urls(stdout, &Remotes::new()),
            remotes(&[("origin", "https://github.com/o/r.git")])
        );
    }

    #[test]
    fn a_configured_forge_url_wins_over_its_insteadof_rewrite() {
        let config = "remote.origin.url https://github.com/o/r.git\n\
                      remote.origin.url https://github.com/second/r.git\n\
                      remote.short.url gh:o/r\n";
        let stdout = "origin\thttps://proxy.example/o/r.git (fetch)\n\
                      short\thttps://github.com/o/r (fetch)\n";
        assert_eq!(
            parse_remote_fetch_urls(stdout, &parse_configured_remote_urls(config)),
            remotes(&[
                ("origin", "https://github.com/o/r.git"),
                ("short", "https://github.com/o/r"),
            ])
        );
    }

    #[test]
    fn local_remote_urls_are_paths_drives_and_file_urls() {
        for url in [
            ".",
            "../other",
            "file:///srv/x",
            "FILE:x",
            "c:/x",
            "C:\\x",
            "dir/a:b",
        ] {
            assert!(is_local_remote_url(url), "{url}");
        }
        for url in [
            "git@h:o/r",
            "h:o/r",
            "https://h/o",
            "git+ssh://h/o",
            "gh:o/r",
        ] {
            assert!(!is_local_remote_url(url), "{url}");
        }
    }

    #[test]
    fn primary_remote_follows_marks_then_names() {
        let fork = remotes(&[
            ("origin", "git@github.com:me/r.git"),
            ("parent", "https://github.com/Owner/R.git"),
            ("upstream", "https://gitlab.com/owner/r.git"),
        ]);
        assert_eq!(picked(&fork, "").as_deref(), Some("upstream"));
        assert_eq!(
            picked(&fork, "remote.origin.gh-resolved base\n").as_deref(),
            Some("origin")
        );
        // OWNER/REPO points at the remote that fetches it, on the marked remote's host.
        assert_eq!(
            picked(&fork, "remote.origin.gh-resolved owner/R\n").as_deref(),
            Some("parent")
        );
        // On another host, or fetched by no remote, the mark is ignored.
        assert_eq!(
            picked(&fork, "remote.upstream.gh-resolved owner/R\n").as_deref(),
            Some("upstream")
        );
        // Several marks are ambiguous; a mark on no remote is no mark.
        let two = "remote.origin.gh-resolved base\nremote.parent.gh-resolved base\n";
        assert_eq!(picked(&fork, two).as_deref(), Some("upstream"));
        let gone = "remote.gone.gh-resolved base\nremote.origin.gh-resolved base\n";
        assert_eq!(picked(&fork, gone).as_deref(), Some("origin"));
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
        assert!(picked(&Remotes::new(), "").is_none());
        let control = remotes(&[("a\u{1}", "https://h/a/b"), ("b", "https://h/a/b")]);
        assert!(pick_primary_remote(&control, "").is_err());
    }

    fn sample(provider: &'static str, remote_url: &str) -> RepositoryIdentity {
        RepositoryIdentity {
            canonical_key: "h/o/r".to_owned(),
            remote_name: "origin".to_owned(),
            remote_url: remote_url.to_owned(),
            web_url: None,
            root_path: "/repo".to_owned(),
            display_name: None,
            provider: Some(provider),
            owner: None,
            name: None,
            origin: None,
        }
    }

    #[test]
    fn only_refines_that_read_nothing_else_are_answered() {
        assert!(refine(sample("unknown", "https://git.example.com/o/r")).is_err());
        assert!(refine(sample("forgejo", "https://codeberg.org/o/r.git")).is_err());
        assert!(refine(sample("forgejo", "git@codeberg.org:o/r.git")).is_err());
        // `parseForgejoRemote` reads neither a `git:` URL, so Forgejo's refine keeps it.
        let git_scheme = sample("forgejo", "git://codeberg.org/o/r.git");
        assert_eq!(refine(git_scheme.clone()).ok(), Some(git_scheme));
        let github = sample("github", "https://github.com/o/r");
        assert_eq!(refine(github.clone()).ok(), Some(github));
        let origin = refine(sample(
            "cursor-origin",
            "git@origin.cursor.com:acme/app.git",
        ))
        .unwrap();
        assert_eq!(
            origin.web_url.as_deref(),
            Some("https://cursor.com/codebase/acme/app")
        );
    }

    #[test]
    fn a_blank_value_fails_encoding() {
        let mut identity = sample("github", "https://github.com/o/r");
        identity.display_name = Some(" Owner/Repo ".to_owned());
        let encoded = identity.encode().unwrap();
        assert_eq!(encoded["displayName"], "Owner/Repo");
        identity.remote_name = " ".to_owned();
        assert_eq!(identity.encode(), None);
    }

    #[test]
    fn node_join_normalizes_lexically() {
        assert_eq!(node_join("/a/b", "HEAD"), "/a/b/HEAD");
        assert_eq!(node_join("/a/b/", ".git"), "/a/b/.git");
        assert_eq!(node_join("/a/link/..", "HEAD"), "/a/HEAD");
        assert_eq!(node_join("/..", "HEAD"), "/HEAD");
        assert_eq!(node_join("../x/./y", "HEAD"), "../x/y/HEAD");
        assert_eq!(node_join("", "HEAD"), "HEAD");
    }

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
