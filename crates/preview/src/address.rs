//! What the address bar opens: a web address, a search, or a file on this
//! Mac.
//!
//! The web part is ported from upstream's `resolveAddressBarInput` and
//! `normalizePreviewUrl` (`packages/shared/src/preview.ts`): a bare host
//! gets `https://`, a loopback one `http://`, text that is not an address
//! searches DuckDuckGo, and every scheme but http and https is refused.
//! A file is tern's own: an absolute path or a `file://` URL, only while the
//! server runs on this Mac, and the page may read only the folder it is in,
//! or the thread's folder when it is inside it.

use std::path::{Path, PathBuf};

use percent_encoding::percent_decode_str;
use url::{Host, Url};

/// Where upstream's address bar searches by default.
const SEARCH_URL: &str = "https://duckduckgo.com/?q=";

/// Schemes no preview opens, as upstream's `KNOWN_NON_WEB_SCHEMES`.
const NON_WEB_SCHEMES: [&str; 14] = [
    "about",
    "blob",
    "chrome",
    "data",
    "file",
    "ftp",
    "javascript",
    "mailto",
    "sms",
    "ssh",
    "tel",
    "view-source",
    "ws",
    "wss",
];

/// What a preview tab shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// An `http` or `https` page.
    Web(String),
    /// A file on this Mac, which may read the files under `root` and no
    /// others.
    File { path: PathBuf, root: PathBuf },
}

impl Target {
    /// The address the bar shows for it.
    pub fn address(&self) -> String {
        match self {
            Target::Web(url) => url.clone(),
            Target::File { path, .. } => Url::from_file_path(path)
                .map(String::from)
                .unwrap_or_else(|()| path.to_string_lossy().into_owned()),
        }
    }

    /// The file it reads, with the folder it may read, if it is a file.
    pub fn file_root(&self) -> Option<&Path> {
        match self {
            Target::Web(_) => None,
            Target::File { root, .. } => Some(root),
        }
    }
}

/// Why the address bar opened nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddressError {
    /// It held only spaces.
    Empty,
    /// It named a scheme a preview does not open, such as `javascript:`.
    Unsupported(String),
    /// It named a file, and the server runs on another machine.
    FilesElsewhere,
    /// Windows previews accept local drive paths only.
    UnsupportedLocalPath,
    /// The file does not exist, or tern may not read it.
    Missing(PathBuf),
    /// It named a folder.
    Folder(PathBuf),
}

/// What the screen has that decides what the bar may open.
#[derive(Debug, Clone, Copy, Default)]
pub struct Place<'a> {
    /// The thread's folder, whose files an HTML file inside it may read.
    pub folder: Option<&'a Path>,
    /// The server runs on this Mac, so its folders are this Mac's.
    pub this_mac: bool,
}

/// What `input` opens, as the address bar reads it.
pub fn resolve(input: &str, place: Place<'_>) -> Result<Target, AddressError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(AddressError::Empty);
    }
    if let Some(path) = file_path(trimmed) {
        return open_file(&path, place);
    }
    resolve_web(trimmed).map(Target::Web)
}

/// The file a local file at `path` shows, with what it may read.
pub fn open_file(path: &Path, place: Place<'_>) -> Result<Target, AddressError> {
    if !place.this_mac {
        return Err(AddressError::FilesElsewhere);
    }
    for candidate in std::iter::once(path).chain(place.folder) {
        if !local_preview_path(candidate) {
            return Err(AddressError::UnsupportedLocalPath);
        }
    }
    let path = canonical_preview_path(path)?;
    if path.is_dir() {
        return Err(AddressError::Folder(path));
    }
    let folder = place
        .folder
        .and_then(|folder| canonical_preview_path(folder).ok())
        .filter(|folder| path.starts_with(folder));
    let root = match folder {
        Some(folder) => folder,
        None => path
            .parent()
            .map_or_else(|| path.clone(), Path::to_path_buf),
    };
    Ok(Target::File { path, root })
}

/// Resolves a local preview path without looking up network or device paths.
pub fn canonical_preview_path(path: &Path) -> Result<PathBuf, AddressError> {
    if !local_preview_path(path) {
        return Err(AddressError::UnsupportedLocalPath);
    }
    let resolved = std::fs::canonicalize(path).map_err(|_| AddressError::Missing(path.into()))?;
    local_preview_path(&resolved)
        .then_some(resolved)
        .ok_or(AddressError::UnsupportedLocalPath)
}

