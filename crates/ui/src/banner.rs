//! A short note that comes and goes over the top of a panel: where a
//! screenshot was saved, why an action failed, that a device is starting.
//!
//! A banner lies in a [`layer`] over the top of a `relative()` parent rather
//! than in the column with what it is about, so the panel's body keeps its
//! place to the pixel when one comes or goes. A banner the panel does not
//! take away on its own gets a dismiss button, so none stays over the body
//! for good.

use std::rc::Rc;

use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::look::{self, Lucide};

/// What a banner says, which sets its color and its icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// Something done, such as where a screenshot went.
    Info,
    /// Something the user may want to change, such as a permission.
    Warning,
    /// Something that failed.
    Danger,
}

/// The tallest a banner's text grows before it scrolls, as a long
/// diagnostic does.
const MAX_TEXT_HEIGHT: f32 = 128.;

/// The layer over the top of a `relative()` parent that banners lie in, one
/// under another, inset from the parent's edges. It lays out nothing beside
/// it and takes no clicks itself: only the banners in it do.
pub fn layer() -> Div {
    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .p_2()
        .flex()
        .flex_col()
        .gap_1p5()
}

type Handler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// One note in a [`layer`]: an icon, the text, any actions, and a button
/// that puts it away.
#[derive(IntoElement)]
pub struct Banner {
    id: ElementId,
    tone: Tone,
    icon: Option<Lucide>,
    text: SharedString,
    on_click: Option<Handler>,
    actions: Vec<AnyElement>,
    dismiss: Option<(SharedString, Handler)>,
}

impl Banner {
    pub fn new(id: impl Into<ElementId>, tone: Tone, text: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            tone,
            icon: None,
            text: text.into(),
            on_click: None,
            actions: Vec::new(),
            dismiss: None,
        }
    }

    /// Shows `icon` in place of the tone's own.
    pub fn icon(mut self, icon: Lucide) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Runs `handler` when the text is clicked, as a note that says "click
    /// to retry" does.
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }

    /// Adds a control after the text, such as a button that opens settings.
    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }

    /// Adds the button that puts the banner away, named `tooltip`.
    pub fn on_dismiss(
        mut self,
        tooltip: impl Into<SharedString>,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.dismiss = Some((tooltip.into(), Rc::new(handler)));
        self
    }
}

impl RenderOnce for Banner {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let (accent, icon, text_color, border) = match self.tone {
            Tone::Info => (
                theme.muted_foreground,
                Lucide::Info,
                theme.muted_foreground,
                theme.border,
            ),
            Tone::Warning => (
                theme.warning,
                Lucide::TriangleAlert,
                theme.muted_foreground,
                theme.warning.opacity(0.35),
            ),
            Tone::Danger => (
                theme.danger,
                Lucide::CircleAlert,
                theme.danger,
                theme.danger.opacity(0.35),
            ),
        };
        let text = div()
            .id("banner-text")
            .flex_1()
            .min_w_0()
            .max_h(px(MAX_TEXT_HEIGHT))
            .overflow_y_scroll()
            .whitespace_normal()
            .text_color(text_color)
            .child(self.text)
            .when_some(self.on_click, |text, handler| {
                text.cursor_pointer()
                    .on_click(move |event, window, cx| handler(event, window, cx))
            });
        let dismiss = self.dismiss.map(|(tooltip, handler)| {
            look::row_icon_button("banner-dismiss", IconName::Close, tooltip)
                .on_click(move |event, window, cx| handler(event, window, cx))
        });
        // The card is opaque, so what lies under it does not show through
        // its tint, and it takes the clicks on it from what lies under it.
        div()
            .id(self.id)
            .occlude()
            .w_full()
            .overflow_hidden()
            .rounded(px(look::RADIUS_LG))
            .border_1()
            .border_color(border)
            .bg(theme.popover)
            .shadow_md()
            .child(
                h_flex()
                    .items_start()
                    .gap_2()
                    .pl_3()
                    .pr_1p5()
                    .py_1p5()
                    .bg(accent.opacity(0.08))
                    .text_xs()
                    .child(
                        Icon::new(self.icon.unwrap_or(icon))
                            .size_3p5()
                            .flex_none()
                            .mt(px(5.))
                            .text_color(accent),
                    )
                    .child(div().flex_1().min_w_0().py_0p5().child(text))
                    .children(
                        self.actions
                            .into_iter()
                            .map(|action| div().flex_none().child(action)),
                    )
                    .children(dismiss.map(|button| button.flex_none().xsmall())),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    // Named, not globbed: a glob brings in the kit's `test` macro in place
    // of the built-in one its expansion uses.
    use gpui_kit::{
        Bounds, Context, IntoElement, ParentElement as _, Pixels, Render, Styled as _,
        TestAppContext, Window, div, px, size,
    };

    use super::{Banner, Tone, layer};
    use crate::redraw::measure;

    /// A panel with a body under a banner that comes and goes.
    struct Panel {
        banner: bool,
        body: Rc<Cell<Bounds<Pixels>>>,
        layer: Rc<Cell<Bounds<Pixels>>>,
    }

    impl Render for Panel {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let view = cx.entity_id();
            let banner = self.banner.then(|| {
                layer().child(measure(self.layer.clone(), view)).child(
                    Banner::new("note", Tone::Danger, "The screenshot could not be saved.")
                        .on_dismiss("Dismiss", |_, _, _| {}),
                )
            });
            div()
                .relative()
                .size_full()
                .flex()
                .flex_col()
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .child(measure(self.body.clone(), view)),
                )
                .children(banner)
        }
    }

    #[gpui_kit::test]
    fn a_banner_lies_over_the_body_without_moving_it(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let (panel, cx) = cx.add_window_view(|_, _| Panel {
            banner: false,
            body: Rc::default(),
            layer: Rc::default(),
        });
        cx.simulate_resize(size(px(400.), px(300.)));
        cx.run_until_parked();
        let before = panel.read_with(cx, |panel, _| panel.body.get());
        assert!(before.size.height > px(0.));

        panel.update(cx, |panel, cx| {
            panel.banner = true;
            cx.notify();
        });
        cx.run_until_parked();
        let (body, banner) = panel.read_with(cx, |panel, _| (panel.body.get(), panel.layer.get()));
        assert_eq!(body, before, "the body moved when the banner came");
        // The banner sits over the top of the body, across its width.
        assert_eq!(banner.origin, before.origin);
        assert_eq!(banner.size.width, before.size.width);
        assert!(banner.size.height > px(0.) && banner.size.height < before.size.height);

        panel.update(cx, |panel, cx| {
            panel.banner = false;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(panel.read_with(cx, |panel, _| panel.body.get()), before);
    }
}
