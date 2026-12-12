//! The Usage page, as upstream's `UsagePage` without its cost: over the whole
//! window, a header with the provider and period pickers, then the token
//! total and each provider's share beside the daily chart, the totals, the
//! tokens by type and the model and day tables.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use tern_protocol::usage::{CONTRACT_VERSION, GET_SUMMARY, UsageSummary, UsageSummaryInput};
use tern_ui::look;
use tern_usage::format;
use tern_usage::period::{self, Period};
use tern_usage::providers::{self, Picker, Tint};
use tern_usage::read::{Answer, Body, Problem, Reads};
use tern_usage::summary::{self, Note, Overview};

use crate::chart::{self, Hover};
use crate::text::t;
use crate::{ClosePage, ShowMonth, ShowPastDay, ShowQuarter, ShowWeek, host};

/// The widest the content runs, as upstream's `WorkspacePageContainer`'s
/// `wide` (`max-w-5xl`).
const CONTENT_WIDTH: f32 = 1024.;
/// The column of the total and the providers, as upstream's `18rem`.
const SIDE_WIDTH: f32 = 288.;
/// The overlay's panel at its largest, as upstream's `AppRouteModal`.
const PANEL_WIDTH: f32 = 1280.;
const PANEL_HEIGHT: f32 = 960.;
/// The figures' opacity while the answer shown is for another period.
const FADED: f32 = 0.4;

/// The period and providers the page last showed, which it opens with
/// again while the app runs.
#[derive(Clone, Default)]
struct Remembered {
    period: Period,
    picker: Picker,
}

impl Global for Remembered {}

/// Which table the breakdown shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Breakdown {
    #[default]
    Model,
    Time,
}

pub struct UsagePage {
    focus: FocusHandle,
    period: Period,
    picker: Picker,
    zone: TimeZone,
    zone_name: String,
    /// The window the newest read asks for.
    asked: UsageSummaryInput,
    reads: Reads,
    /// What the answer shown sums to for the providers shown.
    overview: Option<Overview>,
    breakdown: Breakdown,
    hover: Option<Hover>,
    plot: Rc<Cell<Option<Bounds<Pixels>>>>,
    _read: Option<Task<()>>,
}

