//! GPUI rendering for [`ModelPicker`].

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{
    Enter, Escape, IndentInline, Input, MoveDown, MoveLeft, MoveRight, MoveUp, OutdentInline,
    SelectToEnd, SelectToStart,
};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Div, ElementId, Focusable as _, Hsla, InteractiveElement as _,
    IntoElement as _, MouseDownEvent, ParentElement as _, SharedString, Stateful,
    StatefulInteractiveElement as _, Styled as _, WeakEntity, Window, div, px,
};
use tern_protocol::server::{AuthStatus, OptionDescriptor, OptionKind, ServerProvider};
use tern_protocol::shell::ModelSelection;
use tern_providers::accounts;
use tern_providers::model_picker::{self, ModelPickerState, OptionLayout, Row, Tab};
use tern_providers::models::{self, ModelChoice, OptionValue};
use tern_ui::live_tooltip::LiveTooltip as _;
use tern_ui::look::{self, Lucide};
use tern_ui::shortcut::PRIMARY_IS_CONTROL;

use super::{
    CONTEXT, Column, ModelPicker, OptionRow, PickModel1, PickModel2, PickModel3, PickModel4,
    PickModel5, PickModel6, PickModel7, PickModel8, PickModel9, SetMode, option_is,
};
use crate::modes;
use crate::text::{choice_name, option_name, t};
use crate::usage::provider_icon;

/// The model list with the rail, upstream's `max-w-90`.
const LIST_WIDTH: f32 = 360.;
/// The rail, upstream's `w-11`.
const RAIL_WIDTH: f32 = 44.;
/// The option column, upstream's `w-48`.
const COLUMN_WIDTH: f32 = 192.;
/// The three columns, upstream's `h-86.5`, the same for every tab and model
/// so the popover never resizes under the pointer.
const BODY_HEIGHT: f32 = 346.;
/// The bar under the columns with its speed control or Ultracode in it.
const FOOTER_HEIGHT: f32 = 45.;
/// A model row, upstream's combobox item with its star button.
const ROW_HEIGHT: f32 = 32.;

/// The model control in the composer: the provider's mark, the model's
/// short name, and its effort in muted text, with a bolt while Fast is
/// on and a workflow mark while Ultracode is. It opens the picker.
pub(super) fn render_control(
    picker: &ModelPicker,
    entity: gpui_kit::Entity<ModelPicker>,
    state: &ModelPickerState,
    cx: &App,
) -> AnyElement {
    let mp = t(cx).model_picker;
    let theme = cx.theme();
    let muted = theme.muted_foreground;
    let selection = state.selection.as_ref();
    let current = selection.and_then(|sel| state.models.iter().find(|choice| choice.is(sel)));
    let instance = selection.and_then(|sel| sel.0.get("instanceId")?.as_str());
    let slug = selection.and_then(|sel| sel.0.get("model")?.as_str());
    // A thread on a provider that cannot run, or on a model the server
    // no longer offers, still names its model.
    let provider = instance.and_then(|id| provider_for(state, id));
    let account = provider.and_then(|provider| google_account_detail(provider, cx));
    let sign_in = provider.is_some_and(google_signed_out);
    let driver = provider.and_then(|provider| provider.driver.clone());
    let name = match (current, slug) {
        (Some(choice), _) => choice.short_name.clone(),
        (None, Some(slug)) => provider
            .and_then(|provider| provider.models.iter().find(|model| model.slug == slug))
            .map_or_else(
                || slug.to_owned(),
                |model| {
                    models::short_name(&model.name, model.short_name.as_deref(), driver.as_deref())
                },
            ),
        (None, None) => {
            let label = state.unselected.clone();
            label.unwrap_or_else(|| mp.choose_a_model.to_owned())
        }
    };
    let (effort, fast, ultracode) = match (current, selection) {
        (Some(choice), Some(selection)) => trigger_traits(choice, selection, cx),
        _ => (None, false, false),
    };
    let trigger = Button::new("model-picker")
        .ghost()
        .small()
        .disabled(state.models.is_empty() && current.is_none())
        .tooltip(SharedString::from(match account {
            Some(account) => format!("{name}\n{account}"),
            None => mp.choose_a_model.to_owned(),
        }))
        .child(
            h_flex()
                .gap_1p5()
                .min_w_0()
                .when(slug.is_some(), |this| {
                    let name = provider
                        .and_then(|provider| provider.display_name.clone())
                        .unwrap_or_default();
                    this.child(instance_icon(
                        &state.models,
                        driver.as_deref(),
                        &name,
                        16.,
                        cx,
                    ))
                })
                .child(div().max_w(px(224.)).truncate().child(name))
                .when(sign_in, |this| {
                    this.child(
                        div()
                            .min_w_0()
                            .max_w(px(200.))
                            .truncate()
                            .text_color(muted)
                            .child(mp.google_sign_in),
                    )
                })
                .when(effort.is_some() || fast || ultracode, |this| {
                    this.child(
                        h_flex()
                            .gap_1p5()
                            .flex_none()
                            .text_color(muted)
                            .children(effort.map(|effort| div().child(effort)))
                            .when(fast, |this| {
                                this.child(Icon::new(Lucide::Zap).size_3().text_color(muted))
                            })
                            .when(ultracode, |this| {
                                this.child(Icon::new(Lucide::Workflow).size_3().text_color(muted))
                            }),
                    )
                }),
        );
    let weak = entity.downgrade();
    let (opened, content) = (weak.clone(), weak);
    let popover = Popover::new("model-picker-popover")
        .anchor(picker.anchor)
        .p_0()
        .rounded(px(look::RADIUS_LG))
        .overflow_hidden()
        .open(picker.open)
        .track_focus(&picker.query.focus_handle(cx))
        .on_open_change(move |open, window, cx| {
            let _ = opened.update(cx, |this, cx| this.user_opens(*open, window, cx));
        })
        .trigger(trigger)
        .content(move |_, window, cx| render_picker(&content, window, cx));
    popover.into_any_element()
}

