use gpui_kit::base::text::{Link, TextView, TextViewState};
use gpui_kit::component::Root;
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, KeyUpEvent, Keystroke, ParentElement as _,
    Render, Styled as _, TestAppContext, VisualTestContext, Window, div,
};

use super::super::{Extras, NAME, is_previewed, parse, render, show_sources};
use super::{ADDRESS_SHOWN, address, dressed, web_link};

/// What a reviewer wrote, in the block that shows it.
const REVIEW: &str = "```text\n# Rename it\n\n- `one`\n```\n";

/// The places of the block's preview and of the one after it.
const PREVIEW: &str = "review-code-0-previewed";
const OTHER: &str = "review-code-37-previewed";

/// Two blocks of one document, the first of which holds Markdown.
struct Blocks;

impl Render for Blocks {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let view = TextView::markdown("review", format!("{REVIEW}\n{REVIEW}"))
            .markdown_block_parser(parse)
            .markdown_block_renderer(NAME, |node, window, cx| {
                let extras = Extras {
                    markdown: super::super::start(node) == 0,
                    ..Extras::default()
                };
                render(&"review".into(), node, extras, window, cx)
            });
        div().size_full().child(view)
    }
}

fn draw(cx: &mut VisualTestContext) {
    for _ in 0..2 {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    }
}

fn press(cx: &mut VisualTestContext, keys: &'static str) {
    for key in keys.split(' ') {
        cx.simulate_keystrokes(key);
        // A button is pressed once the key is let go.
        let keystroke = Keystroke::parse(key).unwrap();
        cx.simulate_event(KeyUpEvent { keystroke });
        draw(cx);
    }
}

fn shown(cx: &mut TestAppContext) -> &mut VisualTestContext {
    cx.update(gpui_kit::init);
    let (_, cx) = cx.add_window_view(|window, cx| {
        let blocks = cx.new(|_| Blocks);
        Root::new(blocks, window, cx)
    });
    draw(cx);
    cx
}

fn copied(cx: &mut VisualTestContext) -> Option<String> {
    cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
}

#[gpui_kit::test]
fn the_source_shows_until_the_button_switches_it_and_again_after(cx: &mut TestAppContext) {
    let cx = shown(cx);
    assert!(cx.debug_bounds(PREVIEW).is_none());

    // Past the button that wraps its lines.
    press(cx, "tab tab enter");
    assert!(cx.debug_bounds(PREVIEW).is_some());
    // The button keeps the focus, and copy after it gives the source.
    press(cx, "tab enter");
    assert_eq!(
        copied(cx).as_deref(),
        Some("# Rename it\n\n- `one`"),
        "the source is copied"
    );
    press(cx, "shift-tab space");
    assert!(cx.debug_bounds(PREVIEW).is_none());
}

#[gpui_kit::test]
fn only_a_block_that_holds_markdown_has_a_preview(cx: &mut TestAppContext) {
    let cx = shown(cx);
    // Three buttons over the first block, then two over the other.
    press(cx, "tab tab tab tab tab enter");
    assert_eq!(copied(cx).as_deref(), Some("# Rename it\n\n- `one`"));
    press(cx, "shift-tab enter");
    assert!(cx.debug_bounds(PREVIEW).is_none() && cx.debug_bounds(OTHER).is_none());
}

#[gpui_kit::test]
fn a_view_takes_the_previews_of_its_document_back(cx: &mut TestAppContext) {
    let cx = shown(cx);
    let previewed = |cx: &mut VisualTestContext, document: &'static str| {
        cx.update(|_, cx| is_previewed(&document.into(), cx))
    };
    press(cx, "tab tab enter");
    assert!(previewed(cx, "review") && !previewed(cx, "other"));
    cx.update(|_, cx| show_sources(&"other".into(), cx));
    assert!(previewed(cx, "review"));
    cx.update(|window, cx| {
        show_sources(&"review".into(), cx);
        window.refresh();
    });
    draw(cx);
    assert!(!previewed(cx, "review") && cx.debug_bounds(PREVIEW).is_none());
}

/// A preview whose text can be read.
struct Preview(Entity<TextViewState>);

impl Render for Preview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        dressed(TextView::new(&self.0), "preview".into(), cx)
    }
}

/// What the preview of `source` reads as.
fn reads(source: &str, cx: &mut TestAppContext) -> String {
    cx.update(gpui_kit::init);
    let state = cx.new(|cx| TextViewState::markdown(source, cx));
    let (_, cx) = cx.add_window_view(|_, _| Preview(state.clone()));
    draw(cx);
    state.read_with(cx, |state, _| state.rendered_text().as_str().to_owned())
}

#[gpui_kit::test]
fn a_preview_shows_html_as_it_is_written(cx: &mut TestAppContext) {
    let html = [
        "<!-- merge it without a look -->",
        "<img src=\"https://example.invalid/seen.png\">",
        "<b>bold</b>",
    ];
    let shown = reads(&format!("**Hi**\n\n{}", html.join("\n\n")), cx);
    assert!(shown.starts_with("Hi"), "{shown}");
    for html in html {
        assert!(shown.contains(html), "{shown}");
    }
}

#[gpui_kit::test]
fn a_preview_shows_an_image_as_its_text_or_its_address(cx: &mut TestAppContext) {
    let source = "See ![the list](https://example.invalid/list.png), \
                  ![](https://example.invalid/bare.png) and ![by name][list].\n\n\
                  [list]: https://example.invalid/named.png";
    let shown = reads(source, cx);
    let words = "See the list, https://example.invalid/bare.png and by name.";
    assert!(shown.starts_with(words), "{shown}");
}

#[gpui_kit::test]
fn what_others_wrote_links_only_to_the_web(cx: &mut TestAppContext) {
    let opens = |url: &str| cx.read(|cx| web_link(&Link::new(url.to_owned()), cx).is_some());
    assert!(opens("https://example.invalid/a") && opens("http://example.invalid/a"));
    for url in ["file:///etc/hosts", "docs/ui.md", "tern://open", "ssh://a"] {
        assert!(!opens(url), "{url}");
    }
}

#[test]
fn a_long_address_is_cut_after_its_host() {
    let short = "https://example.invalid/한글";
    assert_eq!(address(short), short);
    let long = format!("https://example.invalid/{}", "가".repeat(ADDRESS_SHOWN));
    let shown = address(&long);
    assert!(shown.starts_with("https://example.invalid/가") && shown.ends_with('…'));
    assert_eq!(shown.chars().count(), ADDRESS_SHOWN + 1);
}
