use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::{
    Context, FontWeight, HighlightStyle, InteractiveElement as _, IntoElement, ParentElement as _,
    Pixels, Render, SharedString, Styled as _, StyledText, TestAppContext, VisualTestContext,
    Window, WindowHandle, div, px, size,
};

use super::{LongText, LongTextView};

/// A text in GPUI's own element beside the same text here, `width` wide and
/// moved up by `up` in a window of 200px.
struct Page {
    text: LongText,
    width: Pixels,
    up: Pixels,
    /// The parts whose styles were asked for in the last frame.
    asked: Rc<RefCell<Vec<Range<usize>>>>,
}

/// The first word of each line in bold.
fn styles(line: &str) -> Vec<(Range<usize>, HighlightStyle)> {
    let bold = HighlightStyle {
        font_weight: Some(FontWeight::BOLD),
        ..HighlightStyle::default()
    };
    let word = line.split(' ').next().unwrap_or_default().len();
    if word == 0 {
        return Vec::new();
    }
    vec![(0..word, bold)]
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.asked.borrow_mut().clear();
        let text = self.text.as_str().to_owned();
        let mut start = 0;
        let all = text.split('\n').flat_map(|line| {
            let from = start;
            start += line.len() + 1;
            styles(line)
                .into_iter()
                .map(move |(part, style)| (from + part.start..from + part.end, style))
        });
        let whole = StyledText::new(text.clone()).with_highlights(all.collect::<Vec<_>>());
        let asked = self.asked.clone();
        let long = LongTextView::new(self.text.clone()).styled(move |part, _| {
            asked.borrow_mut().push(part.clone());
            styles(&text[part])
        });
        let column = |name: &'static str| div().w(self.width).debug_selector(move || name.into());
        div().size_full().overflow_hidden().child(
            div()
                .relative()
                .top(-self.up)
                .flex()
                .items_start()
                .child(column("whole").child(whole))
                .child(column("long").child(long)),
        )
    }
}

fn page(text: &str, width: f32, cx: &mut TestAppContext) -> WindowHandle<Page> {
    let page = Page {
        text: LongText::new(text.to_owned()),
        width: px(width),
        up: px(0.),
        asked: Rc::default(),
    };
    let window = cx.add_window(|_, _| page);
    let visual = VisualTestContext::from_window(window.into(), cx);
    visual.simulate_resize(size(px(2000.), px(200.)));
    cx.run_until_parked();
    window
}

fn height(name: &'static str, window: WindowHandle<Page>, cx: &mut TestAppContext) -> Pixels {
    let mut visual = VisualTestContext::from_window(window.into(), cx);
    visual.debug_bounds(name).unwrap().size.height
}

/// Changes the page and gives the lines whose styles that frame asked for.
fn change(
    window: WindowHandle<Page>,
    cx: &mut TestAppContext,
    change: impl FnOnce(&mut Page),
) -> Vec<SharedString> {
    window
        .update(cx, |page, _, cx| {
            change(page);
            cx.notify();
        })
        .unwrap();
    cx.run_until_parked();
    window
        .read_with(cx, |page, _| {
            let asked = page.asked.borrow();
            (asked.iter())
                .map(|part| page.text.as_str()[part.clone()].to_owned().into())
                .collect()
        })
        .unwrap()
}

#[gpui_kit::test]
fn a_text_is_as_tall_as_in_gpuis_own_element(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let long = "a line of several words that has to wrap ".repeat(8);
    let texts = [
        String::new(),
        "one".to_owned(),
        "\n\nempty lines around\n\n".to_owned(),
        format!("short\n{long}\nshort"),
        "x".repeat(300),
        "한국어 문장은 글자마다 폭이 다릅니다. ".repeat(9),
        "\tpart\tof a table\r\nand an emoji 👍 here".to_owned(),
    ];
    for text in &texts {
        for width in [90., 333.3, 700., 1000.] {
            let window = page(text, width, cx);
            let whole = height("whole", window, cx);
            assert_eq!(height("long", window, cx), whole, "{text:?} at {width}");
        }
    }
}

#[gpui_kit::test]
fn a_line_just_as_wide_as_the_text_and_one_wider_take_their_own_rows(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    // Around the width at which a line starts to wrap, a letter at a time.
    for letters in 20..40 {
        let text = format!("{}\nend", "w".repeat(letters));
        let window = page(&text, 300., cx);
        let whole = height("whole", window, cx);
        assert_eq!(height("long", window, cx), whole, "{letters} letters");
    }
}

#[gpui_kit::test]
fn only_the_lines_in_view_are_laid_out(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let text: String = (0..500).map(|line| format!("line {line}\n")).collect();
    let window = page(&text, 400., cx);
    let row = height("long", window, cx) / 501.;
    let shown = change(window, cx, |_| {});
    assert_eq!(shown.first().unwrap(), "line 0");
    assert!(shown.len() < 14, "{shown:?}");

    // The first line in view, and the ones next to the view.
    let shown = change(window, cx, |page| page.up = row * 250.5);
    assert_eq!(shown[1], "line 250");
    assert!(shown.len() < 14, "{shown:?}");

    // Out of the window altogether.
    assert!(change(window, cx, |page| page.up = row * 600.).is_empty());
}

#[gpui_kit::test]
fn a_text_that_comes_back_is_measured_only_at_another_width(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let text = "a line that wraps in a narrow place\n".repeat(200);
    let window = page(&text, 100., cx);
    // Shown anew, as a row of a list is that comes back into view.
    let again = |page: &mut Page| page.text = LongText::shared(Some(&page.text), &text);
    assert!(change(window, cx, again).len() < 14);
    let wider = |page: &mut Page| page.width = px(120.);
    assert!(change(window, cx, wider).len() >= 200);
    assert!(change(window, cx, again).len() < 14);
}

#[gpui_kit::test]
fn a_text_that_goes_on_is_measured_only_where_it_does(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let line = "a line that wraps in a narrow place\n";
    let window = page(&line.repeat(200), 100., cx);
    let before = height("long", window, cx);
    let text = format!("{}short\n{line}", line.repeat(200));
    // Asked for its own width, as a column in a row is, the text looks at all of
    // its lines once. For its height it does not.
    let asked = change(window, cx, |page| {
        let alike = page.text.as_str().len();
        page.text = LongText::continuing(&page.text, text, alike);
    });
    assert!((200..220).contains(&asked.len()), "{}", asked.len());
    assert!(height("long", window, cx) > before);
    assert_eq!(height("long", window, cx), height("whole", window, cx));
}