/// What the trigger shows after the model's name: the reasoning level's
/// name, and whether Fast and Ultracode are on.
///
/// Ported from `describeComposerEffort` in
/// `upstream/apps/web/src/components/chat/ComposerModelEffort.tsx`.
fn trigger_traits(
    choice: &ModelChoice,
    selection: &ModelSelection,
    cx: &App,
) -> (Option<String>, bool, bool) {
    let placed = model_picker::layout(&choice.options);
    let effort = placed.reasoning.and_then(|option| match &option.kind {
        OptionKind::Select { options, .. } => {
            let OptionValue::Choice(value) = models::option_value(selection, option) else {
                return None;
            };
            let found = options.iter().find(|choice| choice.id == value)?;
            Some(choice_name(cx, &option.id, &found.id, &found.label))
        }
        _ => {
            let mp = t(cx).model_picker;
            let on = models::option_value(selection, option) == OptionValue::Flag(true);
            let name = option_name(cx, &option.id, &option.label);
            Some(format!(
                "{name} {}",
                if on { mp.option_on } else { mp.option_off }
            ))
        }
    });
    let fast = placed.speed.is_some_and(|speed| match &speed.kind {
        OptionKind::Boolean => models::option_value(selection, speed) == OptionValue::Flag(true),
        _ => matches!(
            models::option_value(selection, speed),
            OptionValue::Choice(tier) if tier != "default"
        ),
    });
    let ultracode = placed
        .ultracode
        .is_some_and(|flag| models::option_value(selection, flag) == OptionValue::Flag(true));
    (effort, fast, ultracode)
}

/// The fill of a hovered or highlighted row, upstream's
/// `bg-foreground/[0.09]`.
fn row_fill(cx: &App) -> Hsla {
    cx.theme().foreground.opacity(0.09)
}

/// The rule between the columns, upstream's `border-border/70`.
fn rule(cx: &App) -> Hsla {
    cx.theme().border.opacity(0.7)
}

/// The tint of the list, the option column and the bar, upstream's
/// `bg-muted/40`.
fn tint(cx: &App) -> Hsla {
    cx.theme().muted.opacity(0.4)
}

/// Gives the search its focus back once a click in the picker is done, as
/// upstream does after a provider or a model is picked: typing always
/// searches, and the picker's own keys, Cmd-1 to Cmd-9 among them, hold only
/// while focus is inside it.
fn keep_search_focus(
    picker: &ModelPicker,
    cx: &App,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
    let focus = picker.query.focus_handle(cx);
    move |_, window, cx| {
        let focus = focus.clone();
        window.defer(cx, move |window, cx| focus.focus(window, cx));
    }
}

