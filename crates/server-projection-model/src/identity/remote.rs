//! What upstream's shared packages make of a git remote, as far as the
//! repository identity reads it: the host it names, the forge that host is,
//! the repository key and the path the forge shows.
//!
//! Each function names the upstream function it ports. Callers pass ASCII
//! remotes only (`tern-server-projection`'s `identity::resolve` says Unsure
//! otherwise), so JavaScript's `toLowerCase` and case-insensitive matching
//! are ASCII's. JavaScript's `\s` and `.` still differ from Rust's on ASCII
//! line terminators, so patterns spell them out with `{ws}` and `{dot}`.
//! Rust's `regex` reports the same match a backtracking engine would
//! (leftmost-first), so greedy and lazy groups capture what they capture in
//! JavaScript. It has no lookahead: where upstream uses `(?!:)`, the code
//! checks the next character instead. URLs are parsed by the `url` crate,
//! which implements the WHATWG URL standard `new URL` follows.

use regex::Regex;
use url::Url;

use super::pattern;
use tern_server_wire::schema::js_trim;

/// Origin's browser pages, which `refineRepositoryIdentity` points a
/// project's `webUrl` below (`source-control-cursor-origin/src/shared/definition.ts`).
pub const CURSOR_ORIGIN_WEB_BASE_URL: &str = "https://cursor.com/codebase";

/// Every forge's `publicHost`, in the registry's order
/// (`source-control-definitions/src/registry.ts`); Azure DevOps has none.
const PUBLIC_HOSTS: &[&str] = &[
    "github.com",
    "origin.cursor.com",
    "gitlab.com",
    "git.cafe",
    "source.tanstack.com",
    "codeberg.org",
    "bitbucket.org",
];

/// `findByPublicHost` (`source-control-core/src/shared/definition.ts`).
pub fn is_public_host(host: &str) -> bool {
    PUBLIC_HOSTS.contains(&host.to_lowercase().as_str())
}

/// A remote's host as `parseGitRemoteHost` reads it.
#[derive(Debug, PartialEq, Eq)]
pub struct RemoteHost {
    /// Lower case; keeps the port of a URL remote, except an `ssh:` one.
    pub host: String,
    /// `host` without its port.
    pub hostname: String,
}

/// `URL.prototype.hostname`.
fn hostname_of(url: &Url) -> &str {
    url.host_str().unwrap_or("")
}

/// `URL.prototype.host`: the hostname, and the port unless it is the
/// scheme's default, which `Url::port` leaves out the same way.
fn host_of(url: &Url) -> String {
    match url.port() {
        Some(port) => format!("{}:{port}", hostname_of(url)),
        None => hostname_of(url).to_owned(),
    }
}

/// `hasBracketedHost` (`source-control-core/src/shared/definition.ts`).
fn has_bracketed_host(text: &str) -> bool {
    let host_start = text.find("@[").map_or(0, |at| at + 1);
    text[host_start..].starts_with('[')
        && text
            .get(host_start + 1..)
            .is_some_and(|rest| rest.contains(']'))
}

/// `scpRemoteHost` (`source-control-core/src/shared/definition.ts`).
fn scp_remote_host(remote: &str) -> Option<&str> {
    let colon = remote.find(':')?;
    if remote.contains("://") {
        return None;
    }
    if remote.find('/').is_some_and(|slash| slash < colon) {
        return None;
    }
    let user_host = &remote[..colon];
    if has_bracketed_host(remote) || has_bracketed_host(user_host) {
        return None;
    }
    if user_host.starts_with('-') || remote[colon + 1..].starts_with('-') {
        return None;
    }
    let host = match user_host.rfind('@') {
        Some(at) if at > 0 => &user_host[at + 1..],
        _ => "",
    };
    (!js_trim(host).is_empty()).then_some(host)
}

/// `userlessScpRemoteHost` (`shared/src/sourceControl.ts`).
pub fn userless_scp_remote_host(remote: &str) -> Option<&str> {
    let trimmed = js_trim(remote);
    let captures = pattern!(r"(?s)^([^@:/\\{ws}]{2,}):(.*)$").captures(trimmed)?;
    let rest = captures.get(2)?.as_str();
    // Upstream's `(?!:)`: `::` names a remote helper.
    if rest.starts_with(':') {
        return None;
    }
    pattern!(r"^/?(?:[^/{ws}]| )+(?:/+(?:[^/{ws}]| )+)*/*$")
        .is_match(rest)
        .then(|| captures.get(1).map(|host| host.as_str()))
        .flatten()
}

