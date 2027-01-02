//! What goes as the user goes to another section of the settings, by each way there is, and
//! what Escape leaves, one thing at a time.

use gpui_kit::size;
use gpui_kit::test::TestWindowExt as _;

use super::*;
use crate::settings_page::{SettingsPage, Standing};

mod servers;

/// What the user has open on a section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Opened {
    Theme,
    Account,
    Recording,
    Project,
}

const EACH_OPENED: [Opened; 4] = [
    Opened::Theme,
    Opened::Account,
    Opened::Recording,
    Opened::Project,
];

impl Standing {
    fn opened(&self) -> Vec<Opened> {
        let Self {
            shown: _,
            theme,
            account,
            recording,
            project,
            query: _,
            top: _,
        } = self;
        let open = [*theme, *account, *recording, *project];
        let opened = EACH_OPENED.into_iter().zip(open);
        opened
            .filter_map(|(opened, open)| open.then_some(opened))
            .collect()
    }
}

/// How the user gets to a section while the settings are open.
#[derive(Clone, Copy)]
enum Way {
    /// By its row in the list.
    Row(&'static str),
    Asked(fn(&mut Workspace, &mut Window, &mut Context<Workspace>)),
}

/// Has the page show what something else in the window asks it for.
fn page(
    this: &mut Workspace,
    cx: &mut Context<Workspace>,
    show: impl FnOnce(&mut SettingsPage, &mut Context<SettingsPage>),
) {
    let page = this.stage.pages.settings().unwrap().clone();
    page.update(cx, show);
}

fn project() -> ServerProject {
    ServerProject::new(server(SERVER), ProjectId("project".into()))
}

/// Each way with the section it leads to and what is open there then.
const WAYS: [(Way, &str, Option<Opened>); 9] = [
    (Way::Row("Chat"), "Chat", None),
    (Way::Row("Providers"), "Providers", None),
    (Way::Row("Shortcuts"), "Shortcuts", None),
    (Way::Row("NewThreads"), "NewThreads", None),
    (
        Way::Asked(|this, window, cx| {
            page(this, cx, |page, cx| page.show_performance(window, cx));
        }),
        "Performance",
        None,
    ),
    (
        Way::Asked(|this, window, cx| {
            page(this, cx, |page, cx| page.show_labs(window, cx));
        }),
        "Labs",
        None,
    ),
    (
        Way::Asked(|this, window, cx| {
            page(this, cx, |page, cx| page.show_source_control(window, cx));
        }),
        "SourceControl",
        None,
    ),
    (
        Way::Asked(|this, window, cx| this.open_scheduled_tasks(false, window, cx)),
        "ScheduledTasks",
        None,
    ),
    (
        Way::Asked(|this, window, cx| this.open_claude_accounts(window, cx)),
        "Providers",
        Some(Opened::Account),
    ),
];

impl Scene<'_> {
    /// Opens the settings with every row of the list in view.
    fn open_settings(&mut self) {
        self.cx.simulate_resize(size(px(1400.), px(1400.)));
        self.begin(&[Settings]);
    }

    /// How the settings stand, if they are open.
    fn standing(&mut self) -> Option<Standing> {
        let workspace = self.workspace.clone();
        self.cx.update(|_, cx| {
            let page = workspace.read(cx).stage.pages.settings()?;
            Some(page.read(cx).standing(page.entity_id(), cx))
        })
    }

    #[track_caller]
    fn stands(&mut self) -> Standing {
        self.standing().expect("the settings are open")
    }

    fn go(&mut self, way: Way) {
        match way {
            Way::Row(name) => self.press(format!("settings-section-{name}").leak()),
            Way::Asked(ask) => self.act(ask),
        }
    }

    /// Presses what has this selector.
    #[track_caller]
    fn press(&mut self, selector: &'static str) {
        let at = self.cx.debug_bounds(selector).unwrap().center();
        self.cx.simulate_click(at, Default::default());
        draw(self.cx);
    }

    fn click(&mut self, id: &'static str) {
        self.cx.update(|window, cx| window.click(id, cx));
        draw(self.cx);
    }

    fn open(&mut self, opened: Opened) {
        match opened {
            Opened::Theme => {
                self.go(Way::Row("Appearance"));
                self.click("new-theme");
            }
            Opened::Account => self.act(|this, window, cx| this.open_claude_accounts(window, cx)),
            Opened::Recording => {
                self.go(Way::Row("Shortcuts"));
                self.press("shortcut-keys-0");
            }
            Opened::Project => self.act(|this, window, cx| {
                this.open_project_thread_defaults(project(), window, cx);
            }),
        }
        assert_eq!(self.stands().opened(), [opened]);
    }

    /// Types in the search of the settings.
    fn search(&mut self, text: &str) {
        self.act(|this, window, cx| page(this, cx, |page, cx| page.focus_search(window, cx)));
        self.cx.simulate_input(text);
        draw(self.cx);
    }
}

