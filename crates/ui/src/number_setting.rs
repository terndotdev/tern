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
//! - The up and down keys step it. What is stepped through on the way may do what
//!   cannot be undone, such as closing the terminals of every thread that is a day
//!   old, so only the number the user stops at is saved: after [`PAUSE`], on Enter
//!   or once the field is left.
//! - A row that goes away saves the number it has, and so does tern as it ends
//!   ([`save_all`]).
//! - One number is saved at a time. Of those entered meanwhile only the last is
//!   saved next, so they cannot arrive in another order.
//! - A number that could not be saved gives way to the one that holds, and the
//!   row says why.
//! - What can be turned off has a switch beside the field, which keeps its number
//!   for when it is turned on again. A number other than the default has a button
//!   that goes back to it.

use std::cell::Cell;
use std::ops::RangeInclusive;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::input::{
    Escape, InputEvent, InputState, NumberInput, NumberInputEvent, Paste, StepAction,
};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::*;

use crate::look::{self, Lucide};

#[cfg(test)]
mod tests;

/// How long the user stays at a number they stepped to before it is saved.
const PAUSE: Duration = Duration::from_secs(1);

fn not_saved_because(reason: &str, cx: &App) -> String {
    let words = crate::text::pick(cx, "Could not save this.", "저장하지 못했어요.");
    format!("{words} {reason}")
}

/// Saves a number, or that it is off (`None`), or answers why it could not. The
/// row's `value` has to be the new one by the time this is done.
pub type Save = Rc<dyn Fn(Option<u32>, &mut App) -> Task<Result<(), SharedString>>>;

