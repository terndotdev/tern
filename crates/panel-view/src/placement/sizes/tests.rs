use tern_core::panel::{PanelTab, ToolTab};
use tern_protocol::ids::{ProjectId, ThreadId};

use super::super::PanelMode;
use super::TabKind::{Browser, Files, Terminals};
use super::*;

const SERVER: &str = "ws://one.invalid";

fn thread(id: &str) -> Beside {
    Beside::Thread {
        server: SERVER.into(),
        thread: ThreadId(id.into()),
        opened_from: None,
    }
}

fn new_thread(project: &str) -> Beside {
    Beside::NewThread {
        server: SERVER.into(),
        project: ProjectId(project.into()),
    }
}

/// What the size goes by beside `beside` with no tab open.
fn by(beside: &Beside) -> SizedBy {
    SizedBy::new(beside.clone(), None)
}

/// The settings a file with `text` gives, as the app reads them.
fn parse(text: &str) -> (PanelLayouts, PanelSizes) {
    let value: Value = serde_json::from_str(text).unwrap();
    let sizes = PanelSizes::read(value.get("panelSizes"));
    (PanelLayouts::read(&value), sizes)
}

/// The settings of one user, with what the panel shows beside.
#[derive(Default)]
struct Settings {
    shared: PanelLayouts,
    sizes: PanelSizes,
}

impl Settings {
    fn resize(&mut self, beside: &Beside, dock: Dock, pixels: f32) {
        self.resize_with(beside, None, dock, pixels);
    }

    /// Resizes the panel as `tab` shows in it.
    fn resize_with(
        &mut self,
        beside: &Beside,
        tab: impl Into<Option<TabKind>>,
        dock: Dock,
        pixels: f32,
    ) {
        let resize = |panels: &mut PanelLayouts| panels.resize(Surface::Tools, dock, pixels);
        let by = SizedBy::new(beside.clone(), tab.into());
        self.sizes.change(&mut self.shared, &by, resize);
    }

    /// The panel's width and height beside `beside`.
    fn size(&self, beside: &Beside) -> (f32, f32) {
        self.size_with(beside, None)
    }

    /// The panel's width and height beside `beside` as `tab` shows in it.
    fn size_with(&self, beside: &Beside, tab: impl Into<Option<TabKind>>) -> (f32, f32) {
        let by = SizedBy::new(beside.clone(), tab.into());
        let tools = self.sizes.layouts(self.shared, &by).tools;
        (tools.extent(Dock::Right), tools.extent(Dock::Bottom))
    }
}

#[test]
fn a_size_is_only_for_the_thread_or_page_it_was_given_beside() {
    let mut settings = Settings::default();
    let elsewhere = Beside::Thread {
        server: "ws://two.invalid".into(),
        thread: ThreadId("a".into()),
        opened_from: None,
    };
    let pages = [Page::PullRequests, Page::Issues, Page::Workflows].map(Beside::Page);
    settings.resize(&thread("a"), Dock::Right, 900.);
    settings.resize(&thread("b"), Dock::Bottom, 500.);
    settings.resize(&new_thread("a"), Dock::Right, 480.);
    settings.resize(&pages[2], Dock::Right, 5000.);

    assert_eq!(settings.size(&thread("a")), (900., 360.));
    assert_eq!(settings.size(&thread("b")), (360., 500.));
    assert_eq!(settings.size(&new_thread("a")), (480., 360.));
    assert_eq!(settings.size(&pages[2]), (1200., 360.));
    let nothing = Beside::Nothing;
    for beside in [&thread("c"), &elsewhere, &pages[0], &pages[1], &nothing] {
        assert_eq!(settings.size(beside), (360., 360.));
    }
    assert_eq!(settings.shared, PanelLayouts::default());
}

