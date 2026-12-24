//! A question's choices as the chat's question banner lists them
//! (`tern-conversation-view`'s `question_banner`): a radio, the choice over
//! what it means, and the digit that picks it.

use std::rc::Rc;

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::ids::WorkflowQuestionId;
use tern_protocol::workflow::{WorkflowChoice, WorkflowQuestion};
use tern_scheduled::workflows::names::Names;
use tern_ui::look;

use super::Decisions;
use crate::host;
use crate::workflows::Host;

/// The choices that a digit picks, 1 to 9.
const DIGITS: usize = 9;

/// Sends `choice`, or goes to the reason that it needs first.
fn choose(
    app: &Rc<dyn Host>,
    view: &WeakEntity<Decisions>,
    question: &WorkflowQuestionId,
    choice: &str,
    window: &mut Window,
    cx: &mut App,
) {
    app.answer(question, choice, cx);
    let waits = app.workflows(cx).is_some_and(|workflows| {
        let draft = workflows.draft(question);
        !workflows.is_deciding(question) && draft.and_then(|draft| draft.picked()) == Some(choice)
    });
    if waits {
        // The view outlives what is in it.
        let _ = view.update(cx, |view, cx| view.write(question, window, cx));
    }
}

impl Decisions {
    /// `card` of `question`, where the digits pick a choice while it has the
    /// focus, which a click on it gives it.
    pub(super) fn take_digits(
        &self,
        card: Stateful<Div>,
        question: &WorkflowQuestion,
        enabled: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let id = question.question_id.clone();
        let focus = self.stops.card(format!("workflow-card-{id}"), cx);
        let field = self.reasons.get(&id);
        let field = field.map(|reason| reason.input.focus_handle(cx));
        let choices = question.choices.iter().take(DIGITS);
        let choices: Vec<_> = choices.map(|choice| choice.value.clone()).collect();
        let (app, view) = (self.app.clone(), cx.weak_entity());
        card.track_focus(&focus)
            .on_key_down(move |event, window, cx| {
                let writes = field.as_ref().is_some_and(|field| field.is_focused(window));
                if !enabled || writes || event.keystroke.modifiers.modified() {
                    return;
                }
                let digit = event.keystroke.key.parse::<usize>().ok();
                let index = digit.and_then(|digit| digit.checked_sub(1));
                if let Some(choice) = index.and_then(|index| choices.get(index)) {
                    cx.stop_propagation();
                    choose(&app, &view, &id, choice, window, cx);
                }
            })
    }

    pub(super) fn render_choices(
        &self,
        question: &WorkflowQuestion,
        picked: Option<&str>,
        enabled: bool,
        cx: &Context<Self>,
    ) -> Div {
        let models = host::task_choices(cx).models;
        let names = self.names(&question.run_id, cx).with_models(&models);
        let choices = question.choices.iter().enumerate();
        // The radios stand under the question, and their rows reach past them.
        v_flex()
            .mx(px(-7.))
            .children(choices.map(|(index, choice)| {
                let picked = picked == Some(choice.value.as_str());
                self.render_choice(question, (index, choice), names, picked, enabled, cx)
            }))
    }

    fn render_choice(
        &self,
        question: &WorkflowQuestion,
        (index, choice): (usize, &WorkflowChoice),
        names: Names,
        picked: bool,
        enabled: bool,
        cx: &Context<Self>,
    ) -> Div {
        let theme = cx.theme();
        let id = format!("workflow-choice-{}-{}", question.question_id, choice.value);
        let id = SharedString::from(id);
        let focus = self.stops.focus(&id, cx);
        let name = names.choice(&choice.value).into_owned();
        let means = names.means(choice);
        let label = match &means {
            Some(means) => format!("{name}. {means}"),
            None => name.clone(),
        };
        let (hover, ring) = (theme.muted.opacity(0.3), theme.ring);
        let row = h_flex()
            .id(id.clone())
            // A press sends it, so it is a button to those who cannot see it.
            .role(Role::Button)
            .aria_label(label)
            .when(picked, |row| row.aria_toggled(accesskit::Toggled::True))
            .track_focus(&focus.clone().tab_index(0).tab_stop(enabled))
            // A press leaves the focus where it is, as one of a button does:
            // in the reason, or where a space does not send this.
            .on_any_mouse_down(|_, window, _| window.prevent_default())
            .w_full()
            .items_start()
            .gap(px(10.))
            .p_1p5()
            .rounded(px(look::RADIUS_MD))
            .border_1()
            .border_color(transparent_black())
            .focus_visible(move |style| style.border_color(ring))
            .text_color(match picked {
                true => theme.foreground,
                false => theme.foreground.opacity(0.7),
            })
            .map(|row| {
                if !enabled {
                    return row.opacity(0.5);
                }
                let (app, view) = (self.app.clone(), cx.weak_entity());
                let (question, choice) = (question.question_id.clone(), choice.value.clone());
                row.cursor_pointer()
                    .when(!picked, |row| row.hover(move |style| style.bg(hover)))
                    .on_click(move |_, window, cx| {
                        choose(&app, &view, &question, &choice, window, cx)
                    })
            })
            .child(h_flex().flex_none().h_5().child(radio(picked, cx)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(div().text_sm().font_medium().child(name))
                    .children(means.map(|means| {
                        div()
                            .text_size(px(11.))
                            .text_color(theme.muted_foreground)
                            .child(means.into_owned())
                    })),
            )
            .children((index < DIGITS).then(|| digit(index + 1, cx)));
        self.stops.stop(id, focus, row)
    }
}

fn radio(picked: bool, cx: &App) -> Div {
    let theme = cx.theme();
    let mark = h_flex().size_4().justify_center().rounded_full().border_1();
    if !picked {
        return mark.border_color(theme.foreground.opacity(0.55));
    }
    let dot = div().size(px(6.)).rounded_full();
    mark.border_color(theme.primary)
        .bg(theme.primary)
        .child(dot.bg(theme.primary_foreground))
}

/// The key that picks a choice.
fn digit(digit: usize, cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .flex_none()
        .min_w_5()
        .h_5()
        .px_1()
        .justify_center()
        .rounded(px(4.))
        .bg(theme.foreground.opacity(0.07))
        .text_xs()
        .font_medium()
        .text_color(theme.muted_foreground)
        .child(digit.to_string())
}