/// The row. Its `id` names what the number is kept in too, such as the server
/// it is a setting of, so that nothing typed for one is saved in another.
#[derive(IntoElement)]
pub struct NumberSetting {
    pub id: ElementId,
    pub label: &'static str,
    pub help: &'static str,
    /// `None` while it is off.
    pub value: Option<u32>,
    pub range: RangeInclusive<u32>,
    pub default: u32,
    /// How far an arrow key goes.
    pub step: u32,
    /// What the number counts, for one and for more, such as minutes.
    pub unit: Option<[&'static str; 2]>,
    /// Whether it can be turned off. Without this, `save` never gets a `None`.
    pub can_be_off: bool,
    pub save: Save,
}

/// The rows there are, and how many numbers are on their way.
#[derive(Default)]
struct Rows {
    fields: Vec<WeakEntity<Field>>,
    saving: usize,
}

impl Global for Rows {}

/// Saves what the rows on screen have and did not save yet, as tern is about to
/// end, and answers whether all of it is saved already. [`all_saved`] says so
/// later on.
pub fn save_all(cx: &mut App) -> bool {
    let fields = cx.default_global::<Rows>().fields.clone();
    for field in fields {
        let _ = field.update(cx, |field, cx| {
            field.take_typed(cx);
            field.save(cx.weak_entity(), cx);
        });
    }
    all_saved(cx)
}

/// Whether no number is on its way.
pub fn all_saved(cx: &App) -> bool {
    cx.try_global::<Rows>().is_none_or(|rows| rows.saving == 0)
}

/// What the field keeps while its row shows.
struct Field {
    input: Entity<InputState>,
    range: RangeInclusive<u32>,
    save: Save,
    /// The number in the field. The text differs from it only while the user
    /// types.
    number: u32,
    on: bool,
    /// What holds, or is being saved.
    asked: Option<u32>,
    /// Runs while a number the user stepped to waits to be saved.
    pause: Option<Task<()>>,
    saving: bool,
    /// What to save once the number being saved is. The task that saves shares
    /// it, so it is saved even when the row goes away before that.
    next: Rc<Cell<Option<Option<u32>>>>,
    /// Why the last number was not saved.
    not_saved: Option<SharedString>,
    _changes: [Subscription; 3],
}

impl Field {
    /// The field of `row`, as it first shows.
    fn new(row: &NumberSetting, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (value, step) = (row.value, row.step);
        let number = value.unwrap_or(row.default);
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(number.to_string())
                .validate(|text, _| text.bytes().all(|byte| byte.is_ascii_digit()))
        });
        // What a step comes to is the field's to say, so it steps and not the input.
        input.update(cx, |input, cx| input.set_step(None, window, cx));
        let typing = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                this.take_typed(cx);
                this.enter(window, cx);
            }
        });
        let stepping = cx.subscribe_in(&input, window, move |this, _, event, window, cx| {
            let NumberInputEvent::Step(direction) = event;
            let from = this.typed(cx).unwrap_or(this.number);
            let to = match direction {
                StepAction::Increment => from.saturating_add(step),
                StepAction::Decrement => from.saturating_sub(step),
            };
            this.number = this.in_range(to);
            this.show(window, cx);
            this.pause = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PAUSE).await;
                let _ = this.update(cx, |this, cx| this.save(cx.weak_entity(), cx));
            }));
            cx.notify();
        });
        let leaving = cx.on_release(|this, cx| {
            this.take_typed(cx);
            this.save(WeakEntity::new_invalid(), cx);
        });
        let field = cx.weak_entity();
        let rows = cx.default_global::<Rows>();
        rows.fields.retain(|field| field.upgrade().is_some());
        rows.fields.push(field);
        Self {
            input,
            range: row.range.clone(),
            save: row.save.clone(),
            number,
            on: value.is_some(),
            asked: value,
            pause: None,
            saving: false,
            next: Rc::default(),
            not_saved: None,
            _changes: [typing, stepping, leaving],
        }
    }

    /// What the row says.
    fn value(&self) -> Option<u32> {
        self.on.then_some(self.number)
    }

    fn in_range(&self, number: u32) -> u32 {
        number.clamp(*self.range.start(), *self.range.end())
    }

    /// The number in the field, `None` when it is empty.
    fn typed(&self, cx: &App) -> Option<u32> {
        let text = self.input.read(cx).value();
        // The field takes digits alone, so what is no number is too large for one.
        (!text.is_empty()).then(|| text.parse().unwrap_or(u32::MAX))
    }

    /// Goes by the text of the field, if the user wrote another number.
    fn take_typed(&mut self, cx: &App) {
        if let Some(typed) = self.typed(cx).filter(|typed| *typed != self.number) {
            self.number = self.in_range(typed);
        }
    }

    /// Shows the number in place of what was typed. Returns whether that was
    /// another text.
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
    fn follow(&mut self, value: Option<u32>, window: &mut Window, cx: &mut Context<Self>) {
        // Until what was asked for is saved, the value is one of before it.
        if self.saving {
            return;
        }
        self.asked = value;
        // The user is on the way to another.
        if self.pause.is_some() || self.value() == value {
            return;
        }
        self.on = value.is_some();
        if let Some(number) = value {
            self.number = number;
            self.show(window, cx);
        }
    }

    /// Shows what the row says now, and saves it.
    fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show(window, cx);
        self.save(cx.weak_entity(), cx);
        cx.notify();
    }

    /// Saves what the row says, if that is not what holds. `row` is the field
    /// itself, or nothing when it is going away.
    fn save(&mut self, row: WeakEntity<Self>, cx: &mut App) {
        self.pause = None;
        let value = self.value();
        if self.asked == value {
            return;
        }
        self.asked = value;
        self.not_saved = None;
        if self.saving {
            self.next.set(Some(value));
            return;
        }
        self.saving = true;
        cx.default_global::<Rows>().saving += 1;
        let (next, save) = (self.next.clone(), self.save.clone());
        // Asked for before this returns, as tern may end right after.
        let asked = save(value, cx);
        cx.spawn(async move |cx| {
            let mut saved = asked.await;
            while let Some(value) = next.take() {
                saved = cx.update(|cx| save(value, cx)).await;
            }
            cx.update(|cx| cx.default_global::<Rows>().saving -= 1);
            // The row can be gone. What was asked for is saved all the same.
            let _ = row.update(cx, |this, cx| {
                this.saving = false;
                this.not_saved = saved.err();
                cx.notify();
            });
        })
        .detach();
    }
}

impl RenderOnce for NumberSetting {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        self.laid_out(|parts, cx| {
            look::setting_row_titled(parts.title, Some(parts.help), parts.control, cx)
        })
    }
}

/// What a row is made of, for a page whose rows have a look of their own.
pub struct Parts {
    /// The label, and the button back to the default beside it.
    pub title: AnyElement,
    /// The help, and why the last number was not saved.
    pub help: AnyElement,
    pub control: AnyElement,
}

/// A [`NumberSetting`] that `lay` lays out.
#[derive(IntoElement)]
pub struct LaidOut<F: FnOnce(Parts, &App) -> AnyElement + 'static> {
    setting: NumberSetting,
    lay: F,
}

