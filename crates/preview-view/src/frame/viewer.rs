//! A page over the whole window, as upstream's `HtmlRenderDialog.tsx`: on a
//! card that scrolls over the shared dialog backdrop, with its title and its
//! zoom under it. Escape, the button in the corner and a click beside the card
//! close it.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, TITLE_BAR_HEIGHT, h_flex, v_flex,
};
use gpui_kit::*;
use tern_ui::look::{self, Lucide};

use super::{FrameEvent, PageFrame};
use crate::host::Shows;
use crate::placeholder::Placeholder;
use crate::text::t;

const CONTEXT: &str = "PageViewer";

/// The widest a card is, in points. Pages are written for the width of a
/// reply, and stretch badly past this.
const WIDEST: f32 = 1_176.;
const PADDING: f32 = 16.;
/// What the title and the zoom take under the card, and the button over it.
const ROOM: f32 = 48.;

/// In hundredths.
const ZOOM_STEP: u32 = 25;
const ZOOMS: (u32, u32) = (50, 200);

actions!(page_viewer, [ClosePageViewer]);

pub fn init(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", ClosePageViewer, Some(CONTEXT))]);
}

/// What the viewer tells what opened it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewerEvent {
    Close,
    /// The reader clicked a link to this address.
    Open(String),
}

pub struct PageViewer {
    frame: Entity<PageFrame>,
    title: SharedString,
    zoom: u32,
    scroll: ScrollHandle,
    focus: FocusHandle,
    _frame: Subscription,
}

impl EventEmitter<ViewerEvent> for PageViewer {}

impl PageViewer {
    pub fn new(
        html: Rc<str>,
        title: SharedString,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let frame = cx.new(|cx| PageFrame::new(html, height, Shows::WholeWindow, window, cx));
        let told = cx.subscribe(&frame, |this, _, event: &FrameEvent, cx| match event {
            FrameEvent::Wheel(by) => {
                let offset = this.scroll.offset();
                let lowest = -this.scroll.max_offset().y;
                let y = (offset.y + *by).clamp(lowest, px(0.));
                this.scroll.set_offset(point(offset.x, y));
                cx.notify();
            }
            FrameEvent::Open(url) => cx.emit(ViewerEvent::Open(url.clone())),
            FrameEvent::Resized | FrameEvent::Expand => cx.notify(),
            FrameEvent::Pictured(_) => {}
        });
        Self {
            frame,
            title,
            zoom: 100,
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
            _frame: told,
        }
    }

    fn zoom_to(&mut self, zoom: u32, cx: &mut Context<Self>) {
        self.zoom = zoom.clamp(ZOOMS.0, ZOOMS.1);
        let zoom = self.zoom as f32 / 100.;
        self.frame.update(cx, |frame, cx| frame.set_zoom(zoom, cx));
        cx.notify();
    }
}

impl Focusable for PageViewer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for PageViewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (look, t) = (cx.theme(), t(cx));
        let viewport = window.viewport_size();
        let width = (viewport.width * 0.92).min(px(WIDEST));
        let height = (viewport.height * 0.86)
            .min(viewport.height - TITLE_BAR_HEIGHT - px(2. * ROOM))
            .max(px(0.));
        let zoom = self.zoom;
        let controls = h_flex()
            .flex_none()
            .gap_1()
            .child(
                look::icon_button("page-zoom-out", Lucide::Minus, t.zoom_out)
                    .disabled(zoom == ZOOMS.0)
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.zoom_to(zoom - ZOOM_STEP, cx)),
                    ),
            )
            .child(
                Button::new("page-zoom-reset")
                    .ghost()
                    .small()
                    .label(format!("{zoom}%"))
                    .tooltip(t.zoom_reset)
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_to(100, cx))),
            )
            .child(
                look::icon_button("page-zoom-in", Lucide::Plus, t.zoom_in)
                    .disabled(zoom == ZOOMS.1)
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.zoom_to(zoom + ZOOM_STEP, cx)),
                    ),
            );
        let waits = Placeholder::new("page-viewer-placeholder");
        let waits = PageFrame::placeholder(&self.frame, waits, cx);
        let card = div()
            .id("page-viewer-card")
            .w_full()
            .max_h(height)
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .p(px(PADDING))
            .rounded(look.radius_lg)
            .border_1()
            .border_color(look.border)
            .bg(look.background)
            .shadow_lg()
            .child(div().relative().child(self.frame.clone()).children(waits));
        let close = look::viewer_button(
            "page-viewer-close",
            Lucide::X,
            t.close,
            cx.listener(|_, _, _, cx| cx.emit(ViewerEvent::Close)),
            cx,
        );
        // On a surface of its own, as the image viewer's caption is, so it
        // reads over any backdrop a theme sets.
        let caption = h_flex()
            .id("page-viewer-caption")
            .max_w_full()
            .gap_3()
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(look.border)
            .bg(look.popover)
            .text_xs()
            .text_color(look.popover_foreground)
            .child(div().min_w_0().truncate().child(self.title.clone()))
            .child(controls);
        let shown = v_flex()
            .w(width)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(h_flex().h(px(ROOM)).justify_end().child(close))
            .child(card)
            .child(h_flex().h(px(ROOM)).justify_center().child(caption));
        anchored().position(point(px(0.), px(0.))).child(
            v_flex()
                .id("page-viewer")
                .key_context(CONTEXT)
                .track_focus(&self.focus)
                .occlude()
                .w(viewport.width)
                .h(viewport.height)
                .pt(TITLE_BAR_HEIGHT)
                .items_center()
                .justify_center()
                .bg(look.overlay)
                .on_action(cx.listener(|_, _: &ClosePageViewer, _, cx| cx.emit(ViewerEvent::Close)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|_, _, _, cx| cx.emit(ViewerEvent::Close)),
                )
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_scroll(|_, _, cx| cx.stop_propagation())
                // The title bar's strip still moves the window.
                .child(
                    div()
                        .id("page-viewer-title-bar")
                        .absolute()
                        .top_0()
                        .left_0()
                        .w_full()
                        .h(TITLE_BAR_HEIGHT)
                        .window_control_area(WindowControlArea::Drag)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                )
                .child(shown),
        )
    }
}