/// A panel dragged wide in an earlier version opened that wide beside every
/// new thread, and resizing it there did not help the next one.
#[test]
fn the_size_an_earlier_version_kept_for_all_opens_nothing_wide() {
    let (shared, sizes) = parse(
        r#"{"panelWidth":1200,"panelHeight":1000,"panelSizes":[
            {"server":"ws://one.invalid","thread":"wide","width":900},
            {"page":"issues","height":500}]}"#,
    );
    let mut settings = Settings { shared, sizes };
    // What was resized keeps its size, for the edge it was resized at.
    assert_eq!(settings.size(&thread("wide")), (900., 360.));
    assert_eq!(settings.size(&Beside::Page(Page::Issues)), (360., 500.));
    let page = Beside::Page(Page::Workflows);
    for beside in [&thread("a"), &new_thread("p"), &page, &Beside::Nothing] {
        assert_eq!(settings.size(beside), (360., 360.));
    }
    settings.resize(&thread("a"), Dock::Right, 640.);
    assert_eq!(settings.size(&thread("a")), (640., 360.));
    assert_eq!(settings.size(&thread("b")), (360., 360.));
}

#[test]
fn only_the_panels_size_is_kept_apart() {
    let mut settings = Settings::default();
    settings
        .sizes
        .change(&mut settings.shared, &by(&thread("a")), |panels| {
            panels.move_to(Surface::Tools, Dock::Bottom);
            panels.set_mode(Surface::Tools, PanelMode::Expanded);
            panels.resize(Surface::Tools, Dock::Bottom, 420.);
            panels.resize(Surface::Terminal, Dock::Bottom, 240.);
        });
    let there = settings.sizes.layouts(settings.shared, &by(&thread("b")));
    assert_eq!(there, settings.shared);
    assert_eq!(there.tools.dock, Dock::Bottom);
    assert_eq!(there.tools.mode, PanelMode::Expanded);
    assert_eq!(there.tools.extent(Dock::Bottom), 360.);
    assert_eq!(there.terminal.extent(Dock::Bottom), 240.);
    assert_eq!(settings.size(&thread("a")), (360., 420.));
}

#[test]
fn a_reset_goes_to_the_default_and_leaves_the_others() {
    let mut settings = Settings::default();
    let default = f32::from(Surface::Tools.default_extent(Dock::Right));
    settings.resize(&thread("a"), Dock::Right, 900.);
    settings.resize(&thread("b"), Dock::Right, 700.);
    settings.resize(&thread("a"), Dock::Right, default);
    assert_eq!(settings.size(&thread("a")).0, default);
    assert_eq!(settings.size(&thread("b")).0, 700.);
}

#[test]
fn each_kind_of_tab_has_a_size_of_its_own_in_a_thread() {
    let mut settings = Settings::default();
    let (a, b) = (thread("a"), thread("b"));
    settings.resize_with(&a, Browser, Dock::Right, 900.);
    settings.resize_with(&a, Browser, Dock::Bottom, 500.);
    settings.resize_with(&a, Terminals, Dock::Right, 420.);

    assert_eq!(settings.size_with(&a, Browser), (900., 500.));
    assert_eq!(settings.size_with(&a, Terminals), (420., 360.));
    // Neither goes to a kind never resized, the panel with no tab open or
    // another thread.
    assert_eq!(settings.size_with(&a, Files), (360., 360.));
    assert_eq!(settings.size(&a), (360., 360.));
    assert_eq!(settings.size_with(&b, Browser), (360., 360.));
    assert_eq!(settings.sizes.0.len(), 1);
}

/// Earlier versions kept one size for all of a thread's tabs.
#[test]
fn a_kind_never_resized_has_the_threads_size() {
    let (shared, sizes) = parse(
        r#"{"panelSizes":[
            {"server":"ws://one.invalid","thread":"a","width":800,"height":500}]}"#,
    );
    let mut settings = Settings { shared, sizes };
    let a = thread("a");
    for tab in [None, Some(Files), Some(Browser)] {
        assert_eq!(settings.size_with(&a, tab), (800., 500.));
    }
    // Only the edge that was dragged leaves it.
    settings.resize_with(&a, Browser, Dock::Right, 1000.);
    assert_eq!(settings.size_with(&a, Browser), (1000., 500.));
    settings.resize(&a, Dock::Right, 600.);
    settings.resize(&a, Dock::Bottom, 400.);
    assert_eq!(settings.size_with(&a, Browser), (1000., 400.));
    assert_eq!(settings.size_with(&a, Files), (600., 400.));
}