/// Reject UNC, device namespaces and drive-relative paths before passing a
/// path to the filesystem. Canonical local paths use a verbatim drive prefix.
pub fn local_preview_path(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        path.is_absolute()
            && matches!(path.components().next(), Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        true
    }
}

/// The web page `input` names for an agent: a URL or a bare host. What the
/// address bar also takes from the user, a file or words to search for, is
/// refused.
pub fn web(input: &str) -> Result<String, AddressError> {
    let local = input.starts_with(['/', '\\', '~', '.']);
    if input.is_empty() || local || input.chars().any(char::is_whitespace) {
        return Err(AddressError::Unsupported(String::new()));
    }
    if let Some(scheme) = scheme(input)
        && scheme != "http"
        && scheme != "https"
        && (has_authority(input) || !is_bare_host_port(input))
    {
        return Err(AddressError::Unsupported(scheme));
    }
    normalize(input)
}

/// The path `input` names, if it names a file: an absolute path, one from
/// the home folder, or a `file://` URL.
pub fn file_path(input: &str) -> Option<PathBuf> {
    // `Path::is_absolute` also takes this platform's own form, such as
    // `C:\site\index.html`.
    if input.starts_with('/')
        || Path::new(input).is_absolute()
        || cfg!(windows) && input.starts_with('\\')
    {
        return Some(PathBuf::from(input));
    }
    if let Some(rest) = input.strip_prefix("~/") {
        return Some(tern_core::dirs::home()?.join(rest));
    }
    if scheme(input).as_deref() == Some("file") {
        return Url::parse(input).ok()?.to_file_path().ok();
    }
    None
}

/// The path `input` names on another computer, whose OS may not be this one's:
/// an absolute path of either kind, one from the home folder there, or a
/// `file://` URL. A `file://` URL with a host names a file on neither.
pub fn path_elsewhere(input: &str) -> Option<String> {
    if input.starts_with(['/', '\\']) || input.starts_with("~/") || is_drive_path(input) {
        return Some(input.to_owned());
    }
    if scheme(input).as_deref() != Some("file") {
        return None;
    }
    let url = Url::parse(input).ok().filter(|url| url.host().is_none())?;
    let path = percent_decode_str(url.path()).decode_utf8().ok()?;
    // `file:///C:/site` names `C:/site`.
    let drive = path.strip_prefix('/').filter(|path| is_drive_path(path));
    Some(drive.unwrap_or(&path).to_owned())
}

/// `C:\…` or `C:/…`.
fn is_drive_path(path: &str) -> bool {
    matches!(path.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic())
}

/// The web address `input` opens, or the search for it.
fn resolve_web(input: &str) -> Result<String, AddressError> {
    if has_authority(input) {
        return normalize(input);
    }
    if !input.chars().any(char::is_whitespace) {
        if let Some(scheme) = scheme(input)
            && (NON_WEB_SCHEMES.contains(&scheme.as_str()) || !is_bare_host_port(input))
        {
            if scheme != "http" && scheme != "https" {
                return Err(AddressError::Unsupported(scheme));
            }
            return normalize(input);
        }
        let authority = input
            .split(['/', '?', '#'])
            .next()
            .unwrap_or_default()
            .rsplit('@')
            .next()
            .unwrap_or_default();
        let host = strip_port(authority);
        let has_port = host.len() < authority.len();
        if (has_port || is_address_host(host) || is_dotted_name(host))
            && let Ok(url) = normalize(input)
        {
            return Ok(url);
        }
    }
    #[expect(
        clippy::expect_used,
        reason = "SEARCH_URL is a fixed absolute HTTPS URL with a valid ASCII host"
    )]
    let mut search = Url::parse(SEARCH_URL).expect("the search URL is valid");
    search.query_pairs_mut().clear().append_pair("q", input);
    Ok(search.into())
}

/// `input` as an `http` or `https` URL, as upstream's `normalizePreviewUrl`.
fn normalize(input: &str) -> Result<String, AddressError> {
    if let Some(scheme) = scheme(input)
        && NON_WEB_SCHEMES.contains(&scheme.as_str())
    {
        return Err(AddressError::Unsupported(scheme));
    }
    let use_http = starts_with_loopback(input);
    let explicit = has_authority(input);
    let candidate = match (explicit, use_http) {
        (true, _) => input.to_owned(),
        (false, true) => format!("http://{input}"),
        (false, false) => format!("https://{input}"),
    };
    let url = Url::parse(&candidate).map_err(|_| AddressError::Unsupported(String::new()))?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err(AddressError::Unsupported(url.scheme().to_owned()));
    }
    if !explicit && !use_http && url.host().is_some_and(|host| is_loopback(&host)) {
        // An explicit :443 stays, as a port of an http address.
        if let Ok(url) = Url::parse(&format!("http://{input}")) {
            return Ok(url.into());
        }
    }
    Ok(url.into())
}