impl UsagePage {
    pub fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
        let remembered = cx.try_global::<Remembered>().cloned().unwrap_or_default();
        let (zone, zone_name) = period::zone();
        let asked = period::window(remembered.period, Timestamp::now(), &zone, &zone_name);
        let mut page = Self {
            focus: cx.focus_handle(),
            period: remembered.period,
            picker: remembered.picker,
            zone,
            zone_name,
            asked,
            reads: Reads::default(),
            overview: None,
            breakdown: Breakdown::default(),
            hover: None,
            plot: Rc::default(),
            _read: None,
        };
        // The page shows loading from its first frame.
        page.reads.start();
        page.read_soon(cx);
        page
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    /// Reads the period shown again, up to now.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.read_soon(cx);
    }

    /// Forgets what the page shows and reads again, as when another server
    /// becomes the active one: its answer says nothing of the new server's.
    pub fn restart(&mut self, cx: &mut Context<Self>) {
        self._read = None;
        self.reads = Reads::default();
        self.reads.start();
        self.sum();
        self.read_soon(cx);
        cx.notify();
    }

    /// Reads on the app's next turn rather than now: the app opens and
    /// refreshes the page while it updates the workspace, which the host
    /// reads for the server, and reading an entity while it updates panics.
    fn read_soon(&mut self, cx: &mut Context<Self>) {
        let page = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = page.update(cx, |page, cx| page.read(cx));
        });
    }

    fn remember(&self, cx: &mut Context<Self>) {
        cx.set_global(Remembered {
            period: self.period,
            picker: self.picker.clone(),
        });
    }

    fn set_period(&mut self, period: Period, cx: &mut Context<Self>) {
        if period == self.period {
            return;
        }
        self.period = period;
        self.remember(cx);
        self.read(cx);
    }

    fn change_picker(&mut self, change: impl FnOnce(&mut Picker), cx: &mut Context<Self>) {
        change(&mut self.picker);
        self.remember(cx);
        self.sum();
        cx.notify();
    }

    /// Sums the answer shown for the providers shown.
    fn sum(&mut self) {
        self.hover = None;
        self.overview = self
            .reads
            .shown()
            .map(|answer| summary::overview(&answer.summary, &answer.input, &self.picker));
    }

    /// Reads the period up to now. The answer shown stays until the new one
    /// lands, faded when it is for another period.
    fn read(&mut self, cx: &mut Context<Self>) {
        self.asked = period::window(self.period, Timestamp::now(), &self.zone, &self.zone_name);
        let id = self.reads.start();
        let input = self.asked.clone();
        #[cfg(debug_assertions)]
        if let Some(fake) = host::fake(cx) {
            self.read_fake(id, input, fake, cx);
            return;
        }
        let Some(backend) = host::backend(cx) else {
            self._read = None;
            self.land(id, Err(Problem::Offline), cx);
            return;
        };
        let answer = backend.call::<_, UsageSummary>(GET_SUMMARY, input.clone());
        self._read = Some(cx.spawn(async move |this, cx| {
            let outcome = match answer.await {
                Ok(Ok(summary)) => Ok(Answer { input, summary }),
                Ok(Err(error)) => Err(Problem::of(&error)),
                Err(_) => Err(Problem::Offline),
            };
            let _ = this.update(cx, |this, cx| this.land(id, outcome, cx));
        }));
        cx.notify();
    }

    fn land(&mut self, id: u64, outcome: Result<Answer, Problem>, cx: &mut Context<Self>) {
        if self.reads.finish(id, outcome) {
            self.sum();
            cx.notify();
        }
    }

    /// A debug build's made-up read, after `TERN_FAKE_USAGE_DELAY_MS` when
    /// it is set, so a reread can be watched.
    #[cfg(debug_assertions)]
    fn read_fake(
        &mut self,
        id: u64,
        input: UsageSummaryInput,
        fake: tern_usage::testing::Fake,
        cx: &mut Context<Self>,
    ) {
        use tern_usage::testing::{self, Fake};
        let outcome = match fake {
            Fake::Loading => {
                cx.notify();
                return;
            }
            Fake::Failed => Err(Problem::Failed(
                "Could not list /Users/you/.claude/projects: permission denied.".into(),
            )),
            Fake::Unsupported => Err(Problem::Unsupported),
            _ => Ok(Answer {
                summary: testing::summary(&input, fake),
                input,
            }),
        };
        let delay = std::env::var("TERN_FAKE_USAGE_DELAY_MS")
            .ok()
            .and_then(|ms| ms.parse::<u64>().ok())
            .filter(|ms| *ms > 0);
        match delay {
            Some(ms) => {
                self._read = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(ms))
                        .await;
                    let _ = this.update(cx, |this, cx| this.land(id, outcome, cx));
                }));
                cx.notify();
            }
            None => self.land(id, outcome, cx),
        }
    }

    /// The providers the picker lists: tern's, and any the answer named.
    fn listed(&self) -> Vec<String> {
        let Some(answer) = self.reads.shown() else {
            return providers::listed([]);
        };
        let summary = &answer.summary;
        providers::listed(
            summary
                .buckets
                .iter()
                .map(|bucket| bucket.provider.as_str())
                .chain(
                    summary
                        .sources
                        .iter()
                        .map(|s| s.fingerprint.provider.as_str()),
                ),
        )
    }

    fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let text = t(cx);
        let theme = cx.theme();
        let listed = self.listed();
        let page = cx.weak_entity();
        let picker = {
            let label = (text.providers_label)(&self.picker.label(&listed));
            let all = self.picker.all_shown(&listed);
            let choices: Vec<(String, bool)> = listed
                .iter()
                .map(|provider| (provider.clone(), self.picker.shows(provider)))
                .collect();
            let page = page.clone();
            Button::new("usage-providers")
                .ghost()
                .small()
                .label(label)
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
                                let _ = page.update(cx, |page, cx| {
                                    page.change_picker(|p| p.toggle(&id), cx)
                                });
                            }),
                        )
                    })
                })
        };
        let current = self.period;
        let periods = Button::new("usage-period")
            .ghost()
            .small()
            .label((text.period_label)(current))
            .dropdown_caret(true)
            .dropdown_menu_with_anchor(Anchor::TopRight, {
                let page = page.clone();
                move |menu: PopupMenu, _, _| {
                    Period::ALL.iter().fold(menu, |menu, &period| {
                        let page = page.clone();
                        menu.item(
                            PopupMenuItem::new((text.period_label)(period))
                                .checked(period == current)
                                .on_click(move |_, _, cx| {
                                    let _ = page.update(cx, |page, cx| page.set_period(period, cx));
                                }),
                        )
                    })
                }
            });
        let range = self
            .reads
            .shown()
            .map(|answer| format::window(&answer.input, &self.zone, tern_ui::text::locale(cx)));
        h_flex()
            .flex_none()
            .min_h(px(48.))
            .pl_5()
            .pr_2()
            .gap_1()
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(
                        div()
                            .flex_none()
                            .text_sm()
                            .font_medium()
                            .text_color(theme.foreground)
                            .child(text.usage),
                    )
                    .child(
                        Icon::new(IconName::ChevronRight)
                            .size_3p5()
                            .text_color(theme.muted_foreground.opacity(0.6)),
                    )
                    .child(picker)
                    .children(range.map(|range| {
                        div()
                            .min_w_0()
                            .ml_2()
                            .truncate()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(range)
                    })),
            )
            .child(periods)
            .child(
                // The button stays while it turns, so nothing moves when a
                // read starts or ends.
                Button::new("usage-refresh")
                    .ghost()
                    .small()
                    .icon(IconName::RotateCw)
                    .loading(self.reads.pending())
                    .tooltip(text.refresh_usage)
                    .on_click(cx.listener(|page, _, _, cx| page.read(cx))),
            )
            .child(
                look::icon_button("usage-close", IconName::Close, text.close)
                    .on_click(|_, window, cx| host::close(window, cx)),
            )
            .into_any_element()
    }

    fn render_body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let text = t(cx);
        let has_tokens = self.overview.as_ref().is_some_and(|o| !o.is_empty());
        match self.reads.body(has_tokens) {
            Body::Loading => v_flex()
                .h(px(360.))
                .child(look::loading_state(text.loading, cx))
                .into_any_element(),
            Body::Problem => self.render_problem(cx),
            Body::Empty => {
                let hint = if self.picker.hidden().is_empty() {
                    text.empty_hint
                } else {
                    text.empty_hidden_hint
                };
                state(
                    Icon::empty().path("icons/chart-no-axes-column.svg"),
                    text.empty,
                    hint.to_owned(),
                    None,
                    cx,
                )
            }
            Body::Overview => self.render_overview(cx),
        }
    }

    fn render_problem(&self, cx: &mut Context<Self>) -> AnyElement {
        let text = t(cx);
        let retry = Button::new("usage-retry")
            .outline()
            .small()
            .label(text.retry)
            .on_click(cx.listener(|page, _, _, cx| page.read(cx)))
            .into_any_element();
        let (title, hint, retry) = match self.reads.problem() {
            Some(Problem::Unsupported) => (text.unsupported, text.unsupported_hint.into(), None),
            Some(Problem::Incompatible { version }) => {
                let hint = if *version > CONTRACT_VERSION {
                    (text.server_newer_hint)(*version)
                } else {
                    (text.server_older_hint)(*version)
                };
                (text.incompatible, hint, None)
            }
            Some(Problem::Offline) | None => (text.offline, text.offline_hint.into(), None),
            Some(Problem::Failed(detail)) => (
                text.unread,
                format!("{detail}\n{}", text.retry_hint),
                Some(retry),
            ),
        };
        state(IconName::CircleAlert, title, hint, retry, cx)
    }

    fn render_overview(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(overview) = self.overview.as_ref() else {
            return div().into_any_element();
        };
        let text = t(cx);
        let locale = tern_ui::text::locale(cx);
        let theme = cx.theme().clone();
        let faded = self.reads.showing_other(&self.asked);
        let figure = |element: Div| element.when(faded, |this| this.opacity(FADED));
        let shown_input = self
            .reads
            .shown()
            .map(|answer| answer.input.clone())
            .unwrap_or_else(|| self.asked.clone());
        let hourly = period::is_hourly(&shown_input);

        // The total and the providers.
        let side = v_flex()
            .w(px(SIDE_WIDTH))
            .flex_none()
            .gap_5()
            .child(
                v_flex()
                    .gap_1()
                    .child(figure(
                        div()
                            .text_size(px(36.))
                            .line_height(px(40.))
                            .font_semibold()
                            .text_color(theme.foreground)
                            .child(format::tokens(overview.total)),
                    ))
                    .child(figure(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child((text.sessions)(&format::count(overview.sessions))),
                    )),
            )
            .children(overview.providers.iter().map(|row| {
                let shown = providers::presentation(&row.provider);
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .justify_between()
                            .items_center()
                            .gap_4()
                            .child(
                                h_flex()
                                    .min_w_0()
                                    .gap_2()
                                    .text_sm()
                                    .text_color(theme.foreground)
                                    .child(
                                        div()
                                            .flex_none()
                                            .size_2()
                                            .rounded_full()
                                            .bg(tint(shown.tint, &theme)),
                                    )
                                    .child(host::mark(shown.driver, 16., cx))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .child(providers::label(&row.provider).to_owned()),
                                    )
                                    .child(figure(
                                        div()
                                            .flex_none()
                                            .text_size(px(11.))
                                            .text_color(theme.muted_foreground)
                                            .child((text.sessions)(&format::count(row.sessions))),
                                    )),
                            )
                            .child(figure(
                                div()
                                    .flex_none()
                                    .text_sm()
                                    .font_medium()
                                    .text_color(theme.foreground)
                                    .child(format::tokens(row.tokens)),
                            )),
                    )
                    .child(figure(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child((text.share_of_tokens)(&format::percent(row.share))),
                    ))
            }));

        // The chart.
        let series = overview
            .providers
            .iter()
            .enumerate()
            .map(|(index, row)| chart::Series {
                color: tint(providers::presentation(&row.provider).tint, &theme),
                values: overview
                    .periods
                    .iter()
                    .map(|period| period.by_provider.get(index).copied().unwrap_or(0))
                    .collect(),
            })
            .collect();
        let labels = overview
            .periods
            .iter()
            .map(|row| format::slot(row.slot, &self.zone, locale))
            .collect();
        let page = cx.weak_entity();
        let chart = chart::render(
            chart::Chart {
                overview,
                series,
                labels,
                faded,
                hover: self.hover,
                bounds: self.plot.clone(),
                on_hover: Rc::new(move |hover, _, cx| {
                    let _ = page.update(cx, |page, cx| {
                        if page.hover != hover {
                            page.hover = hover;
                            cx.notify();
                        }
                    });
                }),
                total_label: text.total,
            },
            cx,
        );
        let chart = v_flex()
            .flex_1()
            .min_w_0()
            .gap_3()
            .child(heading(
                if hourly {
                    text.hourly_tokens
                } else {
                    text.daily_tokens
                },
                &theme,
            ))
            .child(chart);

        // The totals. Cache savings join them with the cost (PR 3).
        let totals = v_flex().gap_2().child(heading(text.totals, &theme)).child(
            h_flex()
                .py_1()
                .gap_6()
                .children(
                    [
                        (text.processed_tokens, overview.total),
                        (text.cached_input, overview.tokens.cached_input_tokens),
                        (text.uncached_input, overview.tokens.uncached_input_tokens),
                        (text.output, overview.tokens.output_tokens),
                    ]
                    .map(|(label, value)| {
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(label),
                            )
                            .child(figure(
                                div()
                                    .text_base()
                                    .font_medium()
                                    .text_color(theme.foreground)
                                    .child(format::tokens(value)),
                            ))
                    }),
                )
                // The fifth column upstream gives cache savings.
                .child(div().flex_1()),
        );

        let tokens = &overview.tokens;
        let by_type = share_bar(
            text.tokens_by_type,
            vec![
                (text.input, tokens.uncached_input_tokens, ink(&theme, 0.60)),
                (
                    text.cache_read,
                    tokens.cached_input_tokens,
                    ink(&theme, 0.30),
                ),
                (
                    text.cache_write,
                    tokens.cache_creation_tokens,
                    ink(&theme, 0.72),
                ),
                (text.output, tokens.output_tokens, ink(&theme, 1.0)),
            ],
            faded,
            &theme,
        );

        v_flex()
            .gap_6()
            .child(h_flex().items_start().gap_6().child(side).child(chart))
            .child(totals)
            .child(
                h_flex()
                    .gap_12()
                    .child(div().flex_1().min_w_0().child(by_type))
                    // The other half is upstream's cost by speed (PR 3).
                    .child(div().flex_1()),
            )
            .child(self.render_breakdown(hourly, faded, cx))
            .into_any_element()
    }

    fn render_breakdown(&self, hourly: bool, faded: bool, cx: &mut Context<Self>) -> AnyElement {
        let Some(overview) = self.overview.as_ref() else {
            return div().into_any_element();
        };
        let text = t(cx);
        let theme = cx.theme().clone();
        let locale = tern_ui::text::locale(cx);
        let time_label = if hourly { text.hour } else { text.day };
        let toggle = segmented(
            [
                (Breakdown::Model, text.model),
                (Breakdown::Time, time_label),
            ],
            self.breakdown,
            cx,
        );
        let head = |label: &'static str, right: bool| {
            div()
                .py_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .when(right, |this| this.text_right())
                .child(label)
        };
        let cell = |value: String, strong: bool| {
            div()
                .text_right()
                .text_color(if strong {
                    theme.foreground
                } else {
                    theme.muted_foreground
                })
                .when(faded, |this| this.opacity(FADED))
                .child(value)
        };
        let table = match self.breakdown {
            Breakdown::Model => {
                let peak = overview.model_peak().max(1);
                v_flex()
                    .text_sm()
                    .child(
                        h_flex()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(div().w(px(36.)).pl_2().child(head("#", false)))
                            .child(div().flex_1().child(head(text.model, false)))
                            .child(div().w(px(96.)).child(head(text.share, true)))
                            .child(div().w(px(96.)).pr_2().child(head(text.tokens, true))),
                    )
                    .children(overview.models.iter().enumerate().map(|(index, model)| {
                        let shown = providers::presentation(&model.provider);
                        let width = (model.tokens as f32 / peak as f32).max(0.0);
                        h_flex()
                            .id(SharedString::from(format!(
                                "usage-model-{}-{}",
                                model.provider, model.model
                            )))
                            .py_2p5()
                            .items_start()
                            .border_b_1()
                            .border_color(theme.border.opacity(0.5))
                            .hover(|this| this.bg(theme.muted.opacity(0.5)))
                            .child(
                                div()
                                    .w(px(36.))
                                    .pl_2()
                                    .pt_0p5()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child((index + 1).to_string()),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_1p5()
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .text_color(theme.foreground)
                                            .child(host::mark(shown.driver, 14., cx))
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .child(model.model.clone()),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .h(px(2.))
                                            .w_full()
                                            .max_w(px(192.))
                                            .when(faded, |this| this.opacity(FADED))
                                            .child(
                                                div()
                                                    .h_full()
                                                    .min_w(px(8.))
                                                    .w(relative(width))
                                                    .rounded_full()
                                                    .bg(tint(shown.tint, &theme)),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .w(px(96.))
                                    .child(cell(format::percent(model.share), false)),
                            )
                            .child(
                                div()
                                    .w(px(96.))
                                    .pr_2()
                                    .child(cell(format::tokens(model.tokens), false)),
                            )
                    }))
            }
            Breakdown::Time => {
                let column = |label: String, right: bool| {
                    div()
                        .flex_1()
                        .min_w(px(88.))
                        .pl_4()
                        .py_2()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .when(right, |this| this.text_right())
                        .child(label)
                };
                v_flex()
                    .text_sm()
                    .child(
                        h_flex()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(div().w(relative(0.4)).pl_2().child(head(time_label, false)))
                            .children(overview.providers.iter().map(|row| {
                                let driver = providers::presentation(&row.provider).driver;
                                // The logo before the name, as the provider rows.
                                h_flex()
                                    .flex_1()
                                    .min_w(px(88.))
                                    .pl_4()
                                    .py_2()
                                    .justify_end()
                                    .gap_1p5()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(host::mark(driver, 12., cx))
                                    .child(providers::label(&row.provider).to_owned())
                            }))
                            .child(column(text.total.to_owned(), true).pr_2()),
                    )
                    .children(overview.active_periods().map(|row| {
                        h_flex()
                            .py_2()
                            .border_b_1()
                            .border_color(theme.border.opacity(0.5))
                            .hover(|this| this.bg(theme.muted.opacity(0.5)))
                            .child(
                                div()
                                    .w(relative(0.4))
                                    .pl_2()
                                    .text_color(theme.foreground)
                                    .child(format::slot(row.slot, &self.zone, locale)),
                            )
                            .children(row.by_provider.iter().map(|value| {
                                div()
                                    .flex_1()
                                    .min_w(px(88.))
                                    .pl_4()
                                    .child(cell(format::tokens(*value), false))
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(88.))
                                    .pl_4()
                                    .pr_2()
                                    .child(cell(format::tokens(row.total), true)),
                            )
                    }))
            }
        };
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .justify_between()
                    .gap_3()
                    .child(heading(text.breakdown, &theme))
                    .child(toggle),
            )
            .child(table)
            .into_any_element()
    }

    /// The lines over the overview: why the last read failed, what the
    /// server could not read, and the providers waiting for access.
    fn render_notices(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let text = t(cx);
        let theme = cx.theme().clone();
        let mut notices = Vec::new();
        let has_tokens = self.overview.as_ref().is_some_and(|o| !o.is_empty());
        let body = self.reads.body(has_tokens);
        if matches!(body, Body::Overview | Body::Empty)
            && let Some(problem) = self.reads.problem()
        {
            let reason = match problem {
                Problem::Unsupported => text.unsupported.to_owned(),
                Problem::Incompatible { .. } => text.incompatible.to_owned(),
                Problem::Offline => text.offline.to_owned(),
                Problem::Failed(detail) => detail.clone(),
            };
            notices.push(notice(
                (text.showing_last)(&reason),
                theme.warning,
                None,
                &theme,
            ));
        }
        let requests = self
            .reads
            .shown()
            .and_then(|answer| answer.summary.access_requests.clone())
            .unwrap_or_default();
        for request in requests
            .into_iter()
            .filter(|request| self.picker.shows(&request.provider))
        {
            let name = providers::label(&request.provider).to_owned();
            let allow = Button::new(SharedString::from(format!(
                "usage-allow-{}",
                request.instance_id
            )))
            .primary()
            .xsmall()
            .label(text.allow)
            .on_click(move |_, window, cx| host::allow_access(request.clone(), window, cx))
            .into_any_element();
            notices.push(notice(
                (text.needs_access)(&name),
                theme.info,
                Some(allow),
                &theme,
            ));
        }
        if matches!(body, Body::Overview)
            && let Some(overview) = &self.overview
        {
            for note in &overview.notes {
                let line = match note {
                    Note::Unread { provider } => (text.unread_provider)(providers::label(provider)),
                    Note::Malformed(count) => (text.malformed)(*count),
                };
                notices.push(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(line)
                        .into_any_element(),
                );
            }
        }
        notices
    }
}