/// `isSshRemoteUrl` (`shared/src/sourceControl.ts`).
pub fn is_ssh_remote_url(remote: &str) -> bool {
    let trimmed = js_trim(remote);
    pattern!(r"^[^-@/\\:{ws}][^/\\:{ws}]*@[^@:/]+:").is_match(trimmed)
        || trimmed.to_lowercase().starts_with("ssh://")
        || userless_scp_remote_host(trimmed).is_some()
}

/// `parseGitRemoteHost` (`source-control-core/src/shared/definition.ts`).
pub fn parse_git_remote_host(remote: &str) -> Option<RemoteHost> {
    let trimmed = js_trim(remote);
    if trimmed.is_empty() {
        return None;
    }
    let host = match scp_remote_host(trimmed).or_else(|| userless_scp_remote_host(trimmed)) {
        Some(host) => host.to_lowercase(),
        None => {
            let url = Url::parse(trimmed).ok()?;
            let host = if url.scheme() == "ssh" {
                hostname_of(&url).to_owned()
            } else {
                host_of(&url)
            };
            host.to_lowercase()
        }
    };
    if host.is_empty() {
        return None;
    }
    let hostname = match Url::parse(&format!("https://{host}")) {
        Ok(url) => hostname_of(&url).to_lowercase(),
        Err(_) => pattern!(r":[0-9]+$").replace(&host, "").to_lowercase(),
    };
    Some(RemoteHost { host, hostname })
}

/// The forge a remote is on, as the registry's `recognizeRemote` names it:
/// the first definition in recognition order that claims the host, else
/// `unknown`, or `None` for a remote that names no host. Only the kind
/// reaches the identity, so the names and base URLs are left out.
pub fn recognize_remote(remote: &str) -> Option<&'static str> {
    let RemoteHost { hostname, .. } = parse_git_remote_host(remote)?;
    let hostname = hostname.as_str();
    let has_label = |label: &str| hostname.split('.').any(|part| part == label);
    // `recognizeRemotesIn`: GitCafe, TanStack Source, Cursor Origin, Forgejo,
    // GitHub, GitLab, Azure DevOps, Bitbucket.
    let kind = if hostname == "git.cafe" || hostname == "staging.git.cafe" {
        "gitcafe"
    } else if hostname == "source.tanstack.com" {
        "tanstack-source"
    } else if hostname == "origin.cursor.com" {
        "cursor-origin"
    } else if hostname == "codeberg.org" || has_label("forgejo") || has_label("gitea") {
        "forgejo"
    } else if hostname == "github.com" || hostname.ends_with(".ghe.com") || has_label("github") {
        "github"
    } else if hostname == "altssh.gitlab.com" || hostname == "gitlab.com" || has_label("gitlab") {
        "gitlab"
    } else if is_azure_hostname(hostname) {
        "azure-devops"
    } else if hostname == "bitbucket.org"
        || hostname.ends_with(".bitbucket.org")
        || has_label("bitbucket")
    {
        "bitbucket"
    } else {
        "unknown"
    };
    Some(kind)
}

/// `isAzureHostname` (`source-control-azure-devops/src/shared/definition.ts`).
fn is_azure_hostname(hostname: &str) -> bool {
    hostname == "dev.azure.com"
        || hostname.ends_with(".dev.azure.com")
        || hostname.ends_with(".visualstudio.com")
}

/// `/\.git$/i`.
fn strip_git_suffix(path: &str) -> &str {
    match path.len().checked_sub(4).and_then(|at| path.get(at..)) {
        Some(suffix) if suffix.eq_ignore_ascii_case(".git") => &path[..path.len() - 4],
        _ => path,
    }
}

/// `/\.git$/u`, which only the lower case spelling matches.
fn strip_lower_git_suffix(path: &str) -> &str {
    path.strip_suffix(".git").unwrap_or(path)
}

/// `/\/+$/`.
fn trim_trailing_slashes(text: &str) -> &str {
    text.trim_end_matches('/')
}

