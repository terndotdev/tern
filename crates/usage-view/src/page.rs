//! The Usage page, as upstream's `UsagePage`: over the whole window, a header
//! with the provider, period and metric controls, then
//! the total and each provider's share beside the daily chart, the totals,
//! the cost or tokens by type and the model and day tables.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use tern_protocol::usage::{CONTRACT_VERSION, GET_SUMMARY, UsageSummary, UsageSummaryInput};
use tern_ui::look;
use tern_usage::format;
use tern_usage::metric::{Figure, Metric};
use tern_usage::period::{self, Period};
use tern_usage::providers::{self, Picker, Tint};
use tern_usage::read::{Answer, Body, Problem};
use tern_usage::servers::{Fleet, Link, Listed, Selection};
use tern_usage::summary::{self, Note, Overview};

use crate::chart::{self, Hover};
use crate::text::t;
use crate::{
    ClosePage, ShowCost, ShowLimits, ShowMonth, ShowPastDay, ShowQuarter, ShowTokens, ShowWeek,
    host,
};

mod header;
mod skeleton;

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

/// The choices the page reopens with while the app runs: the period, the
/// metric, the servers and the providers. The first open uses [`Period::default()`] and
/// [`Metric::default()`].
#[derive(Clone, Default)]
struct Remembered {
    period: Period,
    metric: Metric,
    servers: Selection,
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
    metric: Metric,
    picker: Picker,
    zone: TimeZone,
    zone_name: String,
    /// The window the newest read asks for.
    asked: UsageSummaryInput,
    /// Each server's reads and the answers of those picked, summed.
    reads: Fleet,
    /// What the answer shown sums to for the providers shown.
    overview: Option<Overview>,
    breakdown: Breakdown,
    hover: Option<Hover>,
    plot: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The reads out, by server.
    _reads: HashMap<String, Task<()>>,
    /// Draws the limits again every 30 seconds while they show, so how
    /// long until each resets stays current.
    _limits_clock: Option<Task<()>>,
}