impl Focusable for UsagePage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for UsagePage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let header = self.render_header(cx);
        let notices = self.render_notices(cx);
        let body = self.render_body(cx);
        v_flex()
            .key_context(crate::CONTEXT)
            .track_focus(&self.focus)
            .on_action(|_: &ClosePage, window, cx| host::close(window, cx))
            .on_action(cx.listener(|page, _: &ShowPastDay, _, cx| page.set_period(Period::Day, cx)))
            .on_action(cx.listener(|page, _: &ShowWeek, _, cx| page.set_period(Period::Week, cx)))
            .on_action(cx.listener(|page, _: &ShowMonth, _, cx| page.set_period(Period::Month, cx)))
            .on_action(
                cx.listener(|page, _: &ShowQuarter, _, cx| page.set_period(Period::Quarter, cx)),
            )
            .size_full()
            .min_w_0()
            .bg(theme.background)
            .child(header)
            .child(
                div()
                    .id("usage-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(
                        v_flex()
                            .w_full()
                            .max_w(px(CONTENT_WIDTH))
                            .mx_auto()
                            .px_6()
                            .pt_6()
                            .pb_12()
                            .gap_6()
                            .children(notices)
                            .child(body),
                    ),
            )
    }
}

/// The page over the whole window, as upstream's `AppRouteModal`: the
/// window dimmed behind it, the page in a rounded panel 40px in from the
/// window's edges, at most 1280 by 960. A press on the dimmed window closes
/// it, as Esc and the close button do.
pub fn overlay(page: &Entity<UsagePage>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    div()
        .id("usage-overlay")
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .p(px(40.))
        .bg(tern_ui::theme::modal_backdrop())
        .on_mouse_down(MouseButton::Left, |_, window, cx| host::close(window, cx))
        .child(
            div()
                .id("usage-panel")
                .size_full()
                .max_w(px(PANEL_WIDTH))
                .max_h(px(PANEL_HEIGHT))
                .overflow_hidden()
                .rounded(px(look::RADIUS_2XL))
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .shadow_2xl()
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(page.clone()),
        )
        .into_any_element()
}