/// The open picker.
fn render_picker(weak: &WeakEntity<ModelPicker>, window: &mut Window, cx: &mut App) -> AnyElement {
    let Some(entity) = weak.upgrade() else {
        return div().into_any_element();
    };
    let picker = entity.read(cx);
    let state = picker.state();
    let query = picker.query(cx);
    let searching = !query.trim().is_empty();
    let rows = picker.picker_rows(&state, cx);
    let current = state.picked().and_then(|(_, index)| index);
    let body = h_flex()
        .h(px(BODY_HEIGHT))
        .min_h_0()
        .capture_any_mouse_down(keep_search_focus(picker, cx))
        .when(!searching, |this_| {
            this_.child(render_rail(picker, &state, weak, cx))
        })
        .child(render_list(
            picker, &state, weak, &rows, current, searching, window, cx,
        ))
        .child(render_options(picker, &state, weak, cx));
    let footer = render_footer(picker, &state, weak, cx);
    let actions = weak.clone();
    let on = move |f: fn(&mut ModelPicker, &mut Window, &mut gpui_kit::Context<ModelPicker>)| {
        let weak = actions.clone();
        move |window: &mut Window, cx: &mut App| {
            let _ = weak.update(cx, |this, cx| f(this, window, cx));
        }
    };
    let jump = |n: usize| {
        let weak = weak.clone();
        move |_: &dyn std::any::Any, _: &mut Window, cx: &mut App| {
            let _ = weak.update(cx, |this, cx| this.picker_jump(n, cx));
        }
    };
    let (left, right, escape) = (weak.clone(), weak.clone(), weak.clone());
    let (up, down, enter, tab, back_tab) = (
        on(|this, window, cx| this.picker_move(false, window, cx)),
        on(|this, window, cx| this.picker_move(true, window, cx)),
        on(|this, _, cx| this.picker_enter(cx)),
        on(|this, _, cx| this.picker_tab(true, cx)),
        on(|this, _, cx| this.picker_tab(false, cx)),
    );
    let (previous, next) = (
        on(|this, window, cx| this.picker_adjacent_tab(false, window, cx)),
        on(|this, window, cx| this.picker_adjacent_tab(true, window, cx)),
    );
    let jumps: Vec<_> = (1..=model_picker::JUMP_COUNT).map(jump).collect();
    v_flex()
        .key_context(CONTEXT)
        .w(px(LIST_WIDTH + COLUMN_WIDTH))
        .text_sm()
        // The search keeps focus, so the picker takes its keys first.
        .capture_action(move |_: &MoveUp, window, cx| {
            cx.stop_propagation();
            up(window, cx)
        })
        .capture_action(move |_: &MoveDown, window, cx| {
            cx.stop_propagation();
            down(window, cx)
        })
        .capture_action(move |action: &Enter, window, cx| {
            if !action.secondary {
                cx.stop_propagation();
                enter(window, cx)
            }
        })
        .capture_action(move |_: &IndentInline, window, cx| {
            cx.stop_propagation();
            tab(window, cx)
        })
        .capture_action(move |_: &OutdentInline, window, cx| {
            cx.stop_propagation();
            back_tab(window, cx)
        })
        .capture_action(move |_: &MoveLeft, _, cx| {
            let handled = left
                .update(cx, |this, cx| this.picker_left(cx))
                .unwrap_or(false);
            if handled {
                cx.stop_propagation();
            }
        })
        .capture_action(move |_: &MoveRight, _, cx| {
            let handled = right
                .update(cx, |this, cx| this.picker_right(cx))
                .unwrap_or(false);
            if handled {
                cx.stop_propagation();
            }
        })
        .capture_action(move |_: &Escape, window, cx| {
            cx.stop_propagation();
            let _ = escape.update(cx, |this, cx| this.user_opens(false, window, cx));
        })
        // Upstream's previous and next provider, Cmd-Shift-Up and Down, which
        // the search binds to selecting.
        .capture_action(move |_: &SelectToStart, window, cx| {
            cx.stop_propagation();
            previous(window, cx)
        })
        .capture_action(move |_: &SelectToEnd, window, cx| {
            cx.stop_propagation();
            next(window, cx)
        })
        .on_action({
            let jump = jumps[0].clone();
            move |action: &PickModel1, window, cx| jump(action, window, cx)
        })
        .on_action({
            let jump = jumps[1].clone();
            move |action: &PickModel2, window, cx| jump(action, window, cx)
        })
        .on_action({
            let jump = jumps[2].clone();
            move |action: &PickModel3, window, cx| jump(action, window, cx)
        })
        .on_action({
            let jump = jumps[3].clone();
            move |action: &PickModel4, window, cx| jump(action, window, cx)
        })
        .on_action({
            let jump = jumps[4].clone();
            move |action: &PickModel5, window, cx| jump(action, window, cx)
        })
        .on_action({
            let jump = jumps[5].clone();
            move |action: &PickModel6, window, cx| jump(action, window, cx)
        })
        .on_action({
            let jump = jumps[6].clone();
            move |action: &PickModel7, window, cx| jump(action, window, cx)
        })
        .on_action({
            let jump = jumps[7].clone();
            move |action: &PickModel8, window, cx| jump(action, window, cx)
        })
        .on_action({
            let jump = jumps[8].clone();
            move |action: &PickModel9, window, cx| jump(action, window, cx)
        })
        .child(body)
        .children(footer)
        .into_any_element()
}