#[test]
fn a_reset_leaves_the_other_kinds_and_the_threads_size() {
    let mut settings = Settings::default();
    let a = thread("a");
    settings.resize(&a, Dock::Right, 700.);
    settings.resize_with(&a, Browser, Dock::Right, 900.);
    for tab in [Browser, Files] {
        settings.resize_with(&a, tab, Dock::Right, 360.);
        assert_eq!(settings.size_with(&a, tab).0, 360.);
    }
    assert_eq!(settings.size_with(&a, Terminals).0, 700.);
    assert_eq!(settings.size(&a).0, 700.);
}

#[test]
fn a_page_and_the_window_with_no_thread_have_one_size_for_every_tab() {
    for beside in [Beside::Page(Page::Issues), Beside::Nothing] {
        let mut settings = Settings::default();
        settings.resize_with(&beside, Browser, Dock::Right, 900.);
        assert_eq!(settings.size_with(&beside, Files).0, 900.);
        assert_eq!(settings.size(&beside).0, 900.);
    }
}

#[test]
fn the_tabs_that_show_one_kind_of_thing_share_a_size() {
    use TabKind::*;
    let id = |id: &str| ThreadId(id.into());
    let phone = PanelTab::Device {
        host: "local".into(),
        id: "phone".into(),
    };
    let kinds = [
        (PanelTab::File("a.rs".into()), Files),
        (PanelTab::Files(tern_core::Unique::fresh()), Files),
        (PanelTab::Tool(ToolTab::Explorer), Files),
        (PanelTab::Preview(tern_core::Unique::fresh()), Browser),
        (PanelTab::Tool(ToolTab::Changes), Changes),
        (PanelTab::Tool(ToolTab::Search), Search),
        (PanelTab::Tool(ToolTab::SourceControl), SourceControl),
        (PanelTab::Tool(ToolTab::PullRequest), PullRequest),
        (PanelTab::Terminal("term-1".into()), Terminals),
        (PanelTab::SideChat(id("side")), Conversations),
        (PanelTab::Subagent(id("child")), Conversations),
        (PanelTab::NewSubagent, Conversations),
        (phone, Screens),
        (PanelTab::Tool(ToolTab::Device), Screens),
        (PanelTab::MacApp, Screens),
        (PanelTab::DeviceTools, DeviceTools),
        (PanelTab::Tool(ToolTab::Docker), Docker),
    ];
    for (tab, kind) in kinds {
        assert_eq!(TabKind::of(&tab), kind, "{tab:?}");
        // Each comes back from the settings file.
        assert_eq!(TabKind::from_key(kind.key()), Some(kind));
    }
}

#[test]
fn with_no_thread_on_screen_the_panel_has_a_size_no_other_starts_from() {
    let mut settings = Settings::default();
    settings.resize(&thread("a"), Dock::Right, 900.);
    settings.resize(&Beside::Nothing, Dock::Right, 500.);
    assert_eq!(settings.size(&Beside::Nothing).0, 500.);
    assert_eq!(settings.size(&thread("b")).0, 360.);
    assert_eq!(settings.size(&thread("a")).0, 900.);
}

#[test]
fn a_started_thread_takes_the_new_threads_size_along() {
    let mut settings = Settings::default();
    settings.resize(&new_thread("p"), Dock::Right, 640.);
    settings.resize(&new_thread("p"), Dock::Bottom, 410.);
    settings.resize_with(&new_thread("p"), Browser, Dock::Right, 900.);
    let start = |settings: &mut Settings, thread: &str| {
        let (project, thread) = (ProjectId("p".into()), ThreadId(thread.into()));
        settings.sizes.start(SERVER, project, thread);
    };
    start(&mut settings, "a");
    assert_eq!(settings.size(&thread("a")), (640., 410.));
    assert_eq!(settings.size_with(&thread("a"), Browser), (900., 410.));
    assert_eq!(settings.size(&new_thread("p")), (360., 360.));
    assert_eq!(settings.size_with(&new_thread("p"), Browser), (360., 360.));
    // The next one was not resized, and leaves the first as it is.
    start(&mut settings, "b");
    assert_eq!(settings.size(&thread("b")), (360., 360.));
    assert_eq!(settings.size(&thread("a")), (640., 410.));
}

