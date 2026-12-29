//! What happens when a page asks for another window or tab, as upstream's
//! `previewWindowOpenAction` (`apps/desktop/src/preview/Manager.ts`).
//!
//! A sign-in opens a window and waits for it to answer, so a window keeps the
//! page that opened it. A link gets a tab. Each engine says in its own way what
//! asked, which the platform's web view reads into an [`Asked`].

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::fmt;
use std::time::{Duration, Instant};

use url::{Position, Url};

use crate::automation::World;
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
    /// A link. One clicked `apart` asks for a tab whatever its target, and
    /// `background` leaves the page in front.
    Link { apart: bool, background: bool },
}

impl By {
    /// A click on a link, as every system reads it: with `command`, Command or
    /// Ctrl, or the `middle` button its tab opens behind, and Shift with either
    /// brings it to the front.
    pub fn link(command: bool, middle: bool, shift: bool) -> Self {
        let apart = command || middle;
        let background = apart && !shift;
        Self::Link { apart, background }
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
        let background = matches!(self.by, By::Link { background, .. } if background);
        let tab = Opens::Tab { background };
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

/// How long after a script WebKit may still take what the page does for its
/// press. It hands a press on to what a timer runs within a second, and to what
/// follows an answer from the network.
const PASSED_ON: Duration = Duration::from_secs(10);

/// Whether what a page asks for follows a press, on an engine that takes every
/// script of the app's for one, as WebKit does. It asks for nothing without
/// one, so only the scripts that are no press need to be told apart: this holds
/// when the last of them ran, unless a press came after it.
#[derive(Debug, Default)]
pub struct Presses(Cell<Option<Instant>>);

impl Presses {
    /// A person pressed a button or a key on the page.
    pub fn press(&self) {
        self.0.set(None);
    }

    /// A script starts in `world`. Says whether its end counts too
    /// ([`Self::ended`]).
    pub fn starts(&self, world: World, now: Instant) -> bool {
        match world {
            // It only reads, so the page does nothing for it.
            World::Tern => return false,
            World::Press => self.press(),
            World::Touch | World::Page => self.0.set(Some(now)),
        }
        world != World::Press
    }

    pub fn ended(&self, now: Instant) {
        // A press since it started stays the last.
        self.0.set(self.0.get().map(|_| now));
    }

    /// Whether a page that asks `now` does so after a press.
    pub fn pressed(&self, now: Instant) -> bool {
        let ran = self.0.get();
        ran.is_none_or(|ran| now.saturating_duration_since(ran) > PASSED_ON)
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
        write!(f, "NewWindow {:?}", self.size)
    }
}

/// The site of `address`, and what comes after it. The bar of a window shows the
/// site whole and first, so a person sees whom they give a password to. A name
/// before an `@` is not the site, so it is left out. A page writes most of an
/// address itself, so what names no site is never given as one: only a scheme
/// is, and the site whose page made a `blob:`.
pub fn site_and_rest(address: &str) -> (String, String) {
    if address == BLANK {
        return (BLANK.to_owned(), String::new());
    }
    let Ok(url) = Url::parse(address) else {
        return (String::new(), address.to_owned());
    };
    let made_by = (url.scheme() == "blob")
        .then(|| Url::parse(&url[Position::BeforePath..]).ok())
        .flatten()
        .filter(|site| matches!(site.scheme(), "http" | "https"));
    let mut url = made_by.unwrap_or(url);
    let _ = url.set_username("");
    let _ = url.set_password(None);
    let Some(host) = url.host_str().filter(|_| url.has_host()) else {
        let scheme = format!("{}:", url.scheme());
        let rest = url.as_str()[scheme.len()..].to_owned();
        return (scheme, rest);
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
    const LINK: By = By::Link {
        apart: false,
        background: false,
    };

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
            for (command, middle, shift, background) in [
                (false, false, false, false),
                (true, false, false, true),
                (false, true, false, true),
                (true, false, true, false),
                (false, true, true, false),
            ] {
                let link = By::link(command, middle, shift);
                assert_eq!(asked(url, link).opens(), Opens::Tab { background });
            }
        }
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
        let parts = site_and_rest;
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
        assert_eq!(parts("not a url"), told("", "not a url"));
    }

    #[test]
    fn a_page_cannot_name_another_site_in_an_address_without_one() {
        let fake = format!("{}accounts.google.com", "a".repeat(80));
        for (address, site) in [
            ("blob:https://evil.example:8443/7f0c#", "evil.example:8443"),
            ("blob:null/7f0c#", "blob:"),
            ("blob:blob:https://evil.example/", "blob:"),
            ("about:blank#", "about:"),
            ("", ""),
        ] {
            let address = format!("{address}{fake}");
            assert_eq!(site_and_rest(&address).0, site);
            assert!(site_and_rest(&address).1.ends_with(&fake));
            assert_eq!(window_title(&address), site);
        }
    }

    #[test]
    fn a_script_that_is_no_press_opens_nothing_until_somebody_presses() {
        let start = Instant::now();
        let later = start + PASSED_ON;
        let presses = Presses::default();
        assert!(!presses.starts(World::Tern, start) && presses.pressed(start));
        for world in [World::Touch, World::Page] {
            assert!(presses.starts(world, start));
            assert!(!presses.pressed(start));
            presses.ended(later);
            // A timer it left behind.
            assert!(!presses.pressed(later + Duration::from_secs(1)));
            assert!(presses.pressed(later + PASSED_ON * 2));
        }
        // A press counts at once, whatever ran before it and ends after it.
        assert!(!presses.starts(World::Press, start) && presses.pressed(start));
        presses.starts(World::Page, start);
        presses.press();
        presses.ended(start);
        assert!(presses.pressed(start));
    }

    #[test]
    fn a_long_title_keeps_the_end_that_says_whose_site_it_is() {
        assert_eq!(window_title(SIGN_IN), "accounts.example.com");
        let long = "https://accounts.google.com.sign-in.a-long-name.evil.example/a";
        let title = window_title(long);
        assert!(title.starts_with('…') && title.ends_with(".evil.example"));
        assert!(title.chars().count() == TITLE + 1 && !title.contains("google"));
    }

    #[test]
    fn only_a_page_of_the_same_origin_moves_the_address_without_a_load() {
        assert!(same_origin("https://a.b/1", "https://a.b/2#c"));
        for other in ["https://c.d/1", "http://a.b/1", BLANK] {
            assert!(!same_origin("https://a.b/1", other) && !same_origin(other, BLANK));
        }
    }
}
