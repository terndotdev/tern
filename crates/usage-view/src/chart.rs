//! The daily (or hourly) chart, as upstream's `UsageProviderChart`: a scale
//! of round ticks on the left, gridlines, each provider's area at 12% and
//! its 2px line, the first, middle and last day under it, and under the
//! pointer a line with the day's cost or tokens by provider.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::*;
use gpui_kit::*;
use tern_l10n::Locale;
use tern_usage::chart::{self, Scale};
use tern_usage::format;
use tern_usage::metric::Metric;
use tern_usage::summary::Overview;

/// The plot's height, as upstream's `h-56`.
const PLOT_HEIGHT: f32 = 224.;
/// Room over the top gridline, as upstream's `PLOT_TOP` of 260.
const PLOT_TOP: f32 = 224. * 8. / 260.;
/// The scale's column, as upstream's `w-14`.
const SCALE_WIDTH: f32 = 56.;
const GAP: f32 = 8.;

/// Where the pointer rests on the plot: the day's index and the point in
/// the plot's own coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Hover {
    pub index: usize,
    pub at: Point<Pixels>,
}

/// What the chart calls as the pointer moves over the plot or leaves it.
pub(crate) type OnHover = Rc<dyn Fn(Option<Hover>, &mut Window, &mut App)>;

/// One provider's series: its color and each day's figure.
pub(crate) struct Series {
    pub color: Hsla,
    pub values: Vec<f64>,
}

/// What the chart draws, built by the page from its overview.
pub(crate) struct Chart<'a> {
    pub overview: &'a Overview,
    pub metric: Metric,
    pub locale: Locale,
    /// One for each of the overview's providers, in its order.
    pub series: Vec<Series>,
    /// Each day's or hour's label.
    pub labels: Vec<String>,
    pub faded: bool,
    pub hover: Option<Hover>,
    /// Where the plot was last painted, which the pointer is measured from.
    pub bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub on_hover: OnHover,
    pub total_label: &'static str,
}

fn y_of(value: f64, max: f64, height: f32) -> f32 {
    if max <= 0.0 {
        return height;
    }
    height - (value / max) as f32 * (height - PLOT_TOP)
}

/// `value` as the chart's metric writes it.
fn written(value: f64, metric: Metric, locale: Locale) -> String {
    match metric {
        Metric::Cost => format::usd(value, locale),
        Metric::Tokens => format::tokens(value.max(0.0).round() as u64),
    }
}

pub(crate) fn render(chart: Chart<'_>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let scale = chart::overview_scale(chart.overview, chart.metric);
    let count = chart.labels.len();
    let muted = theme.muted_foreground;
    let label = |text: String| {
        div()
            .text_size(px(10.))
            .text_color(muted)
            .whitespace_nowrap()
            .child(text)
    };

    let ticks = div()
        .relative()
        .flex_none()
        .w(px(SCALE_WIDTH))
        .h(px(PLOT_HEIGHT))
        .children(scale.ticks.iter().map(|&tick| {
            let y = y_of(tick, scale.max, PLOT_HEIGHT);
            let text = written(tick, chart.metric, chart.locale);
            div()
                .absolute()
                .right_0()
                .top(px(y - 6.))
                .h(px(12.))
                .flex()
                .items_center()
                .child(label(text))
        }));

    let axis = h_flex()
        .pl(px(SCALE_WIDTH + GAP))
        .justify_between()
        .children(
            [0, count / 2, count.saturating_sub(1)]
                .into_iter()
                .filter(|_| count > 0)
                .map(|index| label(chart.labels[index].clone())),
        );

    v_flex()
        .gap_1()
        .child(
            h_flex()
                .gap(px(GAP))
                .items_start()
                .child(ticks)
                .child(plot(chart, scale, cx)),
        )
        .child(axis)
        .into_any_element()
}

