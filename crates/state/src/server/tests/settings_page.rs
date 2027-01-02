//! What is open on the settings page, and what ends it.

use tern_connections::no_node::NoNode;
use tern_connections::servers::ServerProject;
use tern_core::Unique;
use tern_providers::provider_settings::{AccountPage, Service};

use super::super::super::settings_page::{
    Left, OpenSettings, Opened, Section, SettingsChange, What,
};
use super::*;

fn project() -> What {
    What::Project(ServerProject::new(key(HOME), ProjectId("project".into())))
}

fn accounts() -> What {
    What::Account(AccountPage::BuiltIn(Service::Claude))
}

fn each_opened() -> [What; 4] {
    [What::Theme, accounts(), What::Recording, project()]
}

impl Window {
    fn open_settings(&mut self) {
        self.take(Input::Pages(PageChange::Open(Layer::Settings)));
    }

    fn go(&mut self, change: SettingsChange) {
        self.take(Input::SettingsPage(change));
    }

    /// Opens this on the section that shows.
    fn open_there(&mut self, what: &What) -> Unique {
        let opened = Opened::new(what.clone());
        let work = opened.work;
        self.go(SettingsChange::Open(opened));
        assert_eq!(self.opened().as_ref(), Some(what));
        work
    }

    #[track_caller]
    fn settings(&self) -> &OpenSettings {
        self.state.settings_page().expect("the settings are open")
    }

    fn opened(&self) -> Option<What> {
        self.settings()
            .opened
            .as_ref()
            .map(|opened| opened.what.clone())
    }
}

fn window() -> Window {
    let mut window = Window::new();
    window.follow(HOME, "token");
    window.open_settings();
    window
}

#[test]
fn another_section_ends_what_is_open() {
    let mut window = window();
    for what in each_opened() {
        window.open_there(&what);
        window.go(SettingsChange::To {
            section: Section::Labs,
            opens: None,
        });
        assert_eq!(
            (window.settings().chosen, window.opened()),
            (Section::Labs, None)
        );

        window.open_there(&what);
        window.go(SettingsChange::To {
            section: Section::Providers,
            opens: Some(accounts()),
        });
        assert_eq!(window.settings().chosen, Section::Providers);
        assert_eq!(window.opened(), Some(accounts()));

        window.open_there(&what);
        window.go(SettingsChange::Pick(Section::Chat));
        assert_eq!(
            (window.settings().chosen, window.opened()),
            (Section::Chat, None)
        );

        // The theme is among the rows of the appearance.
        window.open_there(&what);
        window.go(SettingsChange::Pick(Section::Appearance));
        let stays = Some(what.clone()).filter(|what| *what == What::Theme);
        assert_eq!(window.opened(), stays);

        // A section that went does not take along what is open on the one that shows.
        window.open_there(&what);
        window.go(SettingsChange::Instead(Section::Labs));
        assert_eq!(window.settings().chosen, Section::Labs);
        assert_eq!(window.opened(), Some(what));
    }
}

#[test]
fn what_opens_again_is_another_and_the_end_of_the_one_before_is_not_its() {
    let mut window = window();
    let first = window.open_there(&What::Recording);
    let second = window.open_there(&What::Recording);
    assert_ne!(first, second);
    window.go(SettingsChange::Close(first));
    assert_eq!(window.opened(), Some(What::Recording));
    window.go(SettingsChange::Close(second));
    assert_eq!(window.opened(), None);

    // So does a page that the same way leads to again.
    let to = || SettingsChange::To {
        section: Section::Providers,
        opens: Some(accounts()),
    };
    window.go(to());
    let before = window.settings().opened.clone();
    window.go(to());
    assert_ne!(window.settings().opened, before);
}

#[test]
fn typing_in_the_search_ends_what_is_open_but_a_recording() {
    let mut window = window();
    for (what, text, stays) in [
        (What::Theme, false, false),
        (accounts(), false, false),
        (project(), false, true),
        (project(), true, false),
        (What::Recording, true, true),
    ] {
        window.open_there(&what);
        window.go(SettingsChange::Typed { text });
        assert_eq!(window.opened(), stays.then_some(what));
    }
}

#[test]
fn escape_leaves_one_thing_at_a_time() {
    let mut window = window();
    let searching = [false, true];
    let left = |window: &Window| searching.map(|on| window.settings().left_by_escape(on, true));
    assert_eq!(left(&window), [Left::Settings, Left::Search]);
    for (what, leaves) in each_opened().into_iter().zip([
        [Left::Theme, Left::Search],
        [Left::Account, Left::Search],
        [Left::Recording, Left::Recording],
        [Left::Settings, Left::Search],
    ]) {
        window.open_there(&what);
        assert_eq!(left(&window), leaves, "{what:?}");
    }

    // The row does not ask about the theme any more.
    window.open_there(&What::Theme);
    assert_eq!(
        window.settings().left_by_escape(false, false),
        Left::Settings
    );
}

#[test]
fn the_settings_stay_without_node_on_a_section_that_opens_then() {
    for (drawn, stays) in [
        (Some(Section::Appearance), true),
        (Some(Section::LocalServer), true),
        (Some(Section::Chat), false),
        // The search found nothing.
        (None, false),
    ] {
        let mut window = window();
        window.go(SettingsChange::Pick(Section::Chat));
        window.open_there(&What::Theme);
        window.go(SettingsChange::Drawn(drawn));
        window.take(Input::Locked(Some(NoNode::NotFound)));
        let page = window.state.settings_page();
        assert_eq!(page.map(|page| page.chosen), drawn.filter(|_| stays));
        if stays {
            assert_eq!(window.opened(), Some(What::Theme));
        }
    }

    // They open on where the Node path is while tern is held.
    let mut window = Window::new();
    window.take(Input::Locked(Some(NoNode::NotFound)));
    window.open_settings();
    assert_eq!(window.settings().chosen, Section::LocalServer);
}

#[test]
fn nothing_is_open_once_the_settings_open_again() {
    let mut window = window();
    window.go(SettingsChange::Pick(Section::NewThreads));
    window.open_there(&project());
    window.take(Input::Pages(PageChange::Close(Layer::Settings)));
    // What the user did last can come after that.
    window.go(SettingsChange::Open(Opened::new(What::Theme)));
    assert_eq!(window.state.settings_page(), None);
    window.open_settings();
    assert_eq!(
        (window.settings().chosen, window.opened()),
        (Section::Appearance, None)
    );
}
