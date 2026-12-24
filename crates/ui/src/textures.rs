//! Letting go of the pictures a view drew.
//!
//! A window keeps the pixels it drew of a [`RenderImage`] in the GPU's memory
//! until it is told to drop them, whether or not the picture itself is still
//! held. So a view that makes pictures of its own drops each once it is done
//! with it, with [`drop_image`].

use std::sync::Arc;

use gpui_kit::{App, RenderImage};

/// Frees what every window keeps of `image` in the GPU's memory, once the
/// update under way is done. Call it from anywhere, a window's own events
/// too, and only for a picture nothing draws any more: one that is drawn
/// again goes back into its window's memory.
///
/// [`App::drop_image`] alone skips the window whose event is being handled,
/// since GPUI takes that window out of the app's until the event is, and the
/// picture then stays in it until the window closes.
pub fn drop_image(image: Arc<RenderImage>, cx: &mut App) {
    cx.defer(move |cx| cx.drop_image(image, None));
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    // Named, not globbed: a glob brings in the kit's `test` macro in place
    // of the built-in one its expansion uses.
    use gpui_kit::{
        Context, InteractiveElement as _, IntoElement, Modifiers, MouseButton, ParentElement as _,
        Render, RenderImage, Styled as _, TestAppContext, VisualTestContext, Window, div, img,
        point, px,
    };

    /// A window that shows a picture until it is clicked.
    struct Shows(Option<Arc<RenderImage>>);

    impl Render for Shows {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        if let Some(image) = this.0.take() {
                            super::drop_image(image, cx);
                        }
                        cx.notify();
                    }),
                )
                .children(self.0.clone().map(|image| img(image).size(px(40.))))
        }
    }

    fn picture() -> Arc<RenderImage> {
        let pixels = image::RgbaImage::new(2, 2);
        Arc::new(RenderImage::new(vec![image::Frame::new(pixels)]))
    }

    #[gpui_kit::test]
    fn a_picture_dropped_in_a_windows_event_leaves_every_window(cx: &mut TestAppContext) {
        let image = picture();
        let [clicked, other] = [0, 1].map(|_| {
            let shown = image.clone();
            cx.add_window(|_, _| Shows(Some(shown)))
        });
        // The other window draws it no more, but its memory still holds it.
        other
            .update(cx, |view, _, cx| {
                view.0 = None;
                cx.notify();
            })
            .unwrap();
        let held = |cx: &mut TestAppContext| {
            [clicked, other].map(|window| {
                let holds = |_: &mut Shows, window: &mut Window, _: &mut Context<Shows>| {
                    window.has_image_atlas_entry(&image)
                };
                window.update(cx, holds).unwrap()
            })
        };
        assert_eq!(held(cx), [true, true]);

        VisualTestContext::from_window(clicked.into(), cx)
            .simulate_click(point(px(10.), px(10.)), Modifiers::none());
        assert_eq!(held(cx), [false, false]);
        let left = Arc::downgrade(&image);
        drop(image);
        assert!(left.upgrade().is_none());
    }
}