/// `decodeURIComponent`, or `None` where it throws: a `%` without two hex
/// digits after it, or escapes that are not UTF-8.
pub fn decode_uri_component(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'%' {
            out.push(bytes[index]);
            index += 1;
            continue;
        }
        let byte = |at: usize| -> Option<u8> {
            let hex = text.get(at + 1..at + 3)?;
            if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            u8::from_str_radix(hex, 16).ok()
        };
        let first = byte(index)?;
        index += 3;
        let length = match first {
            0x00..=0x7F => 1,
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF7 => 4,
            _ => return None,
        };
        let mut sequence = vec![first];
        for _ in 1..length {
            if bytes.get(index) != Some(&b'%') {
                return None;
            }
            let next = byte(index)?;
            if next & 0xC0 != 0x80 {
                return None;
            }
            sequence.push(next);
            index += 3;
        }
        // Overlong forms, surrogates and code points past U+10FFFF throw too.
        std::str::from_utf8(&sequence).ok()?;
        out.extend_from_slice(&sequence);
    }
    String::from_utf8(out).ok()
}

/// `encodeURIComponent`: everything but `A-Z a-z 0-9 - _ . ! ~ * ' ( )` as
/// UTF-8 escapes in upper case hex.
pub fn encode_uri_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `canonicalPathSegment` (`shared/src/git.ts`).
fn canonical_path_segment(segment: &str) -> String {
    match decode_uri_component(segment) {
        Some(decoded) => encode_uri_component(&decoded.to_lowercase()).to_lowercase(),
        None => segment.to_lowercase(),
    }
}

/// `canonicalRepositoryPath` (`shared/src/git.ts`).
pub fn canonical_repository_path(path: &str) -> String {
    path.split('/')
        .map(canonical_path_segment)
        .collect::<Vec<_>>()
        .join("/")
}

/// A remote's host and repository path, as `parseGitRemoteRepository`
/// (`shared/src/git.ts`) gives them.
#[derive(Debug, PartialEq, Eq)]
pub struct RemoteRepository {
    pub host: String,
    pub path: String,
}

/// `parseGitRemoteRepository` (`shared/src/git.ts`).
pub fn parse_git_remote_repository(value: &str, keep_git_suffix: bool) -> Option<RemoteRepository> {
    let drop_suffix = |path: &str| -> String {
        if keep_git_suffix {
            path.to_owned()
        } else {
            strip_git_suffix(path).to_owned()
        }
    };
    let normalized = trim_trailing_slashes(js_trim(value)).to_lowercase();

    if pattern!(r"(?i)^(?:ssh|https?|git)://").is_match(&normalized) {
        // A URL `new URL` refuses ends the parse: the SCP form is not tried.
        let url = Url::parse(&js_trim(value).to_lowercase()).ok()?;
        let path = canonical_repository_path(trim_trailing_slashes(url.path()));
        let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        let hostname = hostname_of(&url);
        if !hostname.is_empty() && segments.len() > 1 {
            return Some(RemoteRepository {
                host: hostname.to_owned(),
                path: trim_trailing_slashes(&drop_suffix(&segments.join("/"))).to_owned(),
            });
        }
    }

    // A userless one-letter prefix is a Windows drive, not an SCP host.
    if pattern!(r"(?i)^[a-z]:").is_match(&normalized) {
        return None;
    }
    let captures = pattern!(
        r"(?i)^(?:[^-@/\\:{ws}][^/\\:{ws}]*@)?(\[[0-9a-f:.]+\]|[^@:/\\{ws}\[\]]+):/?((?:[^/{ws}]| )+(?:/+(?:[^/{ws}]| )+)+)$"
    )
    .captures(&normalized)?;
    let host = captures.get(1)?.as_str();
    let scp_path = captures.get(2)?.as_str();
    if host.is_empty() || scp_path.is_empty() {
        return None;
    }
    let collapsed = pattern!(r"/+").replace_all(scp_path, "/");
    let path =
        trim_trailing_slashes(&drop_suffix(&canonical_repository_path(&collapsed))).to_owned();
    if !host.starts_with('[') {
        return Some(RemoteRepository {
            host: host.to_owned(),
            path,
        });
    }
    // Spell an IPv6 host as the URL branch does.
    let url = Url::parse(&format!("ssh://{host}")).ok()?;
    Some(RemoteRepository {
        host: hostname_of(&url).to_owned(),
        path,
    })
}