/// The rail: Favorites, a rule, then a mark for each provider that can run.
/// The tab on show carries a short bar on its right.
fn render_rail(
    picker: &ModelPicker,
    state: &ModelPickerState,
    weak: &WeakEntity<ModelPicker>,
    cx: &App,
) -> AnyElement {
    let mp = t(cx).model_picker;
    let theme = cx.theme();
    let focused = picker.column == Column::Rail;
    let item = |id: SharedString, tab: Tab, icon: AnyElement, tooltip: SharedString| {
        let selected = picker.tab == tab;
        let weak = weak.clone();
        div()
            .id(id)
            .relative()
            .w_full()
            .h(px(RAIL_WIDTH - 8.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(theme.radius)
            .cursor_pointer()
            .text_color(theme.foreground)
            .hover(|style| style.bg(theme.foreground.opacity(0.1)))
            .when(selected && focused, |this| {
                this.bg(theme.foreground.opacity(0.1))
            })
            .live_tooltip(tooltip)
            .on_click(move |_, window, cx| {
                let tab = tab.clone();
                let _ = weak.update(cx, |this, cx| {
                    this.select_tab(tab, window, cx);
                    this.column = Column::List;
                });
            })
            .child(icon)
            .when(selected, |this| {
                this.child(
                    div()
                        .absolute()
                        .right_0()
                        .top(px((RAIL_WIDTH - 8.) / 2. - 10.))
                        .h(px(20.))
                        .w(px(3.))
                        .rounded_full()
                        .bg(theme.primary),
                )
            })
    };
    let favorites = item(
        "rail-favorites".into(),
        Tab::Favorites,
        Icon::new(Lucide::StarFill).size_5().into_any_element(),
        mp.favorites.into(),
    );
    let providers = model_picker::providers(&state.models)
        .into_iter()
        .map(|choice| {
            let tooltip = match provider_for(state, &choice.instance_id)
                .and_then(|provider| google_account_detail(provider, cx))
            {
                Some(account) => format!("{}\n{account}", choice.provider),
                None => choice.provider.clone(),
            };
            item(
                format!("rail-{}", choice.instance_id).into(),
                Tab::Provider(choice.instance_id.clone()),
                instance_icon(
                    &state.models,
                    choice.driver.as_deref(),
                    &choice.provider,
                    20.,
                    cx,
                ),
                tooltip.into(),
            )
        });
    v_flex()
        .id("model-picker-rail")
        .w(px(RAIL_WIDTH))
        .flex_none()
        .h_full()
        .p_1()
        .gap_1()
        .bg(theme.muted.opacity(0.3))
        .overflow_y_scroll()
        .child(favorites)
        .child(div().border_b_1().border_color(rule(cx)))
        .children(providers)
        .into_any_element()
}

/// The search and the list of models.
#[allow(clippy::too_many_arguments)]
fn render_list(
    picker: &ModelPicker,
    state: &ModelPickerState,
    weak: &WeakEntity<ModelPicker>,
    rows: &[Row],
    current: Option<usize>,
    searching: bool,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let mp = t(cx).model_picker;
    let theme = cx.theme();
    let favorites = &state.favorites;
    let focused = picker.query.focus_handle(cx).is_focused(window);
    let jumps = model_picker::jump_targets(rows);
    let in_favorites = picker.tab == Tab::Favorites && !searching;
    let search = div().flex_none().px_3().pt(px(10.)).child(
        h_flex()
            .gap_1()
            .pb_1p5()
            .border_b_1()
            .border_color(if focused { theme.ring } else { rule(cx) })
            .child(
                Icon::new(Lucide::Search)
                    .size_4()
                    .flex_none()
                    .text_color(theme.muted_foreground.opacity(0.55)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&picker.query).appearance(false).small()),
            ),
    );
    let list = rows.iter().enumerate().map(|(at, row)| {
        let highlighted = picker.column == Column::List && at == picker.highlight;
        let weak = weak.clone();
        let hover = weak.clone();
        let base = h_flex()
            .id(("model-row", at))
            .w_full()
            .h(px(ROW_HEIGHT))
            .flex_none()
            .px_2()
            .gap_2()
            .rounded(px(4.))
            .cursor_pointer()
            .when(highlighted, |this| this.bg(row_fill(cx)))
            .on_hover(move |hovered, _, cx| {
                if *hovered {
                    let _ = hover.update(cx, |this, cx| {
                        if this.column != Column::List || this.highlight != at {
                            this.column = Column::List;
                            this.highlight = at;
                            cx.notify();
                        }
                    });
                }
            });
        match *row {
            // Upstream's plain combobox item, a little lower than a model.
            Row::Legacy { expanded } => base
                .h(px(28.))
                .on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |this, cx| this.toggle_legacy(cx));
                })
                .child(
                    div()
                        .text_color(if highlighted {
                            theme.foreground
                        } else {
                            theme.muted_foreground
                        })
                        .child(if expanded { mp.show_less } else { mp.show_more }),
                )
                .into_any_element(),
            Row::Model(index) => {
                let choice = &state.models[index];
                let provider = provider_for(state, &choice.instance_id);
                let account = provider.and_then(|provider| google_account_detail(provider, cx));
                let identity = provider.and_then(accounts::google_identity);
                let email_and_plan =
                    identity.and_then(|identity| identity.email.zip(identity.plan));
                let favorite = model_picker::is_favorite(favorites, choice);
                let jump = jumps.iter().position(|target| *target == index);
                let star_weak = weak.clone();
                let show_star = highlighted || (favorite && !in_favorites);
                let star = Button::new(("star", index))
                    .ghost()
                    .xsmall()
                    .tooltip(if favorite {
                        mp.remove_from_favorites
                    } else {
                        mp.add_to_favorites
                    })
                    .child(
                        Icon::new(if favorite {
                            Lucide::StarFill
                        } else {
                            Lucide::Star
                        })
                        .size_3()
                        .text_color(if favorite {
                            theme.warning
                        } else {
                            theme.muted_foreground
                        }),
                    )
                    .when(!show_star, |this| this.invisible())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        let _ = star_weak.update(cx, |this, cx| this.toggle_favorite(index, cx));
                    });
                base.when(account.is_some(), |this| this.h(px(44.)))
                    .on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |this, cx| this.pick_model(index, cx));
                    })
                    .child(instance_icon(
                        &state.models,
                        choice.driver.as_deref(),
                        &choice.provider,
                        16.,
                        cx,
                    ))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .child(
                                v_flex()
                                    .min_w_0()
                                    .items_start()
                                    .child(
                                        h_flex()
                                            .max_w_full()
                                            .gap_1p5()
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .child(choice.name.clone()),
                                            )
                                            .children(email_and_plan.map(|(_, plan)| {
                                                div()
                                                    .truncate()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child(plan.to_owned())
                                            })),
                                    )
                                    .children(account.map(|account| {
                                        div()
                                            .id(("google-model-account", index))
                                            .max_w_full()
                                            .truncate()
                                            .px_1p5()
                                            .rounded(px(4.))
                                            .bg(theme.muted)
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .live_tooltip(account.clone())
                                            .child(email_and_plan.map_or(account, |(email, _)| {
                                                email.to_owned().into()
                                            }))
                                    })),
                            )
                            .when(current == Some(index), |this| {
                                this.child(
                                    Icon::new(Lucide::Check)
                                        .size_3p5()
                                        .flex_none()
                                        .text_color(theme.muted_foreground),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .gap_1p5()
                            .child(star)
                            .children(jump.map(|jump| {
                                let modifier = if PRIMARY_IS_CONTROL { "Ctrl+" } else { "⌘" };
                                kbd(format!("{modifier}{}", jump + 1), cx)
                            })),
                    )
                    .into_any_element()
            }
        }
    });
    let empty = rows.is_empty().then(|| {
        div()
            .p_2()
            .text_center()
            .text_color(theme.muted_foreground)
            .child(if in_favorites {
                mp.no_favorites_yet
            } else {
                mp.no_models_found
            })
    });
    v_flex()
        .flex_1()
        .min_w_0()
        .h_full()
        .bg(tint(cx))
        .when(!searching, |this| this.border_l_1().border_color(rule(cx)))
        .child(search)
        .child(
            v_flex()
                .id("model-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&picker.scroll)
                .py_1p5()
                .pl_2()
                .pr(px(4.))
                .gap(px(2.))
                .children(list)
                .children(empty),
        )
        .into_any_element()
}

