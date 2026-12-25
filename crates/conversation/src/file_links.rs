//! Links in the conversation that name files, where they point, and what a
//! link's menu offers.
//!
//! Ported from `resolveMarkdownFileLink` in
//! `upstream/packages/shared/src/markdownLinks.ts` and `splitFilePathPosition`
//! in `upstream/packages/shared/src/fileLinks.ts`.

use tern_core::paths;
use tern_protocol::uri::decode;

/// A file a link names, with the line it points at, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileLink {
    /// Absolute, on the machine the server runs on.
    pub path: String,
    pub line: Option<u32>,
}

/// Where the user opens files from the conversation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OpenWith {
    /// In tern's own viewer, from the server.
    #[default]
    Tern,
    /// In the app macOS opens the file with.
    DefaultApp,
    /// Shown in Finder.
    Finder,
    /// In the default web browser.
    Browser,
}

impl OpenWith {
    pub const ALL: [OpenWith; 4] = [
        OpenWith::Tern,
        OpenWith::DefaultApp,
        OpenWith::Finder,
        OpenWith::Browser,
    ];

    /// The name settings store.
    pub fn key(self) -> &'static str {
        match self {
            OpenWith::Tern => "tern",
            OpenWith::DefaultApp => "default-app",
            OpenWith::Finder => "finder",
            OpenWith::Browser => "browser",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|choice| choice.key() == key)
    }

    /// How to open a file under this choice. The other choices need the file
    /// on this Mac; a file only the server has, as on a remote server, opens
    /// in tern's viewer instead.
    pub fn for_file(self, on_this_mac: bool) -> Self {
        if on_this_mac { self } else { OpenWith::Tern }
    }
}

/// Where the user opens HTML files from the conversation, which go by a
/// choice of their own, since tern shows them as pages.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OpenHtmlWith {
    /// In tern's panel, as a page in a browser tab where it can.
    #[default]
    Tern,
    /// In the system's default browser.
    Browser,
}

impl OpenHtmlWith {
    pub const ALL: [OpenHtmlWith; 2] = [OpenHtmlWith::Tern, OpenHtmlWith::Browser];

    /// The name settings store.
    pub fn key(self) -> &'static str {
        match self {
            OpenHtmlWith::Tern => "tern",
            OpenHtmlWith::Browser => "browser",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|choice| choice.key() == key)
    }

    /// What stands for `files`, where all files opened before HTML files had
    /// a choice of their own: someone who sent them to another app keeps
    /// seeing pages in the browser.
    pub fn carried_from(files: OpenWith) -> Self {
        match files {
            OpenWith::DefaultApp | OpenWith::Browser => OpenHtmlWith::Browser,
            OpenWith::Tern | OpenWith::Finder => OpenHtmlWith::Tern,
        }
    }

    /// Where a click opens a file, with Shift reversing the user's choice for
    /// that click only.
    pub fn for_click(self, other_way: bool) -> Self {
        match (self, other_way) {
            (choice, false) => choice,
            (OpenHtmlWith::Tern, true) => OpenHtmlWith::Browser,
            (OpenHtmlWith::Browser, true) => OpenHtmlWith::Tern,
        }
    }
}

/// The file `href` names, or `None` for a link to anything else, such as a
/// web page. A relative path is read from `cwd`, the thread's folder.
pub fn parse(href: &str, cwd: Option<&str>) -> Option<FileLink> {
    let href = href.trim();
    let (path, hash) = match href.strip_prefix("file://") {
        Some(rest) => {
            // `file://localhost/x` and `file:///x` both name `/x`.
            let rest = rest.strip_prefix("localhost").unwrap_or(rest);
            let (path, hash) = rest.split_once('#').unwrap_or((rest, ""));
            let path = decode(path)?;
            // `file:///C:/x` names `C:/x`.
            let on_drive = path
                .strip_prefix('/')
                .filter(|path| paths::is_windows(path));
            (on_drive.map_or_else(|| path.clone(), str::to_owned), hash)
        }
        None if has_scheme(href) => return None,
        None => {
            let (path, hash) = href.split_once('#').unwrap_or((href, ""));
            (decode(path)?, hash)
        }
    };
    if path.is_empty() {
        return None;
    }
    let (path, line) = split_position(&path, hash);
    let path = if paths::is_absolute(path) {
        paths::written(path)
    } else {
        let relative = path.strip_prefix("./").or_else(|| path.strip_prefix(".\\"));
        paths::join(cwd?, relative.unwrap_or(path))
    };
    Some(FileLink { path, line })
}

/// Whether `href` starts with a URL scheme, such as `https:`.
fn has_scheme(href: &str) -> bool {
    match href.split_once(':') {
        // `C:\` is a drive.
        Some(_) if paths::is_windows(href) => false,
        Some((scheme, _)) => {
            !scheme.is_empty()
                && scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
                // A path with a line, such as `src/main.rs:12`, is not a scheme.
                && !scheme.contains('/')
                && !scheme.contains('.')
        }
        None => false,
    }
}

/// Splits `:12`, `:12:3` or `:12-20` off the path, or reads `#L12` from the
/// hash.
fn split_position<'a>(path: &'a str, hash: &str) -> (&'a str, Option<u32>) {
    let mut parts = path.rsplitn(3, ':');
    let last = parts.next().unwrap_or_default();
    let line = |text: &str| {
        let text = text.split('-').next().unwrap_or(text);
        text.parse::<u32>().ok().filter(|line| *line > 0)
    };
    if let Some(number) = line(last) {
        let rest = &path[..path.len() - last.len() - 1];
        // `path:12:3`: the line is the number before the column.
        if let Some((before, maybe_line)) = rest.rsplit_once(':')
            && let Some(row) = line(maybe_line)
            && !last.contains('-')
        {
            return (before, Some(row));
        }
        return (rest, Some(number));
    }
    let from_hash = hash
        .strip_prefix('L')
        .or_else(|| hash.strip_prefix('l'))
        .and_then(|rest| {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            digits.parse::<u32>().ok()
        })
        .filter(|line| *line > 0);
    (path, from_hash)
}

