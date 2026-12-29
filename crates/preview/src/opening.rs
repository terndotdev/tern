//! What happens when a page asks for another window or tab, as upstream's
//! `previewWindowOpenAction` (`apps/desktop/src/preview/Manager.ts`).
//!
//! A sign-in opens a window and waits for it to answer, so a window keeps the
//! page that opened it. A link gets a tab. Each engine says in its own way what
//! asked, which the platform's web view reads into an [`Asked`].

use std::any::Any;
use std::cell::RefCell;
use std::fmt;

use url::Url;

use crate::navigation::Decision;

/// Where the page that asks is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum From {
    /// A browser tab.
    Tab,
    /// A window that a page opened.
    Window,
    /// A page of an agent's own, which stays where it is.
    AgentsPage,
}

/// What on the page asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    /// `window.open`.
    Script,
    /// A form with a `target`.
    Form,
    /// A link with `target="_blank"`, or one clicked with Command or Ctrl, or
    /// with the middle button. `background` leaves the page in front.
    Link { background: bool },
}

impl By {
    /// A click on a link, as every system reads it: with `command`, Command or
    /// Ctrl, or the `middle` button its tab opens behind, and Shift with either
    /// brings it to the front.
    pub fn link(command: bool, middle: bool, shift: bool) -> Self {
        Self::Link {
            background: (command || middle) && !shift,
        }
    }
}

/// A page's wish for another window or tab.
#[derive(Debug, Clone, Copy)]
pub struct Asked<'a> {
    /// Empty for a window that opens with nothing in it.
    pub url: &'a str,
    pub from: From,
    pub by: By,
    /// A person or an agent just clicked or pressed a key on the page.
    pub pressed: bool,
    /// What a load of `url` in the tab itself would come to.
    pub decision: Decision,
}

/// What becomes of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opens {
    /// A small window over tern, which keeps the page as its opener.
    Window,
    /// A browser tab of the same thread.
    Tab { background: bool },
    /// The page itself goes there.
    Here,
    /// The system's app for the address.
    Elsewhere,
    /// Nothing, which the page is told, so it can go another way.
    Nothing,
}

/// The address of a window that opens with nothing in it.
pub const BLANK: &str = "about:blank";

impl Asked<'_> {
    pub fn opens(self) -> Opens {
        if self.from != From::Tab || !self.pressed {
            return Opens::Nothing;
        }
        if self.url.is_empty() || self.url == BLANK {
            // A sign-in opens an empty window at once, while the press still
            // counts, and leads it somewhere next. A link leads nowhere else.
            return match self.by {
                By::Script | By::Form => Opens::Window,
                By::Link { .. } => Opens::Nothing,
            };
        }
        match self.decision {
            Decision::Block => return Opens::Nothing,
            Decision::OpenElsewhere => return Opens::Elsewhere,
            Decision::Allow => {}
        }
        let tab = Opens::Tab {
            background: matches!(self.by, By::Link { background: true }),
        };
        match Url::parse(self.url).as_ref().map(Url::scheme) {
            // Only a window takes along what a form sends.
            Ok("http" | "https") if matches!(self.by, By::Script | By::Form) => Opens::Window,
            Ok("http" | "https") => tab,
            // A tab is given the folder its file may read. A window is not.
            Ok("file") => tab,
            // Another web view does not have what the page made.
            Ok("blob") => Opens::Here,
            _ => Opens::Nothing,
        }
    }
}

/// A web view a page opened, on its way to a window. It goes away with the last
/// of this when none takes it, and then the page finds its window closed.
pub struct NewWindow {
    /// The width and height the page asked for, in points. Either may be all
    /// it said.
    pub size: (Option<f32>, Option<f32>),
    /// The platform's own web view, which this crate does not know.
    view: RefCell<Option<Box<dyn Any>>>,
}

impl NewWindow {
    pub fn new(size: (Option<f32>, Option<f32>), view: impl Any) -> Self {
        Self {
            size,
            view: RefCell::new(Some(Box::new(view))),
        }
    }

    /// The web view, once.
    pub fn take<T: Any>(&self) -> Option<T> {
        let view = self.view.take()?;
        view.downcast().ok().map(|view| *view)
    }
}