/// A shortcut chip, upstream's `Kbd`.
fn kbd(label: String, cx: &App) -> Div {
    let theme = cx.theme();
    div()
        .flex()
        .items_center()
        .justify_center()
        .h(px(20.))
        .min_w(px(20.))
        .px_1()
        .rounded(px(4.))
        .bg(theme.foreground.opacity(0.07))
        .text_xs()
        .font_medium()
        .text_color(theme.muted_foreground)
        .child(label)
}

/// The option column: the chosen model's reasoning levels under a header
/// that names the control, then its other options.
fn render_options(
    picker: &ModelPicker,
    state: &ModelPickerState,
    weak: &WeakEntity<ModelPicker>,
    cx: &App,
) -> AnyElement {
    let mp = t(cx).model_picker;
    let theme = cx.theme();
    let picked = state.picked_choice();
    let placed = picked
        .map(|(_, choice)| model_picker::layout(&choice.options))
        .unwrap_or_default();
    let heading = match (&placed.reasoning, placed.others.is_empty()) {
        (Some(option), _) => option_name(cx, &option.id, &option.label),
        (None, false) => mp.options_heading.to_owned(),
        (None, true) => mp.effort_heading.to_owned(),
    };
    let header = div().flex_none().px_3().pt(px(10.)).child(
        h_flex()
            .h(px(33.))
            .pb_1p5()
            .border_b_1()
            .border_color(rule(cx))
            .child(div().text_color(theme.muted_foreground).child(heading)),
    );
    let rows = picker.option_rows(state);
    let focused_row = (picker.column == Column::Options).then(|| picker.option_cursor(state));
    let body: Vec<AnyElement> = match picked {
        Some((selection, _)) if !rows.is_empty() => {
            option_rows(&placed, &rows, selection, focused_row, weak, cx)
        }
        _ => vec![
            div()
                .h_8()
                .flex()
                .items_center()
                .px_2()
                .text_color(theme.muted_foreground)
                .child(mp.no_effort_levels)
                .into_any_element(),
        ],
    };
    v_flex()
        .w(px(COLUMN_WIDTH))
        .flex_none()
        .h_full()
        .border_l_1()
        .border_color(rule(cx))
        .bg(tint(cx))
        .child(header)
        .child(
            v_flex()
                .id("model-options")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px_2()
                .pt(px(10.))
                .pb_1p5()
                .gap(px(2.))
                .children(body),
        )
        .into_any_element()
}

