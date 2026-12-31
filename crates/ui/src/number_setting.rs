//! A row of the settings that holds a whole number: its label and help, and the
//! field that takes the number, as upstream's number field in the settings. What
//! the number is of, and where it is kept, is the caller's.
//!
//! - It is typed, and holds once the user presses Enter or leaves the field. A
//!   number outside the range becomes the nearest one inside it. Without a number
//!   the field goes back to the one that holds, and so it does on Esc.
//! - The buttons beside it and the up and down keys step it by one, and each step
//!   holds at once. One number is saved at a time. Of those stepped to meanwhile
//!   only the last is saved next, so they cannot arrive in another order.
//! - A number that could not be saved gives way to the one that holds, and the
//!   row says why.

use std::cell::Cell;
use std::ops::RangeInclusive;
use std::rc::Rc;

use gpui_kit::base::NumberInput;
use gpui_kit::component::input::{
    Escape, Input, InputEvent, InputState, NumberInputEvent, StepAction,
};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::look;

#[cfg(test)]
mod tests;

struct Text {
    less: &'static str,
    more: &'static str,
    not_saved: fn(&str) -> String,
}

const EN: Text = Text {
    less: "Decrease",
    more: "Increase",
    not_saved: |reason| format!("Could not save this. {reason}"),
};

const KO: Text = Text {
    less: "줄이기",
    more: "늘리기",
    not_saved: |reason| format!("저장하지 못했어요. {reason}"),
};

/// Saves a number, or answers why it could not. The row's `value` has to be the
/// new number by the time this is done.
pub type Save = Rc<dyn Fn(u32, &mut App) -> Task<Result<(), SharedString>>>;

/// The row. Its `id` names what the number is kept in too, such as the server
/// it is a setting of, so that nothing typed for one is saved in another.
#[derive(IntoElement)]
pub struct NumberSetting {
    pub id: ElementId,
    pub label: &'static str,
    pub help: &'static str,
    pub value: u32,
    pub range: RangeInclusive<u32>,
    pub save: Save,
}

/// The most digits the field takes, so that they are always a `u32`.
const DIGITS: usize = 9;

/// What the field keeps while its row shows.
struct Field {
    input: Entity<InputState>,
    range: RangeInclusive<u32>,
    save: Save,
    /// The number that holds, or is being saved. The text differs from it only
    /// while the user types.
    number: u32,
    saving: bool,
    /// What to save once the number being saved is. The task that saves shares
    /// it, so it is saved even when the row goes away before that.
    next: Rc<Cell<Option<u32>>>,
    /// Why the last number was not saved.
    not_saved: Option<SharedString>,
    _changes: [Subscription; 2],
}

impl Field {
    fn new(
        number: u32,
        range: RangeInclusive<u32>,
        save: Save,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(number.to_string())
                .validate(|text, _| {
                    text.len() <= DIGITS && text.bytes().all(|byte| byte.is_ascii_digit())
                })
        });
        // A step is saved, so the field makes it and not the input.
        input.update(cx, |input, cx| input.set_step(None, window, cx));
        let typing = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let number = this.typed(cx).unwrap_or(this.number);
                this.enter(number, window, cx);
            }
        });
        let stepping = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            let NumberInputEvent::Step(step) = event;
            let number = this.typed(cx).unwrap_or(this.number);
            let number = match step {
                StepAction::Increment => number.saturating_add(1),
                StepAction::Decrement => number.saturating_sub(1),
            };
            this.enter(number, window, cx);
        });
        Self {
            input,
            range,
            save,
            number,
            saving: false,
            next: Rc::default(),
            not_saved: None,
            _changes: [typing, stepping],
        }
    }

    fn typed(&self, cx: &App) -> Option<u32> {
        self.input.read(cx).value().parse().ok()
    }

    /// Shows the number that holds in place of what was typed. Returns whether
    /// that was another text.
    fn show(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let text = self.number.to_string();
        let differs = self.input.read(cx).value() != text;
        if differs {
            self.input
                .update(cx, |input, cx| input.set_value(text, window, cx));
        }
        differs
    }

    /// Takes in that `value` is what holds now.
    fn follow(&mut self, value: u32, window: &mut Window, cx: &mut Context<Self>) {
        // Until the number asked for is saved, the value is one of before it.
        if !self.saving && self.number != value {
            self.number = value;
            self.show(window, cx);
        }
    }

    fn enter(&mut self, number: u32, window: &mut Window, cx: &mut Context<Self>) {
        let number = number.clamp(*self.range.start(), *self.range.end());
        let changed = self.number != number;
        self.number = number;
        self.show(window, cx);
        if !changed {
            return;
        }
        self.not_saved = None;
        self.next.set(Some(number));
        cx.notify();
        if self.saving {
            return;
        }
        self.saving = true;
        let (next, save) = (self.next.clone(), self.save.clone());
        cx.spawn(async move |this, cx| {
            let mut saved = Ok(());
            while let Some(number) = next.take() {
                saved = cx.update(|cx| save(number, cx)).await;
            }
            // The row can be gone. What was asked for is saved all the same.
            let _ = this.update(cx, |this, cx| {
                this.saving = false;
                this.not_saved = saved.err();
                cx.notify();
            });
        })
        .detach();
    }
}

