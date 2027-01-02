//! Usage for the model row that opened this dialog, over the window it showed.

use tern_usage::model::Details;
use tern_usage::summary::ModelRow;

use super::*;
use crate::content::Drawn;
use crate::prices::Opens;

const WIDTH: f32 = 768.;
const WIDE_LAYOUT: f32 = 640.;

pub(super) fn open(
    answer: &Answer,
    row: &ModelRow,
    requested: Figure,
    zone: &TimeZone,
    prices: Opens,
    window: &mut Window,
    cx: &mut App,
) {
    let details = Details::new(&answer.summary, &answer.input, row);
    let provider = providers::label(&row.provider).to_owned();
    let driver = providers::presentation(&row.provider).driver;
    let figure = details.figure(requested);
    let hourly = period::is_hourly(&answer.input);
    let drawn = prices.content.read(cx).drawn();
    let content = cx.new(|_| Content {
        drawn,
        details,
        figure,
        hourly,
        zone: zone.clone(),
        hover: None,
        plot: Rc::default(),
    });
    let row = row.clone();
    window.open_dialog(cx, move |dialog, _, cx| {
        let text = t(cx);
        let theme = cx.theme();
        let share = row
            .share(Figure::Cost)
            .map(|share| (text.share_of_cost)(&format::percent(share)));
        let title = v_flex()
            .w_full()
            .pr_8()
            .gap_1()
            .child(
                h_flex()
                    .min_w_0()
                    .gap_2()
                    .child(drawn.mark(driver, 20., cx))
                    .child(div().min_w_0().truncate().child(row.model.clone())),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_x_3()
                    .text_xs()
                    .font_normal()
                    .text_color(theme.muted_foreground)
                    .child(provider.clone())
                    .children(share),
            );
        let unpriced = row.unpriced_tokens > 0.0;
        let dialog = tern_ui::surfaces::dialog(dialog, title, content.clone(), cx);
        let dialog =
            tern_ui::surfaces::dialog_padding(dialog, rems(1.5), unpriced, cx).w(px(WIDTH));
        if unpriced {
            let model = row.model.clone();
            dialog.footer(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap_2()
                    .child(div().text_xs().text_color(theme.muted_foreground).child(
                        (text.unpriced_tokens)(&written(row.unpriced_tokens, Figure::Tokens)),
                    ))
                    .child(
                        Button::new("usage-model-set-price")
                            .primary()
                            .small()
                            .label(crate::prices::set_price_label(cx))
                            .on_click({
                                let prices = prices.clone();
                                move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let model = Some(model.clone());
                                    crate::prices::open(prices.clone(), model, window, cx);
                                }
                            }),
                    ),
            )
        } else {
            dialog
        }
    });
}