/// `normalizeGitRemoteUrl` (`shared/src/git.ts`).
pub fn normalize_git_remote_url(value: &str) -> String {
    if let Some(repository) = parse_git_remote_repository(value, false) {
        return format!("{}/{}", repository.host, repository.path);
    }
    let lower_case_remote =
        |value: &str| strip_git_suffix(trim_trailing_slashes(js_trim(value))).to_lowercase();
    let remote = lower_case_remote(value);
    let Some(url) = pattern!(r"^([a-z][a-z0-9+.-]*)://(?:([^/?#]*)@)?([^?#]*)").captures(&remote)
    else {
        return remote;
    };
    let scheme = url.get(1).map_or("", |m| m.as_str());
    let userinfo = url.get(2).map_or("", |m| m.as_str());
    let rest = url.get(3).map_or("", |m| m.as_str());
    let user = userinfo.split(':').next().unwrap_or("");
    let login = if scheme == "ssh" && !user.is_empty() {
        format!("{user}@")
    } else {
        String::new()
    };
    lower_case_remote(&format!("{scheme}://{login}{rest}"))
}

/// The registry's `repositoryKeyFromRemote`: `normalizeGitRemoteUrl`, unless
/// a forge spells the key its own way. Asked in the registry's order, where
/// only GitLab, TanStack Source, Bitbucket and Azure DevOps spell one.
pub fn repository_key_from_remote(remote: &str) -> String {
    let key = normalize_git_remote_url(remote);
    let Some(written) = parse_git_remote_repository(remote, true) else {
        return key;
    };
    let written = format!("{}/{}", written.host, written.path);
    gitlab_repository_key(&written)
        .or_else(|| tanstack_repository_key(&written))
        .or_else(|| bitbucket_repository_key(&written))
        .or_else(|| azure_repository_key(&written))
        .unwrap_or(key)
}

/// `source-control-gitlab/src/shared/definition.ts`.
fn gitlab_repository_key(key: &str) -> Option<String> {
    let repository = pattern!(r"^altssh\.gitlab\.com/({dot}+)$")
        .captures(key)?
        .get(1)?;
    let key = format!("gitlab.com/{}", repository.as_str());
    Some(strip_lower_git_suffix(&key).to_owned())
}

/// `source-control-tanstack-source/src/shared/definition.ts`.
fn tanstack_repository_key(key: &str) -> Option<String> {
    let repository = pattern!(r"^source\.tanstack\.com/(?:@|%40)([^/@%]+/[^/]+)$")
        .captures(key)?
        .get(1)?;
    Some(format!(
        "source.tanstack.com/{}",
        strip_lower_git_suffix(repository.as_str())
    ))
}

/// `source-control-bitbucket/src/shared/definition.ts`.
fn bitbucket_repository_key(key: &str) -> Option<String> {
    let repository = pattern!(r"^(?:alt)?ssh\.bitbucket\.org/([^/]+/[^/]+)$")
        .captures(key)?
        .get(1)?;
    let key = format!("bitbucket.org/{}", repository.as_str());
    Some(strip_lower_git_suffix(&key).to_owned())
}

/// `source-control-azure-devops/src/shared/definition.ts`.
fn azure_repository_key(key: &str) -> Option<String> {
    let Some(captures) =
        pattern!(r"^(ssh\.dev\.azure\.com|vs-ssh\.visualstudio\.com)/v3/([^/]+)/([^/]+)/([^/]+)$")
            .captures(key)
    else {
        // Azure takes a name as written, so its keys keep the `.git` other hosts drop.
        let host = key.split('/').next().unwrap_or("");
        return is_azure_hostname(host).then(|| key.to_owned());
    };
    let (organization, project, repository) = (&captures[2], &captures[3], &captures[4]);
    Some(if &captures[1] == "ssh.dev.azure.com" {
        format!("dev.azure.com/{organization}/{project}/_git/{repository}")
    } else {
        format!("{organization}.visualstudio.com/{project}/_git/{repository}")
    })
}

