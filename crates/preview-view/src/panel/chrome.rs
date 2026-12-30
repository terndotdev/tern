//! The tab's top row, as upstream's `PreviewChromeRow`: back, forward and
//! refresh (stop while loading), the address bar with "Open in system
//! browser" at its end, and the load's progress along its bottom edge.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{self, Input};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_preview::host::Navigation;
use tern_ui::look;

use super::{PreviewPanel, PreviewPanelEvent};
use crate::profiles;
use crate::text::t;

/// How far a load is, along the bottom edge of the row over the page.
pub(super) fn progress(navigation: &Navigation, cx: &App) -> Option<Div> {
    navigation.loading.then(|| {
        div()
            .absolute()
            .left_0()
            .bottom_0()
            .h(px(2.))
            .w(relative(navigation.progress.clamp(0.05, 1.) as f32))
            .rounded_r_full()
            .bg(cx.theme().primary)
    })
}

impl PreviewPanel {
    /// Why something did not open, in a row under the bar.
    pub(super) fn render_address_error(&self, cx: &App) -> Option<Div> {
        let theme = cx.theme();
        self.address_error.clone().map(|error| {
            div()
                .px_3()
                .py_1()
                .text_xs()
                .text_color(theme.danger)
                .border_b_1()
                .border_color(theme.border)
                .child(error)
        })
    }

    pub(super) fn render_chrome(&mut self, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let t = t(cx);
        let session = self.session.borrow();
        let navigation = session.navigation().clone();
        let blank = session.is_blank();
        let address = session.address();
        drop(session);
        let back = Button::new("preview-back")
            .ghost()
            .small()
            .icon(Icon::new(IconName::ArrowLeft).size_3p5())
            .disabled(!navigation.can_go_back)
            .on_click(cx.listener(|this, _, _, cx| {
                this.travel(false);
                cx.notify();
            }))
            .tooltip(t.back);
        let forward = Button::new("preview-forward")
            .ghost()
            .small()
            .icon(Icon::new(IconName::ArrowRight).size_3p5())
            .disabled(!navigation.can_go_forward)
            .on_click(cx.listener(|this, _, _, cx| {
                this.travel(true);
                cx.notify();
            }))
            .tooltip(t.forward);
        let loading = navigation.loading;
        let refresh = Button::new("preview-refresh")
            .ghost()
            .small()
            .icon(
                Icon::new(if loading {
                    IconName::Close
                } else {
                    IconName::RotateCw
                })
                .size_3p5(),
            )
            .disabled(blank)
            .on_click(cx.listener(move |this, _, window, cx| {
                if loading {
                    this.idle.cancel_restore();
                    this.session.borrow_mut().stop();
                } else {
                    this.reload(window, cx);
                }
                cx.notify();
            }))
            .tooltip(if loading { t.stop } else { t.refresh });
        let open_in_browser = (!self.address_focused && !address.is_empty()).then(|| {
            Button::new("preview-open-in-browser")
                .ghost()
                .xsmall()
                .icon(Icon::new(IconName::ExternalLink).size_3())
                .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&address)))
                .tooltip(t.open_in_browser)
        });
        let panel = cx.weak_entity();
        let id = self.profile();
        let more = Button::new("preview-more")
            .ghost()
            .small()
            .icon(Icon::new(IconName::Ellipsis).size_3p5())
            .tooltip(t.more)
            .accessibility_label(t.more)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                let t = crate::text::t(cx);
                let mut menu = menu
                    .scrollable(true)
                    .max_h(px(420.))
                    .label(profiles::label(id, cx).to_owned())
                    .item(
                        PopupMenuItem::new(t.clear_cookies)
                            .on_click(move |_, window, cx| crate::data::cookies(id, window, cx)),
                    )
                    .item(
                        PopupMenuItem::new(t.clear_cache)
                            .on_click(move |_, window, cx| crate::data::cache(id, window, cx)),
                    )
                    .separator()
                    .label(t.open_as);
                for profile in profiles::list(cx)
                    .all()
                    .filter(|other| *other != id && profiles::available(*other, cx))
                {
                    let panel = panel.clone();
                    menu = menu.item(
                        PopupMenuItem::new(profiles::label(profile, cx).to_owned()).on_click(
                            move |_, _, cx| {
                                let _ = panel.update(cx, |this, cx| {
                                    if !profiles::available(profile, cx) {
                                        return;
                                    }
                                    let session = this.session.borrow();
                                    let target = session.resume_target();
                                    if target.is_none() && !session.is_blank() {
                                        this.address_error = Some(t.window_failed.into());
                                        cx.notify();
                                        return;
                                    }
                                    cx.emit(PreviewPanelEvent::InProfile { target, profile });
                                });
                            },
                        ),
                    );
                }
                if !crate::host::supports_named() {
                    menu = menu.label(t.old_mac);
                }
                menu
            });
        let progress = progress(&navigation, cx);
        let error = self.render_address_error(cx);
        let problem = if profiles::failed(cx) {
            Some(t.load_failed)
        } else if !profiles::available(id, cx) {
            Some(t.old_mac)
        } else if crate::host::USES_WEBVIEW2
            && id != tern_preview::profiles::Profile::Original
            && self.session.borrow().readiness() == tern_preview::session::Readiness::Unavailable
        {
            Some(t.update_webview)
        } else {
            None
        };
        let theme = cx.theme();
        v_flex()
            .flex_none()
            .child(
                look::panel_header(cx)
                    .relative()
                    .px_2()
                    .gap_0p5()
                    .child(back)
                    .child(forward)
                    .child(refresh)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .ml_1()
                            .h_7()
                            .pr_1()
                            .items_center()
                            .rounded(theme.radius)
                            .hover(|row| row.bg(theme.muted.opacity(0.6)))
                            .when(self.address_focused, |row| row.bg(theme.muted.opacity(0.6)))
                            .capture_action(cx.listener(|this, _: &input::Escape, window, cx| {
                                cx.stop_propagation();
                                this.address_error = None;
                                window.focus(&this.focus, cx);
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(&self.address).appearance(false).small()),
                            )
                            .children(open_in_browser),
                    )
                    .when(
                        id != profiles::list(cx).chosen()
                            || id == tern_preview::profiles::Profile::Incognito,
                        |row| {
                            row.child(
                                div()
                                    .max_w(px(96.))
                                    .truncate()
                                    .px_1()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(profiles::label(id, cx).to_owned()),
                            )
                        },
                    )
                    .child(more)
                    .children(progress),
            )
            .children(problem)
            .children(error)
            .into_any_element()
    }
}
