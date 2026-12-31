//! A Mermaid diagram of an answer opened in the viewer, and what of its block
//! opens nothing.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::text::TextViewState;
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{Bounds, ClickEvent, Modifiers, MouseButton, SharedString, WeakEntity};
use tern_conversation::image_viewer::ZoomView;
use tern_protocol::ids::{RunId, ThreadId};
use tern_ui::look;

use super::*;
use crate::answers::{self, Host};
use crate::mermaid;

/// Much wider than high.
const WIDE: &str = "flowchart LR\n  A[First step] --> B[Second step] --> C[Third step] --> D[Last]";

impl Host for View {
    fn folder(&self) -> Option<SharedString> {
        None
    }

    fn kept_text(&self, _: &SharedString) -> Option<Entity<TextViewState>> {
        None
    }

    fn run_in_terminal(&mut self, _: String, _: &mut Context<Self>) {}

    fn chat_diagrams(_: &App) -> bool {
        true
    }

    fn fork(&mut self, _: ThreadId, _: RunId, _: &mut Context<Self>) {}

    fn link_clicked(_: &SharedString, _: &ClickEvent, _: &mut Window, _: &mut App) {}
}

/// An answer in a view of its own, as it reads the conversation it is in.
struct Answer {
    text: SharedString,
    width: f32,
    host: WeakEntity<View>,
}

impl Render for Answer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (id, color) = ("answer".into(), cx.theme().foreground);
        let text = self.text.clone();
        let answer = answers::markdown(id, text, color, false, &self.host, None, cx);
        div().w(px(self.width)).child(answer)
    }
}

/// Draws an answer that is the diagram `source` alone, in a column `width`
/// wide, without waiting for the diagram.
fn answer(view: &Entity<View>, source: &str, width: f32, cx: &mut VisualTestContext) {
    let text = SharedString::from(format!("```mermaid\n{source}\n```"));
    view.update(cx, |view, cx| {
        let host = cx.weak_entity();
        let answer = cx.new(|_| Answer { text, width, host });
        view.under = Some(Box::new(move |_| answer.clone().into_any_element()));
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// Where the diagram shows, if it does.
fn diagram(cx: &mut VisualTestContext) -> Option<Bounds<Pixels>> {
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
    cx.debug_bounds("diagram")
}

fn is_open(view: &Entity<View>, cx: &mut VisualTestContext) -> bool {
    view.read_with(cx, |view, _| view.viewer.is_some())
}

/// The diagram in the conversation, which is held as long as it shows.
fn inline(cx: &mut VisualTestContext) -> Arc<RenderImage> {
    cx.update(|_, cx| {
        let key = mermaid::key(&WIDE.into(), &mermaid::palette(cx));
        tern_ui::pictures::get(key, cx).pixels.unwrap()
    })
}

/// What the viewer shows of the diagram, and its shape there.
fn shown(view: &Entity<View>, cx: &mut VisualTestContext) -> Option<(images::Picture, f32)> {
    view.read_with(cx, |view, cx| {
        let viewer = view.viewer.as_ref().unwrap().0.read(cx);
        let picture = viewer.picture(0, cx)?;
        let frame = viewer.view?.1.frame();
        Some((picture, frame.width / frame.height))
    })
}

fn theme(mode: ThemeMode, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        Theme::change(mode, Some(window), cx);
        window.refresh();
        window.draw(cx).clear(cx);
    });
}

/// The colors of the first and the last pixel of `pixels`, blue first.
fn corners(pixels: &RenderImage) -> [[u8; 4]; 2] {
    let pixels = pixels.as_bytes(0).unwrap().as_chunks::<4>().0;
    [pixels[0], pixels[pixels.len() - 1]]
}

/// The color a diagram shows on, a code block's surface on the page, blue
/// first.
fn surface(cx: &mut VisualTestContext) -> [u8; 4] {
    let color = cx.update(|_, cx| {
        let page = cx.theme().background;
        page.blend(look::code_surface(cx)).to_rgb()
    });
    [color.b, color.g, color.r, 1.].map(|value| (value * 255.).round() as u8)
}

#[gpui_kit::test]
fn a_click_opens_a_diagram_at_once_and_then_sharp_in_its_own_shape(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    answer(&view, WIDE, 300., cx);
    cx.run_until_parked();
    let place = diagram(cx).unwrap();
    let small = inline(cx);
    let shape = small.size(0).width.0 as f32 / small.size(0).height.0 as f32;
    assert!(shape > 2., "{shape}");
    // It fits the column in its own shape, so all of it that shows opens it.
    assert!(place.size.width < px(300.));
    assert!((place.size.width / place.size.height - shape).abs() < 0.05 * shape);

    // The frame it opens on has the picture the conversation shows.
    cx.simulate_click(place.center(), Modifiers::none());
    assert!(is_open(&view, cx));
    cx.run_until_parked();
    let whole = drawn(&view, 0, cx);
    let (_, frame) = shown(&view, cx).unwrap();
    assert!((frame - shape).abs() < 0.05 * shape, "{frame} for {shape}");
    let (width, height) = dimensions(&whole);
    assert!(width >= 2560 && width > height, "{width} by {height}");
    // No seam: it has the color of what is behind it, edge to edge.
    assert_eq!(corners(&whole), [surface(cx); 2]);

    // Only the viewer's own goes with it.
    cx.simulate_keystrokes("escape");
    assert!(!is_open(&view, cx));
    assert_freed(whole, cx);
    assert!(holds(&small, cx));
}

// The pixels beside its lines, boxes and labels let through what is behind
// them. The window made them darker as it drew the picture smaller: a label had
// a gray outline in the light theme.
#[gpui_kit::test]
fn a_diagram_in_the_conversation_is_drawn_on_the_color_behind_it(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    let assert_on_surface = |cx: &mut VisualTestContext| {
        answer(&view, WIDE, 300., cx);
        cx.run_until_parked();
        assert!(diagram(cx).is_some());
        let pixels = inline(cx);
        let see_through = pixels.as_bytes(0).unwrap().as_chunks::<4>().0;
        let see_through = see_through.iter().filter(|pixel| pixel[3] < 255).count();
        assert_eq!(see_through, 0);
        assert_eq!(corners(&pixels), [surface(cx); 2]);
    };
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        theme(mode, cx);
        assert_on_surface(cx);
    }
    // A theme of the user's whose code blocks let the page through.
    cx.update(|_, cx| {
        let theme = Theme::global_mut(cx);
        theme.secondary = theme.foreground.opacity(0.4);
    });
    assert_on_surface(cx);
}

