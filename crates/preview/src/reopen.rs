//! Whether two addresses open one page, so a link to a page that is open
//! brings its tab back instead of opening another
//! ([`crate::session::Session::reopens`]).

use url::Url;

/// How a tab shows again a page it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reopen {
    /// As the page is.
    Show,
    /// With a load: to go to another place in the page, or to try again when
    /// no page came.
    Load,
}

/// Whether `one` and `other` name one page, whatever place in it each leads
/// to. A slash at the end of the path does not count, since a site sends one
/// of the two forms to the other.
pub fn same_page(one: &str, other: &str) -> bool {
    match (page(one), page(other)) {
        (Some(one), Some(other)) => one == other,
        _ => one == other,
    }
}

/// The place in its page `address` leads to: its `#fragment`, if it has one.
pub fn place(address: &str) -> Option<&str> {
    let (_, place) = address.split_once('#')?;
    (!place.is_empty()).then_some(place)
}

/// `address` without what [`same_page`] passes over. `#/users` and `#!users`
/// stay, since a page that routes by its fragment shows another page there.
fn page(address: &str) -> Option<Url> {
    let mut url = Url::parse(address).ok()?;
    if !place(address).is_some_and(|place| place.starts_with(['/', '!'])) {
        url.set_fragment(None);
    }
    if let Some(path) = url.path().strip_suffix('/').map(str::to_owned) {
        url.set_path(&path);
    }
    Some(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_page_has_more_than_one_address() {
        for (one, other) in [
            ("https://example.com", "https://EXAMPLE.com:443/"),
            ("https://example.com/docs", "https://example.com/docs/"),
            (
                "https://example.com/docs/?q=1",
                "https://example.com/docs?q=1",
            ),
            ("https://example.com/docs#top", "https://example.com/docs"),
            (
                "https://example.com/docs#top",
                "https://example.com/docs/#end",
            ),
            ("https://example.com/docs#", "https://example.com/docs"),
            (
                "http://localhost:3000/#/users",
                "http://localhost:3000#/users",
            ),
            ("file:///site/a%20b.html#top", "file:///site/a%20b.html"),
        ] {
            assert!(same_page(one, other), "{one} and {other}");
        }
    }

    #[test]
    fn other_pages_stay_apart() {
        for (one, other) in [
            ("https://example.com/pull/1", "https://example.com/pull/11"),
            (
                "https://example.com/pull/1",
                "https://example.com/pull/1/files",
            ),
            ("https://example.com/?q=1", "https://example.com/?q=2"),
            ("https://example.com/?q=1", "https://example.com/"),
            ("http://localhost:3000/", "http://localhost:5173/"),
            ("http://example.com/", "https://example.com/"),
            (
                "http://localhost:3000/#/users",
                "http://localhost:3000/#/teams",
            ),
            ("http://localhost:3000/#!users", "http://localhost:3000/"),
            ("file:///site/a.html", "file:///site/b.html"),
            ("file:///site/a.html", "https://example.com/site/a.html"),
        ] {
            assert!(!same_page(one, other), "{one} and {other}");
        }
    }
}
