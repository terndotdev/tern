//! The state of a window a page opened, whose web view came with its page
//! already on the way, and what a tab opens for its page.

use super::*;
use crate::opening::{BLANK, same_origin};

impl Session {
    /// Takes the page its web view came with for its own, with no load.
    pub fn adopt_page(&mut self) {
        self.target = Some(Target::Web(BLANK.to_owned()));
        self.sync_visible();
    }

    /// The address of what shows, for the bar of a window. A load on its way
    /// counts only while a spinner covers the page: a page could otherwise show
    /// under the address of a site it asked for and that never answers.
    pub fn shown_address(&self) -> &str {
        let shown = match &self.failure {
            Some((url, _)) => Some(url),
            None if self.awaits_page() => self.navigation.url.as_ref(),
            None => self.arrived.as_ref(),
        };
        shown.map_or(BLANK, String::as_str)
    }

    /// A script moved its page to another address of its own site
    /// (`history.pushState`), which no load tells.
    pub(super) fn move_within_site(&mut self) {
        if let (Some(arrived), Some(url)) = (&mut self.arrived, &self.navigation.url)
            && same_origin(arrived, url)
        {
            arrived.clone_from(url);
        }
    }

    /// Whether nothing was ever loaded in it, nor is on its way.
    pub fn is_empty_window(&self) -> bool {
        let address = self.navigation.url.as_deref();
        !self.document
            && self.failure.is_none()
            && !self.navigation.loading
            && address.is_none_or(|url| url.is_empty() || url == BLANK)
    }

    /// What a tab of its own opens for `url`, which the page asked for. A file
    /// opens at its start, as a file from the address bar does.
    pub fn linked(&self, url: &str) -> Option<Target> {
        let mut parsed = url::Url::parse(url).ok()?;
        if parsed.scheme() == "file" {
            parsed.set_query(None);
            parsed.set_fragment(None);
        }
        self.reachable(parsed.as_str())
    }
}

#[cfg(test)]
mod tests {
    use crate::failure::Failure;
    use crate::find::Marks;
    use crate::testing::FakeWebView;

    use super::*;

    const APP: &str = "https://app.example/start";
    const BANK: &str = "https://bank.example/login";

    fn window() -> Session {
        let (view, _) = FakeWebView::new();
        let mut session = Session::new(Box::new(view));
        session.adopt_page();
        tell(&mut session, HostEvent::Ready);
        session
    }

    fn tell(session: &mut Session, event: HostEvent) {
        let marks = Marks {
            all: String::new(),
            current: String::new(),
        };
        session.apply(event, &marks);
    }

    fn at(url: &str, loading: bool) -> HostEvent {
        HostEvent::Navigation(Navigation {
            url: Some(url.into()),
            loading,
            ..Navigation::default()
        })
    }

    #[test]
    fn a_page_never_shows_under_the_address_of_a_site_that_did_not_answer() {
        let mut session = window();
        assert_eq!(session.shown_address(), BLANK);
        // Nothing shows yet, so the address on its way can.
        tell(&mut session, at(APP, true));
        assert!(session.awaits_page());
        assert_eq!(session.shown_address(), APP);

        tell(&mut session, HostEvent::Committed);
        tell(&mut session, at(APP, false));
        // The page asks for the bank and stays while the bank keeps silent.
        tell(&mut session, at(BANK, true));
        assert_eq!(session.shown_address(), APP);
        tell(&mut session, HostEvent::Committed);
        assert_eq!(session.shown_address(), BANK);
    }

    #[test]
    fn an_empty_window_its_opener_wrote_in_keeps_the_empty_address() {
        let mut session = window();
        tell(&mut session, at(BANK, true));
        // It was stopped, so what the opener wrote shows again.
        tell(&mut session, at(BANK, false));
        assert!(!session.awaits_page());
        assert_eq!(session.shown_address(), BLANK);
    }

    #[test]
    fn a_page_that_moves_within_its_site_takes_the_address_along() {
        let mut session = window();
        tell(&mut session, at(APP, true));
        tell(&mut session, HostEvent::Committed);
        let step = "https://app.example/password";
        tell(&mut session, at(step, false));
        assert_eq!(session.shown_address(), step);
    }

    #[test]
    fn a_window_that_did_not_load_says_where_it_was_going() {
        let mut session = window();
        let failed = HostEvent::Failed {
            url: BANK.into(),
            failure: Failure::Refused,
        };
        tell(&mut session, failed);
        assert_eq!(session.shown_address(), BANK);
        assert!(!session.is_empty_window());
    }

    #[test]
    fn a_window_is_empty_until_something_follows() {
        let mut session = window();
        assert!(session.is_empty_window());
        tell(&mut session, at(BLANK, false));
        assert!(session.is_empty_window());
        tell(&mut session, at(APP, true));
        assert!(!session.is_empty_window());
    }

    #[test]
    fn a_link_to_a_file_opens_only_what_its_page_may_read() {
        let folder = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(folder.path()).unwrap();
        let site = root.join("site");
        std::fs::create_dir(&site).unwrap();
        for file in [site.join("index.html"), site.join("next.html")] {
            std::fs::write(file, "").unwrap();
        }
        std::fs::write(root.join("private.html"), "").unwrap();
        let (view, _) = FakeWebView::new();
        let mut session = Session::new(Box::new(view));
        session.load(Target::File {
            path: site.join("index.html"),
            root: site.clone(),
        });
        let address = |file: &std::path::Path| url::Url::from_file_path(file).unwrap().to_string();
        let next = Target::File {
            path: site.join("next.html"),
            root: site.clone(),
        };
        let link = format!("{}?a=1#part", address(&site.join("next.html")));
        assert_eq!(session.linked(&link), Some(next));
        assert_eq!(session.linked(&address(&root.join("private.html"))), None);
        assert_eq!(session.linked(APP), Some(Target::Web(APP.into())));
        assert_eq!(session.linked("blob:https://a.b/1"), None);
    }
}
