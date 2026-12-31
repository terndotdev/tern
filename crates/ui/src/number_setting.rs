//! A row of the settings that holds a whole number: its label and help, and the
//! field that takes the number, as upstream's number field in the settings. What
//! the number is of, and where it is kept, is the caller's.
//!
//! - It is typed, and holds once the user presses Enter or leaves the field. A
//!   number outside the range becomes the nearest one inside it, however long it
//!   is. An empty field goes back to the number that holds, and so does any other
//!   on Esc.
//! - It takes the digits 0 to 9 and nothing else. What would put anything else in
//!   it, typed, pasted or composed by an input method, changes nothing.
//! - The up and down keys step it by one, and each step holds at once. One number
//!   is saved at a time. Of those stepped to meanwhile only the last is saved
//!   next, so they cannot arrive in another order.
//! - A number that could not be saved gives way to the one that holds, and the
//!   row says why.

use std::cell::Cell;
use std::ops::RangeInclusive;
use std::rc::Rc;

use gpui_kit::component::input::{
    Escape, InputEvent, InputState, NumberInput, NumberInputEvent, Paste, StepAction,
};
use gpui_kit::component::*;
use gpui_kit::*;

use crate::look;

#[cfg(test)]
mod tests;

fn not_saved_because(reason: &str, cx: &App) -> String {
    let words = crate::text::pick(cx, "Could not save this.", "저장하지 못했어요.");
    format!("{words} {reason}")
}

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
                .validate(|text, _| text.bytes().all(|byte| byte.is_ascii_digit()))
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

    /// The number in the field, `None` when it is empty.
    fn typed(&self, cx: &App) -> Option<u32> {
        let text = self.input.read(cx).value();
        // The field takes digits alone, so what is no number is too large for one.
        (!text.is_empty()).then(|| text.parse().unwrap_or(u32::MAX))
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
        let width = width(*range.end());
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
                    .child(not_saved_because(&reason, cx))
            }));
        let control = div()
            .w(width)
            .capture_action(|_: &Paste, _, cx| {
                let pasted = cx.read_from_clipboard().and_then(|item| item.text());
                if pasted.is_some_and(|text| joins_lines(&text)) {
                    cx.stop_propagation();
                }
            })
            .on_action(move |_: &Escape, window, cx| {
                // With nothing typed, Esc is the page's.
                if !field.update(cx, |field, cx| field.show(window, cx)) {
                    cx.propagate();
                }
            })
            .child(
                NumberInput::new(&input)
                    .accessibility_label(label)
                    .stepper(false)
                    .small(),
            );
        look::setting_row_titled(
            label,
            Some(help.into_any_element()),
            control.into_any_element(),
            cx,
        )
    }
}

/// Whether pasting `text` would make one number of two: the input drops line
/// breaks and tabs, such as those between the cells of a sheet, and then checks
/// what is left. The break that ends a copied line does no harm.
fn joins_lines(text: &str) -> bool {
    text.trim_end_matches(['\r', '\n'])
        .contains(['\r', '\n', '\t'])
}

/// How wide the field is for numbers up to `most`: 44px for two digits, as a
/// small button with a short word, and as much more as each further digit takes.
/// In rems, as the digits grow with the text size.
fn width(most: u32) -> Rems {
    let digits = most.max(1).ilog10() + 1;
    rems(2.75 + 0.5625 * digits.saturating_sub(2) as f32)
}