/// The scheme `input` starts with, in lower case, as upstream's
/// `previewUrlProtocol`.
fn scheme(input: &str) -> Option<String> {
    let (scheme, _) = input.split_once(':')?;
    let mut chars = scheme.chars();
    let first = chars.next()?;
    (first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')))
    .then(|| scheme.to_ascii_lowercase())
}

/// `scheme://` at the start.
fn has_authority(input: &str) -> bool {
    scheme(input).is_some_and(|scheme| input[scheme.len()..].starts_with("://"))
}

/// A host and port with no scheme, such as `localhost:5173/app`.
fn is_bare_host_port(input: &str) -> bool {
    let Some((host, rest)) = input.split_once(':') else {
        return false;
    };
    if host.is_empty() || host.contains(['/', '?', '#', '@']) {
        return false;
    }
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    digits > 0
        && rest[digits..]
            .chars()
            .next()
            .is_none_or(|c| matches!(c, '/' | '?' | '#'))
}

fn strip_port(authority: &str) -> &str {
    match authority.rsplit_once(':') {
        Some((host, port)) if !port.is_empty() && port.chars().all(|c| c.is_ascii_digit()) => host,
        _ => authority,
    }
}

/// `localhost`, a dotted IPv4 address or a bracketed IPv6 one.
fn is_address_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if let Some(inner) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        return !inner.is_empty()
            && inner
                .chars()
                .all(|c| c.is_ascii_hexdigit() || ":.".contains(c));
    }
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|part| (1..=3).contains(&part.len()) && part.chars().all(|c| c.is_ascii_digit()))
}

/// A name with at least one dot between labels, such as `example.com`.
fn is_dotted_name(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    let labels: Vec<&str> = host.split('.').collect();
    labels.len() > 1 && labels.iter().all(|label| !label.is_empty())
}

/// Starts with a loopback host, as upstream's `LOOPBACK_PREFIX_PATTERN`.
fn starts_with_loopback(input: &str) -> bool {
    let lower = input.to_ascii_lowercase();
    ["localhost", "127.0.0.1", "0.0.0.0", "[::1]", "[::]"]
        .iter()
        .any(|host| {
            lower.strip_prefix(host).is_some_and(|rest| {
                rest.is_empty() || rest.starts_with(':') || rest.starts_with('/')
            })
        })
}

/// A host on this machine: `localhost` and its subdomains, the IPv4
/// loopback range, `0.0.0.0` and the IPv6 loopback.
pub fn is_loopback(host: &Host<&str>) -> bool {
    match host {
        Host::Domain(name) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            name == "localhost" || name.ends_with(".localhost")
        }
        Host::Ipv4(ip) => ip.is_loopback() || ip.is_unspecified(),
        Host::Ipv6(ip) => ip.is_loopback() || ip.is_unspecified(),
    }
}