/// The rows of the option column.
fn option_rows(
    placed: &OptionLayout<'_>,
    rows: &[OptionRow],
    selection: &ModelSelection,
    focused: Option<usize>,
    weak: &WeakEntity<ModelPicker>,
    cx: &App,
) -> Vec<AnyElement> {
    let mp = t(cx).model_picker;
    let theme = cx.theme();
    let find = |id: &str| {
        placed
            .reasoning
            .into_iter()
            .chain(placed.others.iter().copied())
            .find(|option| option.id == id)
    };
    let row = |at: usize| {
        let weak = weak.clone();
        h_flex()
            .id(("option-row", at))
            .w_full()
            .flex_none()
            .px_2()
            .gap_2()
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|style| style.bg(row_fill(cx)))
            .when(focused == Some(at), |this| this.bg(row_fill(cx)))
            .on_click(move |_, _, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.take_option_row(at, cx);
                    this.column = Column::Options;
                    cx.notify();
                });
            })
    };
    let mut out = Vec::new();
    for (at, entry) in rows.iter().enumerate() {
        match entry {
            OptionRow::Choice { option, choice } => {
                let Some(descriptor) = find(option) else {
                    continue;
                };
                let checked = option_is(selection, descriptor, choice);
                let (label, is_default) = match &descriptor.kind {
                    OptionKind::Boolean => (
                        if choice == "true" {
                            mp.option_on
                        } else {
                            mp.option_off
                        }
                        .to_owned(),
                        false,
                    ),
                    _ => model_picker::offered_choices(descriptor)
                        .into_iter()
                        .find(|candidate| &candidate.id == choice)
                        .map(|candidate| {
                            (
                                choice_name(cx, &descriptor.id, &candidate.id, &candidate.label),
                                candidate.is_default == Some(true),
                            )
                        })
                        .unwrap_or_default(),
                };
                out.push(
                    row(at)
                        .h_8()
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .when(checked, |this| {
                            this.child(Icon::new(Lucide::Check).size_3p5().flex_none())
                        })
                        .when(!checked && is_default, |this| {
                            this.child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground.opacity(0.7))
                                    .child(mp.default_choice),
                            )
                        })
                        .into_any_element(),
                );
            }
            OptionRow::Flag { option } | OptionRow::Menu { option } => {
                let Some(descriptor) = find(option) else {
                    continue;
                };
                // The other options sit under a rule after the levels.
                if at > 0 && matches!(rows[at - 1], OptionRow::Choice { .. }) {
                    out.push(
                        div()
                            .flex_none()
                            .my_1()
                            .border_t_1()
                            .border_color(rule(cx))
                            .into_any_element(),
                    );
                }
                let name = option_name(cx, &descriptor.id, &descriptor.label);
                let value = match models::option_value(selection, descriptor) {
                    OptionValue::Flag(on) => {
                        if on { mp.option_on } else { mp.option_off }.to_owned()
                    }
                    OptionValue::Choice(current) => model_picker::offered_choices(descriptor)
                        .into_iter()
                        .find(|candidate| candidate.id == current)
                        .map(|candidate| {
                            choice_name(cx, &descriptor.id, &candidate.id, &candidate.label)
                        })
                        .unwrap_or(current),
                };
                let trailing = match entry {
                    OptionRow::Flag { .. } => {
                        let on =
                            models::option_value(selection, descriptor) == OptionValue::Flag(true);
                        Switch::new(("option-switch", at))
                            .small()
                            .checked(on)
                            .into_any_element()
                    }
                    _ => Icon::new(Lucide::ChevronRight)
                        .size_3p5()
                        .text_color(theme.muted_foreground)
                        .into_any_element(),
                };
                out.push(
                    row(at)
                        .py_1()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(name),
                                )
                                .child(div().truncate().child(value)),
                        )
                        .child(trailing)
                        .into_any_element(),
                );
            }
        }
    }
    out
}

