use super::*;
use crate::find::Found;
use crate::testing::{Calls, FakeWebView};

fn marks() -> Marks {
    Marks {
        all: "yellow".into(),
        current: "orange".into(),
    }
}

fn session() -> (Session, Calls) {
    let (view, calls) = FakeWebView::new();
    (Session::new(Box::new(view)), calls)
}

fn taken(calls: &Calls) -> Vec<String> {
    std::mem::take(&mut *calls.borrow_mut())
}

const FRAME: Frame = Frame {
    x: 10.,
    y: 20.,
    width: 300.,
    height: 200.,
};

fn web(url: &str) -> Target {
    Target::Web(url.into())
}

fn at(url: &str, loading: bool) -> HostEvent {
    HostEvent::Navigation(Navigation {
        url: Some(url.into()),
        loading,
        ..Navigation::default()
    })
}

#[test]
fn calls_wait_for_a_web_view_that_comes_up_later() {
    let (mut session, calls) = session();
    session.set_dark(true);
    session.set_frame(Some(FRAME));
    session.set_shown(true);
    session.load(web("http://localhost:1/"));
    session.load(web("http://localhost:2/"));
    assert!(taken(&calls).is_empty());

    session.apply(HostEvent::Ready, &marks());
    assert_eq!(
        taken(&calls),
        [
            "dark true",
            "frame 10 20 300 200",
            "load http://localhost:2/",
            "visible true"
        ]
    );
}

#[test]
fn the_page_hides_while_blank_covered_or_failed() {
    let (mut session, calls) = session();
    session.apply(HostEvent::Ready, &marks());
    session.set_frame(Some(FRAME));
    session.set_shown(true);
    // Nothing loaded: the tab offers local servers instead.
    assert_eq!(taken(&calls), ["visible false", "frame 10 20 300 200"]);
    assert!(session.is_blank());

    session.load(web("http://localhost:5173/"));
    assert_eq!(
        taken(&calls),
        ["load http://localhost:5173/", "visible true"]
    );

    // A menu over the panel.
    session.set_shown(false);
    session.set_shown(true);
    assert_eq!(taken(&calls), ["visible false", "visible true"]);

    session.apply(
        HostEvent::Failed {
            url: "http://localhost:5173/".into(),
            failure: Failure::Refused,
        },
        &marks(),
    );
    assert_eq!(taken(&calls), ["visible false"]);
    assert!(!session.page_shows());
    assert_eq!(session.address(), "http://localhost:5173/");

    // Trying again loads the address that failed, as it never showed.
    session.reload();
    assert_eq!(
        taken(&calls),
        ["load http://localhost:5173/", "visible true"]
    );
}

#[test]
fn reloading_a_page_that_showed_reloads_it() {
    let (mut session, calls) = session();
    session.apply(HostEvent::Ready, &marks());
    session.load(web("https://example.com/"));
    session.apply(at("https://example.com/", false), &marks());
    taken(&calls);
    session.reload();
    assert_eq!(taken(&calls), ["reload"]);
}

#[test]
fn history_moves_only_where_there_is_history() {
    let (mut session, calls) = session();
    session.apply(HostEvent::Ready, &marks());
    taken(&calls);
    session.go_back();
    session.go_forward();
    assert!(taken(&calls).is_empty());
    session.apply(
        HostEvent::Navigation(Navigation {
            can_go_back: true,
            ..Navigation::default()
        }),
        &marks(),
    );
    session.go_back();
    session.go_forward();
    assert_eq!(taken(&calls), ["back"]);
}

#[test]
fn find_searches_again_once_the_page_moves_on() {
    let (mut session, calls) = session();
    session.apply(HostEvent::Ready, &marks());
    session.load(web("https://example.com/"));
    session.apply(at("https://example.com/", false), &marks());
    taken(&calls);
    session.open_find();
    session.search("hello", &marks());
    session.apply(
        HostEvent::Found(Some(Found {
            active: 1,
            matches: 3,
        })),
        &marks(),
    );
    session.step(false, &marks());
    assert_eq!(taken(&calls), ["find Search(\"hello\")", "find Previous"]);
    assert_eq!(session.find().label().as_deref(), Some("1/3"));

    session.apply(at("https://example.com/next", true), &marks());
    assert_eq!(session.find().found, None);
    assert!(taken(&calls).is_empty());
    session.apply(at("https://example.com/next", false), &marks());
    assert_eq!(taken(&calls), ["find Search(\"hello\")"]);

    session.close_find(&marks());
    assert_eq!(taken(&calls), ["find Clear"]);
    // A late answer after closing leaves the bar as it was closed.
    session.apply(HostEvent::Found(None), &marks());
    assert_eq!(session.find().found, None);
}

#[test]
fn an_unavailable_platform_takes_no_calls() {
    for (event, readiness) in [
        (HostEvent::Unavailable, Readiness::Unavailable),
        (HostEvent::WebView2Missing, Readiness::WebView2Missing),
    ] {
        let (mut session, calls) = session();
        session.load(web("https://example.com/"));
        session.apply(event, &marks());
        session.apply(HostEvent::Ready, &marks());
        session.reload();
        assert!(taken(&calls).is_empty());
        assert_eq!(session.readiness(), readiness);
    }
}

