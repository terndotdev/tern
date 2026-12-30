use super::*;
use crate::find::Found;
use crate::testing::{Calls, FakeWebView, Heard, asks_for_files};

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
    session.set_shown(true);
    session.set_viewport(phone, 0.5);
    assert!(taken(&calls).is_empty());
    session.apply(HostEvent::Ready, &marks());
    assert_eq!(
        taken(&calls),
        ["viewport Some((390, 844)) 0.5", "visible false"]
    );

    // Each frame says the size again.
    session.set_viewport(phone, 0.5);
    session.set_viewport(phone, 0.5);
    session.set_viewport(None, 1.);
    assert_eq!(taken(&calls), ["viewport None 1"]);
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
fn a_page_hears_once_of_the_files_it_asks_for() {
    let (mut session, _) = session();
    session.apply(HostEvent::Ready, &marks());
    session.load(web("http://localhost:1/"));
    let heard = Heard::default();
    let asks = |session: &mut Session| {
        let request = asks_for_files(&heard);
        let picking = Rc::downgrade(&request);
        session.apply(HostEvent::Files(request), &marks());
        picking
    };
    let (picked, nothing) = (vec![PathBuf::from("/a.txt")], Vec::new());

    // Picked, and canceled the next time.
    for files in [&picked, &nothing] {
        let picking = asks(&mut session);
        // A move within the page leaves it there.
        session.apply(at("http://localhost:1/#part", false), &marks());
        assert!(session.asks_for_files());
        session.answer_files(&picking, files);
        session.answer_files(&picking, &picked);
        assert!(!session.asks_for_files());
        assert_eq!(heard.take(), std::slice::from_ref(files));
    }

    // What is picked for a page that was left goes nowhere.
    for left in [HostEvent::Committed, failed("http://localhost:1/")] {
        let picking = asks(&mut session);
        session.apply(left, &marks());
        assert!(!session.asks_for_files());
        session.answer_files(&picking, &picked);
        assert_eq!(heard.take(), std::slice::from_ref(&nothing));
    }

    // Asked again before the first was picked.
    let (first, second) = (asks(&mut session), asks(&mut session));
    session.answer_files(&first, &picked);
    session.answer_files(&second, &picked);
    assert_eq!(heard.take(), [nothing.clone(), picked]);

    // The tab closes.
    asks(&mut session);
    drop(session);
    assert_eq!(heard.take(), [nothing]);
}

#[test]
fn only_the_current_focus_request_reaches_the_visible_page() {
    for keep_focus in [false, true] {
        let (mut session, calls) = session();
        session.set_shown(true);
        session.set_frame(Some(FRAME));
        session.load(web("http://localhost:1/"));
        session.focus();
        if !keep_focus {
            session.blur();
        }
        session.apply(HostEvent::Ready, &marks());
        let mut expected = vec![
            "frame 10 20 300 200",
            "load http://localhost:1/",
            "visible true",
        ];
        expected.extend(keep_focus.then_some("focus"));
        assert_eq!(taken(&calls), expected);
    }
}

#[test]
fn a_web_view_over_the_window_hides_until_its_first_page_comes() {
    let (mut view, calls) = FakeWebView::new();
    view.covers = true;
    let mut session = Session::new(Box::new(view));
    session.set_frame(Some(FRAME));
    session.set_shown(true);
    session.load(web("http://localhost:1/"));
    session.focus();
    assert!(session.awaits_page());
    session.apply(HostEvent::Ready, &marks());
    taken(&calls);
    session.apply(at("http://localhost:1/", true), &marks());
    assert!(session.awaits_page() && !session.page_shows());
    // It takes the keys it was given once it shows.
    session.apply(HostEvent::Committed, &marks());
    assert_eq!(taken(&calls), ["visible true", "focus"]);
    assert!(!session.awaits_page());

    // The page that is there stays while the next one loads.
    session.load(web("http://localhost:2/"));
    session.apply(at("http://localhost:2/", true), &marks());
    assert!(!session.awaits_page() && session.page_shows());

    // After one that did not load, there is none again. A load that is
    // stopped, or a download, brings none, and nothing is on its way then.
    session.apply(failed("http://localhost:2/"), &marks());
    session.reload();
    session.apply(at("http://localhost:2/", true), &marks());
    assert!(session.awaits_page() && !session.page_shows());
    session.apply(at("http://localhost:2/", false), &marks());
    assert!(!session.awaits_page() && session.page_shows());
    session.apply(at("http://localhost:3/", true), &marks());
    assert!(session.awaits_page() && !session.page_shows());
}