#[gpui_kit::test]
fn what_the_conversation_shows_stands_in_until_the_diagram_is_sharp(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    answer(&view, WIDE, 700., cx);
    cx.run_until_parked();
    let small = inline(cx);
    let (stand_in, natural) = cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            let items: Items = Rc::from([ViewerItem::diagram(WIDE.into(), cx)]);
            view.open_viewer(items, 0, window, cx)
        });
        window.draw(cx).clear(cx);
        let viewer = view.read(cx).viewer.as_ref().unwrap().0.read(cx);
        assert!(matches!(viewer.loads.get(&0), Some(Load::Reading(_))));
        let picture = viewer.picture(0, cx).unwrap();
        (
            matches!(picture.source, ImageSource::Custom(_)),
            picture.natural,
        )
    });
    assert!(stand_in);
    // Zoomed meanwhile, it stays so as the sharp one takes its place.
    cx.update(|window, cx| {
        let (viewer, _) = view.read(cx).viewer.as_ref().unwrap();
        viewer
            .clone()
            .update(cx, |viewer, cx| viewer.zoom(ZoomView::zoom_in, cx));
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    drawn(&view, 0, cx);
    let zoom = view.read_with(cx, |view, cx| {
        view.viewer.as_ref().unwrap().0.read(cx).view.unwrap().1
    });
    assert!(zoom.zoomed());
    assert_eq!(zoom.natural(), natural);
    assert!(holds(&small, cx));
}

#[gpui_kit::test]
fn a_diagram_follows_the_theme_while_it_is_open(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    theme(ThemeMode::Light, cx);
    let item = cx.update(|_, cx| ViewerItem::diagram(WIDE.into(), cx));
    // Out of sight in the conversation, so nothing else has it drawn.
    open(&view, &[item], cx);
    cx.simulate_keystrokes("enter");
    let light = drawn(&view, 0, cx);
    assert_eq!(corners(&light), [surface(cx); 2]);

    // The one in the colors before shows until the new one is there.
    theme(ThemeMode::Dark, cx);
    let (between, _) = shown(&view, cx).unwrap();
    assert!(matches!(between.source, ImageSource::Render(pixels) if Arc::ptr_eq(&pixels, &light)));
    cx.run_until_parked();
    let dark = drawn(&view, 0, cx);
    assert_eq!(corners(&dark), [surface(cx); 2]);
    assert_ne!(corners(&dark), corners(&light));
    assert_freed(light, cx);
    assert!(view.read_with(cx, |view, cx| {
        let viewer = view.viewer.as_ref().unwrap().0.read(cx);
        viewer.view.unwrap().1.zoomed()
    }));

    // Closed before it is drawn again, it leaves nothing behind.
    theme(ThemeMode::Light, cx);
    cx.simulate_keystrokes("escape");
    assert!(!is_open(&view, cx));
    assert_freed(dark, cx);
}

#[gpui_kit::test]
fn a_diagram_that_cannot_be_drawn_says_so_in_the_viewer(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    let item = cx.update(|_, cx| ViewerItem::diagram("no diagram".into(), cx));
    assert_eq!(
        cx.update(|_, cx| item.unavailable(cx)),
        "Couldn't draw this diagram"
    );
    open(&view, &[item], cx);
    let failed = view.read_with(cx, |view, cx| {
        let viewer = view.viewer.as_ref().unwrap().0.read(cx);
        matches!(viewer.loads.get(&0), Some(Load::Failed)) && viewer.picture(0, cx).is_none()
    });
    assert!(failed);
    cx.simulate_keystrokes("escape");
    assert!(!is_open(&view, cx));
}

#[gpui_kit::test]
fn only_a_click_on_the_diagram_itself_opens_it(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    let none = Modifiers::none();
    answer(&view, WIDE, 700., cx);
    // While it is drawn, a click where it comes does nothing.
    cx.simulate_click(point(px(350.), px(90.)), none);
    assert!(!is_open(&view, cx));
    cx.run_until_parked();
    let place = diagram(cx).unwrap();
    let block = cx.debug_bounds("diagram-block").unwrap();

    // Beside it on its surface, and a press dragged across it.
    cx.simulate_click(point(block.left() + px(4.), place.center().y), none);
    assert!(!is_open(&view, cx));
    let (from, to) = (place.center(), place.center() + point(px(40.), px(0.)));
    cx.simulate_mouse_down(from, MouseButton::Left, none);
    cx.simulate_mouse_move(to, Some(MouseButton::Left), none);
    cx.simulate_mouse_up(to, MouseButton::Left, none);
    assert!(!is_open(&view, cx));

    // The header's buttons, 24px each, 6px in from the right and 2px apart.
    let copy = point(block.right() - px(19.), block.top() + px(19.));
    let toggle = copy - point(px(26.), px(0.));
    cx.simulate_click(copy, none);
    cx.run_until_parked();
    let copied = cx.update(|_, cx| cx.read_from_clipboard());
    assert_eq!(copied.and_then(|item| item.text()).as_deref(), Some(WIDE));
    assert!(!is_open(&view, cx));
    cx.simulate_click(toggle, none);
    assert!(!is_open(&view, cx));
    assert_eq!(diagram(cx), None);

    // Its code opens nothing, and it does again once it is back.
    cx.simulate_click(place.center(), none);
    assert!(!is_open(&view, cx));
    cx.simulate_click(toggle, none);
    let place = diagram(cx).unwrap();
    cx.simulate_click(place.center(), none);
    assert!(is_open(&view, cx));
}

#[gpui_kit::test]
fn a_diagram_that_cannot_be_drawn_opens_nothing(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    answer(&view, "no diagram", 700., cx);
    cx.run_until_parked();
    assert_eq!(diagram(cx), None);
    for y in [20., 40., 60., 90.] {
        cx.simulate_click(point(px(60.), px(y)), Modifiers::none());
        assert!(!is_open(&view, cx), "{y}");
    }
}

#[gpui_kit::test]
fn the_tooltip_of_a_diagram_goes_as_it_opens(cx: &mut TestAppContext) {
    let (view, cx) = window(cx);
    cx.update(|_, cx| {
        Theme::global_mut(cx).tokens.popover = Hsla::from(rgb(TOOLTIP)).into();
    });
    answer(&view, WIDE, 700., cx);
    cx.run_until_parked();
    let middle = diagram(cx).unwrap().center();
    cx.simulate_mouse_move(middle, None, Default::default());
    wait(600, cx);
    assert!(tooltip_shows(cx));
    let items: Items = Rc::from([cx.update(|_, cx| ViewerItem::diagram(WIDE.into(), cx))]);
    assert!(!tooltip_shows_as_viewer_opens(&view, items, cx));
    wait(600, cx);
    assert!(!tooltip_shows(cx));
}
