//! The Usage header and the controls that fit inside its panel.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_usage::format;
use tern_usage::metric::Metric;
use tern_usage::period::Period;
use tern_usage::providers;
use tern_usage::read::Body;

use super::{PANEL_WIDTH, UsagePage, panel_inset};
use crate::text::t;
use crate::{
    ClosePage, ShowCost, ShowLimits, ShowMonth, ShowPastDay, ShowQuarter, ShowTokens, ShowWeek,
    host,
};

const PAD_LEFT: f32 = 20.;
const PAD_RIGHT: f32 = 8.;
/// Upstream uses the 4xl container query (56rem) for the segmented controls.
const SEGMENTED_WIDTH: f32 = 896.;
/// Upstream's 7xl breakpoint is the width of the largest modal (80rem).
const RANGE_PANEL_WIDTH: f32 = 1280.;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Control {
    Menu,
    Segments,
}

#[derive(Debug, PartialEq, Eq)]
struct HeaderControls {
    period: Option<Control>,
    metric: Control,
    range: bool,
}

impl HeaderControls {
    fn for_window(window_width: f32, metric: Metric) -> Self {
        let panel_width = (window_width - 2. * panel_inset(window_width)).min(PANEL_WIDTH);
        let inner_width = panel_width - 2. - PAD_LEFT - PAD_RIGHT;
        let control = if inner_width >= SEGMENTED_WIDTH {
            Control::Segments
        } else {
            Control::Menu
        };
        Self {
            period: metric.has_period().then_some(control),
            metric: control,
            // Use the panel width here so the range can appear when the
            // panel reaches 80rem, despite its padding and border.
            range: metric.has_period() && panel_width >= RANGE_PANEL_WIDTH,
        }
    }
}

impl UsagePage {
    pub(super) fn render_header(&self, window_width: Pixels, cx: &Context<Self>) -> AnyElement {
        let text = t(cx);
        let theme = cx.theme();
        let controls = HeaderControls::for_window(f32::from(window_width), self.metric);
        let range = self.reads.shown().filter(|_| controls.range).map(|answer| {
            div()
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format::window(
                    &answer.input,
                    &self.zone,
                    tern_ui::text::locale(cx),
                ))
        });
        let breadcrumb_text = |label: SharedString| {
            div()
                .min_w_0()
                .truncate()
                .text_sm()
                .font_medium()
                .text_color(theme.muted_foreground)
                .child(label)
        };
        let slash = || breadcrumb_text("/".into()).flex_none();
        let breadcrumb = h_flex()
            .min_w_0()
            .gap_3()
            .child(breadcrumb_text(text.usage.into()).flex_none())
            .child(slash())
            .child(self.server_menu(cx))
            .child(slash())
            .child(self.provider_picker(cx));

