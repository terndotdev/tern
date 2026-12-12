//! Editable rows of one server's model-prices table.

use gpui_kit::component::input::{Input, InputEvent, InputState};
use tern_ui::look;
use tern_ui::look::Lucide;
use tern_usage::price_form::RateField;

use super::*;

pub(super) struct Fields {
    id: usize,
    original: Row,
    model: Option<Entity<InputState>>,
    alias: Entity<InputState>,
    rates: [Entity<InputState>; 4],
    reset: bool,
    _changes: Vec<Subscription>,
}

impl Fields {
    pub(super) fn new(id: usize, row: Row, window: &mut Window, cx: &mut Context<Editor>) -> Self {
        let t = t(cx);
        let mut changes = Vec::new();
        let mut field = |value: &str, placeholder| {
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(value.to_owned())
                    .placeholder(placeholder)
            });
            changes.push(cx.subscribe(&input, |editor, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    editor.saved_notice = false;
                    cx.notify();
                }
            }));
            input
        };
        let model = (!row.is_saved()).then(|| field(&row.model, t.model));
        let alias = field(&row.alias, t.optional);
        let rates = RateField::ALL.map(|rate| {
            field(
                row.rates.get(rate),
                if rate.optional() {
                    t.input_rate
                } else {
                    "0.00"
                },
            )
        });
        Self {
            id,
            original: row,
            model,
            alias,
            rates,
            reset: false,
            _changes: changes,
        }
    }

    pub(super) fn draft(&self, cx: &App) -> Row {
        let mut row = self.original.clone();
        if let Some(model) = &self.model {
            row.model = model.read(cx).value().to_string();
        }
        row.alias = self.alias.read(cx).value().to_string();
        for (rate, input) in RateField::ALL.into_iter().zip(&self.rates) {
            row.rates.set(rate, input.read(cx).value().to_string());
        }
        row.reset = self.reset;
        row
    }

    fn render(&self, error: Option<RowError>, disabled: bool, cx: &Context<Editor>) -> AnyElement {
        let t = t(cx);
        let theme = cx.theme();
        let alias = self.alias.read(cx).value();
        let mapped = !alias.trim().is_empty();
        let model = match &self.model {
            Some(input) => Input::new(input)
                .small()
                .w_full()
                .aria_label(t.model)
                .disabled(disabled)
                .into_any_element(),
            None => div()
                .min_w_0()
                .py_1()
                .when(self.reset, |this| {
                    this.text_color(theme.muted_foreground).line_through()
                })
                .child(self.original.model.clone())
                .into_any_element(),
        };
        let action = match (self.original.is_saved(), self.reset) {
            (true, true) => t.undo_reset,
            (true, false) => t.reset,
            (false, _) => t.remove,
        };
        let id = self.id;
        let icon = if self.original.is_saved() {
            Lucide::RotateCcw
        } else {
            Lucide::X
        };
        let remove_or_reset = look::icon_button(("model-prices-reset", id), icon, action)
            .accessibility_label(action)
            .disabled(disabled)
            .on_click(cx.listener(move |editor, _, _, cx| {
                if editor.saving {
                    return;
                }
                let Some(index) = editor.rows.iter().position(|row| row.id == id) else {
                    return;
                };
                if editor.rows[index].original.is_saved() {
                    editor.rows[index].reset = !editor.rows[index].reset;
                } else {
                    editor.rows.remove(index);
                }
                editor.saved_notice = false;
                cx.notify();
            }));
        let details = if self.reset {
            div()
                .flex_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(t.automatic_after_save)
                .into_any_element()
        } else {
            let mapping = model_cell().child(
                Input::new(&self.alias)
                    .small()
                    .w_full()
                    .aria_label(t.map_to)
                    .disabled(disabled),
            );
            h_flex()
                .flex_1()
                .min_w_0()
                .gap_2()
                .child(mapping)
                .when(mapped, |this| {
                    this.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child((t.counted_as)(alias.trim())),
                    )
                })
                .when(!mapped, |this| {
                    this.children(RateField::ALL.into_iter().zip(&self.rates).map(
                        |(rate, input)| {
                            rate_cell().child(
                                Input::new(input)
                                    .small()
                                    .w_full()
                                    .aria_label(t.rate(rate))
                                    .disabled(disabled),
                            )
                        },
                    ))
                })
                .into_any_element()
        };
        v_flex()
            .gap_1()
            .border_t_1()
            .border_color(theme.border)
            .p_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(model_cell().child(model))
                    .child(details)
                    .child(div().w_8().flex_none().child(remove_or_reset)),
            )
            .when_some(error, |this, error| {
                let message = t.error(error);
                this.child(
                    div()
                        .id(("model-prices-error", self.id))
                        .role(Role::Alert)
                        .aria_label(message.clone())
                        .text_xs()
                        .text_color(theme.danger)
                        .child(message),
                )
            })
            .into_any_element()
    }
}

fn model_cell() -> Div {
    div().w(px(175.)).flex_none().min_w_0()
}

fn rate_cell() -> Div {
    div().flex_1().min_w_0()
}

impl Editor {
    pub(super) fn table(
        &self,
        errors: &BTreeMap<usize, RowError>,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let t = t(cx);
        let theme = cx.theme();
        let add = Button::new("model-prices-add")
            .ghost()
            .small()
            .icon(IconName::Plus)
            .tooltip(t.add)
            .accessibility_label(t.add)
            .disabled(self.saving)
            .on_click(cx.listener(|editor, _, window, cx| {
                if !editor.saving {
                    editor.push(Row::default(), window, cx);
                    if let Some(input) = editor.rows.last().and_then(|row| row.model.as_ref()) {
                        input.focus_handle(cx).focus(window, cx);
                    }
                    editor.saved_notice = false;
                    cx.notify();
                }
            }));
        let max_height = (window.viewport_size().height - px(260.)).clamp(px(100.), px(420.));
        div()
            .id("model-prices-table")
            .max_h(max_height)
            .overflow_x_scroll()
            .overflow_y_scroll()
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius)
            .child(
                v_flex()
                    .min_w(px(686.))
                    .child(
                        h_flex()
                            .p_2()
                            .gap_2()
                            .text_xs()
                            .font_medium()
                            .text_color(theme.muted_foreground)
                            .child(model_cell().child(t.model))
                            .child(model_cell().child(t.map_to))
                            .children(RateField::ALL.map(|rate| rate_cell().child(t.rate(rate))))
                            .child(div().w_8().flex_none().child(add)),
                    )
                    .when(self.rows.is_empty(), |this| {
                        this.child(
                            div()
                                .border_t_1()
                                .border_color(theme.border)
                                .py_8()
                                .px_2()
                                .text_center()
                                .text_color(theme.muted_foreground)
                                .child(t.empty),
                        )
                    })
                    .children(self.rows.iter().enumerate().map(|(index, row)| {
                        row.render(errors.get(&index).copied(), self.saving, cx)
                    })),
            )
    }
}