impl UsagePage {
    pub fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
        let remembered = cx.try_global::<Remembered>().cloned().unwrap_or_default();
        let (zone, zone_name) = period::zone();
        let asked = period::window(remembered.period, Timestamp::now(), &zone, &zone_name);
        let mut page = Self {
            focus: cx.focus_handle(),
            period: remembered.period,
            metric: remembered.metric,
            picker: remembered.picker,
            zone,
            zone_name,
            asked,
            reads: Fleet::new(remembered.servers),
            overview: None,
            breakdown: Breakdown::default(),
            hover: None,
            plot: Rc::default(),
            _reads: HashMap::new(),
            _limits_clock: None,
        };
        // The page shows loading from its first frame, until it takes the
        // app's servers on its next turn.
        page.read_soon(cx);
        if page.metric == Metric::Limits {
            page.show_limits(cx);
        }
        page
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    /// Reads the period shown again, up to now.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.read_soon(cx);
    }

    /// Reads the server at `key` again, as when it connects or its
    /// settings change, if it is picked; takes in a server added or
    /// removed.
    pub fn server_changed(&mut self, key: &str, cx: &mut Context<Self>) {
        let page = cx.weak_entity();
        let key = key.to_owned();
        cx.defer(move |cx| {
            let _ = page.update(cx, |page, cx| {
                page.sync_servers(cx);
                if page.reads.selection().includes(&key)
                    && page.reads.listed().iter().any(|server| server.key == key)
                {
                    page.read_server(&key, cx);
                }
            });
        });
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
            metric: self.metric,
            servers: self.reads.selection().clone(),
            picker: self.picker.clone(),
        });
    }

    /// Shows `metric`. The answer carries both the cost and the tokens, so
    /// switching between them reads nothing again.
    fn set_metric(&mut self, metric: Metric, cx: &mut Context<Self>) {
        if metric == self.metric {
            return;
        }
        self.metric = metric;
        self.hover = None;
        self.remember(cx);
        if metric == Metric::Limits {
            self.show_limits(cx);
        } else {
            self._limits_clock = None;
        }
        cx.notify();
    }

    /// Asks the server for the limits again, as upstream does when the
    /// limits show, and keeps their times current while they do. On the
    /// app's next turn, as the page opens while the app updates the
    /// workspace, which the refresh updates.
    fn show_limits(&mut self, cx: &mut Context<Self>) {
        cx.defer(host::refresh_limits);
        self._limits_clock = Some(cx.spawn(async |page, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(30))
                    .await;
                if page.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        }));
    }

    fn set_period(&mut self, period: Period, cx: &mut Context<Self>) {
        if !self.metric.has_period() || period == self.period {
            return;
        }
        self.period = period;
        self.remember(cx);
        self.read(cx);
    }

    /// Changes which servers the page sums and reads those picked that
    /// have no answer for the period yet.
    fn change_servers(
        &mut self,
        change: impl FnOnce(&mut Selection, &[Listed]),
        cx: &mut Context<Self>,
    ) {
        let mut selection = self.reads.selection().clone();
        change(&mut selection, self.reads.listed());
        self.reads.set_selection(selection);
        self.remember(cx);
        let unread: Vec<String> = self
            .reads
            .selected()
            .filter(|server| self.reads.needs_read(&server.key, &self.asked))
            .map(|server| server.key.clone())
            .collect();
        for key in unread {
            self.read_server(&key, cx);
        }
        self.sum();
        cx.notify();
    }

    /// The servers the page lists: the host's, or a debug build's made-up
    /// ones.
    fn listed_servers(&self, cx: &App) -> Vec<Listed> {
        #[cfg(debug_assertions)]
        if host::fake(cx) == Some(tern_usage::testing::Fake::Servers) {
            return tern_usage::testing::servers();
        }
        host::servers(cx)
            .into_iter()
            .map(|server| Listed {
                key: server.key,
                label: server.label,
                link: server.link,
            })
            .collect()
    }

    /// Takes the servers the app has now.
    fn sync_servers(&mut self, cx: &mut Context<Self>) {
        let listed = self.listed_servers(cx);
        self._reads
            .retain(|key, _| listed.iter().any(|server| &server.key == key));
        self.reads.set_listed(listed);
        self.sum();
        cx.notify();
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

    /// Reads the period up to now from every server picked, each on its
    /// own. The answers shown stay until the new ones land, faded when they
    /// are for another period.
    fn read(&mut self, cx: &mut Context<Self>) {
        self.asked = period::window(self.period, Timestamp::now(), &self.zone, &self.zone_name);
        let listed = self.listed_servers(cx);
        self._reads
            .retain(|key, _| listed.iter().any(|server| &server.key == key));
        self.reads.set_listed(listed);
        let selected: Vec<String> = self.reads.selected().map(|s| s.key.clone()).collect();
        for key in selected {
            self.read_server(&key, cx);
        }
        self.sum();
        cx.notify();
    }

    /// Reads the period asked for from the server at `key`.
    fn read_server(&mut self, key: &str, cx: &mut Context<Self>) {
        let id = self.reads.start(key);
        let input = self.asked.clone();
        let owned = key.to_owned();
        #[cfg(debug_assertions)]
        if let Some(fake) = host::fake(cx) {
            self.read_fake(owned, id, input, fake, cx);
            return;
        }
        let backend = host::servers(cx)
            .into_iter()
            .find(|server| server.key == key)
            .filter(|server| server.link == Link::Connected)
            .and_then(|server| server.backend);
        let Some(backend) = backend else {
            self._reads.remove(key);
            self.land(&owned, id, Err(Problem::Offline), cx);
            return;
        };
        let answer = backend.call::<_, UsageSummary>(GET_SUMMARY, input.clone());
        let task = cx.spawn(async move |this, cx| {
            let outcome = match answer.await {
                Ok(Ok(summary)) => Ok(Answer { input, summary }),
                Ok(Err(error)) => Err(Problem::of(&error)),
                Err(_) => Err(Problem::Offline),
            };
            let _ = this.update(cx, |this, cx| this.land(&owned, id, outcome, cx));
        });
        self._reads.insert(key.to_owned(), task);
        cx.notify();
    }

    fn land(
        &mut self,
        key: &str,
        id: u64,
        outcome: Result<Answer, Problem>,
        cx: &mut Context<Self>,
    ) {
        if self.reads.finish(key, id, outcome) {
            self.sum();
            cx.notify();
        }
    }

    /// A debug build's made-up read, after `TERN_FAKE_USAGE_DELAY_MS` when
    /// it is set, so a reread can be watched.
    #[cfg(debug_assertions)]
    fn read_fake(
        &mut self,
        key: String,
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
            Fake::Servers => match testing::server_answer(&key, &input) {
                None => {
                    cx.notify();
                    return;
                }
                Some(outcome) => outcome.map(|summary| Answer { summary, input }),
            },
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
                let owned = key.clone();
                let task = cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(ms))
                        .await;
                    let _ = this.update(cx, |this, cx| this.land(&owned, id, outcome, cx));
                });
                self._reads.insert(key, task);
                cx.notify();
            }
            None => self.land(&key, id, outcome, cx),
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

    fn render_body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.metric == Metric::Limits {
            return crate::limits::render(self.picker.hidden(), cx);
        }
        let text = t(cx);
        let has_tokens = self.overview.as_ref().is_some_and(|o| !o.is_empty());
        match self.reads.body(has_tokens) {
            Body::Loading => skeleton::overview(cx).into_any_element(),
            Body::Problem => self.render_problem(cx),
            Body::Unselected => state(
                IconName::Inbox,
                text.unselected,
                text.unselected_hint.to_owned(),
                None,
                cx,
            ),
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
            .loading(self.reads.pending())
            .label(text.retry)
            .on_click(cx.listener(|page, _, _, cx| page.read(cx)))
            .into_any_element();
        let problems = self.reads.problems();
        if problems.len() > 1 {
            let lines: Vec<String> = problems
                .iter()
                .map(|(server, problem)| (text.server_error)(&server.label, &reason(problem, cx)))
                .collect();
            let hint = format!("{}\n{}", lines.join("\n"), text.retry_hint);
            return state(
                IconName::CircleAlert,
                text.servers_unread,
                hint,
                Some(retry),
                cx,
            );
        }
        let (title, hint, retry) = match problems.first().map(|(_, problem)| *problem) {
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
        let Some(figure) = self.metric.figure() else {
            return div().into_any_element();
        };
        let faded = self.reads.showing_other(&self.asked);
        let fade = |element: Div| element.when(faded, |this| this.opacity(FADED));
        let shown_input = self
            .reads
            .shown()
            .map(|answer| answer.input.clone())
            .unwrap_or_else(|| self.asked.clone());
        let hourly = period::is_hourly(&shown_input);
        let muted = |line: String| {
            div()
                .flex_none()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(line)
        };

        // The total, what it counts and, for the cost, what it leaves out.
        let unpriced = (figure == Figure::Cost && overview.costs.unpriced_share > 0.0).then(|| {
            let note: SharedString =
                (text.unpriced_note)(&format::percent(overview.costs.unpriced_share)).into();
            div()
                .id("usage-unpriced")
                .flex_none()
                .child(
                    Icon::new(IconName::Info)
                        .size_3()
                        .text_color(theme.muted_foreground),
                )
                .tooltip(move |window, cx| Tooltip::new(note.clone()).build(window, cx))
        });
        let side = v_flex()
            .w(px(SIDE_WIDTH))
            .flex_none()
            .gap_5()
            .child(
                v_flex()
                    .gap_1()
                    .child(fade(
                        div()
                            .text_size(px(36.))
                            .line_height(px(40.))
                            .font_semibold()
                            .text_color(theme.foreground)
                            .child(written(overview.total_in(figure), figure)),
                    ))
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(fade(muted((text.sessions)(&format::count(
                                overview.sessions,
                            )))))
                            .when(figure == Figure::Cost, |this| {
                                this.child(muted(text.api_estimate.to_owned()))
                            })
                            .children(unpriced),
                    ),
            )
            .children(overview.ranked_providers(figure).into_iter().map(|row| {
                let shown = providers::presentation(&row.provider);
                // Its share in the figure shown, then the other one.
                let (share, other) = match figure {
                    Figure::Cost => (
                        (text.share_of_cost)(&format::percent(row.cost_share)),
                        (text.token_count)(&format::tokens(row.tokens)),
                    ),
                    Figure::Tokens => (
                        (text.share_of_tokens)(&format::percent(row.token_share)),
                        format::usd(row.cost),
                    ),
                };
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
                                    .child(fade(
                                        div()
                                            .flex_none()
                                            .text_size(px(11.))
                                            .text_color(theme.muted_foreground)
                                            .child((text.sessions)(&format::count(row.sessions))),
                                    )),
                            )
                            .child(fade(
                                div()
                                    .flex_none()
                                    .text_sm()
                                    .font_medium()
                                    .text_color(theme.foreground)
                                    .child(written(row.value(figure), figure)),
                            )),
                    )
                    .child(fade(
                        h_flex().gap_2().child(muted(share)).child(muted(other)),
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
                    .map(|period| {
                        period
                            .values(figure)
                            .get(index)
                            .copied()
                            .unwrap_or_default()
                    })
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
                figure,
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
        let chart_heading = match (figure, hourly) {
            (Figure::Cost, false) => text.daily_cost,
            (Figure::Cost, true) => text.hourly_cost,
            (Figure::Tokens, false) => text.daily_tokens,
            (Figure::Tokens, true) => text.hourly_tokens,
        };
        let chart = v_flex()
            .flex_1()
            .min_w_0()
            .gap_3()
            .child(heading(chart_heading, &theme))
            .child(chart);

        // The totals, in both metrics.
        let totals = v_flex().gap_2().child(heading(text.totals, &theme)).child(
            h_flex().py_1().gap_6().children(
                [
                    (text.processed_tokens, format::tokens(overview.total)),
                    (
                        text.cached_input,
                        format::tokens(overview.tokens.cached_input_tokens),
                    ),
                    (
                        text.uncached_input,
                        format::tokens(overview.tokens.uncached_input_tokens),
                    ),
                    (text.output, format::tokens(overview.tokens.output_tokens)),
                    (
                        text.cache_savings,
                        format::usd(overview.costs.cache_savings),
                    ),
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
                        .child(fade(
                            div()
                                .text_base()
                                .font_medium()
                                .text_color(theme.foreground)
                                .child(value),
                        ))
                }),
            ),
        );

        // The tokens by type, or the cost by type and by speed.
        let usd = move |value: f64| format::usd(value);
        let tokens_written = |value: f64| format::tokens(value.max(0.0).round() as u64);
        let (left, right) = match figure {
            Figure::Tokens => {
                let tokens = &overview.tokens;
                let left = share_bar(
                    text.tokens_by_type,
                    vec![
                        (
                            text.input,
                            tokens.uncached_input_tokens as f64,
                            ink(&theme, 0.60),
                        ),
                        (
                            text.cache_read,
                            tokens.cached_input_tokens as f64,
                            ink(&theme, 0.30),
                        ),
                        (
                            text.cache_write,
                            tokens.cache_creation_tokens as f64,
                            ink(&theme, 0.72),
                        ),
                        (text.output, tokens.output_tokens as f64, ink(&theme, 1.0)),
                    ],
                    &tokens_written,
                    None,
                    faded,
                    &theme,
                );
                (left, None)
            }
            Figure::Cost => {
                let cost = overview.costs.by_type;
                let left = share_bar(
                    text.cost_by_type,
                    vec![
                        (text.input, cost.input, ink(&theme, 0.60)),
                        (text.cache_read, cost.cache_read, ink(&theme, 0.30)),
                        (text.cache_write, cost.cache_write, ink(&theme, 0.72)),
                        (text.output, cost.output, ink(&theme, 1.0)),
                        (text.other, cost.other, ink(&theme, 0.44)),
                    ],
                    &usd,
                    None,
                    faded,
                    &theme,
                );
                let speed = overview.costs.by_speed;
                let right = speed.any_faster().then(|| {
                    let premium = h_flex()
                        .gap_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(text.premium)
                        .child(
                            div()
                                .text_color(theme.foreground)
                                .child(format::usd(speed.premium)),
                        )
                        .into_any_element();
                    share_bar(
                        text.cost_by_speed,
                        vec![
                            (text.standard, speed.standard, ink(&theme, 0.34)),
                            (text.fast, speed.fast, ink(&theme, 0.66)),
                            (text.ultrafast, speed.ultrafast, ink(&theme, 1.0)),
                        ],
                        &usd,
                        Some(premium),
                        faded,
                        &theme,
                    )
                });
                (left, right)
            }
        };

        v_flex()
            .gap_6()
            .child(h_flex().items_start().gap_6().child(side).child(chart))
            .child(totals)
            .child(
                h_flex()
                    .items_start()
                    .gap_12()
                    .child(div().flex_1().min_w_0().children(left))
                    .child(div().flex_1().min_w_0().children(right.flatten())),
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
        let figure = self.metric.figure().unwrap_or(Figure::Tokens);
        let time_label = if hourly { text.hour } else { text.day };
        let toggle = segmented(
            "usage-breakdown",
            [
                (Breakdown::Model, text.model),
                (Breakdown::Time, time_label),
            ],
            self.breakdown,
            |page, breakdown, cx| {
                if page.breakdown != breakdown {
                    page.breakdown = breakdown;
                    cx.notify();
                }
            },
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
                let peak = overview.model_peak(figure);
                v_flex()
                    .text_sm()
                    .child(
                        h_flex()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(div().w(px(36.)).pl_2().child(head("#", false)))
                            .child(div().flex_1().child(head(text.model, false)))
                            .child(div().w(px(104.)).child(head(text.cost, true)))
                            .child(div().w(px(96.)).child(head(text.share, true)))
                            .child(div().w(px(96.)).pr_2().child(head(text.tokens, true))),
                    )
                    .children(overview.ranked_models(figure).into_iter().enumerate().map(
                        |(index, model)| {
                            let shown = providers::presentation(&model.provider);
                            let value = model.value(figure);
                            // A model with nothing in the figure has no bar.
                            let bar = (value > 0.0 && peak > 0.0).then(|| {
                                div()
                                    .h(px(2.))
                                    .w_full()
                                    .max_w(px(192.))
                                    .when(faded, |this| this.opacity(FADED))
                                    .child(
                                        div()
                                            .h_full()
                                            .min_w(px(8.))
                                            .w(relative((value / peak) as f32))
                                            .rounded_full()
                                            .bg(tint(shown.tint, &theme)),
                                    )
                            });
                            let unknown = model.cost_unknown();
                            let cost = if unknown {
                                text.unpriced.to_owned()
                            } else {
                                format::usd(model.cost)
                            };
                            let share = model.share(figure).map(format::percent);
                            let tokens = format::tokens(model.tokens);
                            let description = [
                                Some(format!("{} {cost}", text.cost)),
                                share
                                    .as_ref()
                                    .map(|share| format!("{} {share}", text.share)),
                                Some(format!("{} {tokens}", text.tokens)),
                            ]
                            .into_iter()
                            .flatten()
                            .collect::<Vec<_>>()
                            .join(", ");
                            let provider = model.provider.clone();
                            let name = model.model.clone();
                            h_flex()
                                .id(SharedString::from(format!(
                                    "usage-model-{}:{}{}",
                                    model.provider.len(),
                                    model.provider,
                                    model.model
                                )))
                                .role(Role::Button)
                                .debug_selector(|| format!("usage-model-row-{index}"))
                                .aria_label(format!(
                                    "{} {}",
                                    providers::label(&model.provider),
                                    model.model,
                                ))
                                .aria_description(description)
                                .tab_index(0)
                                .cursor_pointer()
                                .py_2p5()
                                .items_start()
                                .border_b_1()
                                .border_color(theme.border.opacity(0.5))
                                .hover(|this| this.bg(theme.muted.opacity(0.5)))
                                .focus_visible(|this| this.bg(theme.muted))
                                .on_click(cx.listener(move |page, _, window, cx| {
                                    let (Some(answer), Some(overview), Some(figure)) =
                                        (page.reads.shown(), &page.overview, page.metric.figure())
                                    else {
                                        return;
                                    };
                                    if let Some(row) = overview
                                        .models
                                        .iter()
                                        .find(|row| row.provider == provider && row.model == name)
                                    {
                                        model_dialog::open(
                                            answer,
                                            row,
                                            figure,
                                            &page.zone,
                                            cx.weak_entity(),
                                            window,
                                            cx,
                                        );
                                    }
                                }))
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
                                        .children(bar),
                                )
                                .child(div().w(px(104.)).child(cell(cost, !unknown)))
                                .child(
                                    div()
                                        .w(px(96.))
                                        .child(cell(share.unwrap_or_default(), false)),
                                )
                                .child(div().w(px(96.)).pr_2().child(cell(tokens, false)))
                        },
                    ))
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
                // Each agent's cost, the day's cost and its tokens, as
                // upstream's day table.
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
                            .child(column(text.total.to_owned(), true))
                            .child(column(text.tokens.to_owned(), true).pr_2()),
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
                            .children(row.cost_by_provider.iter().map(|value| {
                                div()
                                    .flex_1()
                                    .min_w(px(88.))
                                    .pl_4()
                                    .child(cell(format::usd(*value), false))
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(88.))
                                    .pl_4()
                                    .child(cell(format::usd(row.cost), true)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(88.))
                                    .pl_4()
                                    .pr_2()
                                    .child(cell(format::tokens(row.total), false)),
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
        // They are about the usage read, which the limits do not show.
        if self.metric == Metric::Limits {
            return Vec::new();
        }
        let text = t(cx);
        let theme = cx.theme().clone();
        let mut notices = Vec::new();
        let has_tokens = self.overview.as_ref().is_some_and(|o| !o.is_empty());
        let body = self.reads.body(has_tokens);
        if matches!(body, Body::Overview | Body::Empty) {
            // With one server picked, its line reads as before; with more,
            // each names its server, kept or left out of the totals.
            let alone = self.reads.selected().nth(1).is_none();
            for (server, problem) in self.reads.problems() {
                let reason = reason(problem, cx);
                let line = if let (false, Problem::Incompatible { version }) = (alone, problem) {
                    let behind = if *version > CONTRACT_VERSION {
                        tern_usage::merge::Behind::Client
                    } else {
                        tern_usage::merge::Behind::Server
                    };
                    (text.server_mismatch)(&server.label, behind, *version)
                } else if alone {
                    (text.showing_last)(&reason)
                } else if self.reads.kept(&server.key) {
                    (text.server_showing_last)(&server.label, &reason)
                } else {
                    (text.server_left_out)(&server.label, &reason)
                };
                notices.push(notice(line, theme.warning, None, &theme));
            }
        }
        let several = self.reads.selected().nth(1).is_some();
        for (index, (server, request)) in self
            .reads
            .access_requests()
            .into_iter()
            .filter(|(_, request)| self.picker.shows(&request.provider))
            .enumerate()
        {
            let name = providers::label(&request.provider).to_owned();
            let line = (text.needs_access)(&name);
            let line = match self.reads.listed().iter().find(|s| s.key == server) {
                Some(listed) if several => (text.server_error)(&listed.label, &line),
                _ => line,
            };
            let allow = Button::new(SharedString::from(format!(
                "usage-allow-{index}-{}",
                request.instance_id
            )))
            .primary()
            .xsmall()
            .label(text.allow)
            .on_click(move |_, window, cx| {
                host::allow_access(server.clone(), request.clone(), window, cx)
            })
            .into_any_element();
            notices.push(notice(line, theme.info, Some(allow), &theme));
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let header = self.render_header(window.viewport_size().width, cx);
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
            .on_action(cx.listener(|page, _: &ShowCost, _, cx| page.set_metric(Metric::Cost, cx)))
            .on_action(
                cx.listener(|page, _: &ShowTokens, _, cx| page.set_metric(Metric::Tokens, cx)),
            )
            .on_action(
                cx.listener(|page, _: &ShowLimits, _, cx| page.set_metric(Metric::Limits, cx)),
            )
            .size_full()
            .min_w_0()
            // The overlay's rounded panel draws the fill; a fill here would
            // show square past its corners.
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

/// Why a server could not answer, in a line.
pub(crate) fn reason(problem: &Problem, cx: &App) -> String {
    let text = t(cx);
    match problem {
        Problem::Unsupported => text.unsupported.to_owned(),
        Problem::Incompatible { .. } => text.incompatible.to_owned(),
        Problem::Offline => text.offline.to_owned(),
        Problem::Failed(detail) => detail.clone(),
    }
}

/// The page over the dimmed window in a rounded panel at most 1280 by 960.
/// A press on the dimmed window closes it, as Esc and the close button do.
pub fn overlay(page: &Entity<UsagePage>, window: &Window, cx: &App) -> AnyElement {
    let theme = cx.theme();
    div()
        .id("usage-overlay")
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .p(px(panel_inset(window.viewport_size().width.into())))
        .bg(theme.overlay)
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

fn panel_inset(window_width: f32) -> f32 {
    if window_width >= 1024. { 40. } else { 24. }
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
/// bar, then a legend with each part's figure as `written` writes it, and
/// `aside` across from the label. With nothing to share it draws nothing.
fn share_bar(
    label: &'static str,
    parts: Vec<(&'static str, f64, Hsla)>,
    written: &dyn Fn(f64) -> String,
    aside: Option<AnyElement>,
    faded: bool,
    theme: &Theme,
) -> Option<AnyElement> {
    let parts: Vec<_> = parts
        .into_iter()
        .filter(|(_, value, _)| *value > 0.0)
        .collect();
    let total: f64 = parts.iter().map(|(_, value, _)| value).sum();
    if total <= 0.0 {
        return None;
    }
    let last = parts.len().saturating_sub(1);
    Some(
        v_flex()
            .min_w_0()
            .gap_2p5()
            .child(
                h_flex()
                    .justify_between()
                    .items_baseline()
                    .gap_3()
                    .child(heading(label, theme))
                    .children(aside),
            )
            .child(
                h_flex()
                    .h_2()
                    .gap_0p5()
                    .when(faded, |this| this.opacity(FADED))
                    .children(parts.iter().enumerate().map(|(index, (_, value, color))| {
                        // Each part's share of the bar, as upstream's
                        // `flex: value 1 0`.
                        let share = (*value / total) as f32;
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
                                    .child(written(*value)),
                            )
                    })),
            )
            .into_any_element(),
    )
}

/// A note over the overview in `tone`, with an action at its end.
/// A line over the overview in a tinted box as wide as its text, up to the
/// content's width, where a long line wraps.
fn notice(line: String, tone: Hsla, action: Option<AnyElement>, theme: &Theme) -> AnyElement {
    h_flex()
        .self_start()
        .max_w_full()
        .gap_3()
        .px_3()
        .py_2()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(tone.opacity(0.3))
        .bg(tone.opacity(0.08))
        .text_xs()
        .text_color(theme.foreground)
        .child(div().min_w_0().child(line))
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

/// A figure as `figure` writes it: dollars to the cent, or tokens short.
fn written(value: f64, figure: Figure) -> String {
    match figure {
        Figure::Cost => format::usd(value),
        Figure::Tokens => format::tokens(value.max(0.0).round() as u64),
    }
}

/// A segmented control, as upstream's `ToggleGroup variant="segmented"`:
/// the options in a tinted track, the chosen one raised. Picking one calls
/// `pick` with it.
fn segmented<T: Copy + PartialEq + std::fmt::Debug + 'static, const N: usize>(
    id: &'static str,
    options: [(T, &'static str); N],
    current: T,
    pick: fn(&mut UsagePage, T, &mut Context<UsagePage>),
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
                .id(SharedString::from(format!("{id}-{value:?}")))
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
                .on_click(cx.listener(move |page, _, _, cx| pick(page, value, cx)))
                .child(label)
        }))
        .into_any_element()
}

mod model_dialog;
