//! The question the provider waits on, as a banner attached above the
//! composer. It draws a [`ShownQuestion`] and sends what the user does about
//! it, by the question that was drawn.

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_conversation::questions::{self, ActiveQuestion, QuestionKey, ShownQuestion};
use tern_l10n::Locale;
use tern_ui::Sends;
use tern_ui::look::{self, Lucide};

use crate::text::{t, text};

/// How far the question banner reaches under the composer card.
const BANNER_TUCK: f32 = 17.;

/// How far in from the composer card's sides the question banner sits,
/// upstream's `--chat-composer-drawer-inset`.
const BANNER_INSET: f32 = 22.;

/// What the user does in the banner.
pub enum QuestionAsk {
    /// They fold it, or open it when it is folded.
    Fold(QuestionKey),
    /// They pick `value` for the question, by its option or its digit.
    Pick {
        question: QuestionKey,
        value: String,
    },
}

/// What the composer's button says while `active` waits: that it moves on to
/// the next question, sends the answers after the last, or is sending them
/// when `responding`.
pub fn next_label(active: &ActiveQuestion, responding: bool, cx: &App) -> &'static str {
    let t = t(cx);
    let last = active.index + 1 == active.count;
    if responding {
        t.submitting
    } else if !last {
        t.next_question
    } else if active.index > 0 {
        t.submit_answers
    } else {
        t.submit_answer
    }
}

/// The composer's placeholder while `active` waits for its answer there.
pub fn placeholder(active: &ActiveQuestion, locale: Locale) -> &'static str {
    let t = text(locale);
    if active.question.allow_custom_answer == Some(false) {
        t.choose_option_above
    } else if active.question.options.is_empty() {
        t.type_your_answer
    } else {
        t.own_answer_placeholder
    }
}