fn heading(label: &'static str, theme: &Theme) -> Div {
    div()
        .text_sm()
        .font_medium()
        .text_color(theme.foreground)
        .child(label)
}

/// A provider's color on this theme.
fn tint(tint: Tint, theme: &Theme) -> Hsla {
    match tint {
        Tint::Rgb(hex) => rgb(hex).into(),
        Tint::Ink(share) => ink(theme, share),
    }
}

/// The text color at `share` over the background, as upstream's
/// `color-mix(var(--foreground) n%, var(--background))`.
fn ink(theme: &Theme, share: f32) -> Hsla {
    theme.background.blend(theme.foreground.opacity(share))
}

/// A share bar, as upstream's `UsageShareBar`: the parts' shares as one 8px
/// bar, then a legend with each part's figure.
fn share_bar(
    label: &'static str,
    parts: Vec<(&'static str, u64, Hsla)>,
    faded: bool,
    theme: &Theme,
) -> AnyElement {
    let parts: Vec<_> = parts
        .into_iter()
        .filter(|(_, value, _)| *value > 0)
        .collect();
    let total: u64 = parts.iter().map(|(_, value, _)| value).sum();
    let last = parts.len().saturating_sub(1);
    v_flex()
        .min_w_0()
        .gap_2p5()
        .child(heading(label, theme))
        .child(
            h_flex()
                .h_2()
                .gap_0p5()
                .when(faded, |this| this.opacity(FADED))
                .children(parts.iter().enumerate().map(|(index, (_, value, color))| {
                    // Each part's share of the bar, as upstream's
                    // `flex: value 1 0`.
                    let share = *value as f32 / total.max(1) as f32;
                    div()
                        .h_full()
                        .min_w_1()
                        .flex_basis(px(0.))
                        .flex_grow(share)
                        .flex_shrink(1.)
                        .rounded(px(2.))
                        .when(index == 0, |this| this.rounded_l_full())
                        .when(index == last, |this| this.rounded_r_full())
                        .bg(*color)
                })),
        )
        .child(
            h_flex()
                .flex_wrap()
                .gap_x_4()
                .gap_y_1()
                .text_xs()
                .children(parts.iter().map(|(label, value, color)| {
                    h_flex()
                        .gap_1p5()
                        .child(div().size_2().rounded(px(2.)).bg(*color))
                        .child(div().text_color(theme.muted_foreground).child(*label))
                        .child(
                            div()
                                .text_color(theme.foreground)
                                .when(faded, |this| this.opacity(FADED))
                                .child(format::tokens(*value)),
                        )
                })),
        )
        .into_any_element()
}

/// A note over the overview in `tone`, with an action at its end.
fn notice(line: String, tone: Hsla, action: Option<AnyElement>, theme: &Theme) -> AnyElement {
    h_flex()
        .w_full()
        .gap_3()
        .px_3()
        .py_2()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(tone.opacity(0.3))
        .bg(tone.opacity(0.08))
        .text_xs()
        .text_color(theme.foreground)
        .child(div().flex_1().min_w_0().child(line))
        .children(action)
        .into_any_element()
}

/// A state in place of the overview: an icon, a line, a hint, and an action.
fn state(
    icon: impl Into<Icon>,
    title: &'static str,
    hint: String,
    action: Option<AnyElement>,
    cx: &App,
) -> AnyElement {
    v_flex()
        .w_full()
        .py(px(96.))
        .items_center()
        .gap_3()
        .child(look::empty_state(icon, title, None, cx).h_auto())
        .child(
            div()
                .max_w(px(360.))
                .text_xs()
                .text_center()
                .text_color(cx.theme().muted_foreground)
                .child(hint),
        )
        .children(action)
        .into_any_element()
}

/// A segmented control, as upstream's `ToggleGroup variant="segmented"`:
/// the options in a tinted track, the chosen one raised.
fn segmented<const N: usize>(
    options: [(Breakdown, &'static str); N],
    current: Breakdown,
    cx: &mut Context<UsagePage>,
) -> AnyElement {
    let theme = cx.theme().clone();
    h_flex()
        .p_0p5()
        .gap_0p5()
        .rounded(theme.radius_lg)
        .bg(theme.input.opacity(0.4))
        .children(options.into_iter().map(|(value, label)| {
            let chosen = value == current;
            div()
                .id(SharedString::from(format!("usage-breakdown-{value:?}")))
                .px_2p5()
                .py_0p5()
                .rounded(theme.radius)
                .text_xs()
                .cursor_pointer()
                .map(|this| {
                    if chosen {
                        this.bg(theme.background)
                            .shadow_xs()
                            .font_medium()
                            .text_color(theme.foreground)
                    } else {
                        this.text_color(theme.muted_foreground)
                            .hover(|this| this.text_color(theme.foreground))
                    }
                })
                .on_click(cx.listener(move |page, _, _, cx| {
                    if page.breakdown != value {
                        page.breakdown = value;
                        cx.notify();
                    }
                }))
                .child(label)
        }))
        .into_any_element()
}