/// `repositoryPathFromRemoteUrl`
/// (`source-control-core/src/server/SourceControlProvider.ts`): the
/// repository's path as the remote writes it, without `.git`.
pub fn repository_path_from_remote_url(remote: &str) -> Option<String> {
    let remote = js_trim(remote);
    let trimmed = if pattern!(r"(?i)^(?:ssh|https?|git)://").is_match(remote) {
        remote.split(['?', '#']).next().unwrap_or("")
    } else {
        remote
    };
    if trimmed.is_empty() {
        return None;
    }
    // Upstream's one pattern has three alternatives, tried in order; each is
    // a pattern of its own here. The second is upstream's
    // `[^@:/\\\s]{2,}:(?!:)\/?`, whose host runs to the first colon.
    const PATH: &str = r"((?:[^/{ws}]+/)+[^/{ws}]+?)(?:\.git)?/?$";
    let alternatives: [&Regex; 3] = [
        pattern!(&format!(r"(?i)^[^@/:{{ws}}]+@[^:/{{ws}}]+:/?{PATH}")),
        pattern!(&format!(r"(?i)^[^@:/\\{{ws}}]{{2,}}:/?{PATH}")),
        pattern!(&format!(r"(?i)^(?:ssh|https?|git)://[^/]+/{PATH}")),
    ];
    let after_first_colon = trimmed.split_once(':').map_or("", |(_, rest)| rest);
    let path = alternatives
        .iter()
        .enumerate()
        .filter(|(index, _)| *index != 1 || !after_first_colon.starts_with(':'))
        .find_map(|(_, pattern)| pattern.captures(trimmed))
        .and_then(|captures| {
            captures
                .get(1)
                .map(|path| js_trim(path.as_str()).to_owned())
        })?;
    (!path.is_empty()).then_some(path)
}

/// `withoutRemoteUrlCredentials` (`shared/src/cloneUrl.ts`): an HTTP remote
/// without its userinfo and query.
pub fn without_remote_url_credentials(url: &str) -> String {
    if !pattern!(r"(?i)^https?://").is_match(url) {
        return url.to_owned();
    }
    let without_login = pattern!(r"(?i)^(https?://)[^/?#]*@").replacen(url, 1, "${1}");
    pattern!(r"\?[^#]*")
        .replacen(&without_login, 1, "")
        .into_owned()
}