/// The question shown, as a banner attached above the composer: upstream's
/// `ComposerPendingUserInputPanel`. Its header line folds it; under it the
/// question and its options, each with its digit. While it has `focus`, which a
/// click on an option gives it, a digit picks one.
pub fn banner(
    shown: &ShownQuestion,
    focus: &FocusHandle,
    asks: &Sends<QuestionAsk>,
    cx: &App,
) -> AnyElement {
    let ShownQuestion {
        active,
        folded,
        draft,
        responding,
    } = shown;
    let (folded, draft, responding) = (*folded, draft.as_ref(), *responding);
    let theme = cx.theme();
    let t = t(cx);
    let key = active.key();
    let disabled = responding || !active.can_respond;
    let multi = active.question.multi_select == Some(true);
    let row_hover = theme.foreground.opacity(0.05);
    let header = h_flex()
        .id("question-header")
        .debug_selector(|| "question-header".into())
        .w_full()
        .min_w_0()
        .gap_1()
        // The header starts where the question under it starts.
        .pl(px(21.))
        .pr_4()
        .py_1p5()
        .rounded(px(look::RADIUS_XL))
        .text_xs()
        .cursor_pointer()
        .hover(move |style| style.bg(row_hover))
        .child(
            div()
                .min_w_0()
                .when(folded, |this| this.max_w(relative(0.5)).truncate())
                .text_color(theme.muted_foreground)
                .child(active.question.header.clone()),
        )
        .when(folded, |this| {
            this.child(div().text_color(theme.muted_foreground).child("·"))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(theme.muted_foreground)
                        .child(active.question.question.clone()),
                )
        })
        .child(div().flex_1())
        .when(active.count > 1, |this| {
            this.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("{}/{}", active.index + 1, active.count)),
            )
        })
        .child(
            Icon::new(if folded {
                Lucide::ChevronUp
            } else {
                Lucide::ChevronDown
            })
            .size_3p5()
            .text_color(theme.muted_foreground),
        )
        .on_click({
            let asks = asks.clone();
            move |_, _, cx| asks.send(QuestionAsk::Fold(key.clone()), cx)
        });
    let options = active
        .question
        .options
        .iter()
        .enumerate()
        .map(|(index, option)| {
            let value = questions::option_value(option).to_owned();
            let selected = questions::is_selected(&active.question, draft, &value);
            let hover = theme.muted.opacity(0.3);
            let mark = if multi {
                div()
                    .size_4()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(if selected {
                        theme.primary
                    } else {
                        theme.foreground.opacity(0.55)
                    })
                    .when(selected, |this| {
                        this.bg(theme.primary).child(
                            Icon::new(Lucide::Check)
                                .size_3()
                                .text_color(theme.primary_foreground),
                        )
                    })
            } else {
                div()
                    .size_4()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .border_1()
                    .border_color(if selected {
                        theme.primary
                    } else {
                        theme.foreground.opacity(0.55)
                    })
                    .when(selected, |this| {
                        this.bg(theme.primary).child(
                            div()
                                .size(px(6.))
                                .rounded_full()
                                .bg(theme.primary_foreground),
                        )
                    })
            };
            h_flex()
                .id(("question-option", index))
                .debug_selector(move || format!("question-option-{index}"))
                .w_full()
                .items_start()
                .gap(px(10.))
                .py_1p5()
                .pl_1p5()
                .rounded(px(look::RADIUS_MD))
                .text_color(if selected {
                    theme.foreground
                } else {
                    theme.foreground.opacity(0.7)
                })
                .when(disabled, |this| this.opacity(0.5))
                .when(!disabled, |this| {
                    let (asks, focus) = (asks.clone(), focus.clone());
                    let question = active.key();
                    this.cursor_pointer()
                        .when(!selected, |this| this.hover(move |style| style.bg(hover)))
                        .on_click(move |_, window, cx| {
                            focus.focus(window, cx);
                            let (question, value) = (question.clone(), value.clone());
                            asks.send(QuestionAsk::Pick { question, value }, cx);
                        })
                })
                .child(h_flex().flex_none().h_5().items_center().child(mark))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_0p5()
                        .child(div().text_sm().font_medium().child(option.label.clone()))
                        .when(
                            !option.description.trim().is_empty()
                                && option.description.trim() != option.label.trim(),
                            |this| {
                                this.child(
                                    div()
                                        .text_size(px(11.))
                                        .text_color(theme.muted_foreground)
                                        .child(option.description.clone()),
                                )
                            },
                        ),
                )
                .when(index < 9, |this| {
                    this.child(
                        h_flex()
                            .flex_none()
                            .w_6()
                            .h_5()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .min_w_5()
                                    .h_5()
                                    .px_1()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(4.))
                                    .bg(theme.foreground.opacity(0.07))
                                    .text_xs()
                                    .font_medium()
                                    .text_color(theme.muted_foreground)
                                    .child((index + 1).to_string()),
                            ),
                    )
                })
        });
    let body = v_flex()
        .pl(px(22.))
        .pr_4()
        .pb_1()
        .child(
            div()
                .pt_1()
                .text_sm()
                .text_color(theme.foreground.opacity(0.85))
                .child(active.question.question.clone()),
        )
        .child(
            v_flex()
                .ml(px(-6.))
                .mt_1p5()
                .children(options.collect::<Vec<_>>()),
        )
        .when(!active.can_respond, |this| {
            this.child(
                div()
                    .pt_1()
                    .text_xs()
                    .text_color(theme.warning)
                    .child(t.provider_gone),
            )
        });
    let (keys, asks) = (active.clone(), asks.clone());
    v_flex()
        .id("question-banner")
        .track_focus(focus)
        // As upstream's shortcuts, 1 to 9.
        .on_key_down(move |event, _, cx| {
            if folded || event.keystroke.modifiers.modified() {
                return;
            }
            if let Some(value) = keys.option_for_key(&event.keystroke.key) {
                let (question, value) = (keys.key(), value.to_owned());
                cx.stop_propagation();
                asks.send(QuestionAsk::Pick { question, value }, cx);
            }
        })
        // Tucked under the composer card, which covers its bottom
        // edge, as upstream's attached banner.
        .mx(px(BANNER_INSET))
        .mb(px(-(BANNER_TUCK)))
        .px_1()
        .pt_1()
        .pb(px(BANNER_TUCK + 4.))
        .rounded_t(px(look::RADIUS_COMPOSER))
        .border_1()
        .border_color(theme.border)
        // The composer card's own surface.
        .bg(if theme.is_dark() {
            theme.popover
        } else {
            theme.background
        })
        .overflow_hidden()
        .child(header)
        .when(!folded, |this| this.child(body))
        .into_any_element()
}