#[test]
fn the_sizes_of_the_threads_resized_longest_ago_go_first() {
    let mut settings = Settings::default();
    let page = Beside::Page(Page::Workflows);
    settings.resize(&page, Dock::Right, 800.);
    settings.resize(&Beside::Nothing, Dock::Right, 810.);
    for id in 0..MAX_THREADS {
        settings.resize(&thread(&id.to_string()), Dock::Right, 500.);
    }
    // The first one is resized again, so the second is the oldest.
    settings.resize(&thread("0"), Dock::Right, 510.);
    settings.resize(&new_thread("p"), Dock::Right, 520.);
    let saved = json!({ "panelSizes": settings.sizes.write() }).to_string();
    for sizes in [settings.sizes.clone(), parse(&saved).1] {
        settings.sizes = sizes;
        assert_eq!(settings.sizes.0.len(), MAX_THREADS + 2);
        assert_eq!(settings.size(&thread("1")).0, 360.);
        assert_eq!(settings.size(&thread("0")).0, 510.);
        assert_eq!(settings.size(&thread("2")).0, 500.);
        assert_eq!(settings.size(&new_thread("p")).0, 520.);
        assert_eq!(settings.size(&page).0, 800.);
        assert_eq!(settings.size(&Beside::Nothing).0, 810.);
    }
    // What is over the room in a file that something else wrote goes too.
    let many: Vec<_> = (0..MAX_THREADS + 5)
        .map(|id| json!({ "server": SERVER, "thread": id.to_string(), "width": 600 }))
        .collect();
    let read = PanelSizes::read(Some(&many.into()));
    assert_eq!(read.0.len(), MAX_THREADS);
    assert!(read.position(&thread("0")).is_some());
}

#[test]
fn what_is_saved_comes_back_and_a_bad_entry_is_left_out_alone() {
    let mut settings = Settings::default();
    let subagent = Beside::Thread {
        server: SERVER.into(),
        thread: ThreadId("child".into()),
        opened_from: Some(ThreadId("a".into())),
    };
    settings.resize(&subagent, Dock::Right, 610.);
    settings.resize(&new_thread("p"), Dock::Bottom, 300.);
    settings.resize(&Beside::Page(Page::Issues), Dock::Right, 620.);
    settings.resize(&Beside::Nothing, Dock::Bottom, 640.);
    settings.resize(&thread("a"), Dock::Right, 630.);
    settings.resize_with(&thread("a"), Files, Dock::Right, 640.);
    settings.resize_with(&thread("a"), Browser, Dock::Bottom, 650.);
    // With no size but a tab's.
    settings.resize_with(&thread("b"), Terminals, Dock::Right, 660.);
    let mut saved = settings.sizes.write();
    assert_eq!(PanelSizes::read(Some(&saved)), settings.sizes);

    let entries = saved.as_array_mut().unwrap();
    for bad in [
        json!("nonsense"),
        json!({ "page": "a later one", "width": 500 }),
        json!({ "thread": "no server", "width": 500 }),
        json!({ "server": SERVER, "width": 500 }),
        json!({ "noThread": false, "width": 500 }),
        json!({ "server": SERVER, "thread": "narrow", "width": 20 }),
        json!({ "server": SERVER, "thread": "no size" }),
        json!({ "server": SERVER, "thread": "no size", "tabs": {} }),
        json!({ "server": SERVER, "thread": "no size", "tabs": 500 }),
        json!({ "server": SERVER, "thread": "narrow", "tabs": { "files": { "width": 20 } } }),
        json!({ "server": SERVER, "thread": "new", "tabs": { "a later one": { "width": 500 } } }),
    ] {
        entries.insert(1, bad);
    }
    // A bad size of one kind of tab leaves the others there.
    entries[0]["tabs"]["files"] = json!("nonsense");
    entries[0]["tabs"]["a later one"] = json!({ "width": 500 });
    assert_eq!(PanelSizes::read(Some(&saved)), settings.sizes);
    assert!(PanelSizes::read(Some(&json!({ "a": 1 }))).is_empty());
    assert!(PanelSizes::read(None).is_empty());
}
