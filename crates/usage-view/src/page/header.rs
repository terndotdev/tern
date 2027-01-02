//! The Usage header and the controls that fit inside its panel.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::usage::CONTRACT_VERSION;
use tern_usage::format;
use tern_usage::merge::Behind;
use tern_usage::metric::Metric;
use tern_usage::period::Period;
use tern_usage::providers;
use tern_usage::read::{Body, Problem};
use tern_usage::servers::Status;

use super::{PANEL_WIDTH, UsagePage, panel_inset, reason};
use crate::content::{self, Ask};
use crate::prices::Opens;
use crate::text::t;
use crate::{
    ClosePage, ShowCost, ShowLimits, ShowMonth, ShowPastDay, ShowQuarter, ShowTokens, ShowWeek,
};

const PAD_LEFT: f32 = 20.;
const PAD_RIGHT: f32 = 8.;
/// Upstream uses the 4xl container query (56rem) for the segmented controls.
const SEGMENTED_WIDTH: f32 = 896.;
/// Upstream's 7xl breakpoint is the width of the largest modal (80rem).
const RANGE_PANEL_WIDTH: f32 = 1280.;
/// The server menu's notes, which wrap at this width.
const NOTE_WIDTH: f32 = 320.;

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
            let limits = self.content.read(cx).limits();
            Button::new("usage-refresh-limits")
                .loading(limits.is_some_and(|limits| limits.refreshing))
                .accessibility_label(text.refresh_limits)
                .tooltip(text.refresh_limits)
                .on_click(cx.listener(|page, _, _, cx| {
                    content::ask(&page.content, Ask::RefreshLimits, cx);
                }))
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
                    .on_click(
                        cx.listener(|page, _, _, cx| content::ask(&page.content, Ask::Close, cx)),
                    ),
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

    /// The servers the page sums, as upstream's environment filter: every
    /// server or those picked, each with how its usage stands, then what
    /// the totals leave out or count once, then the model prices.
    fn server_menu(&self, cx: &Context<Self>) -> impl IntoElement {
        let text = t(cx);
        let theme = cx.theme();
        let listed = self.reads.listed();
        let selection = self.reads.selection();
        let label = (text.servers_label)(&selection.label(listed));
        let warning = theme.warning;
        let issue = self.metric.has_period()
            && (!self.reads.problems().is_empty()
                || self
                    .reads
                    .coverage()
                    .is_some_and(|coverage| !coverage.mismatches.is_empty()));
        let page = cx.weak_entity();
        Button::new("usage-server")
            .ghost()
            .small()
            .h(px(20.))
            .px_0()
            .min_w(px(40.))
            .max_w_full()
            .flex_shrink(1.)
            .label(label)
            // Upstream shows the warning in the caret's place.
            .when(issue, |this| {
                this.child(
                    Icon::new(IconName::CircleAlert)
                        .size(px(14.))
                        .flex_none()
                        .text_color(warning),
                )
                .tooltip(text.server_issue)
            })
            .when(!issue, |this| this.dropdown_caret(true))
            .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu: PopupMenu, window, cx| {
                let Some(page) = page.upgrade() else {
                    return menu;
                };
                let mut shown = page.read(cx).server_menu_state(cx);
                let menu = shown.fill(menu, page.downgrade(), cx);
                // The dropdown caches the popup. Redraw its live status labels
                // in place: rebuilding clears the keyboard selection. Only
                // replace items when the rows, checks or notes change.
                let subscription = cx.observe_in(&page, window, move |menu, page, window, cx| {
                    let next = page.read(cx).server_menu_state(cx);
                    if next == shown {
                        cx.notify();
                    } else {
                        shown = next;
                        menu.rebuild(window, cx, |menu, _, cx| {
                            shown.fill(menu, page.downgrade(), cx)
                        });
                    }
                });
                cx.on_release(move |_, _| drop(subscription)).detach();
                menu
            })
    }

    fn server_status(&self, index: usize, key: &str, cx: &App) -> Option<Div> {
        let server = self
            .reads
            .listed()
            .get(index)
            .filter(|server| server.key == key)?;
        let status = self.reads.status(server);
        let names: Vec<&str> = match &status {
            Status::Updating(providers) => providers.iter().map(|p| providers::label(p)).collect(),
            _ => Vec::new(),
        };
        let theme = cx.theme();
        Some(
            div()
                .flex_none()
                .text_xs()
                .text_color(if status == Status::Unavailable {
                    theme.danger
                } else {
                    theme.muted_foreground
                })
                .debug_selector(|| format!("usage-status-{status:?}"))
                .child((t(cx).server_status)(&status, &names)),
        )
    }

    fn server_menu_state(&self, cx: &App) -> ServerMenu {
        let text = t(cx);
        let listed = self.reads.listed();
        let selection = self.reads.selection();
        // The statuses are about the usage read, which the limits do not
        // show, as upstream's `showUsageStatus`.
        let show_status = self.metric.has_period();
        let problems = self.reads.problems();
        let mismatches = self
            .reads
            .coverage()
            .map(|coverage| coverage.mismatches.clone())
            .unwrap_or_default();
        let rows = listed
            .iter()
            .map(|server| {
                (
                    server.key.clone(),
                    server.label.clone(),
                    selection.includes(&server.key),
                )
            })
            .collect();
        let mut notes = Vec::new();
        if show_status {
            if self.reads.partial() {
                notes.push(text.partial_totals.to_owned());
            }
            for (server, problem) in &problems {
                if !matches!(problem, Problem::Incompatible { .. }) {
                    notes.push((text.server_error)(&server.label, &reason(problem, cx)));
                }
            }
            for (server, problem) in &problems {
                if let Problem::Incompatible { version } = problem {
                    let behind = if *version > CONTRACT_VERSION {
                        Behind::Client
                    } else {
                        Behind::Server
                    };
                    notes.push((text.server_mismatch)(&server.label, behind, *version));
                }
            }
            for mismatch in &mismatches {
                if let Some(server) = listed.iter().find(|server| server.key == mismatch.id) {
                    notes.push((text.server_mismatch)(
                        &server.label,
                        mismatch.behind,
                        mismatch.version,
                    ));
                }
            }
            if let Some(coverage) = self.reads.coverage()
                && !coverage.duplicates.is_empty()
            {
                notes.push((text.counted_once)(&coverage.duplicates.join(", ")));
            }
        }
        ServerMenu {
            all: selection.all(),
            rows,
            notes,
            show_status,
        }
    }

    fn provider_picker(&self, cx: &Context<Self>) -> impl IntoElement {
        let drawn = self.content.read(cx).drawn();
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
                                .child(drawn.mark(driver, 14., cx))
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

#[derive(PartialEq, Eq)]
struct ServerMenu {
    all: bool,
    rows: Vec<(String, String, bool)>,
    notes: Vec<String>,
    show_status: bool,
}

impl ServerMenu {
    fn fill(&self, menu: PopupMenu, page: WeakEntity<UsagePage>, cx: &App) -> PopupMenu {
        let prices = page.upgrade().map(|of| Opens {
            content: of.read(cx).content.clone(),
            page: page.clone(),
        });
        let text = t(cx);
        let theme = cx.theme();
        let model_prices = crate::prices::menu_label(cx);
        let muted = theme.muted_foreground;
        let all = self.all;
        let show_status = self.show_status;
        let page_all = page.clone();
        let mut menu =
            menu.max_w(px(NOTE_WIDTH + 48.))
                .item(PopupMenuItem::new(text.all_servers).checked(all).on_click(
                    move |_, _, cx| {
                        let _ = page_all.update(cx, |page, cx| {
                            page.change_servers(|s, _| s.set_all(!all), cx)
                        });
                    },
                ))
                .separator();
        for (index, (key, name, picked)) in self.rows.iter().enumerate() {
            let page = page.clone();
            let row = page.clone();
            let key = key.clone();
            let server_key = key.clone();
            let name = name.clone();
            let picked = *picked;
            menu = menu.item(
                PopupMenuItem::element(move |_, cx| {
                    h_flex()
                        .flex_1()
                        .min_w(px(240.))
                        .gap_3()
                        .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                        // A server left out is not read, so it
                        // has no status to show.
                        .when(show_status && picked, |this| {
                            this.children(row.upgrade().and_then(|page| {
                                page.read(cx).server_status(index, &server_key, cx)
                            }))
                        })
                })
                .checked(picked)
                .on_click(move |_, _, cx| {
                    let _ = page.update(cx, |page, cx| {
                        page.change_servers(|s, listed| s.toggle(&key, listed), cx)
                    });
                }),
            );
        }
        if self.rows.is_empty() {
            menu = menu.label(text.no_servers);
        }
        if !self.notes.is_empty() {
            menu = menu.separator();
            for note in &self.notes {
                let note = note.clone();
                menu = menu.item(
                    PopupMenuItem::element(move |_, _| {
                        // A fixed width so a long line wraps
                        // inside the menu.
                        div()
                            .w(px(NOTE_WIDTH))
                            .py_1()
                            .text_xs()
                            .text_color(muted)
                            .whitespace_normal()
                            .child(note.clone())
                    })
                    .disabled(true),
                );
            }
        }
        menu.separator().item(
            PopupMenuItem::new(model_prices).on_click(move |_, window, cx| {
                if let Some(prices) = prices.clone() {
                    crate::prices::open(prices, None, window, cx);
                }
            }),
        )
    }
}

#[cfg(test)]
mod picker_tests;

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