impl NumberSetting {
    /// The row as `lay` has it, in place of a settings page's own.
    pub fn laid_out<F: FnOnce(Parts, &App) -> AnyElement + 'static>(self, lay: F) -> LaidOut<F> {
        LaidOut { setting: self, lay }
    }
}

impl<F: FnOnce(Parts, &App) -> AnyElement + 'static> RenderOnce for LaidOut<F> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Self { setting, lay } = self;
        let field = window.use_keyed_state(setting.id.clone(), cx, |window, cx| {
            Field::new(&setting, window, cx)
        });
        field.update(cx, |field, cx| field.follow(setting.value, window, cx));
        let NumberSetting {
            id,
            label,
            help,
            range,
            default,
            unit,
            can_be_off,
            ..
        } = setting;
        let (input, value, number, not_saved) = {
            let field = field.read(cx);
            let (value, not_saved) = (field.value(), field.not_saved.clone());
            (field.input.clone(), value, field.number, not_saved)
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
        let name = unit.map_or_else(
            || SharedString::from(label),
            |[_, unit]| format!("{label} ({unit})").into(),
        );
        let entry = div()
            .debug_selector(|| "number-field".into())
            .w(width(*range.end(), window.rem_size()))
            .capture_action(|_: &Paste, _, cx| {
                let pasted = cx.read_from_clipboard().and_then(|item| item.text());
                if pasted.is_some_and(|text| joins_lines(&text)) {
                    cx.stop_propagation();
                }
            })
            .on_action({
                let field = field.clone();
                move |_: &Escape, window, cx| {
                    // With nothing typed, Esc is the page's.
                    if !field.update(cx, |field, cx| field.show(window, cx)) {
                        cx.propagate();
                    }
                }
            })
            .child(
                NumberInput::new(&input)
                    .accessibility_label(name)
                    .disabled(value.is_none())
                    .stepper(false)
                    .small(),
            );
        // Beside the label, as upstream's. Beside the field it would take room from the help, which
        // then breaks into another line and moves the field as the button comes.
        let reset = (value != Some(default)).then(|| {
            let field = field.clone();
            let hint = crate::text::pick(cx, "Reset to default", "기본값으로 되돌리기");
            let button = look::row_icon_button("number-reset", Lucide::RotateCcw, hint).on_click(
                move |_, window, cx| {
                    field.update(cx, |field, cx| {
                        (field.number, field.on) = (default, true);
                        field.enter(window, cx);
                    })
                },
            );
            div().debug_selector(|| "number-reset".into()).child(button)
        });
        let switch = can_be_off.then(|| {
            Switch::new("number-on")
                .accessibility_label(label)
                .checked(value.is_some())
                .on_change(move |on, window, cx| {
                    field.update(cx, |field, cx| {
                        field.take_typed(cx);
                        field.on = *on;
                        field.enter(window, cx);
                    })
                })
        });
        let control = h_flex()
            .gap_2()
            .child(entry)
            .children(unit.map(|unit| unit_of(number, unit, cx)))
            .children(switch);
        let title = h_flex().gap_1().child(label).children(reset);
        let parts = Parts {
            title: title.into_any_element(),
            help: help.into_any_element(),
            control: control.into_any_element(),
        };
        div().id(id).w_full().child(lay(parts, cx))
    }
}

/// What `number` counts, beside the field. It is as wide for one as for more, so
/// the field stays where it is while the number changes.
fn unit_of(number: u32, [one, more]: [&'static str; 2], cx: &App) -> Div {
    let (shown, other) = match number {
        1 => (one, more),
        _ => (more, one),
    };
    v_flex()
        .flex_none()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(shown)
        .child(div().h_0().invisible().child(other))
}

/// Whether pasting `text` would make one number of two: the input drops line
/// breaks and tabs, such as those between the cells of a sheet, and then checks
/// what is left. The break that ends a copied line does no harm.
fn joins_lines(text: &str) -> bool {
    text.trim_end_matches(['\r', '\n'])
        .contains(['\r', '\n', '\t'])
}

/// How wide the field is for numbers up to `most`, 47px until they have more than three digits, so
/// that the fields of a page line up, and 9px more for each further one. Three digits do not fit in
/// less: their width grows with the text size, `rem`, and what is around them does not, which is the
/// frame, 8px on either side of the digits and the caret.
fn width(most: u32, rem: Pixels) -> Pixels {
    let digits = most.max(1).ilog10() + 1;
    px(20.) + rem * (0.5625 * digits.max(3) as f32)
}