/// Has the page `session` loads come at `url`, whole.
fn arrive(session: &mut Session, url: &str) {
    session.apply(at(url, true), &marks());
    session.apply(HostEvent::Committed, &marks());
    session.apply(at(url, false), &marks());
}

fn failed(url: &str) -> HostEvent {
    HostEvent::Failed {
        url: url.into(),
        failure: Failure::Refused,
    }
}

#[test]
fn a_page_that_is_open_shows_again_as_it_is() {
    let (mut session, _) = session();
    let page = web("https://example.com/pull/1");
    assert_eq!(session.reopens(&page), None, "a blank tab has no page");
    session.apply(HostEvent::Ready, &marks());
    session.load(page.clone());
    session.apply(at("https://example.com/pull/1", true), &marks());
    assert_eq!(session.reopens(&page), Some(Reopen::Show), "on its way");
    arrive(&mut session, "https://example.com/pull/1");
    assert_eq!(session.reopens(&page), Some(Reopen::Show));
    let slash = web("https://example.com/pull/1/");
    assert_eq!(session.reopens(&slash), Some(Reopen::Show));
    assert_eq!(session.reopens(&web("https://example.com/pull/2")), None);
}

#[test]
fn a_link_to_a_place_in_the_open_page_goes_there() {
    let (mut session, _) = session();
    session.apply(HostEvent::Ready, &marks());
    let (page, part) = (web("http://localhost:1/a"), web("http://localhost:1/a#b"));
    session.load(page.clone());
    arrive(&mut session, "http://localhost:1/a");
    assert_eq!(session.reopens(&part), Some(Reopen::Load));

    // The move starts no load, so no page comes for it.
    session.load(part.clone());
    session.apply(at("http://localhost:1/a#b", false), &marks());
    assert_eq!(session.reopens(&part), Some(Reopen::Show));
    // A link to the page as a whole leaves the reader where they are.
    assert_eq!(session.reopens(&page), Some(Reopen::Show));
}

#[test]
fn a_tab_has_only_the_page_the_user_went_to() {
    let (mut session, _) = session();
    session.apply(HostEvent::Ready, &marks());
    let (first, next) = (web("https://example.com/a"), web("https://example.com/b"));
    session.load(first.clone());
    arrive(&mut session, "https://example.com/a");
    session.apply(at("https://example.com/b", true), &marks());
    assert_eq!(session.reopens(&first), None);
    arrive(&mut session, "https://example.com/b");
    assert_eq!(session.reopens(&first), None);
    assert_eq!(session.reopens(&next), Some(Reopen::Show));
    // Back on the first one.
    arrive(&mut session, "https://example.com/a");
    assert_eq!(session.reopens(&first), Some(Reopen::Show));
    assert_eq!(session.reopens(&next), None);
}

#[test]
fn a_link_its_site_sends_elsewhere_finds_the_page_it_led_to() {
    let (mut session, _) = session();
    session.apply(HostEvent::Ready, &marks());
    let link = web("http://example.com/issues/1");
    session.load(link.clone());
    session.apply(at("http://example.com/issues/1", true), &marks());
    arrive(&mut session, "https://example.com/pull/1");
    for asked in [&link, &web("https://example.com/pull/1")] {
        assert_eq!(session.reopens(asked), Some(Reopen::Show), "{asked:?}");
    }
    arrive(&mut session, "https://example.com/pull/1/files");
    assert_eq!(session.reopens(&link), None);
}

#[test]
fn a_load_no_page_came_for_does_not_claim_the_next_page() {
    let page = "http://localhost:1/a";
    let next = "http://localhost:1/next";
    let start = || {
        let (mut session, _) = session();
        session.apply(HostEvent::Ready, &marks());
        session.load(web(page));
        arrive(&mut session, page);
        session
    };
    // A move within the page, which the web view may report as a load.
    for loading in [false, true] {
        let mut session = start();
        let part = "http://localhost:1/a#b";
        session.load(web(part));
        session.apply(at(part, loading), &marks());
        session.apply(at(part, false), &marks());
        arrive(&mut session, next);
        assert_eq!(session.reopens(&web(part)), None);
        assert_eq!(session.reopens(&web(page)), None);
        assert_eq!(session.reopens(&web(next)), Some(Reopen::Show));
    }

    // A download, which leaves the page that is there.
    let mut session = start();
    let download = web("http://localhost:1/a.zip");
    session.load(download.clone());
    session.apply(at("http://localhost:1/a.zip", true), &marks());
    assert_eq!(session.reopens(&download), Some(Reopen::Show));
    session.apply(at(page, false), &marks());
    assert_eq!(session.reopens(&download), None);
    assert_eq!(session.reopens(&web(page)), Some(Reopen::Show));

    // A failure the user went back from.
    let mut session = start();
    let gone = "http://localhost:2/";
    session.load(web(gone));
    session.apply(at(gone, true), &marks());
    session.apply(failed(gone), &marks());
    session.apply(
        HostEvent::Navigation(Navigation {
            url: Some(gone.into()),
            can_go_back: true,
            ..Navigation::default()
        }),
        &marks(),
    );
    assert_eq!(session.reopens(&web(gone)), Some(Reopen::Load));
    session.go_back();
    arrive(&mut session, page);
    assert_eq!(session.reopens(&web(gone)), None);
    assert_eq!(session.reopens(&web(page)), Some(Reopen::Show));
}

