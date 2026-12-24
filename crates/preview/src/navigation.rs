//! Which navigations a page may make on its own: a link it follows, a form
//! it sends, a redirect, a frame it loads. The address bar's own loads are
//! [`crate::address`]'s to decide.
//!
//! A page reaches the web as a browser's would. It never reaches a file
//! outside the folder the tab was given, and a scheme only another app
//! handles, such as `mailto:`, goes to that app instead, as a browser asks
//! the system to.

use std::path::Path;

use url::Url;

/// What happens to a navigation a page starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// The page loads it.
    Allow,
    /// macOS opens it in the app that handles it, and the page stays.
    OpenElsewhere,
    /// Nothing loads.
    Block,
}

/// Schemes a page may hand to the app that handles them.
const ELSEWHERE: [&str; 4] = ["mailto", "tel", "sms", "facetime"];

/// What happens to a navigation to `url` that a page started, for a tab
/// whose file may read `file_root`, or none for a web page. A subframe may
/// also load what its page builds itself (`about:`, `blob:`, `data:`).
pub fn decide(url: &str, file_root: Option<&Path>, main_frame: bool) -> Decision {
    let Ok(url) = Url::parse(url) else {
        return Decision::Block;
    };
    match url.scheme() {
        "http" | "https" => Decision::Allow,
        "about" if url.as_str() == "about:blank" || url.as_str() == "about:srcdoc" => {
            Decision::Allow
        }
        "about" | "blob" | "data" if !main_frame => Decision::Allow,
        // WebKit hands a blob URL the page made to its own frame.
        "blob" => Decision::Allow,
        "file" => match (url.to_file_path(), file_root) {
            (Ok(path), Some(root))
                if crate::address::local_preview_path(&path)
                    && crate::address::local_preview_path(root)
                    && within(&path, root) =>
            {
                Decision::Allow
            }
            _ => Decision::Block,
        },
        scheme if ELSEWHERE.contains(&scheme) && main_frame => Decision::OpenElsewhere,
        _ => Decision::Block,
    }
}

/// The address a page an agent wrote is given, as upstream's `PAGE_URL`. Nothing
/// is loaded from it. With none, WebKit tells a script neither what it threw nor
/// what it stored.
pub const PAGE_URL: &str = "http://tern-page.localhost/page.html";

/// What happens to a navigation to `url` of a page at [`PAGE_URL`], which the web
/// view stays on. Only its frames load anything else.
pub fn decide_staying(url: &str, main_frame: bool) -> Decision {
    let own = url.split('#').next() == Some(PAGE_URL);
    match decide(url, None, main_frame) {
        Decision::Allow if !main_frame || own => Decision::Allow,
        _ => Decision::Block,
    }
}

/// `path` is `root` or under it, with `..` and links resolved where the file
/// exists, so neither leads out.
fn within(path: &Path, root: &Path) -> bool {
    real(path).starts_with(real(root))
}

/// `path` with `.` and `..` taken out and its links followed as far as it
/// exists, so a path that does not exist yet compares as one that does.
fn real(path: &Path) -> std::path::PathBuf {
    let path = lexical(path);
    let mut existing = path.as_path();
    loop {
        if let Ok(real) = std::fs::canonicalize(existing) {
            let rest = path.strip_prefix(existing).unwrap_or(Path::new(""));
            return real.join(rest);
        }
        match existing.parent() {
            Some(parent) => existing = parent,
            None => return path,
        }
    }
}

/// `path` with `.` and `..` taken out, for a path that does not exist.
fn lexical(path: &Path) -> std::path::PathBuf {
    use std::path::Component;
    let mut out = std::path::PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_pages_go_where_a_browser_goes() {
        assert_eq!(decide("https://example.com/", None, true), Decision::Allow);
        assert_eq!(
            decide("http://localhost:5173/a", None, true),
            Decision::Allow
        );
        assert_eq!(decide("about:blank", None, true), Decision::Allow);
    }

    #[test]
    fn a_page_that_stays_loads_only_frames() {
        assert_eq!(decide_staying(PAGE_URL, true), Decision::Allow);
        assert_eq!(
            decide_staying(&format!("{PAGE_URL}#part"), true),
            Decision::Allow
        );
        let other = PAGE_URL.replace("/page", "/other");
        assert_eq!(decide_staying(&other, true), Decision::Block);
        assert_eq!(decide_staying("about:blank", true), Decision::Block);
        assert_eq!(
            decide_staying("https://example.com/", true),
            Decision::Block
        );
        assert_eq!(
            decide_staying("mailto:a@example.com", true),
            Decision::Block
        );
        assert_eq!(
            decide_staying("https://example.com/", false),
            Decision::Allow
        );
        assert_eq!(decide_staying("file:///etc/passwd", false), Decision::Block);
    }

    #[test]
    fn a_page_never_reaches_a_file_outside_its_folder() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("tern-site");
        std::fs::create_dir(&root).unwrap();
        let sibling =
            Url::from_file_path(scratch.path().join("tern-other").join("a.html")).unwrap();
        let nested = Url::from_file_path(root.join("sub").join("page.html")).unwrap();
        let escape = nested
            .as_str()
            .replace("sub/page.html", "../tern-other/a.html");

        assert_eq!(decide(sibling.as_str(), None, true), Decision::Block);
        assert_eq!(decide(sibling.as_str(), Some(&root), true), Decision::Block);
        assert_eq!(decide(&escape, Some(&root), true), Decision::Block);
        assert_eq!(decide(nested.as_str(), Some(&root), true), Decision::Allow);
    }

    #[test]
    fn script_and_data_pages_stay_out_of_the_main_frame() {
        assert_eq!(decide("javascript:alert(1)", None, true), Decision::Block);
        assert_eq!(decide("data:text/html,hi", None, true), Decision::Block);
        assert_eq!(decide("data:text/html,hi", None, false), Decision::Allow);
        assert_eq!(decide("custom-app://open", None, true), Decision::Block);
    }

    #[test]
    fn mail_links_go_to_the_mail_app() {
        assert_eq!(
            decide("mailto:me@example.com", None, true),
            Decision::OpenElsewhere
        );
        assert_eq!(
            decide("mailto:me@example.com", None, false),
            Decision::Block
        );
    }
}
