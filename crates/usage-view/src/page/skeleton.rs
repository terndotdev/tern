use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::*;
use tern_ui::look::{self, SkeletonShape::*};

use super::{SIDE_WIDTH, chart, heading, t};

pub(super) fn overview(cx: &App) -> Stateful<Div> {
    let text = t(cx);
    let theme = cx.theme();
    let side = v_flex()
        .w(px(SIDE_WIDTH))
        .flex_none()
        .gap_5()
        .child(
            v_flex()
                .gap_1()
                .child(look::skeleton(Line, cx).w(rems(9.)).h_10())
                .child(look::skeleton(Line, cx).w_32().h_4()),
        )
        .children((0..3).map(|_| {
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .h_5()
                        .gap_2()
                        .child(look::skeleton(Pill, cx).size_2())
                        .child(look::skeleton(Pill, cx).size_4())
                        .child(look::skeleton(Line, cx).w_20().h_3p5())
                        .child(look::skeleton(Line, cx).ml_auto().w(rems(3.5)).h_3p5()),
                )
                .child(look::skeleton(Line, cx).w(rems(9.)).h_4())
        }));
    let chart = v_flex()
        .flex_1()
        .min_w_0()
        .gap_3()
        .child(look::skeleton(Line, cx).w_24().h_5())
        .child(
            v_flex()
                .pl_16()
                .gap_1()
                .child(look::skeleton(Line, cx).h(px(chart::PLOT_HEIGHT)))
                .child(look::skeleton(Line, cx).h_4()),
        );
    let totals = v_flex().gap_2().child(heading(text.totals, theme)).child(
        h_flex().py_1().gap_6().children(
            [
                text.processed_tokens,
                text.cached_input,
                text.uncached_input,
                text.output,
                text.cache_savings,
            ]
            .map(|label| {
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(label)
                    .child(look::skeleton(Line, cx).w_16().max_w_full().h_6())
            }),
        ),
    );
    let share = v_flex()
        .w(relative(0.5))
        .gap_2p5()
        .child(look::skeleton(Line, cx).w(rems(7.)).h_5())
        .child(look::skeleton(Line, cx).h_2())
        .child(look::skeleton(Line, cx).w(rems(18.)).max_w_full().h_4());
    let breakdown = v_flex()
        .gap_3()
        .child(
            h_flex()
                .justify_between()
                .child(heading(text.breakdown, theme))
                .child(look::skeleton(Card, cx).w(rems(7.)).h_7()),
        )
        .child(look::skeleton(Line, cx).h(rems(11.)));
    v_flex()
        .id("usage-loading")
        .role(Role::ProgressIndicator)
        .aria_label(text.loading)
        .gap_6()
        .child(h_flex().items_start().gap_6().child(side).child(chart))
        .child(totals)
        .child(share)
        .child(breakdown)
}