#[test]
fn the_tab_is_named_by_title_then_host_then_file() {
    let (mut session, _) = session();
    assert_eq!(session.title(), None);
    session.load(web("http://localhost:5173/app"));
    assert_eq!(session.title().as_deref(), Some("localhost:5173"));
    let root = std::env::temp_dir();
    session.load(Target::File {
        path: root.join("my report.html"),
        root,
    });
    assert_eq!(session.title().as_deref(), Some("my report.html"));
    session.apply(
        HostEvent::Navigation(Navigation {
            url: Some("https://example.com/".into()),
            title: "  Example  ".into(),
            ..Navigation::default()
        }),
        &marks(),
    );
    assert_eq!(session.title().as_deref(), Some("Example"));
}

#[test]
fn editing_keys_reach_only_a_loaded_page() {
    let (mut session, calls) = session();
    session.edit(Edit::Copy);
    session.apply(HostEvent::Ready, &marks());
    let ready = taken(&calls);
    session.edit(Edit::Paste);
    assert!(taken(&calls).is_empty(), "after {ready:?}");

    session.load(web("http://localhost:1/"));
    taken(&calls);
    session.edit(Edit::Undo);
    assert_eq!(taken(&calls), ["edit Undo"]);
}

#[test]
fn a_load_is_done_only_once_its_own_page_came() {
    let (mut session, _) = session();
    session.apply(HostEvent::Ready, &marks());
    session.load(web("http://localhost:1/"));
    session.apply(at("http://localhost:1/", true), &marks());
    session.apply(HostEvent::Committed, &marks());
    assert_eq!(session.progress(), Progress::Committed);
    session.apply(at("http://localhost:1/", false), &marks());
    assert_eq!(session.progress(), Progress::Loaded);

    // The page before is still there, and is not taken for the next one.
    session.load(web("http://localhost:2/"));
    assert_eq!(session.progress(), Progress::Idle);
    session.apply(at("http://localhost:1/", true), &marks());
    assert_eq!(session.progress(), Progress::Loading);
}

#[test]
fn a_page_gets_its_size_once_the_web_view_is_up() {
    let (mut session, calls) = session();
    let phone = Some((390, 844));
    session.set_viewport(phone, 0.5);
    assert!(taken(&calls).is_empty());
    session.apply(HostEvent::Ready, &marks());
    taken(&calls);

    // Each frame says the size again.
    session.set_viewport(phone, 0.5);
    session.set_viewport(phone, 0.5);
    session.set_viewport(None, 1.);
    assert_eq!(
        taken(&calls),
        ["viewport Some((390, 844)) 0.5", "viewport None 1"]
    );
}

#[test]
fn only_a_fragment_of_the_page_that_is_there_moves_within_it() {
    let (mut session, _) = session();
    session.apply(HostEvent::Ready, &marks());
    let (page, part) = (web("http://localhost:1/a"), web("http://localhost:1/a#b"));
    // The address it was asked for is no page yet.
    session.load(page.clone());
    assert!(!session.moves_within(&part));
    assert_eq!(session.page_url(), None);

    session.apply(at("http://localhost:1/a", true), &marks());
    session.apply(HostEvent::Committed, &marks());
    session.apply(at("http://localhost:1/a", false), &marks());
    assert!(session.moves_within(&part));
    // The same address loads again, and may be a download now.
    assert!(!session.moves_within(&page));
    assert!(!session.moves_within(&web("http://localhost:1/c#b")));
}

#[test]
fn a_page_is_answered_once_and_never_left_waiting() {
    use tern_protocol::preview_automation::{Dialog, DialogKind};
    let asks = || {
        HostEvent::Dialog(Dialog {
            kind: DialogKind::Prompt,
            message: "Your name?".into(),
            default_value: String::new(),
        })
    };
    let (mut session, calls) = session();
    session.apply(HostEvent::Ready, &marks());
    session.load(web("http://localhost:1/"));
    taken(&calls);

    session.apply(asks(), &marks());
    assert!(session.answer_dialog(true, Some("Ann")));
    assert!(!session.answer_dialog(true, Some("Bob")));
    assert_eq!(taken(&calls), ["dialog true Some(\"Ann\")"]);

    // Leaving the page turns its question down first.
    session.apply(asks(), &marks());
    session.load(web("http://localhost:2/"));
    assert_eq!(
        taken(&calls),
        ["dialog false None", "load http://localhost:2/"]
    );
    assert_eq!(session.dialog(), None);
}

#[test]
fn queued_focus_waits_until_the_page_is_visible() {
    let (mut session, calls) = session();
    session.set_shown(true);
    session.set_frame(Some(FRAME));
    session.load(web("http://localhost:1/"));
    session.focus();

    session.apply(HostEvent::Ready, &marks());
    assert_eq!(
        taken(&calls),
        [
            "frame 10 20 300 200",
            "load http://localhost:1/",
            "visible true",
            "focus"
        ]
    );
}

#[test]
fn leaving_the_page_before_it_is_ready_cancels_queued_focus() {
    let (mut session, calls) = session();
    session.load(web("http://localhost:1/"));
    session.focus();
    session.blur();

    session.apply(HostEvent::Ready, &marks());
    assert_eq!(taken(&calls), ["load http://localhost:1/", "visible false"]);
}