/// An item of the menu of a link in the conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkItem {
    /// The file in tern's own viewer, read from the server.
    OpenInTern,
    OpenInFinder,
    OpenInBrowser,
    CopyPath,
    /// The path from the thread's folder.
    CopyRelativePath,
    /// A thread an agent linked to, opened in place of this one.
    OpenThread,
    /// A web page's address.
    CopyLink,
}

/// What a link's menu offers. `file` is the file the link names, if it
/// names one; `on_this_mac` says whether that file is on this Mac, which is
/// when Finder and the browser can open it.
pub fn link_items(
    file: Option<&FileLink>,
    folder: Option<&str>,
    on_this_mac: bool,
) -> Vec<LinkItem> {
    let Some(file) = file else {
        return vec![LinkItem::OpenInBrowser, LinkItem::CopyLink];
    };
    let mut items = vec![LinkItem::OpenInTern];
    if on_this_mac {
        items.extend([LinkItem::OpenInFinder, LinkItem::OpenInBrowser]);
    }
    items.push(LinkItem::CopyPath);
    if folder.is_some_and(|folder| paths::relative(&file.path, folder).is_some()) {
        items.push(LinkItem::CopyRelativePath);
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(path: &str, line: Option<u32>) -> Option<FileLink> {
        Some(FileLink {
            path: path.into(),
            line,
        })
    }

    #[test]
    fn a_file_only_the_server_has_opens_in_tern() {
        for choice in OpenWith::ALL {
            assert_eq!(choice.for_file(true), choice);
            assert_eq!(choice.for_file(false), OpenWith::Tern);
            assert_eq!(OpenWith::from_key(choice.key()), Some(choice));
        }
        assert_eq!(OpenWith::from_key("vim"), None);
    }

    #[test]
    fn shift_opens_an_html_file_the_other_way() {
        use OpenHtmlWith::{Browser, Tern};
        assert_eq!(OpenHtmlWith::default(), Tern);
        for (choice, other) in [(Tern, Browser), (Browser, Tern)] {
            assert_eq!(choice.for_click(false), choice);
            assert_eq!(choice.for_click(true), other);
            assert_eq!(OpenHtmlWith::from_key(choice.key()), Some(choice));
        }
        assert_eq!(OpenHtmlWith::from_key("finder"), None);
    }

    #[test]
    fn web_links_are_not_files() {
        assert_eq!(parse("https://example.com/a.rs", Some("/w")), None);
        assert_eq!(parse("mailto:me@example.com", Some("/w")), None);
    }

    #[test]
    fn absolute_paths_and_file_urls_name_files() {
        assert_eq!(parse("/w/src/main.rs", None), link("/w/src/main.rs", None));
        assert_eq!(
            parse("file:///w/My%20App/a.rs", None),
            link("/w/My App/a.rs", None)
        );
        let on_windows = link(r"C:\w\My App\a.rs", Some(7));
        for href in [
            r"C:\w\My App\a.rs:7",
            "C:/w/My%20App/a.rs#L7",
            "file:///C:/w/My%20App/a.rs:7",
        ] {
            assert_eq!(parse(href, None), on_windows, "{href}");
        }
    }

    #[test]
    fn a_relative_path_is_read_from_the_thread_folder() {
        assert_eq!(
            parse("src/main.rs", Some("/w/")),
            link("/w/src/main.rs", None)
        );
        assert_eq!(parse("./a.rs", Some("/w")), link("/w/a.rs", None));
        assert_eq!(parse("src/main.rs", None), None);
        for href in ["src/main.rs", r"src\main.rs", r".\src\main.rs"] {
            assert_eq!(parse(href, Some(r"C:\w")), link(r"C:\w\src\main.rs", None));
        }
    }

    #[test]
    fn a_line_comes_from_the_suffix_or_the_hash() {
        assert_eq!(parse("/w/a.rs:42", None), link("/w/a.rs", Some(42)));
        assert_eq!(parse("/w/a.rs:42:7", None), link("/w/a.rs", Some(42)));
        assert_eq!(parse("/w/a.rs:42-50", None), link("/w/a.rs", Some(42)));
        assert_eq!(parse("/w/a.rs#L9", None), link("/w/a.rs", Some(9)));
        assert_eq!(
            parse("src/a.rs:3", Some("/w")),
            link("/w/src/a.rs", Some(3))
        );
    }

    #[test]
    fn a_file_on_the_server_s_machine_opens_only_in_tern() {
        let file = FileLink {
            path: "/w/p/a.rs".into(),
            line: None,
        };
        assert_eq!(
            link_items(Some(&file), Some("/w/p"), false),
            [
                LinkItem::OpenInTern,
                LinkItem::CopyPath,
                LinkItem::CopyRelativePath
            ]
        );
        assert_eq!(
            link_items(Some(&file), Some("/x"), true),
            [
                LinkItem::OpenInTern,
                LinkItem::OpenInFinder,
                LinkItem::OpenInBrowser,
                LinkItem::CopyPath
            ]
        );
        assert_eq!(
            link_items(None, Some("/w/p"), true),
            [LinkItem::OpenInBrowser, LinkItem::CopyLink]
        );
    }
}