#[test]
fn a_page_that_did_not_come_is_tried_again() {
    let (mut session, _) = session();
    let page = web("http://localhost:1/");
    session.apply(HostEvent::Ready, &marks());
    session.load(page.clone());
    session.apply(at("http://localhost:1/", true), &marks());
    session.apply(failed("http://localhost:1/"), &marks());
    assert_eq!(session.reopens(&page), Some(Reopen::Load));

    // A link of the page that failed is what the tab has now.
    session.load(page.clone());
    arrive(&mut session, "http://localhost:1/");
    session.apply(at("http://localhost:1/next", true), &marks());
    session.apply(failed("http://localhost:1/next"), &marks());
    assert_eq!(session.reopens(&page), None);
    let next = web("http://localhost:1/next");
    assert_eq!(session.reopens(&next), Some(Reopen::Load));
}

#[test]
fn a_file_is_found_by_its_name_however_the_web_view_spells_it() {
    let (mut session, _) = session();
    session.apply(HostEvent::Ready, &marks());
    let folder = std::env::temp_dir();
    let file = |name: &str, root: &std::path::Path| Target::File {
        path: folder.join(name),
        root: root.to_path_buf(),
    };
    let report = file("\u{d55c}.html", &folder);
    session.load(report.clone());
    // WebKit's address for it has the letters of the syllable apart.
    let mut there = url::Url::from_file_path(folder.join("x")).unwrap();
    there
        .path_segments_mut()
        .unwrap()
        .pop()
        .push("\u{1112}\u{1161}\u{11ab}.html");
    arrive(&mut session, there.as_str());
    assert_eq!(session.reopens(&report), Some(Reopen::Show));
    assert_eq!(session.reopens(&file("other.html", &folder)), None);
    // Opened with another folder to read, it needs a load to read it.
    let wider = file("\u{d55c}.html", folder.parent().unwrap());
    assert_eq!(session.reopens(&wider), Some(Reopen::Load));
}

#[test]
fn a_tab_that_gets_no_web_view_is_not_used_again() {
    for event in [HostEvent::Unavailable, HostEvent::WebView2Missing] {
        let (mut session, _) = session();
        let page = web("https://example.com/");
        session.load(page.clone());
        assert_eq!(session.reopens(&page), Some(Reopen::Load), "still starting");
        session.apply(event, &marks());
        assert_eq!(session.reopens(&page), None);
    }
}

#[test]
fn a_file_written_since_it_was_read_is_read_again() {
    let scratch = tempfile::tempdir().unwrap();
    let path = scratch.path().join("report.html");
    let write = |text: &str, at: u64| {
        std::fs::write(&path, text).unwrap();
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(at);
        let file = std::fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(at).unwrap();
    };
    let report = Target::File {
        path: path.clone(),
        root: scratch.path().to_path_buf(),
    };
    write("first", 1_000);
    let (mut session, _) = session();
    session.apply(HostEvent::Ready, &marks());
    session.load(report.clone());
    arrive(&mut session, &report.address());
    assert_eq!(session.reopens(&report), Some(Reopen::Show));
    write("second", 2_000);
    assert_eq!(session.reopens(&report), Some(Reopen::Load));
    // The user's own refresh reads it too.
    session.reload();
    assert_eq!(session.reopens(&report), Some(Reopen::Show));
}