/// Whether `parseForgejoRemote` (`source-control-forgejo/src/server/ForgejoCli.ts`)
/// reads the remote, which is when Forgejo's refine runs.
pub fn is_forgejo_remote(value: &str) -> bool {
    if pattern!(r"(?i)^(?:https?|ssh)://").is_match(value) {
        return Url::parse(value).is_ok();
    }
    pattern!(r"^(?:[^@/]+@)?([^:/]+):([^/]{dot}*)$").is_match(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_are_read_from_urls_and_scp_paths() {
        let host = |remote: &str| parse_git_remote_host(remote).map(|r| (r.host, r.hostname));
        let pair = |host: &str, hostname: &str| Some((host.to_owned(), hostname.to_owned()));
        assert_eq!(
            host("git@GitHub.com:o/r.git"),
            pair("github.com", "github.com")
        );
        assert_eq!(host("github.com:o/r.git"), pair("github.com", "github.com"));
        // HTTP keeps the port, SSH drops it.
        assert_eq!(
            host("https://git.example.com:8443/o/r"),
            pair("git.example.com:8443", "git.example.com")
        );
        assert_eq!(
            host("ssh://git@example.com:2222/o/r"),
            pair("example.com", "example.com")
        );
        // The default port is no port at all.
        assert_eq!(
            host("https://example.com:443/o/r"),
            pair("example.com", "example.com")
        );
        assert_eq!(host("ssh://git@[::1]/o/r"), pair("[::1]", "[::1]"));
        // A local path, a remote helper and a Windows drive name no host.
        assert_eq!(host("../other"), None);
        assert_eq!(host("file:///srv/repo.git"), None);
        assert_eq!(host("gb::local"), None);
        assert_eq!(host("   "), None);
    }

    #[test]
    fn forges_are_recognized_in_upstreams_order() {
        let cases = [
            ("https://github.com/o/r", Some("github")),
            ("git@acme.ghe.com:o/r", Some("github")),
            ("git@github.com-personal:o/r", Some("github")),
            ("https://gitlab.corp.example/g/r", Some("gitlab")),
            ("https://codeberg.org/o/r", Some("forgejo")),
            // Forgejo claims a host before GitHub does.
            ("https://gitea.github.example/o/r", Some("forgejo")),
            ("https://git.cafe/o/r", Some("gitcafe")),
            ("https://source.tanstack.com/@o/r", Some("tanstack-source")),
            ("https://origin.cursor.com/o/r", Some("cursor-origin")),
            ("git@ssh.dev.azure.com:v3/o/p/r", Some("azure-devops")),
            (
                "https://acme.visualstudio.com/p/_git/r",
                Some("azure-devops"),
            ),
            ("git@altssh.bitbucket.org:o/r", Some("bitbucket")),
            ("https://git.example.com/o/r", Some("unknown")),
            ("../other", None),
        ];
        for (remote, kind) in cases {
            assert_eq!(recognize_remote(remote), kind, "{remote}");
        }
    }

    #[test]
    fn keys_follow_each_forges_spelling() {
        let cases = [
            (
                "https://github.com/T3Tools/t3code.git",
                "github.com/t3tools/t3code",
            ),
            (
                "git@github.com:T3Tools/t3code.git/",
                "github.com/t3tools/t3code",
            ),
            (
                "ssh://git@altssh.gitlab.com:443/g/s/p.git",
                "gitlab.com/g/s/p",
            ),
            (
                "ssh://git@altssh.bitbucket.org:443/t/r.git",
                "bitbucket.org/t/r",
            ),
            (
                "https://source.tanstack.com/@tanstack/router.git",
                "source.tanstack.com/tanstack/router",
            ),
            // Azure keeps a literal `.git` and maps the SSH spelling to the web's.
            (
                "https://dev.azure.com/A/P/_git/T.git",
                "dev.azure.com/a/p/_git/t.git",
            ),
            ("git@ssh.dev.azure.com:v3/A/P/T", "dev.azure.com/a/p/_git/t"),
            (
                "a@vs-ssh.visualstudio.com:v3/a/P/T",
                "a.visualstudio.com/p/_git/t",
            ),
            ("https://github.com/o/A%20(B).git", "github.com/o/a%20(b)"),
            ("https://github.com/o/%C3%84", "github.com/o/%c3%a4"),
            // A path it cannot parse keeps only what names the repository.
            ("ssh://me@host.example/", "ssh://me@host.example"),
            ("https://me:secret@host.example?x", "https://host.example"),
        ];
        for (remote, key) in cases {
            assert_eq!(repository_key_from_remote(remote), key, "{remote}");
        }
    }

    #[test]
    fn display_paths_drop_git_and_the_query() {
        let path = repository_path_from_remote_url;
        assert_eq!(
            path("git@github.com:Owner/Repo.git").as_deref(),
            Some("Owner/Repo")
        );
        assert_eq!(
            path("github.com:Owner/Repo.GIT/").as_deref(),
            Some("Owner/Repo")
        );
        assert_eq!(path("https://h/g/s/p.git?x=1").as_deref(), Some("g/s/p"));
        // `::` names a remote helper, so the SCP alternative does not apply.
        assert_eq!(path("gb::a/b"), None);
        assert_eq!(path("https://h/only"), None);
        assert_eq!(path("https://h/a/my repo.git"), None);
    }

    #[test]
    fn credentials_and_queries_leave_http_remotes_only() {
        assert_eq!(
            without_remote_url_credentials("HTTPS://me:p@w@github.com/o/r.git?token=1#x"),
            "HTTPS://github.com/o/r.git#x"
        );
        assert_eq!(
            without_remote_url_credentials("ssh://me@github.com/o/r?x"),
            "ssh://me@github.com/o/r?x"
        );
    }

    #[test]
    fn uri_components_round_trip_as_javascript_does() {
        assert_eq!(decode_uri_component("a%20(b)").as_deref(), Some("a (b)"));
        assert_eq!(decode_uri_component("%C3%84").as_deref(), Some("Ä"));
        assert_eq!(decode_uri_component("%"), None);
        assert_eq!(decode_uri_component("%zz"), None);
        assert_eq!(decode_uri_component("%C3"), None);
        assert_eq!(decode_uri_component("%ED%A0%80"), None);
        assert_eq!(encode_uri_component("a (b)!*'~"), "a%20(b)!*'~");
        assert_eq!(encode_uri_component("ä/"), "%C3%A4%2F");
        assert_eq!(
            canonical_repository_path("A%20(B)/a (b)/%zz"),
            "a%20(b)/a%20(b)/%zz"
        );
    }

    #[test]
    fn ssh_remotes_and_forgejo_remotes_are_told_apart() {
        assert!(is_ssh_remote_url("git@github.com:o/r"));
        assert!(is_ssh_remote_url("SSH://git@h/o/r"));
        assert!(is_ssh_remote_url("work:o/r"));
        assert!(!is_ssh_remote_url("https://h/o/r"));
        assert!(!is_ssh_remote_url("c:/repos/x"));
        assert!(is_forgejo_remote("https://codeberg.org/o/r.git"));
        assert!(is_forgejo_remote("git@codeberg.org:o/r.git"));
        assert!(!is_forgejo_remote("git://codeberg.org/o/r.git"));
        assert!(!is_forgejo_remote("https://[bad/o/r"));
    }
}
