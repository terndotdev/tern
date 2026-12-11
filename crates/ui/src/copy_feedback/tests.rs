use std::time::Duration;

use gpui_kit::component::{Root, WindowExt as _};
use gpui_kit::{
    AppContext as _, ClipboardItem, Context, Entity, Image, ImageFormat, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, Styled as _, TestAppContext, Window, div,
};

use super::{Confirmation, CopyButton, SHOWN_FOR, copy_from_menu};

#[gpui_kit::test]
fn confirmation_expires_after_the_most_recent_copy(cx: &mut TestAppContext) {
    let first = cx.new(|_| Confirmation::default());
    let other = cx.new(|_| Confirmation::default());
    let executor = cx.executor();
    let advance = |duration| {
        executor.advance_clock(duration);
        while executor.tick() {}
    };
    let confirmed = |state: &Entity<Confirmation>| cx.read(|cx| state.read(cx).copied);

    assert!(!confirmed(&first));
    cx.update(|cx| first.update(cx, Confirmation::show));
    advance(Duration::ZERO);
    assert!(confirmed(&first));
    assert!(!confirmed(&other));

    advance(Duration::from_secs(1));
    cx.update(|cx| first.update(cx, Confirmation::show));
    advance(Duration::ZERO);
    advance(SHOWN_FOR - Duration::from_secs(1));
    assert!(confirmed(&first));

    advance(Duration::from_secs(1));
    assert!(!confirmed(&first));
}

#[gpui_kit::test]
fn copy_button_writes_its_text_for_each_activation(cx: &mut TestAppContext) {
    struct Buttons;

    impl Render for Buttons {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().flex().items_start().gap_2().px_1().children([
                div()
                    .debug_selector(|| "message-copy".into())
                    .child(CopyButton::new("copy-message", "Copy message", "A message")),
                div().debug_selector(|| "link-copy".into()).child(
                    CopyButton::new("copy-link", "Copy link", "https://example.invalid/pr/1")
                        .labeled()
                        .outline(),
                ),
            ])
        }
    }

    cx.update(gpui_kit::component::init);
    let (_, cx) = cx.add_window_view(|_, _| Buttons);
    cx.update(|window, cx| window.draw(cx).clear(cx));

    for (selector, expected) in [
        ("message-copy", "A message"),
        ("link-copy", "https://example.invalid/pr/1"),
        ("message-copy", "A message"),
    ] {
        let at = cx.debug_bounds(selector).unwrap().center();
        cx.simulate_click(at, Default::default());
        let text = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert_eq!(text.as_deref(), Some(expected));
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
}

#[gpui_kit::test]
fn menu_confirmation_tracks_clipboard_support_and_replaces_the_previous_toast(
    cx: &mut TestAppContext,
) {
    struct Empty;

    impl Render for Empty {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    cx.update(gpui_kit::component::init);
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|_| Empty);
        Root::new(view, window, cx)
    });
    cx.update(|window, cx| {
        let image = Image::from_bytes(ImageFormat::Svg, b"<svg/>".to_vec());
        let item = ClipboardItem::new_image(&image);
        copy_from_menu(item.clone(), window, cx);
        assert_eq!(cx.read_from_clipboard().unwrap().entries(), item.entries());
        assert_eq!(
            window.notifications(cx).len(),
            usize::from(!cfg!(target_os = "linux"))
        );

        for text in ["src/main.rs", "README.md"] {
            copy_from_menu(ClipboardItem::new_string(text.into()), window, cx);
            assert_eq!(window.notifications(cx).len(), 1);
        }
    });
}