/// The bar under the columns: Standard and Fast, Ultracode, and on the
/// right the permission mode, where it can be picked here. `None` when no model
/// has any of it.
fn render_footer(
    picker: &ModelPicker,
    state: &ModelPickerState,
    weak: &WeakEntity<ModelPicker>,
    cx: &App,
) -> Option<AnyElement> {
    let trailing = picker
        .asks()
        .zip(state.runtime.clone())
        .map(|(asks, runtime)| {
            let set_mode = asks.set_mode.clone();
            let pick = move |mode, cx: &mut App| set_mode.send(SetMode(mode), cx);
            modes::picker_control(runtime, pick, cx)
        });
    let has_controls = |choice: &ModelChoice| {
        let placed = model_picker::layout(&choice.options);
        placed.speed.is_some() || placed.ultracode.is_some()
    };
    if trailing.is_none() && !state.models.iter().any(has_controls) {
        return None;
    }
    let theme = cx.theme();
    let picked = state.picked_choice();
    let placed = picked
        .map(|(_, choice)| model_picker::layout(&choice.options))
        .unwrap_or_default();
    let selection = picked.map(|(selection, _)| selection);
    let speed = placed
        .speed
        .zip(selection)
        .map(|(speed, selection)| speed_control(speed, selection, weak, cx));
    let ultracode = placed
        .ultracode
        .zip(selection)
        .map(|(flag, selection)| ultracode_control(flag, selection, weak, cx));
    let footer = h_flex()
        .flex_none()
        .flex_wrap()
        // As high for a model without them, so picking one resizes nothing.
        .min_h(px(FOOTER_HEIGHT))
        .gap_2()
        .px_3()
        .py_2()
        .border_t_1()
        .border_color(rule(cx))
        .bg(tint(cx))
        .child(
            h_flex()
                .gap_2()
                .capture_any_mouse_down(keep_search_focus(picker, cx))
                .children(speed)
                .children(ultracode),
        )
        .child(div().flex_1())
        .children(trailing)
        .text_color(theme.foreground);
    Some(footer.into_any_element())
}

/// One segment of a bar control, upstream's `FOOTER_SEGMENT`.
fn segment(
    id: impl Into<ElementId>,
    checked: bool,
    first: bool,
    last: bool,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let radius = theme.radius;
    h_flex()
        .id(id)
        .h_6()
        .px_2()
        .gap_1()
        .justify_center()
        .text_xs()
        .cursor_pointer()
        .when(first, |this| this.rounded_l(radius))
        .when(last, |this| this.rounded_r(radius))
        .text_color(if checked {
            theme.foreground
        } else {
            theme.muted_foreground
        })
        .when(checked, |this| this.bg(theme.input.opacity(0.72)))
        .hover(|style| style.text_color(theme.foreground))
}

/// The tray a bar control's segments sit in.
fn tray(cx: &App) -> Div {
    h_flex()
        .p(px(2.))
        .rounded(px(look::RADIUS_LG))
        .bg(cx.theme().input.opacity(0.4))
}