        let periods = controls.period.map(|control| {
            self.header_control(
                control,
                "usage-period",
                self.period,
                Period::ALL.map(|period| {
                    let action: Box<dyn Action> = match period {
                        Period::Day => Box::new(ShowPastDay),
                        Period::Week => Box::new(ShowWeek),
                        Period::Month => Box::new(ShowMonth),
                        Period::Quarter => Box::new(ShowQuarter),
                    };
                    (period, (text.period_label)(period), action)
                }),
                cx,
            )
        });
        let metrics = self.header_control(
            controls.metric,
            "usage-metric",
            self.metric,
            Metric::ALL.map(|metric| {
                let action: Box<dyn Action> = match metric {
                    Metric::Cost => Box::new(ShowCost),
                    Metric::Tokens => Box::new(ShowTokens),
                    Metric::Limits => Box::new(ShowLimits),
                };
                (metric, (text.metric_label)(metric), action)
            }),
            cx,
        );
        let refresh = if self.metric.has_period() {
            let first_read = self.reads.body(false) == Body::Loading;
            Button::new("usage-refresh")
                .disabled(first_read)
                .loading(self.reads.pending() && !first_read)
                .accessibility_label(text.refresh_usage)
                .tooltip(text.refresh_usage)
                .on_click(cx.listener(|page, _, _, cx| page.read(cx)))
        } else {
            Button::new("usage-refresh-limits")
                .loading(host::limits_refreshing(cx))
                .accessibility_label(text.refresh_limits)
                .tooltip(text.refresh_limits)
                .on_click(|_, _, cx| host::refresh_limits(cx))
        };
        h_flex()
            .flex_none()
            .min_h(px(48.))
            .pl(px(PAD_LEFT))
            .pr(px(PAD_RIGHT))
            .gap_1()
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_3()
                    .child(breadcrumb)
                    .children(range),
            )
            .child(
                h_flex()
                    .flex_none()
                    .when(controls.metric == Control::Segments, |this| this.gap_2())
                    .when(controls.metric == Control::Menu, |this| this.gap_1())
                    // The period precedes the metric so hiding it for Limits
                    // leaves the metric and the icon buttons in place.
                    .children(periods)
                    .child(metrics)
                    .child(
                        refresh
                            .ghost()
                            .small()
                            .size(px(28.))
                            .icon(IconName::RotateCw),
                    ),
            )
            .child(
                Button::new("usage-close")
                    .ghost()
                    .small()
                    .size(px(28.))
                    .icon(IconName::Close)
                    .accessibility_label(text.close_usage)
                    .tooltip_with_action(text.close_usage, &ClosePage, Some(crate::CONTEXT))
                    .on_click(|_, window, cx| host::close(window, cx)),
            )
            .into_any_element()
    }

    fn header_control<T: Copy + PartialEq + 'static, const N: usize>(
        &self,
        control: Control,
        id: &'static str,
        current: T,
        options: [(T, &'static str, Box<dyn Action>); N],
        cx: &App,
    ) -> AnyElement {
        match control {
            Control::Menu => {
                let label = options
                    .iter()
                    .find(|(value, _, _)| *value == current)
                    .map_or("", |(_, label, _)| *label);
                let focus = self.focus.clone();
                Button::new(id)
                    .ghost()
                    .small()
                    .h(px(28.))
                    .px_2()
                    .label(label)
                    .dropdown_caret(true)
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                        options.iter().fold(
                            menu.action_context(focus.clone()),
                            |menu, (value, label, action)| {
                                menu.item(
                                    PopupMenuItem::new(*label)
                                        .checked(*value == current)
                                        .action(action.boxed_clone()),
                                )
                            },
                        )
                    })
                    .into_any_element()
            }
            Control::Segments => {
                let theme = cx.theme();
                h_flex()
                    .p_0p5()
                    .gap_0p5()
                    .rounded(theme.radius_lg)
                    .bg(theme.input.opacity(0.4))
                    .children(options.into_iter().enumerate().map(
                        |(index, (value, label, action))| {
                            let selected = value == current;
                            let focus = self.focus.clone();
                            Button::new((id, index))
                                .ghost()
                                .small()
                                .h(px(24.))
                                .px(px(11.))
                                .font_medium()
                                .label(label)
                                .toggled(selected)
                                .selected(selected)
                                .when(selected, |this| {
                                    this.bg(if theme.is_dark() {
                                        theme.input.opacity(0.72)
                                    } else {
                                        theme.background
                                    })
                                    .shadow_xs()
                                })
                                .when(!selected, |this| this.text_color(theme.muted_foreground))
                                .tooltip_with_action(label, action.as_ref(), Some(crate::CONTEXT))
                                .on_click(move |_, window, cx| {
                                    focus.dispatch_action(action.as_ref(), window, cx);
                                })
                        },
                    ))
                    .into_any_element()
            }
        }
    }

    fn server_menu(&self, cx: &Context<Self>) -> impl IntoElement {
        let label = host::server_label(cx)
            .unwrap_or_else(|| crate::prices::server_menu_label(cx).to_owned());
        let page = cx.weak_entity();
        let model_prices = crate::prices::menu_label(cx);
        Button::new("usage-server")
            .ghost()
            .small()
            .h(px(20.))
            .px_0()
            .min_w(px(40.))
            .max_w_full()
            .flex_shrink(1.)
            .label(label)
            .dropdown_caret(true)
            .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, _| {
                let page = page.clone();
                menu.item(
                    PopupMenuItem::new(model_prices).on_click(move |_, window, cx| {
                        crate::prices::open(page.clone(), None, window, cx);
                    }),
                )
            })
    }

    fn provider_picker(&self, cx: &Context<Self>) -> impl IntoElement {
        let text = t(cx);
        let listed = self.listed();
        let label = (text.providers_label)(&self.picker.label(&listed));
        let all = self.picker.all_shown(&listed);
        let choices: Vec<(String, bool)> = listed
            .iter()
            .map(|provider| (provider.clone(), self.picker.shows(provider)))
            .collect();
        let page = cx.weak_entity();
        Button::new("usage-providers")
            .ghost()
            .small()
            .h(px(20.))
            .px_0()
            .label(label)
            .min_w(px(40.))
            .max_w_full()
            .flex_shrink(1.)
            .dropdown_caret(true)
            .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu: PopupMenu, _, _| {
                let everyone = listed.clone();
                let page_all = page.clone();
                let menu = menu
                    .item(
                        PopupMenuItem::new(text.all_providers)
                            .checked(all)
                            .on_click(move |_, _, cx| {
                                let listed = everyone.clone();
                                let _ = page_all.update(cx, |page, cx| {
                                    page.change_picker(|p| p.set_all(!all, &listed), cx)
                                });
                            }),
                    )
                    .separator();
                choices.iter().fold(menu, |menu, (provider, shown)| {
                    let page = page.clone();
                    let id = provider.clone();
                    let name = providers::label(provider).to_owned();
                    let driver = providers::presentation(provider).driver;
                    menu.item(
                        // The agent's logo before its name, as upstream's
                        // `ProviderMark` in the menu.
                        PopupMenuItem::element(move |_, cx| {
                            h_flex()
                                .gap_2()
                                .child(host::mark(driver, 14., cx))
                                .child(name.clone())
                        })
                        .checked(*shown)
                        .on_click(move |_, _, cx| {
                            let _ = page
                                .update(cx, |page, cx| page.change_picker(|p| p.toggle(&id), cx));
                        }),
                    )
                })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{Control, HeaderControls};
    use tern_usage::metric::Metric;

    #[test]
    fn the_period_and_range_only_show_for_cost_and_tokens() {
        for metric in [Metric::Cost, Metric::Tokens] {
            assert_eq!(
                HeaderControls::for_window(900., metric),
                HeaderControls {
                    period: Some(Control::Menu),
                    metric: Control::Menu,
                    range: false
                }
            );
            assert_eq!(
                HeaderControls::for_window(1200., metric),
                HeaderControls {
                    period: Some(Control::Segments),
                    metric: Control::Segments,
                    range: false
                }
            );
            assert_eq!(
                HeaderControls::for_window(1440., metric),
                HeaderControls {
                    period: Some(Control::Segments),
                    metric: Control::Segments,
                    range: true
                }
            );
        }
        for (width, control) in [
            (900., Control::Menu),
            (1200., Control::Segments),
            (1440., Control::Segments),
        ] {
            assert_eq!(
                HeaderControls::for_window(width, Metric::Limits),
                HeaderControls {
                    period: None,
                    metric: control,
                    range: false
                }
            );
        }
    }

    #[test]
    fn width_breakpoints_account_for_the_panel_inset_and_header_padding() {
        assert_eq!(
            HeaderControls::for_window(973., Metric::Cost).metric,
            Control::Menu
        );
        assert_eq!(
            HeaderControls::for_window(974., Metric::Cost).metric,
            Control::Segments
        );
        assert!(!HeaderControls::for_window(1359., Metric::Cost).range);
        assert!(HeaderControls::for_window(1360., Metric::Cost).range);
    }
}
