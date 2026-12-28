//! Where the page is drawn.
//!
//! A page the window holds ([`NativeView`]) is painted here as any element
//! is, and the window places it, shows it and draws what comes after it
//! over it. A web view that places itself instead is told its place in the
//! window each time the tab lays out, so the page follows the panel as it
//! resizes and the window as it does.

use std::sync::Arc;

use super::PreviewPanel;
use gpui_kit::*;
use tern_preview::host::Frame;

pub(super) fn surface(panel: &PreviewPanel, cx: &Context<PreviewPanel>) -> AnyElement {
    if let Some(page) = panel.page.clone() {
        // The page's editing keys apply while it has the keys.
        return div()
            .key_context(super::PAGE_CONTEXT)
            .size_full()
            .child(page)
            .into_any_element();
    }
    let session = panel.session.clone();
    let image = panel
        .overlay
        .as_ref()
        .and_then(|overlay| overlay.image.clone());
    let clipping = panel.overlay.as_ref().and_then(|o| o.clipping.clone());
    let hide_child = session.borrow().page_shows();
    let panel = cx.weak_entity();
    canvas(
        move |bounds, window, _| {
            // Only the part the window shows: a tab laid out past the
            // window's edge, as while the panel slides, keeps its page in it.
            let visible = bounds.intersect(&window.content_mask().bounds);
            if let Some(clip) = clipping {
                clip.page.set(visible);
            }
            session.borrow_mut().set_frame(Some(Frame {
                x: f32::from(visible.origin.x),
                y: f32::from(visible.origin.y),
                width: f32::from(visible.size.width),
                height: f32::from(visible.size.height),
            }));
            visible
        },
        move |_, visible, window, cx| {
            let Some(image) = image else { return };
            tern_ui::textures::while_drawn(&image, window, cx);
            let _ = window.paint_image(
                visible,
                visible,
                Corners::default(),
                image.clone(),
                0,
                false,
            );
            if !hide_child {
                return;
            }
            // Leave the child on screen through this frame. A quick close
            // and reopen can already have replaced this picture by the next.
            window.on_next_frame(move |_, cx| {
                let _ = panel.update(cx, |this, _| {
                    if let Some(current) = this.overlay.as_ref().and_then(|o| o.image.as_ref())
                        && Arc::ptr_eq(current, &image)
                    {
                        this.session.borrow_mut().hide_for_overlay();
                    }
                });
            });
        },
    )
    .size_full()
    .into_any_element()
}
