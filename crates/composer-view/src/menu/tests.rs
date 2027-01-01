use std::time::Duration;

use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use serde_json::json;
use tern_composer::composer_menu;
use tern_composer::shown::Shown;
use tern_core::file_picker;

use crate::catalog::CommandCatalog;
use crate::composer::Ask;
use crate::testing::Alone;

const FOLDER: &str = "/project";

fn works_in(folder: Option<&str>) -> Shown {
    Shown {
        folder: folder.map(str::to_owned),
        ..Shown::nothing()
    }
}

fn composer(cx: &mut TestAppContext) -> (Entity<Alone>, &mut VisualTestContext) {
    cx.update(gpui_kit::component::init);
    let (view, cx) = cx.add_window_view(Alone::new);
    cx.update(|window, cx| {
        let composer = view.read(cx).composer.clone();
        composer.update(cx, |composer, cx| {
            composer.show(works_in(Some(FOLDER)), cx);
            let catalog = CommandCatalog {
                commands: serde_json::from_value(
                    json!([{ "name": "review" }, { "name": "compact" }]),
                )
                .expect("commands read as the server's"),
                skills: serde_json::from_value(json!([{ "name": "tidy", "enabled": true }]))
                    .expect("skills read as the server's"),
            };
            composer.offer_commands(catalog, cx);
            composer.browse_sent(|_| vec!["Sent before".into()]);
            composer.focus(window, cx);
        });
    });
    (view, cx)
}

fn set(view: &Entity<Alone>, text: &str, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        let field = view.read(cx).composer.read(cx).field().clone();
        field.update(cx, |field, cx| {
            field.set_value(text.to_owned(), window, cx);
            field.set_selected_range(text.len()..text.len(), cx);
        });
        view.update(cx, |_, cx| cx.notify());
    });
    cx.run_until_parked();
}

fn value(view: &Entity<Alone>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |view, cx| view.composer.read(cx).text(cx))
}

/// Answers the search for `query`, which shows if the menu waits for it.
fn answer(view: &Entity<Alone>, query: &str, paths: &[&str], cx: &mut VisualTestContext) {
    let paths = paths.iter();
    let entries: Vec<_> = paths
        .map(|path| json!({ "path": path, "kind": "file" }))
        .collect();
    let found = serde_json::from_value(json!({ "entries": entries, "truncated": false }))
        .expect("files read as the server's");
    let composer = view.read_with(cx, |view, _| view.composer.clone());
    composer.update(cx, |composer, cx| {
        composer.take_files(FOLDER, query.into(), Ok(found), cx)
    });
    cx.run_until_parked();
}

fn labels(view: &Entity<Alone>, cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|window, cx| view.read(cx).composer.read(cx).menu_rows(window, cx))
}

/// The searches that the menu asked for.
fn searched(view: &Entity<Alone>, cx: &mut VisualTestContext) -> Vec<String> {
    view.read_with(cx, |view, _| {
        let asked = view.asked.iter();
        let searches = asked.filter_map(|ask| match ask {
            Ask::Search { query, .. } => Some(query.clone()),
            _ => None,
        });
        searches.collect()
    })
}

#[gpui_kit::test]
fn the_keys_choose_a_file_and_leave_the_text_once_the_menu_is_gone(cx: &mut TestAppContext) {
    let (view, cx) = composer(cx);
    set(&view, "See @", cx);
    cx.executor().advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    answer(&view, "", &["a.rs", "b.rs", "c.rs"], cx);
    // Up from the first row goes round to the last.
    cx.simulate_keystrokes("up up enter");
    assert_eq!(
        value(&view, cx),
        format!("See {} ", composer_menu::file_link("b.rs"))
    );
    cx.simulate_keystrokes("up");
    assert_eq!(value(&view, cx), "Sent before");
}

#[gpui_kit::test]
fn files_are_asked_for_once_typing_pauses_and_only_the_last_answer_counts(cx: &mut TestAppContext) {
    let (view, cx) = composer(cx);
    set(&view, "@", cx);
    cx.executor().advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    for typed in ["@m", "@ma"] {
        set(&view, typed, cx);
    }
    cx.executor()
        .advance_clock(Duration::from_millis(file_picker::DEBOUNCE_MS));
    cx.run_until_parked();
    assert_eq!(searched(&view, cx), ["", "ma"]);
    answer(&view, "", &["other.rs"], cx);
    assert_eq!(
        labels(&view, cx),
        Vec::<String>::new(),
        "an answer too late"
    );
    answer(&view, "ma", &["src/main.rs"], cx);
    assert_eq!(labels(&view, cx), ["src/main.rs"]);
}

#[gpui_kit::test]
fn files_are_of_the_folder_that_the_composer_goes_by(cx: &mut TestAppContext) {
    let (view, cx) = composer(cx);
    let composer = view.read_with(cx, |view, _| view.composer.clone());
    let goes_to = |folder: Option<&str>, cx: &mut VisualTestContext| {
        composer.update(cx, |composer, cx| composer.show(works_in(folder), cx));
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(1));
        cx.run_until_parked();
    };
    set(&view, "@", cx);
    goes_to(Some("/other"), cx);
    answer(&view, "", &["late.rs"], cx);
    assert!(
        labels(&view, cx).is_empty(),
        "it asked that of a folder it left"
    );
    // Back there it asks again, in the menu that stayed open.
    goes_to(Some(FOLDER), cx);
    answer(&view, "", &["main.rs"], cx);
    assert_eq!(labels(&view, cx), ["main.rs"]);
    let asked = searched(&view, cx).len();
    goes_to(None, cx);
    assert!(labels(&view, cx).is_empty());
    assert_eq!(
        searched(&view, cx).len(),
        asked,
        "there is nowhere to search"
    );
}

#[gpui_kit::test]
fn escape_keeps_the_menu_shut_until_another_trigger(cx: &mut TestAppContext) {
    let (view, cx) = composer(cx);
    set(&view, "/", cx);
    assert!(!labels(&view, cx).is_empty());
    cx.simulate_keystrokes("escape");
    assert!(labels(&view, cx).is_empty());
    set(&view, "/re", cx);
    assert!(labels(&view, cx).is_empty(), "the same trigger");
    set(&view, "$", cx);
    assert_eq!(labels(&view, cx), ["tidy"]);
    set(&view, "/re", cx);
    assert!(
        !labels(&view, cx).is_empty(),
        "the first was gone meanwhile"
    );
}

#[gpui_kit::test]
fn the_slash_menu_lists_what_the_composer_can_do_now(cx: &mut TestAppContext) {
    let (view, cx) = composer(cx);
    set(&view, "/", cx);
    assert_eq!(
        labels(&view, cx),
        ["/model", "/review", "/compact", "/skill:tidy"]
    );
    // `/compact` goes alone, and a side chat starts where the thread can have one.
    let composer = view.read_with(cx, |view, _| view.composer.clone());
    composer.update(cx, |composer, cx| {
        composer.attachments_mut().begin("notes.md", false);
        let shown = Shown {
            side_chats: true,
            ..works_in(Some(FOLDER))
        };
        composer.show(shown, cx);
    });
    assert_eq!(
        labels(&view, cx),
        ["/model", "/side", "/btw", "/review", "/skill:tidy"]
    );
}