#[test]
fn restoring_the_landed_page_keeps_the_original_link_and_history() {
    let (mut session, _) = session();
    session.apply(HostEvent::Ready, &marks());
    let first = web("https://example.com/one");
    let asked = web("https://example.com/two");
    let landed = web("https://example.com/redirected");
    for (target, page) in [(&first, &first), (&asked, &landed)] {
        session.load(target.clone());
        session.apply(at(&page.address(), true), &marks());
        session.apply(HostEvent::Committed, &marks());
        session.apply(at(&page.address(), false), &marks());
    }
    session.set_dark(true);
    session.set_viewport(Some((640, 480)), 0.5);
    let (view, calls) = FakeWebView::new();
    session.replace_view(Box::new(view));
    assert_eq!(session.reopens(&asked), Some(Reopen::Show));
    assert_eq!(session.resume_target(), Some(landed.clone()));
    session.resume(landed.clone());
    assert_eq!(session.progress(), Progress::Idle);
    session.apply(HostEvent::Ready, &marks());
    assert_eq!(
        taken(&calls),
        [
            "dark true",
            "viewport Some((640, 480)) 1",
            "frame 0 0 640 480",
            "load https://example.com/redirected",
            "visible false"
        ]
    );
    session.apply(at(&landed.address(), true), &marks());
    session.apply(HostEvent::Committed, &marks());
    session.apply(at(&landed.address(), false), &marks());
    assert_eq!(session.reopens(&asked), Some(Reopen::Show));
    assert!(session.navigation().can_go_back);
    session.go_back();
    assert_eq!(taken(&calls), ["load https://example.com/one"]);
    session.apply(at(&first.address(), false), &marks());
    assert!(session.navigation().can_go_forward);
    session.go_forward();
    assert_eq!(taken(&calls), ["load https://example.com/redirected"]);
}

#[test]
fn native_back_keeps_the_forward_entry_after_discard() {
    let (mut session, _) = session();
    session.apply(HostEvent::Ready, &marks());
    let a = "https://example.com/a";
    let b = "https://example.com/b";
    let c = "https://example.com/c";
    session.load(web(a));
    for page in [a, b, c] {
        arrive(&mut session, page);
    }
    // The page called history.back(), bypassing the tab's own buttons.
    session.apply(
        HostEvent::Navigation(Navigation {
            url: Some(b.into()),
            can_go_back: true,
            can_go_forward: true,
            ..Navigation::default()
        }),
        &marks(),
    );
    let (view, calls) = FakeWebView::new();
    session.replace_view(Box::new(view));
    session.resume(web(b));
    session.apply(HostEvent::Ready, &marks());
    arrive(&mut session, b);
    taken(&calls);
    session.go_back();
    assert_eq!(taken(&calls), [format!("load {a}")]);
    arrive(&mut session, a);
    session.go_forward();
    assert_eq!(taken(&calls), [format!("load {b}")]);
    arrive(&mut session, b);
    session.go_forward();
    assert_eq!(taken(&calls), [format!("load {c}")]);
}

#[test]
fn the_browser_keeps_post_results_even_after_navigating_away() {
    let (mut session, calls) = session();
    session.apply(HostEvent::Ready, &marks());
    session.load(web("https://example.com/"));
    session.apply(HostEvent::NonGet, &marks());
    arrive(&mut session, "https://example.com/receipt");
    assert_eq!(session.resume_target(), None);
    session.apply(
        HostEvent::Navigation(Navigation {
            url: Some("https://example.com/next".into()),
            can_go_back: true,
            ..Navigation::default()
        }),
        &marks(),
    );
    assert_eq!(session.resume_target(), None);
    taken(&calls);
    session.go_back();
    assert_eq!(taken(&calls), ["back"]);
}

#[test]
fn a_file_grant_cannot_recreate_a_query_or_fragment() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("index.html");
    std::fs::write(&path, "").unwrap();
    let file = Target::File {
        path,
        root: folder.path().to_owned(),
    };
    let (mut session, _) = session();
    session.load(file.clone());
    assert_eq!(session.resume_target(), Some(file.clone()));
    for suffix in ["?page=2", "#/settings"] {
        arrive(&mut session, &format!("{}{suffix}", file.address()));
        assert_eq!(session.resume_target(), None);
    }
}

#[test]
fn a_link_in_a_page_resumes_at_its_own_address_without_granting_a_file() {
    let (mut session, _) = session();
    session.load(web("https://example.com/"));
    session.apply(at("https://example.com/other#part", false), &marks());
    assert_eq!(
        session.resume_target(),
        Some(web("https://example.com/other#part"))
    );
    for url in [
        "file:///not-a-grant",
        "blob:https://example.com/data",
        "javascript:bad()",
    ] {
        session.apply(at(url, false), &marks());
        assert_eq!(session.resume_target(), None);
    }
}