/// `url` is on this machine.
pub fn is_loopback_url(url: &str) -> bool {
    Url::parse(url).is_ok_and(|url| url.host().is_some_and(|host| is_loopback(&host)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn web(input: &str) -> Result<String, AddressError> {
        match resolve(input, Place::default())? {
            Target::Web(url) => Ok(url),
            Target::File { .. } => panic!("{input} opened a file"),
        }
    }

    #[test]
    fn hosts_get_the_scheme_upstream_gives_them() {
        assert_eq!(web("example.com").unwrap(), "https://example.com/");
        assert_eq!(web("localhost:5173").unwrap(), "http://localhost:5173/");
        assert_eq!(
            web("127.0.0.1:8080/app?x=1").unwrap(),
            "http://127.0.0.1:8080/app?x=1"
        );
        assert_eq!(
            web("app.localhost:3000").unwrap(),
            "http://app.localhost:3000/"
        );
        assert_eq!(
            web("https://example.com/a").unwrap(),
            "https://example.com/a"
        );
        assert_eq!(
            web("  http://LOCALHOST:3000  ").unwrap(),
            "http://localhost:3000/"
        );
    }

    #[test]
    fn words_search() {
        assert_eq!(
            web("rust gpui").unwrap(),
            "https://duckduckgo.com/?q=rust+gpui"
        );
        assert_eq!(web("gpui").unwrap(), "https://duckduckgo.com/?q=gpui");
    }

    #[test]
    fn other_schemes_are_refused() {
        for input in [
            "javascript:alert(1)",
            "data:text/html,hi",
            "ftp://example.com",
            "mailto:me@example.com",
            "view-source:https://example.com",
            "ws://localhost:1234",
        ] {
            assert!(
                matches!(web(input), Err(AddressError::Unsupported(_))),
                "{input} was let through"
            );
        }
    }

    #[test]
    fn a_file_on_another_computer_is_named_as_that_computer_names_it() {
        for (input, path) in [
            ("/home/me/my site/a.html", "/home/me/my site/a.html"),
            (
                "file:///home/me/my%20site/a.html",
                "/home/me/my site/a.html",
            ),
            ("file://localhost/home/me/a.html#top", "/home/me/a.html"),
            ("~/site/a.html", "~/site/a.html"),
            (r"C:\site\a.html", r"C:\site\a.html"),
            ("file:///C:/my%20site/a.html", "C:/my site/a.html"),
        ] {
            assert_eq!(path_elsewhere(input).as_deref(), Some(path), "{input}");
        }
        for input in [
            "file://server/share/a.html",
            "https://example.com/a.html",
            "localhost:5173",
            "site/a.html",
        ] {
            assert_eq!(path_elsewhere(input), None, "{input}");
        }
    }

    #[test]
    fn empty_opens_nothing() {
        assert_eq!(web("   "), Err(AddressError::Empty));
    }

    #[test]
    fn files_open_only_on_this_computer() {
        let scratch = tempfile::tempdir().unwrap();
        let dir = scratch.path();
        let page = dir.join("site").join("index.html");
        std::fs::create_dir_all(page.parent().unwrap()).unwrap();
        std::fs::write(&page, "<p>hi</p>").unwrap();
        let input = page.to_string_lossy().into_owned();

        let elsewhere = Place {
            folder: None,
            this_mac: false,
        };
        assert_eq!(
            resolve(&input, elsewhere),
            Err(AddressError::FilesElsewhere)
        );

        let here = Place {
            folder: None,
            this_mac: true,
        };
        let page = std::fs::canonicalize(&page).unwrap();
        let site = page.parent().unwrap().to_path_buf();
        assert_eq!(
            resolve(&input, here),
            Ok(Target::File {
                path: page.clone(),
                root: site.clone()
            })
        );

        // Inside the thread's folder, the page may read the whole folder.
        let folder = std::fs::canonicalize(dir).unwrap();
        let in_folder = Place {
            folder: Some(&folder),
            this_mac: true,
        };
        let url = Url::from_file_path(&page).unwrap().to_string();
        assert_eq!(
            resolve(&url, in_folder),
            Ok(Target::File {
                path: page.clone(),
                root: folder.clone()
            })
        );

        assert_eq!(
            resolve(&site.to_string_lossy(), here),
            Err(AddressError::Folder(site))
        );
        let missing = dir.join("nope.html");
        assert_eq!(
            resolve(&missing.to_string_lossy(), here),
            Err(AddressError::Missing(missing))
        );
    }
}

// Not on macOS, Linux: a path there names no other computer and no device by its prefix.
#[cfg(windows)]
#[test]
fn network_and_device_paths_are_rejected_before_looking_at_either_path() {
    let missing_local = Path::new(r"C:\probably-missing-tern-fixture\index.html");
    for value in [
        r"\\fixture.invalid\share\index.html",
        r"\\?\UNC\fixture.invalid\share\index.html",
        r"\\.\HarddiskVolume1\index.html",
        r"\\?\GLOBALROOT\Device\HarddiskVolume1\index.html",
        r"C:index.html",
    ] {
        let rejected = Path::new(value);
        assert!(!local_preview_path(rejected));
        let place = Place {
            this_mac: true,
            folder: None,
        };
        assert_eq!(
            open_file(rejected, place),
            Err(AddressError::UnsupportedLocalPath)
        );
        let place = Place {
            this_mac: true,
            folder: Some(rejected),
        };
        assert_eq!(
            open_file(missing_local, place),
            Err(AddressError::UnsupportedLocalPath)
        );
    }
    assert!(local_preview_path(Path::new(r"C:\site\index.html")));
    assert!(local_preview_path(Path::new(r"\\?\C:\site\index.html")));
}
