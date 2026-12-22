use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::{
    App, Context, Entity, Focusable as _, IntoElement, ParentElement as _, Render, Styled as _,
    TestAppContext, VisualTestContext, Window, div, px,
};
use serde_json::json;
use tern_composer::composer_menu;
use tern_core::file_picker;

use super::{Host, Menu, Row, Scope, active_trigger, keys, render, rows, sync};
use crate::catalog::CommandCatalog;

/// A composer's text with the menu over it, and what the menu asked of it.
struct Composer {
    field: Entity<TextareaState>,
    menu: Menu,
    scope: Scope,
    searched: Vec<String>,
    arrows: usize,
}

impl Host for Composer {
    fn menu(&self) -> &Menu {
        &self.menu
    }

    fn menu_mut(&mut self) -> &mut Menu {
        &mut self.menu
    }

    fn opens_menu(&self) -> bool {
        true
    }

    fn menu_scope(&self, _: &App) -> Scope {
        self.scope
    }

    fn search_files(&mut self, query: String, _: &mut Context<Self>) {
        self.searched.push(query);
    }

    fn open_model_menu(_: &mut Window, _: &mut Context<Self>) {}

    fn arrow(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) {
        self.arrows += 1;
    }
}

impl Render for Composer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        sync(self, window, cx);
        let menu = render(self, window, cx);
        keys(div().size_full().pt(px(400.)), cx).child(
            div()
                .relative()
                .child(Textarea::new(&self.field))
                .children(menu),
        )
    }
}

fn composer(cx: &mut TestAppContext) -> (Entity<Composer>, &mut VisualTestContext) {
    cx.update(gpui_kit::component::init);
    let (view, cx) = cx.add_window_view(|window, cx| {
        let field = crate::field::new(window, cx);
        cx.observe(&field, |_, _, cx| cx.notify()).detach();
        let mut menu = Menu::new(field.clone());
        menu.set_catalog(Rc::new(|_| CommandCatalog {
            commands: serde_json::from_value(json!([{ "name": "review" }, { "name": "compact" }]))
                .expect("commands read as the server's"),
            skills: serde_json::from_value(json!([{ "name": "tidy", "enabled": true }]))
                .expect("skills read as the server's"),
        }));
        Composer {
            field,
            menu,
            scope: Scope::default(),
            searched: Vec::new(),
            arrows: 0,
        }
    });
    cx.update(|window, cx| {
        let focus = view.read(cx).field.focus_handle(cx);
        focus.focus(window, cx);
    });
    (view, cx)
}

fn set(view: &Entity<Composer>, text: &str, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        let field = view.read(cx).field.clone();
        field.update(cx, |field, cx| {
            field.set_value(text.to_owned(), window, cx);
            field.set_selected_range(text.len()..text.len(), cx);
        });
    });
    cx.run_until_parked();
}

fn value(view: &Entity<Composer>, cx: &mut VisualTestContext) -> String {
    view.read_with(cx, |view, cx| view.field.read(cx).value().to_string())
}

fn answer(
    view: &Entity<Composer>,
    query: &str,
    paths: &[&str],
    cx: &mut VisualTestContext,
) -> bool {
    let entries: Vec<_> = paths
        .iter()
        .map(|path| json!({ "path": path, "kind": "file" }))
        .collect();
    let found = serde_json::from_value(json!({ "entries": entries, "truncated": false }))
        .expect("files read as the server's");
    let taken = view.update(cx, |view, cx| {
        cx.notify();
        view.menu.take_files(query.into(), Ok(found))
    });
    cx.run_until_parked();
    taken
}

fn labels(view: &Entity<Composer>, cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let Some(trigger) = active_trigger(view, window, cx) else {
                return Vec::new();
            };
            rows(view, &trigger, cx)
                .into_iter()
                .map(|row| match row {
                    Row::File(file) => file.path,
                    Row::Command(item) => item.label,
                })
                .collect()
        })
    })
}

#[gpui_kit::test]
fn the_keys_choose_a_file_and_leave_the_text_once_the_menu_is_gone(cx: &mut TestAppContext) {
    let (view, cx) = composer(cx);
    set(&view, "See @", cx);
    cx.executor().advance_clock(Duration::from_millis(1));
    cx.run_until_parked();
    assert!(answer(&view, "", &["a.rs", "b.rs", "c.rs"], cx));
    // Up from the first row goes round to the last.
    cx.simulate_keystrokes("up up enter");
    assert_eq!(
        value(&view, cx),
        format!("See {} ", composer_menu::file_link("b.rs"))
    );
    assert_eq!(view.read_with(cx, |view, _| view.arrows), 0);
    cx.simulate_keystrokes("up");
    assert_eq!(view.read_with(cx, |view, _| view.arrows), 1);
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
    assert_eq!(
        view.read_with(cx, |view, _| view.searched.clone()),
        ["", "ma"]
    );
    assert!(!answer(&view, "", &["other.rs"], cx), "an answer too late");
    assert_eq!(labels(&view, cx), Vec::<String>::new());
    assert!(answer(&view, "ma", &["src/main.rs"], cx));
    assert_eq!(labels(&view, cx), ["src/main.rs"]);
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
    assert_eq!(labels(&view, cx), ["/model", "/review", "/compact"]);
    view.update(cx, |view, _| {
        view.scope = Scope {
            attached: true,
            skills_in_commands: true,
            side_chat: true,
        }
    });
    assert_eq!(
        labels(&view, cx),
        ["/model", "/side", "/btw", "/review", "/skill:tidy"]
    );
}