#[test]
fn what_is_open_on_a_section_goes_as_the_user_goes_to_another() {
    run("sections::section_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn section_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Scene::new(cx);
    desk.open_settings();
    for opened in EACH_OPENED {
        for (way, section, opens) in WAYS {
            desk.open(opened);
            desk.go(way);
            let stands = desk.stands();
            let case = format!("{opened:?}, {section}");
            assert_eq!(stands.shown.as_deref(), Some(section), "{case}");
            assert_eq!(stands.opened(), Vec::from_iter(opens), "{case}");
        }
    }
}

// The theme is edited among the rows of that section, so its row leads to the theme itself.
#[test]
fn the_row_of_the_appearance_keeps_the_theme_that_is_edited() {
    run("sections::appearance_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn appearance_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Scene::new(cx);
    desk.open_settings();
    desk.open(Opened::Theme);
    desk.go(Way::Row("Appearance"));
    assert_eq!(desk.stands().opened(), [Opened::Theme]);

    // Also where the search found the section while another was chosen.
    desk.go(Way::Row("Chat"));
    desk.search("theme");
    assert_eq!(desk.stands().shown.as_deref(), Some("Appearance"));
    desk.click("new-theme");
    assert_eq!(desk.stands().opened(), [Opened::Theme]);
    desk.go(Way::Row("Appearance"));
    let stands = desk.stands();
    assert_eq!(stands.opened(), [Opened::Theme]);
    assert_eq!(stands.query, "theme");
}

#[test]
fn a_row_keeps_what_is_searched_for_and_every_other_way_empties_it() {
    run("sections::search_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn search_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Scene::new(cx);
    desk.open_settings();
    for (way, section, opens) in WAYS {
        desk.go(Way::Row("Appearance"));
        desk.act(|this, window, cx| page(this, cx, |page, cx| page.show_labs(window, cx)));
        // Every section has it in its texts.
        desk.search("e");
        desk.go(way);
        let stands = desk.stands();
        let kept = match way {
            Way::Row(_) => "e",
            Way::Asked(_) => "",
        };
        assert_eq!(stands.query, kept, "{section}");
        assert_eq!(stands.opened(), Vec::from_iter(opens), "{section}");
        assert_eq!(stands.shown.as_deref(), Some(section));
    }
}

#[test]
fn typing_in_the_search_ends_what_is_open() {
    run("sections::typing_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn typing_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Scene::new(cx);
    desk.open_settings();
    // No key gets to the search while a shortcut is recorded.
    for opened in [Opened::Theme, Opened::Account, Opened::Project] {
        desk.open(opened);
        let before = desk.stands().shown;
        desk.search("e");
        let stands = desk.stands();
        assert_eq!(stands.shown, before, "{opened:?}");
        assert_eq!(stands.opened(), [], "{opened:?}");
        desk.act(|this, window, cx| page(this, cx, |page, cx| page.show_labs(window, cx)));
    }
}

/// Each way and whether the section begins at its top.
const SCROLLS: [(Way, bool); 6] = [
    (Way::Row("Appearance"), false),
    (WAYS[4].0, true),
    (WAYS[5].0, true),
    (WAYS[6].0, true),
    (WAYS[7].0, false),
    (WAYS[8].0, false),
];

#[test]
fn only_some_ways_go_to_the_top_of_the_section() {
    run("sections::scroll_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn scroll_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Scene::new(cx);
    desk.open_settings();
    for (at, (way, to_top)) in SCROLLS.into_iter().enumerate() {
        desk.cx.simulate_resize(size(px(1400.), px(1400.)));
        desk.go(Way::Row("Shortcuts"));
        desk.cx.simulate_resize(size(px(1400.), px(420.)));
        draw(desk.cx);
        desk.act(|this, _, cx| page(this, cx, |page, _| page.scroll_down(px(200.))));
        assert_eq!(desk.stands().top, px(-200.), "{at}");
        let top = match way {
            Way::Row(_) => {
                desk.go(way);
                desk.stands().top
            }
            // As it is before the next frame, in which a short section has no room to scroll.
            Way::Asked(ask) => desk.act(|this, window, cx| {
                ask(this, window, cx);
                let page = this.stage.pages.settings().unwrap();
                page.read(cx).standing(page.entity_id(), cx).top
            }),
        };
        let expected = if to_top { px(0.) } else { px(-200.) };
        assert_eq!(top, expected, "{at}");
    }
}

#[test]
fn escape_leaves_one_thing_of_the_settings_at_a_time() {
    run("sections::one_at_a_time_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn one_at_a_time_in_scratch(cx: &mut TestAppContext) {
    let mut desk = Scene::new(cx);
    desk.open_settings();
    for opened in [Opened::Theme, Opened::Account, Opened::Recording] {
        desk.open(opened);
        desk.escape();
        assert_eq!(desk.stands().opened(), [], "{opened:?}");
        let (open, keys) = desk.shows();
        assert_eq!((open, keys), (vec![Settings], Keys::On(Settings)));
    }

    // The search field goes before the theme, and its text stays.
    desk.go(Way::Row("Chat"));
    desk.search("theme");
    desk.click("new-theme");
    desk.act(|this, window, cx| page(this, cx, |page, cx| page.focus_search(window, cx)));
    desk.escape();
    assert_eq!(desk.stands().opened(), [Opened::Theme]);
    desk.escape();
    let stands = desk.stands();
    assert_eq!((stands.opened(), stands.query.as_str()), (vec![], "theme"));

    // The defaults of a project are left with the settings.
    desk.open(Opened::Project);
    desk.escape();
    assert_eq!(desk.standing().map(|stands| stands.shown), None);
    assert_eq!(desk.shows(), (vec![], Keys::Composer));
}