#[test]
fn only_a_visible_child_supplies_a_picture_and_can_be_released_while_hidden() {
    let (mut session, calls) = session();
    let cover = |session: &mut Session| session.cover(Some(oneshot::channel().0));
    cover(&mut session);
    assert!(taken(&calls).is_empty());

    session.apply(HostEvent::Ready, &marks());
    session.set_frame(Some(FRAME));
    session.set_shown(true);
    taken(&calls);
    cover(&mut session);
    assert!(taken(&calls).is_empty());

    session.load(web("http://localhost:1/"));
    taken(&calls);
    cover(&mut session);
    session.set_shown(false);
    cover(&mut session);
    session.cover(None);
    assert_eq!(
        taken(&calls),
        ["cover true", "visible false", "cover false"]
    );
}

#[test]
fn a_hidden_resize_leaves_the_visible_frame_and_focus_alone() {
    let (mut tab, calls) = session();
    tab.apply(HostEvent::Ready, &marks());
    tab.load(web("https://example.com/"));
    tab.set_frame(Some(FRAME));
    tab.set_shown(true);
    taken(&calls);
    tab.set_shown(false);
    tab.set_viewport(Some((390, 844)), 0.5);
    assert_eq!(tab.scale(), 1.);
    assert_eq!(
        taken(&calls),
        [
            "visible false",
            "viewport Some((390, 844)) 1",
            "frame 0 0 390 844"
        ]
    );
    tab.set_shown(true);
    assert_eq!(tab.scale(), 0.5);
    assert_eq!(
        taken(&calls),
        [
            "viewport Some((390, 844)) 0.5",
            "frame 10 20 300 200",
            "visible true"
        ]
    );
    tab.hide_for_overlay();
    assert_eq!(tab.scale(), 0.5);
    assert_eq!(taken(&calls), ["visible false"]);
    tab.set_shown(true);
    assert_eq!(taken(&calls), ["visible true"]);
    tab.set_shown(false);
    tab.set_viewport(None, 1.);
    assert_eq!(
        taken(&calls),
        [
            "visible false",
            "viewport Some((390, 844)) 1",
            "frame 0 0 390 844",
            "viewport None 1",
            "frame 10 20 300 200"
        ]
    );
}

#[test]
fn resize_while_waking_replaces_the_discarded_viewport_before_loading() {
    let (mut tab, _) = session();
    tab.apply(HostEvent::Ready, &marks());
    tab.set_viewport(Some((390, 844)), 0.5);
    let (view, calls) = FakeWebView::new();
    tab.replace_view(Box::new(view));
    tab.resume(web("https://example.com/"));
    tab.set_viewport(Some((800, 600)), 0.75);
    assert!(taken(&calls).is_empty());
    tab.apply(HostEvent::Ready, &marks());
    assert_eq!(
        taken(&calls),
        [
            "viewport Some((800, 600)) 1",
            "frame 0 0 800 600",
            "load https://example.com/",
            "visible false"
        ]
    );
}

#[test]
fn an_appearance_request_needs_a_live_view_and_survives_replacement() {
    let (mut tab, calls) = session();
    assert!(tab.request_dark(true).try_recv().unwrap().is_err());
    tab.apply(HostEvent::Ready, &marks());
    assert_eq!(taken(&calls), ["visible false"]);

    tab.set_dark(false);
    assert_eq!(tab.request_dark(true).try_recv(), Ok(Ok(())));
    tab.set_dark(true);
    assert_eq!(taken(&calls), ["dark false", "dark true"]);

    let (view, replacement) = FakeWebView::new();
    tab.replace_view(Box::new(view));
    tab.apply(HostEvent::Ready, &marks());
    assert_eq!(taken(&replacement), ["dark true", "visible false"]);
}

#[test]
fn a_dialog_answer_cannot_grant_access_and_a_new_origin_cancels_the_question() {
    use crate::access::{Access, Permission};
    let (mut session, _) = session();
    let site = "https://test.localhost";
    session.apply(HostEvent::Ready, &marks());
    session.load(web(site));
    session.apply(at(site, false), &marks());
    session.apply(HostEvent::Committed, &marks());
    let access = Access::default();
    access.commit(site);
    let (events, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let (reply, mut answer) = oneshot::channel();
    access.request(&events, site, Permission::Microphone, move |allow| {
        reply.send(allow).unwrap();
    });
    session.apply(receiver.try_recv().unwrap(), &marks());
    let drawn = session.question().unwrap().clone();
    assert!(!session.answer_dialog(true, None));
    assert!(answer.try_recv().is_err());
    session.apply(at("https://elsewhere.test", false), &marks());
    session.answer_question(&drawn, true).unwrap();
    assert!(!answer.try_recv().unwrap());
    assert!(session.question().is_none());
}
