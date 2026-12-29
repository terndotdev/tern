use tern_protocol::ids::{ProjectId, ThreadId};

use super::super::PanelMode;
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
        let resize = |panels: &mut PanelLayouts| panels.resize(Surface::Tools, dock, pixels);
        self.sizes.change(&mut self.shared, beside, resize);
    }

    /// The panel's width and height beside `beside`.
    fn size(&self, beside: &Beside) -> (f32, f32) {
        let tools = self.sizes.layouts(self.shared, beside).tools;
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
        .change(&mut settings.shared, &thread("a"), |panels| {
            panels.move_to(Surface::Tools, Dock::Bottom);
            panels.set_mode(Surface::Tools, PanelMode::Expanded);
            panels.resize(Surface::Tools, Dock::Bottom, 420.);
            panels.resize(Surface::Terminal, Dock::Bottom, 240.);
        });
    let there = settings.sizes.layouts(settings.shared, &thread("b"));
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
    let start = |settings: &mut Settings, thread: &str| {
        let (project, thread) = (ProjectId("p".into()), ThreadId(thread.into()));
        settings.sizes.start(SERVER, project, thread);
    };
    start(&mut settings, "a");
    assert_eq!(settings.size(&thread("a")), (640., 410.));
    assert_eq!(settings.size(&new_thread("p")), (360., 360.));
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
    ] {
        entries.insert(1, bad);
    }
    assert_eq!(PanelSizes::read(Some(&saved)), settings.sizes);
    assert!(PanelSizes::read(Some(&json!({ "a": 1 }))).is_empty());
    assert!(PanelSizes::read(None).is_empty());
}