fn plot(chart: Chart<'_>, scale: Scale, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let grid = theme.border;
    let hover_line = theme.muted_foreground;
    let count = chart.labels.len();
    let series: Vec<(Hsla, Vec<f64>, f64)> = {
        let mut series: Vec<(Hsla, Vec<f64>, f64)> = chart
            .series
            .iter()
            .map(|s| (s.color, s.values.clone(), s.values.iter().sum()))
            .collect();
        // The largest first, so the smaller ones are drawn over it.
        series.sort_by(|a, b| b.2.total_cmp(&a.2));
        series
    };
    let hover_index = chart.hover.map(|hover| hover.index);
    let faded = chart.faded;
    let bounds_cell = chart.bounds.clone();
    let painted = chart.bounds.clone();
    let max = scale.max;
    let ticks = scale.ticks.clone();

    let canvas = canvas(
        move |bounds, _, _| {
            painted.set(Some(bounds));
        },
        move |bounds, (), window, _| {
            let origin = bounds.origin;
            let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
            let step = if count < 2 {
                0.0
            } else {
                width / (count - 1) as f32
            };
            let at = |x: f32, y: f32| point(origin.x + px(x), origin.y + px(y));
            for tick in &ticks {
                let y = y_of(*tick, max, height);
                let mut line = PathBuilder::stroke(px(1.));
                line.move_to(at(0.0, y));
                line.line_to(at(width, y));
                if let Ok(path) = line.build() {
                    window.paint_path(path, grid);
                }
            }
            let fade = if faded { 0.4 } else { 1.0 };
            for (color, values, _) in &series {
                let points: Vec<(f32, f32)> = values
                    .iter()
                    .enumerate()
                    .map(|(index, value)| (index as f32 * step, y_of(*value, max, height)))
                    .collect();
                let segments = chart::curve(&points);
                let Some(first) = segments.first() else {
                    continue;
                };
                let mut area = PathBuilder::fill();
                let mut line = PathBuilder::stroke(px(2.));
                area.move_to(at(first.from.0, first.from.1));
                line.move_to(at(first.from.0, first.from.1));
                for segment in &segments {
                    let to = at(segment.to.0, segment.to.1);
                    let c1 = at(segment.control1.0, segment.control1.1);
                    let c2 = at(segment.control2.0, segment.control2.1);
                    area.cubic_bezier_to(to, c1, c2);
                    line.cubic_bezier_to(to, c1, c2);
                }
                area.line_to(at(width, height));
                area.line_to(at(0.0, height));
                area.close();
                if let Ok(path) = area.build() {
                    window.paint_path(path, color.opacity(0.12 * fade));
                }
                if let Ok(path) = line.build() {
                    window.paint_path(path, color.opacity(fade));
                }
            }
            if let Some(index) = hover_index {
                let x = index as f32 * step;
                let mut line = PathBuilder::stroke(px(1.));
                line.move_to(at(x, PLOT_TOP));
                line.line_to(at(x, height));
                if let Ok(path) = line.build() {
                    window.paint_path(path, hover_line);
                }
            }
        },
    )
    .size_full();

    let on_hover = chart.on_hover.clone();
    let leave = chart.on_hover.clone();
    let tooltip = chart.hover.and_then(|hover| tooltip(&chart, hover, cx));
    div()
        .id("usage-chart-plot")
        .relative()
        .flex_1()
        .min_w_0()
        .h(px(PLOT_HEIGHT))
        .child(canvas)
        .on_mouse_move(move |event: &MouseMoveEvent, window, cx| {
            let Some(bounds) = bounds_cell.get() else {
                return;
            };
            if count == 0 || !bounds.contains(&event.position) {
                return;
            }
            let local = event.position - bounds.origin;
            let width = f32::from(bounds.size.width).max(1.0);
            let fraction = (f32::from(local.x) / width).clamp(0.0, 1.0);
            let index = (fraction * (count - 1) as f32).round() as usize;
            on_hover(
                Some(Hover {
                    index: index.min(count - 1),
                    at: local,
                }),
                window,
                cx,
            );
        })
        .on_hover(move |hovered, window, cx| {
            if !hovered {
                leave(None, window, cx);
            }
        })
        .children(tooltip)
        .into_any_element()
}

/// The day's figures by provider and their total, beside the pointer and
/// flipped to stay inside the plot.
fn tooltip(chart: &Chart<'_>, hover: Hover, cx: &App) -> Option<AnyElement> {
    let theme = cx.theme();
    let row = chart.overview.periods.get(hover.index)?;
    let bounds = chart.bounds.get()?;
    const WIDTH: f32 = 168.;
    let height = 44. + 18. * chart.series.len() as f32;
    let gap = 12.;
    let (plot_width, plot_height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let (x, y) = (f32::from(hover.at.x), f32::from(hover.at.y));
    let left = if x + gap + WIDTH <= plot_width {
        x + gap
    } else {
        x - gap - WIDTH
    };
    let top = if y + gap + height <= plot_height {
        y + gap
    } else {
        y - gap - height
    };
    let (metric, locale) = (chart.metric, chart.locale);
    let figure = |value: f64| {
        div()
            .text_color(theme.foreground)
            .child(written(value, metric, locale))
    };
    Some(
        v_flex()
            .absolute()
            .left(px(left.max(0.)))
            .top(px(top.clamp(0., (plot_height - height).max(0.))))
            .w(px(WIDTH))
            .px_2p5()
            .py_2()
            .gap_0p5()
            .rounded(px(12.))
            .border_1()
            .border_color(theme.border.opacity(0.5))
            .bg(theme.popover)
            .shadow_lg()
            .text_xs()
            .child(
                div()
                    .mb_0p5()
                    .text_color(theme.muted_foreground)
                    .child(chart.labels.get(hover.index).cloned().unwrap_or_default()),
            )
            .children(chart.overview.providers.iter().zip(row.values(metric)).map(
                |(provider, value)| {
                    let shown = tern_usage::providers::presentation(&provider.provider);
                    h_flex()
                        .justify_between()
                        .gap_3()
                        .child(
                            h_flex()
                                .gap_1p5()
                                .text_color(theme.muted_foreground)
                                .child(crate::host::mark(shown.driver, 12., cx))
                                .child(tern_usage::providers::label(&provider.provider).to_owned()),
                        )
                        .child(figure(value))
                },
            ))
            .child(
                h_flex()
                    .mt_0p5()
                    .pt_0p5()
                    .justify_between()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_color(theme.muted_foreground)
                            .child(chart.total_label),
                    )
                    .child(figure(row.total_in(metric))),
            )
            .into_any_element(),
    )
}