struct Content {
    drawn: Drawn,
    details: Details,
    figure: Figure,
    hourly: bool,
    zone: TimeZone,
    hover: Option<Hover>,
    plot: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl Content {
    fn trend(&self, cx: &mut Context<Self>) -> AnyElement {
        let figure = self.figure;
        let text = t(cx);
        let theme = cx.theme().clone();
        let locale = tern_ui::text::locale(cx);
        let provider = providers::presentation(&self.details.row.provider);
        let overview = &self.details.usage;
        let title = match (figure, self.hourly) {
            (Figure::Cost, false) => text.daily_cost,
            (Figure::Cost, true) => text.hourly_cost,
            (Figure::Tokens, false) => text.daily_tokens,
            (Figure::Tokens, true) => text.hourly_tokens,
        };
        let page = cx.weak_entity();
        let chart = chart::render(
            chart::Chart {
                overview,
                figure,
                series: vec![chart::Series {
                    color: tint(provider.tint, &theme),
                    values: overview
                        .periods
                        .iter()
                        .map(|row| row.total_in(figure))
                        .collect(),
                }],
                labels: overview
                    .periods
                    .iter()
                    .map(|row| format::slot(row.slot, &self.zone, locale))
                    .collect(),
                faded: false,
                hover: self.hover,
                bounds: self.plot.clone(),
                on_hover: Rc::new(move |hover, _, cx| {
                    let _ = page.update(cx, |content, cx| {
                        if content.hover != hover {
                            content.hover = hover;
                            cx.notify();
                        }
                    });
                }),
                total_label: text.total,
                drawn: self.drawn,
            },
            cx,
        );
        v_flex()
            .gap_2()
            .child(heading(title, &theme))
            .child(chart)
            .into_any_element()
    }

    fn breakdown(&self, wide: bool, cx: &App) -> AnyElement {
        let usage = &self.details.usage;
        let text = t(cx);
        let theme = cx.theme();
        let bar = |label, parts, figure, aside| {
            share_bar(
                label,
                parts,
                &|value| written(value, figure),
                aside,
                false,
                theme,
            )
        };
        let tokens = usage.tokens;
        let tokens = bar(
            text.tokens_by_type,
            vec![
                (
                    text.input,
                    tokens.uncached_input_tokens as f64,
                    ink(theme, 0.60),
                ),
                (
                    text.cache_read,
                    tokens.cached_input_tokens as f64,
                    ink(theme, 0.30),
                ),
                (
                    text.cache_write,
                    tokens.cache_creation_tokens as f64,
                    ink(theme, 0.72),
                ),
                (text.output, tokens.output_tokens as f64, ink(theme, 1.0)),
            ],
            Figure::Tokens,
            None,
        );
        let cost = usage.costs.by_type;
        let by_type = if self.details.row.cost_unknown() {
            None
        } else {
            bar(
                text.cost_by_type,
                vec![
                    (text.input, cost.input, ink(theme, 0.60)),
                    (text.cache_read, cost.cache_read, ink(theme, 0.30)),
                    (text.cache_write, cost.cache_write, ink(theme, 0.72)),
                    (text.output, cost.output, ink(theme, 1.0)),
                    (text.other, cost.other, ink(theme, 0.44)),
                ],
                Figure::Cost,
                None,
            )
        };
        let speed = usage.costs.by_speed;
        let by_speed = if speed.any_faster() && !self.details.row.cost_unknown() {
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
            bar(
                text.cost_by_speed,
                vec![
                    (text.standard, speed.standard, ink(theme, 0.34)),
                    (text.fast, speed.fast, ink(theme, 0.66)),
                    (text.ultrafast, speed.ultrafast, ink(theme, 1.0)),
                ],
                Figure::Cost,
                Some(premium),
            )
        } else {
            None
        };
        let two_columns = wide && by_type.is_some() && tokens.is_some();
        v_flex()
            .gap_6()
            .child(
                v_flex()
                    .when(two_columns, |this| this.flex_row().items_start())
                    .gap_6()
                    .children(by_type.into_iter().chain(tokens).map(|bar| {
                        div()
                            .min_w_0()
                            .when(two_columns, |this| this.flex_1())
                            .child(bar)
                    })),
            )
            .children(by_speed.map(|bar| {
                h_flex()
                    .gap_6()
                    .child(div().flex_1().min_w_0().child(bar))
                    .when(two_columns, |this| this.child(div().flex_1().min_w_0()))
            }))
            .into_any_element()
    }
}

impl Render for Content {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let text = t(cx);
        let theme = cx.theme().clone();
        let row = &self.details.row;
        let cost = if row.cost_unknown() {
            text.unpriced.to_owned()
        } else {
            format::usd(row.cost)
        };
        let stats = [
            Some((text.cost, cost)),
            Some((text.tokens, format::tokens(row.tokens))),
            self.details
                .cost_per_million()
                .map(|cost| (text.cost_per_million, format::usd(cost))),
            self.details
                .cache_hit_rate()
                .map(|rate| (text.cache_hit, format::percent(rate))),
        ];
        let wide = window.viewport_size().width >= px(WIDE_LAYOUT);
        v_flex()
            .w_full()
            .gap_6()
            .py_3()
            .child(h_flex().flex_wrap().items_start().gap_y_3().children(
                stats.into_iter().flatten().map(|(label, value)| {
                    v_flex()
                        .w(relative(if wide { 0.25 } else { 0.5 }))
                        .min_w_0()
                        .gap_0p5()
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(label),
                        )
                        .child(div().text_xl().font_semibold().child(value))
                }),
            ))
            .child(self.trend(cx))
            .child(self.breakdown(wide, cx))
    }
}

#[cfg(test)]
mod tests;
