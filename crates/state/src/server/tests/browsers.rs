//! Which browser tab an agent gets, in which profile its new ones open, and how long a tab
//! lasts.

use tern_core::Unique;
use tern_core::panel::owners::Owner;
use tern_core::panel::{PanelTab, ToolTab};
use tern_preview::profiles::Profile;
use tern_protocol::ids::ThreadId;

use super::super::super::{
    BrowserChange, BrowserPage, BrowserRefusal, BrowserUse, OpenedBrowser, PanelChange, Reply,
    Slot, TabChange,
};
use super::*;

const CHANGES: PanelTab = PanelTab::Tool(ToolTab::Changes);

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

/// A window on the thread `a`, whose server has another one, `b`.
fn window() -> Window {
    let mut window = Window::new();
    let server = window.follow(HOME, "token");
    window.take(Input::ServerShown(key(HOME)));
    window.link(server, Link::Connected);
    let mut rows = rows("idle");
    let row = rows["snapshot"]["threads"][0].clone();
    let threads = ["a", "b"].map(|id| {
        let mut row = row.clone();
        row["id"] = json!(id);
        row
    });
    rows["snapshot"]["threads"] = json!(threads);
    window.shell(server, rows);
    window.shell(server, json!({ "kind": "synchronized" }));
    window.take(Input::Select(Some(id("a"))));
    window
}

impl Window {
    fn panel_slot(&self) -> Slot {
        self.state.panel().slot()
    }

    fn change(&mut self, slot: Slot, change: TabChange) -> Option<OpenedBrowser> {
        let reply = self.take(Input::Panel(PanelChange::In(slot, change))).reply;
        reply.map(|reply| {
            let Reply::Browser(opened) = reply else {
                panic!("nothing else is told of a tab: {reply:?}");
            };
            opened
        })
    }

    fn opens(&mut self, profile: Profile, picked: bool, in_front: bool) -> Unique {
        let open = BrowserChange::Open {
            profile,
            picked,
            in_front,
        };
        let slot = self.panel_slot();
        let opened = self.change(slot, TabChange::Browser(open)).unwrap();
        assert_eq!(opened.new_in, Some(profile));
        opened.tab
    }

    /// Its agent opens a tab in the panel at `slot`, or goes on in the one at `kept`.
    fn agent_opens(&mut self, slot: Slot, kept: Option<Unique>) -> OpenedBrowser {
        let open = BrowserChange::OpenForAgent {
            kept,
            chosen: Profile::Original,
            in_front: false,
        };
        self.change(slot, TabChange::Browser(open)).unwrap()
    }

    fn close_browser(&mut self, tab: Unique) {
        let slot = self.panel_slot();
        self.change(slot, TabChange::Close(PanelTab::Preview(tab)));
    }

    fn turn_to(&mut self, tab: Unique) {
        let slot = self.panel_slot();
        self.change(slot, TabChange::Turned(PanelTab::Preview(tab)));
    }

    /// The page that the agent of `thread` gets without naming one.
    fn page(&self, thread: &str) -> Option<BrowserPage> {
        self.state.browser_page(&id(thread), None).unwrap()
    }

    /// The tabs that keep what draws them.
    fn drawn(&self) -> Vec<Unique> {
        let panels = self.state.open().panels.into_iter();
        panels.flat_map(|panel| panel.browsers).collect()
    }
}

#[test]
fn an_agent_goes_on_where_it_was_then_in_front_of_the_user_then_in_the_newest_tab() {
    let mut window = window();
    let slot = window.panel_slot();
    assert_eq!(window.page("a"), None);
    let one = window.opens(Profile::Original, false, true);
    let two = window.opens(Profile::Original, false, false);
    assert_eq!(window.page("a"), Some(BrowserPage::of_tab(one)));

    window.change(slot, TabChange::Open(CHANGES));
    assert_eq!(window.page("a"), Some(BrowserPage::of_tab(two)));

    let worked = BrowserPage::of_tab(one);
    window.change(slot, TabChange::Browser(BrowserChange::Worked(worked)));
    window.turn_to(two);
    assert_eq!(window.page("a"), Some(worked));
    window.close_browser(one);
    assert_eq!(window.page("a"), Some(BrowserPage::of_tab(two)));
    // Another thread has none of them.
    assert_eq!(window.page("b"), None);
}