/// Standard and Fast: a provider's service tiers, or Claude's Fast mode.
fn speed_control(
    speed: &OptionDescriptor,
    selection: &ModelSelection,
    weak: &WeakEntity<ModelPicker>,
    cx: &App,
) -> AnyElement {
    let mp = t(cx).model_picker;
    let id = speed.id.clone();
    let choices: Vec<(String, String, bool)> = match &speed.kind {
        OptionKind::Boolean => {
            let on = models::option_value(selection, speed) == OptionValue::Flag(true);
            vec![
                ("false".into(), mp.speed_standard.into(), !on),
                ("true".into(), mp.speed_fast.into(), on),
            ]
        }
        _ => model_picker::offered_choices(speed)
            .into_iter()
            .map(|choice| {
                (
                    choice.id.clone(),
                    choice_name(cx, &speed.id, &choice.id, &choice.label),
                    option_is(selection, speed, &choice.id),
                )
            })
            .collect(),
    };
    let count = choices.len();
    let flag = speed.kind == OptionKind::Boolean;
    tray(cx)
        .children(
            choices
                .into_iter()
                .enumerate()
                .map(|(at, (value, label, checked))| {
                    let (weak, id) = (weak.clone(), id.clone());
                    let fast = if flag {
                        value == "true"
                    } else {
                        value != "default"
                    };
                    segment(("speed", at), checked, at == 0, at + 1 == count, cx)
                        .when(fast, |this| this.child(Icon::new(Lucide::Zap).size_3()))
                        .child(label)
                        .on_click(move |_, _, cx| {
                            let value = if flag {
                                OptionValue::Flag(value == "true")
                            } else {
                                OptionValue::Choice(value.clone())
                            };
                            let _ = weak.update(cx, |this, cx| this.set_option(&id, value, cx));
                        })
                }),
        )
        .into_any_element()
}

/// Ultracode, on or off.
fn ultracode_control(
    flag: &OptionDescriptor,
    selection: &ModelSelection,
    weak: &WeakEntity<ModelPicker>,
    cx: &App,
) -> AnyElement {
    let on = models::option_value(selection, flag) == OptionValue::Flag(true);
    let (weak, id) = (weak.clone(), flag.id.clone());
    tray(cx)
        .child(
            segment("ultracode", on, true, true, cx)
                .child(Icon::new(Lucide::Workflow).size_3())
                .child(option_name(cx, &flag.id, &flag.label))
                .on_click(move |_, _, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.set_option(&id, OptionValue::Flag(!on), cx)
                    });
                }),
        )
        .into_any_element()
}

fn provider_for<'a>(state: &'a ModelPickerState, id: &str) -> Option<&'a ServerProvider> {
    state
        .providers
        .iter()
        .find(|provider| provider.instance_id == id)
}

fn google_signed_out(provider: &ServerProvider) -> bool {
    provider.driver.as_deref() == Some("antigravity")
        && provider
            .auth
            .as_ref()
            .is_some_and(|auth| auth.status == AuthStatus::Unauthenticated)
}

fn google_account_detail(provider: &ServerProvider, cx: &App) -> Option<SharedString> {
    if google_signed_out(provider) {
        return Some(t(cx).model_picker.google_sign_in.into());
    }
    let identity = accounts::google_identity(provider)?;
    match (identity.email, identity.plan) {
        (Some(email), Some(plan)) => Some(format!("{email} ({plan})").into()),
        (Some(value), None) | (None, Some(value)) => Some(value.to_owned().into()),
        (None, None) => None,
    }
}

/// A provider's mark, with its account's initials at its corner when
/// another account of the same agent is listed, as upstream's instance
/// badge tells a ChatGPT account from another.
fn instance_icon(
    models: &[ModelChoice],
    driver: Option<&str>,
    name: &str,
    size: f32,
    cx: &App,
) -> AnyElement {
    let icon = provider_icon(driver, size, cx);
    let listed = model_picker::providers(models)
        .into_iter()
        .map(|choice| choice.driver.as_deref());
    let initials = tern_providers::accounts::initials(name);
    if initials.is_empty() || !tern_providers::accounts::shows_badge(driver, listed) {
        return icon;
    }
    let theme = cx.theme();
    div()
        .relative()
        .flex_none()
        .size(px(size))
        .child(icon)
        .child(
            div()
                .absolute()
                .right(px(-4.))
                .bottom(px(-4.))
                .h(px(12.))
                .min_w(px(12.))
                .px(px(2.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .text_color(theme.muted_foreground)
                .text_size(px(7.))
                .font_semibold()
                .line_height(px(8.))
                .child(initials),
        )
        .into_any_element()
}