impl PartialEq for NewWindow {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl fmt::Debug for NewWindow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewWindow")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

/// The site of `address`, and what comes after it. The bar of a window shows the
/// site whole and first, so a person sees whom they give a password to. A name
/// before an `@` is not the site, so it is left out.
pub fn site_and_rest(address: &str) -> (String, String) {
    let Ok(mut url) = Url::parse(address) else {
        return (address.to_owned(), String::new());
    };
    let _ = url.set_username("");
    let _ = url.set_password(None);
    let Some(host) = url.host_str().filter(|_| url.has_host()) else {
        return (url.into(), String::new());
    };
    let port = url.port().map(|port| format!(":{port}"));
    let site = format!("{host}{}", port.unwrap_or_default());
    let all = url.as_str();
    let rest = all
        .split_once("://")
        .and_then(|(_, after)| after.strip_prefix(&site))
        .unwrap_or_default();
    // The slash alone says nothing.
    let rest = if rest == "/" { "" } else { rest };
    (site, rest.to_owned())
}

/// The most of a site that a window's title has room for.
const TITLE: usize = 36;

/// What a window at `address` is called: its site, and not what its page calls
/// itself. The system cuts the end of a long title, which says whose site it is,
/// so a long one loses its start here instead.
pub fn window_title(address: &str) -> String {
    let (site, _) = site_and_rest(address);
    match site.char_indices().rev().nth(TITLE - 1) {
        Some((start, _)) if start > 0 => format!("…{}", &site[start..]),
        _ => site,
    }
}

/// Whether both addresses are of one site a script may move between without a
/// load (`history.pushState`).
pub fn same_origin(one: &str, other: &str) -> bool {
    match (Url::parse(one), Url::parse(other)) {
        (Ok(one), Ok(other)) => one.origin().is_tuple() && one.origin() == other.origin(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::navigation::decide;

    const SIGN_IN: &str = "https://accounts.example.com/o/oauth2/auth";
    const LINK: By = By::Link { background: false };

    fn asked(url: &str, by: By) -> Asked<'_> {
        Asked {
            url,
            from: From::Tab,
            by,
            pressed: true,
            decision: decide(url, None, true),
        }
    }

    #[test]
    fn a_window_keeps_its_opener_and_a_link_gets_a_tab() {
        for url in [SIGN_IN, "http://localhost:5173/auth"] {
            assert_eq!(asked(url, By::Script).opens(), Opens::Window);
            // As SAML and `response_mode=form_post` send.
            assert_eq!(asked(url, By::Form).opens(), Opens::Window);
            for background in [false, true] {
                let link = By::Link { background };
                assert_eq!(asked(url, link).opens(), Opens::Tab { background });
            }
        }
    }

    #[test]
    fn a_click_says_whether_its_tab_comes_to_the_front() {
        let behind = |command, middle, shift| {
            By::link(command, middle, shift) == By::Link { background: true }
        };
        assert!(!behind(false, false, false));
        assert!(behind(true, false, false));
        assert!(behind(false, true, false));
        assert!(!behind(true, false, true));
        assert!(!behind(false, true, true));
    }

    #[test]
    fn an_empty_window_opens_only_where_a_script_can_lead_it_on() {
        for url in ["", BLANK] {
            assert_eq!(asked(url, By::Script).opens(), Opens::Window);
            assert_eq!(asked(url, By::Form).opens(), Opens::Window);
            assert_eq!(asked(url, LINK).opens(), Opens::Nothing);
        }
    }

    #[test]
    fn an_address_no_page_opens_gets_no_window() {
        for url in [
            "data:text/html,<h1>hi</h1>",
            "DaTa:text/html,<h1>hi</h1>",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "view-source:https://example.com",
            "about:srcdoc",
            "not a url",
        ] {
            for by in [By::Script, By::Form, LINK] {
                assert_eq!(asked(url, by).opens(), Opens::Nothing, "{url}");
            }
        }
    }

    #[test]
    fn what_another_app_opens_goes_there_and_what_the_page_made_stays() {
        for by in [By::Script, LINK] {
            assert_eq!(asked("mailto:a@b.c", by).opens(), Opens::Elsewhere);
            assert_eq!(asked("blob:https://a.b/1", by).opens(), Opens::Here);
        }
    }

    #[test]
    fn a_file_of_the_folder_opens_in_a_tab() {
        for by in [By::Script, LINK] {
            let asked = Asked {
                decision: Decision::Allow,
                ..asked("file:///site/other.html", by)
            };
            assert_eq!(asked.opens(), Opens::Tab { background: false });
        }
    }

    #[test]
    fn nothing_opens_unasked_or_from_a_window_or_an_agents_page() {
        for url in [SIGN_IN, "", "mailto:a@b.c", "blob:https://a.b/1"] {
            for by in [By::Script, By::Form, LINK] {
                let asked = asked(url, by);
                let unasked = Asked {
                    pressed: false,
                    ..asked
                };
                assert_eq!(unasked.opens(), Opens::Nothing, "{url}");
                for from in [From::Window, From::AgentsPage] {
                    assert_eq!(Asked { from, ..asked }.opens(), Opens::Nothing, "{url}");
                }
            }
        }
    }

    #[test]
    fn the_site_is_the_one_a_password_goes_to() {
        let parts = |address| {
            let (site, rest) = site_and_rest(address);
            (site, rest)
        };
        let told = |site: &str, rest: &str| (site.to_owned(), rest.to_owned());
        assert_eq!(
            parts("https://accounts.google.com/signin?a=1#b"),
            told("accounts.google.com", "/signin?a=1#b")
        );
        // What is before the @ only looks like a site.
        assert_eq!(
            parts("https://accounts.google.com:x@evil.example/"),
            told("evil.example", "")
        );
        assert_eq!(
            parts("http://127.0.0.1:4480/provider"),
            told("127.0.0.1:4480", "/provider")
        );
        // Letters that look like others stay written out.
        assert_eq!(
            parts("https://аpple.com/").0,
            "xn--pple-43d.com",
            "its first letter is Cyrillic"
        );
        assert_eq!(parts(BLANK), told(BLANK, ""));
        assert_eq!(parts("not a url"), told("not a url", ""));
    }

    #[test]
    fn a_long_title_keeps_the_end_that_says_whose_site_it_is() {
        assert_eq!(window_title(SIGN_IN), "accounts.example.com");
        let long = "https://accounts.google.com.sign-in.a-long-name.evil.example/a";
        let title = window_title(long);
        assert!(title.starts_with('…') && title.ends_with(".evil.example"));
        assert_eq!(title.chars().count(), TITLE + 1);
        assert!(!title.contains("google"));
    }

    #[test]
    fn only_a_page_of_the_same_origin_moves_the_address_without_a_load() {
        assert!(same_origin("https://a.b/1", "https://a.b/2#c"));
        assert!(!same_origin("https://a.b/1", "https://c.d/1"));
        assert!(!same_origin("https://a.b/1", "http://a.b/1"));
        assert!(!same_origin(BLANK, BLANK));
    }

    #[test]
    fn a_new_window_gives_its_web_view_once() {
        let window = NewWindow::new((Some(480.), None), 7_u32);
        assert_eq!(window.take::<u32>(), Some(7));
        assert_eq!(window.take::<u32>(), None);
    }
}