impl RenderOnce for NumberSetting {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self {
            id,
            label,
            help,
            value,
            range,
            save,
        } = self;
        let t = crate::text::pick(cx, &EN, &KO);
        let field = window.use_keyed_state(id, cx, |window, cx| {
            Field::new(value, range, save, window, cx)
        });
        field.update(cx, |field, cx| field.follow(value, window, cx));
        let (input, not_saved) = {
            let field = field.read(cx);
            (field.input.clone(), field.not_saved.clone())
        };
        let help = v_flex()
            .gap_0p5()
            .child(look::with_code(help, cx))
            .children(not_saved.map(|reason| {
                div()
                    .debug_selector(|| "number-not-saved".into())
                    .text_color(cx.theme().danger)
                    .child((t.not_saved)(&reason))
            }));
        let control = div()
            .on_action(move |_: &Escape, window, cx| {
                // With nothing typed, Esc is the page's.
                if !field.update(cx, |field, cx| field.show(window, cx)) {
                    cx.propagate();
                }
            })
            .child(number_input(&input, label, t, window, cx));
        look::setting_row_titled(
            label,
            Some(help.into_any_element()),
            control.into_any_element(),
            cx,
        )
    }
}

/// The field between its two buttons, drawn as gpui-component's number input,
/// whose buttons have no name of their own in Korean.
fn number_input(
    input: &Entity<InputState>,
    label: &'static str,
    t: &'static Text,
    window: &Window,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let focused = input.focus_handle(cx).is_focused(window);
    let (color, hover, active) = (
        theme.secondary_foreground,
        theme.input.opacity(0.4),
        theme.input.opacity(0.6),
    );
    // Inside the frame's 1px line, so their corners are that much tighter.
    let radius = (theme.radius - px(1.)).max(px(0.));
    let button = move |button: gpui_kit::base::Button, name: &'static str, icon: IconName| {
        button
            .accessibility_label(name)
            .flex()
            .items_center()
            .justify_center()
            .h_full()
            .min_w_6()
            .text_color(color)
            .hover(move |this| this.bg(hover))
            .active(move |this| this.bg(active))
            .child(Icon::new(icon).small())
    };
    div()
        .w(px(WIDTH))
        .input_h(gpui_kit::component::Size::Small)
        .rounded(theme.radius)
        .bg(theme.input_background())
        .border_1()
        .border_color(theme.input)
        .child(
            NumberInput::new(input)
                .accessibility_label(label)
                .size_full()
                .decrement_button(move |this| {
                    button(this, t.less, IconName::Minus).rounded_l(radius)
                })
                .input(
                    Input::new(input)
                        .appearance(false)
                        .small()
                        .h_full()
                        .gap_0()
                        .rounded_none()
                        .text_align(TextAlign::Center),
                )
                .increment_button(move |this| {
                    button(this, t.more, IconName::Plus).rounded_r(radius)
                }),
        )
        .when(focused, |this| this.focus_ring_style(window, cx))
}

/// Wide enough for a number of five digits between the buttons.
const WIDTH: f32 = 112.;
