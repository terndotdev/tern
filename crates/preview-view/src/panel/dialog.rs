//! What a page asks with `alert`, `confirm` or `prompt`: a card over the page,
//! which waits until the user or an agent answers.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_preview::host::Frame;
use tern_preview::opening::site_and_rest;
use tern_protocol::preview_automation::DialogKind;

use super::PreviewPanel;
use crate::text::t;

const WIDTH: Pixels = px(400.);

impl PreviewPanel {
    /// The card sits over the page without changing its viewport.
    pub(super) fn render_dialog(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let asked = self.session.borrow().dialog().cloned();
        if asked != self.dialog {
            self.dialog.clone_from(&asked);
            self.sync_overlay(cx);
            let value = asked
                .as_ref()
                .map(|dialog| dialog.default_value.clone())
                .unwrap_or_default();
            self.dialog_input
                .update(cx, |input, cx| input.set_value(value, window, cx));
            if self.overlay.is_some()
                && self.shown
                && self.focus.is_focused(window)
                && asked
                    .as_ref()
                    .is_some_and(|dialog| dialog.kind == DialogKind::Prompt)
            {
                cx.on_next_frame(window, |this, window, cx| {
                    if this.shown
                        && this.focus.is_focused(window)
                        && this.session.borrow().dialog().is_some()
                    {
                        window.focus(&this.dialog_input.focus_handle(cx), cx);
                    }
                });
            }
        }
        let dialog = asked?;
        let t = t(cx);
        let site = if self.is_popup() {
            // Named as its bar names it: an address on its way is not whose
            // page asks.
            site_and_rest(self.session.borrow().shown_address()).0
        } else {
            let address = self.session.borrow().address();
            url::Url::parse(&address)
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned))
                .unwrap_or(address)
        };
        let theme = cx.theme();
        let radius = theme.radius_lg;
        let session = self.session.clone();
        let nested = !self.shown;
        let clipping = self.overlay.as_ref().and_then(|o| o.clipping.clone());
        let card = v_flex()
            .w_full()
            .max_w(WIDTH)
            .p_4()
            .gap_3()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.popover)
            .text_sm()
            .text_color(theme.popover_foreground)
            // A press on the card stays on it, not the page.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .font_medium()
                    .child(t.page_asks.replace("{site}", &site)),
            )
            .child(
                div()
                    .id("preview-dialog-message")
                    .max_h(px(240.))
                    .overflow_y_scroll()
                    .child(dialog.message.clone()),
            )
            .when(dialog.kind == DialogKind::Prompt, |card| {
                card.child(Input::new(&self.dialog_input).small())
            })
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .when(dialog.kind != DialogKind::Alert, |row| {
                        row.child(
                            Button::new("preview-dialog-dismiss")
                                .outline()
                                .small()
                                .label(t.dismiss)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if this.overlay.is_some() {
                                        window.focus(&this.focus, cx);
                                    }
                                    this.answer_dialog(false, None, cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("preview-dialog-accept")
                            .primary()
                            .small()
                            .label(t.accept)
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.overlay.is_some() {
                                    window.focus(&this.focus, cx);
                                }
                                let text = this.dialog_input.read(cx).value().to_string();
                                this.answer_dialog(true, Some(text), cx);
                            })),
                    ),
            )
            .when_some(clipping, |card, clip| {
                if !nested {
                    return card.on_prepaint(move |bounds, _, _| {
                        session
                            .borrow_mut()
                            .clip_dialog(frame(bounds), radius.into(), None);
                    });
                }
                // Measure outside the panel's content mask, after the card
                // but before the popup. The popup can straddle any page edge.
                let probe = canvas(
                    move |bounds, window, _| {
                        let page = clip.page.get();
                        let viewport = window.content_mask().bounds;
                        let probe = window.insert_hitbox(viewport, HitboxBehavior::Normal);
                        clip.probe.set(Some(probe.id));
                        let current = std::rc::Rc::downgrade(&clip);
                        window.on_next_frame(move |window, _| {
                            if let Some(clip) = current.upgrade()
                                && clip.probe.get() == Some(probe.id)
                                && session.borrow().page_shows()
                            {
                                let menu = menu_bounds(page, viewport, |p| {
                                    !probe.is_hovered_at(p, window)
                                });
                                session.borrow_mut().clip_dialog(
                                    frame(bounds),
                                    radius.into(),
                                    menu.map(frame),
                                );
                            }
                        });
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full();
                card.child(deferred(probe))
            });
        let place = h_flex().justify_center().p_3();
        Some(
            place
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .child(card.shadow_lg())
                .into_any_element(),
        )
    }

    /// Answers the page's dialog. Says whether there was one.
    pub fn answer_dialog(
        &mut self,
        accept: bool,
        text: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let answered = self
            .session
            .borrow_mut()
            .answer_dialog(accept, text.as_deref());
        if answered && !self.idle.selected {
            // An agent can answer after the panel left the window.
            self.sync_overlay(cx);
        }
        self.start_idle_timer(cx);
        cx.notify();
        answered
    }
}

fn frame(bounds: Bounds<Pixels>) -> Frame {
    Frame {
        x: bounds.left().into(),
        y: bounds.top().into(),
        width: bounds.size.width.into(),
        height: bounds.size.height.into(),
    }
}

/// A popup blocks the pointer across its whole rectangle. Look for one
/// point inside it, including along the edges where only a sliver of the
/// popup may cross the page. Find the popup's sides in the whole window
/// so Windows rounds the original corners before clipping to the page.
pub(super) fn menu_bounds(
    page: Bounds<Pixels>,
    viewport: Bounds<Pixels>,
    covered: impl Fn(Point<Pixels>) -> bool,
) -> Option<Bounds<Pixels>> {
    let page = page.intersect(&viewport);
    if page.is_empty() {
        return None;
    }
    let samples = |start: Pixels, end: Pixels, stride: f32| {
        let steps = (f32::from(end - start) / stride).ceil() as usize;
        let last = px(f32::from(end).next_down());
        (0..=steps).map(move |i| (start + px(i as f32 * stride)).min(last))
    };
    let mut points = samples(page.top(), page.bottom(), 24.)
        .flat_map(|y| samples(page.left(), page.right(), 96.).map(move |x| point(x, y)));
    let p = points.find(|&p| covered(p))?;
    let edge = |mut inside: Pixels, mut outside: Pixels, hit: &dyn Fn(Pixels) -> bool| {
        // GPUI includes the leading edge and excludes the trailing one.
        // Keep the exact boundary when it falls on a half device pixel.
        let leading = outside < inside;
        for _ in 0..32 {
            let mid = (inside + outside) / 2.;
            if mid == inside || mid == outside {
                break;
            }
            if hit(mid) {
                inside = mid;
            } else {
                outside = mid;
            }
        }
        if leading { inside } else { outside }
    };
    let row = |x| covered(point(x, p.y));
    let column = |y| covered(point(p.x, y));
    Some(Bounds::from_corners(
        point(
            edge(p.x, viewport.left(), &row),
            edge(p.y, viewport.top(), &column),
        ),
        point(
            edge(p.x, viewport.right(), &row),
            edge(p.y, viewport.bottom(), &column),
        ),
    ))
}
