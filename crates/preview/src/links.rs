//! Where a web link clicked in the conversation opens: in a browser tab of
//! tern's panel, or in the system's default browser.

use url::Url;

use crate::address::Target;

/// Where the user opens web links from the conversation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OpenLinksWith {
    /// In a browser tab of tern's panel.
    Tern,
    /// In the system's default browser, as tern always did.
    #[default]
    Browser,
}

impl OpenLinksWith {
    pub const ALL: [OpenLinksWith; 2] = [OpenLinksWith::Tern, OpenLinksWith::Browser];

    /// The name settings store.
    pub fn key(self) -> &'static str {
        match self {
            OpenLinksWith::Tern => "tern",
            OpenLinksWith::Browser => "browser",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|choice| choice.key() == key)
    }

    /// The other choice, which a shift-click opens a link with, for that
    /// click only.
    pub fn other(self) -> Self {
        match self {
            OpenLinksWith::Tern => OpenLinksWith::Browser,
            OpenLinksWith::Browser => OpenLinksWith::Tern,
        }
    }

    /// The target of a click, with Shift reversing the user's preference.
    pub fn tab_for_click(self, href: &str, other_way: bool, tab_supported: bool) -> Option<Target> {
        let choice = if other_way { self.other() } else { self };
        choice.tab_for(href, tab_supported)
    }

    /// What a browser tab opens for `href` under this choice, or `None` when
    /// the system opens it: by choice, because this platform has no browser
    /// tab (`tab_supported` off), or because `href` is not a web page, such
    /// as a `mailto:` link or another app's scheme.
    pub fn tab_for(self, href: &str, tab_supported: bool) -> Option<Target> {
        if self != OpenLinksWith::Tern || !tab_supported {
            return None;
        }
        web_page(href).map(Target::Web)
    }
}

/// The page `href` names, if it is an `http` or `https` address with a host.
fn web_page(href: &str) -> Option<String> {
    let url = Url::parse(href.trim()).ok()?;
    let web = matches!(url.scheme(), "http" | "https");
    (web && url.host().is_some()).then(|| url.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_pages_open_in_a_tab_only_when_chosen_and_supported() {
        let page = "https://example.com/docs?q=1#top";
        assert_eq!(
            OpenLinksWith::Tern.tab_for(page, true),
            Some(Target::Web(page.to_owned()))
        );
        assert_eq!(
            OpenLinksWith::Tern.tab_for(" http://localhost:3000 ", true),
            Some(Target::Web("http://localhost:3000/".to_owned()))
        );
        assert_eq!(OpenLinksWith::Browser.tab_for(page, true), None);
        // Without a browser tab the system's browser opens it.
        assert_eq!(OpenLinksWith::Tern.tab_for(page, false), None);
    }

    #[test]
    fn the_other_choice_opens_a_web_page_the_other_way() {
        let page = "https://example.com/docs";
        assert_eq!(OpenLinksWith::Tern.other(), OpenLinksWith::Browser);
        assert_eq!(OpenLinksWith::Browser.other(), OpenLinksWith::Tern);
        // Shift-click with tern chosen goes to the system's browser.
        assert_eq!(OpenLinksWith::Tern.other().tab_for(page, true), None);
        // Shift-click with the browser chosen opens a tab.
        assert_eq!(
            OpenLinksWith::Browser.other().tab_for(page, true),
            Some(Target::Web(page.to_owned()))
        );
        // Without a browser tab both go to the system's browser.
        for choice in OpenLinksWith::ALL {
            assert_eq!(choice.other().tab_for(page, false), None, "{choice:?}");
        }
        // A link that is not a web page goes to the system either way.
        assert_eq!(
            OpenLinksWith::Browser
                .other()
                .tab_for("mailto:someone@example.com", true),
            None
        );
    }

    #[test]
    fn web_clicks_use_the_preference_and_shift_only_where_supported() {
        let page = "https://example.com/docs";
        for choice in OpenLinksWith::ALL {
            for shift in [false, true] {
                let expected = ((choice == OpenLinksWith::Tern) != shift)
                    .then(|| Target::Web(page.to_owned()));
                assert_eq!(choice.tab_for_click(page, shift, true), expected);
                assert_eq!(choice.tab_for_click(page, shift, false), None);
                assert_eq!(
                    choice.tab_for_click("mailto:example@example.com", shift, true),
                    None
                );
            }
        }
    }

    #[test]
    fn other_schemes_go_to_the_system() {
        for href in [
            "mailto:someone@example.com",
            "tel:+15551234",
            "slack://open",
            "ftp://example.com/file",
            "javascript:alert(1)",
            "not a link",
        ] {
            assert_eq!(OpenLinksWith::Tern.tab_for(href, true), None, "{href}");
        }
    }

    #[test]
    fn the_choice_reads_back_from_its_key() {
        assert_eq!(OpenLinksWith::default(), OpenLinksWith::Browser);
        for choice in OpenLinksWith::ALL {
            assert_eq!(OpenLinksWith::from_key(choice.key()), Some(choice));
        }
        assert_eq!(OpenLinksWith::from_key("safari"), None);
    }
}