#[test]
fn an_agent_in_a_window_that_closed_goes_on_in_its_tab() {
    let mut window = window();
    let slot = window.panel_slot();
    let tab = window.opens(Profile::Original, false, true);
    window.opens(Profile::Original, false, true);
    let has = |windows: &[u64]| {
        let windows = windows.to_vec();
        TabChange::Browser(BrowserChange::Windows { tab, windows })
    };
    window.change(slot, has(&[1, 2]));
    let popup = BrowserPage {
        tab,
        window: Some(2),
    };
    window.change(slot, TabChange::Browser(BrowserChange::Worked(popup)));
    assert_eq!(window.page("a"), Some(popup));

    // The page that opened it may wait for it, so it is not led elsewhere.
    let a = id("a");
    let page = |window: &Window, wanted| window.state.browser_page_for(&a, None, wanted);
    assert_eq!(page(&window, BrowserUse::Act), Ok(popup));
    let refused = page(&window, BrowserUse::Lead);
    assert_eq!(refused, Err(BrowserRefusal::InWindow));

    window.change(slot, has(&[1]));
    assert_eq!(
        page(&window, BrowserUse::Lead),
        Ok(BrowserPage::of_tab(tab))
    );
}

#[test]
fn a_page_goes_by_its_name_for_its_own_thread_alone() {
    let mut window = window();
    let tab = window.opens(Profile::Original, false, true);
    let other = window.opens(Profile::Original, false, true);
    let name = BrowserPage::of_tab(tab).name();
    let (a, b) = (id("a"), id("b"));
    let found = window.state.browser_page(&a, Some(&name));
    assert_eq!(found, Ok(Some(BrowserPage::of_tab(tab))));
    let none = Err(BrowserRefusal::NoSuchTab(name.clone()));
    assert_eq!(window.state.browser_page(&b, Some(&name)), none);
    let nothing = window.state.browser_page_for(&b, None, BrowserUse::Act);
    assert_eq!(nothing, Err(BrowserRefusal::NoTab));

    window.close_browser(tab);
    assert_eq!(window.state.browser_page(&a, Some(&name)), none);
    assert_eq!(window.drawn(), [other]);
}

#[test]
fn a_tab_keeps_what_draws_it_until_it_closes_or_its_thread_is_gone() {
    let mut window = window();
    let tab = window.opens(Profile::Original, false, true);
    window.take(Input::Select(Some(id("b"))));
    assert_eq!(window.drawn(), [tab]);
    // One for a thread off screen leaves the user where they are.
    let of_a = window.state.panel_of(&Owner::Thread(id("a"))).unwrap();
    let slot = of_a.slot();
    let opened = window.agent_opens(slot, None);
    assert_eq!(opened.new_in, Some(Profile::Original));
    assert_eq!(window.drawn(), [tab, opened.tab]);
    assert_eq!(window.state.selected(), Some(&id("b")));
    assert!(window.state.panel().tabs().is_empty());

    window.take(Input::ServerLeft);
    assert!(window.drawn().is_empty());
}

#[test]
fn an_agent_opens_its_tabs_in_the_profile_the_user_named_last_until_that_tab_closes() {
    let mut window = window();
    let slot = window.panel_slot();
    let first = window.agent_opens(slot, None);
    assert_eq!(first.new_in, Some(Profile::Original));
    // It goes on in its own.
    let again = window.agent_opens(slot, Some(first.tab));
    assert_eq!((again.tab, again.new_in), (first.tab, None));

    // One that opened in another profile without the user naming it says nothing.
    window.opens(Profile::Named([1; 16]), false, true);
    assert_eq!(window.agent_opens(slot, Some(first.tab)).new_in, None);

    let named = window.opens(Profile::Incognito, true, true);
    assert_eq!(window.page("a"), Some(BrowserPage::of_tab(named)));
    let other = window.agent_opens(slot, Some(first.tab));
    assert_eq!(other.new_in, Some(Profile::Incognito));
    let last = window.opens(Profile::Named([2; 16]), true, false);
    let latest = window.agent_opens(slot, None);
    assert_eq!(latest.new_in, Some(Profile::Named([2; 16])));

    // Another thread keeps to what is chosen in the settings.
    window.take(Input::Select(Some(id("b"))));
    let elsewhere = window.panel_slot();
    let there = window.agent_opens(elsewhere, None);
    assert_eq!(there.new_in, Some(Profile::Original));
    window.take(Input::Select(Some(id("a"))));

    window.close_browser(last);
    let after = window.agent_opens(slot, None);
    assert_eq!(after.new_in, Some(Profile::Original));
}
