//! A question: what to go by, its choices and the reason for one, or how it
//! was decided.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::text::TextView;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::Timestamp;
use tern_core::timestamps::{self, Ago};
use tern_protocol::workflow::{WorkflowChoice, WorkflowDecision, WorkflowQuestion};
use tern_scheduled::workflows::state::decisions::{Evidence, Finding, Stage};
use tern_scheduled::workflows::state::{Standing, Workflows};
use tern_scheduled::workflows::{Command, Failure};
use tern_ui::look::{self, Lucide, SkeletonShape};

use super::Decisions;
use super::text::t;

/// How much of a step's result shows until the user asks for all of it.
const RESULT_LINES: usize = 4;
/// The widest a choice's description goes, upstream's `max-w-60`.
const CHOICE_WIDTH: f32 = 240.;

/// A box of the run's page, tinted with `color`.
pub(super) fn tinted(color: Hsla) -> Div {
    v_flex()
        .w_full()
        .px_3()
        .py_2p5()
        .gap_2()
        .rounded(px(look::RADIUS_LG))
        .border_1()
        .border_color(color.opacity(0.3))
        .bg(color.opacity(0.08))
}

/// `line` in secondary text, its names in ‘ ’ as the screen shows them.
pub(super) fn aside(line: &str, cx: &App) -> Div {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(look::with_code(line, cx))
}

/// `line` about something that went wrong.
pub(super) fn complaint(line: String, cx: &App) -> Stateful<Div> {
    h_flex()
        .id("complaint")
        .role(Role::Alert)
        .aria_label(line.clone())
        .items_start()
        .gap_1p5()
        .text_xs()
        .child(
            Icon::new(Lucide::CircleAlert)
                .size_3p5()
                .flex_none()
                .mt_0p5()
                .text_color(cx.theme().danger),
        )
        .child(div().flex_1().min_w_0().child(line))
}

impl Decisions {
    pub(super) fn render_question(
        &self,
        workflows: &Workflows,
        question: &WorkflowQuestion,
        stage: Stage<'_>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let card = match stage {
            Stage::Open => self.render_open(workflows, question, None, cx),
            Stage::Sent(command) => self.render_open(workflows, question, Some(command), cx),
            Stage::Decided { decision, own } => {
                render_decided(workflows, question, decision, own, cx)
            }
            Stage::RunEnded => render_closed(question, t(cx).run_ended, cx),
            Stage::Closed => render_closed(question, t(cx).closed, cx),
        };
        let id = SharedString::from(format!("workflow-question-{}", question.question_id));
        let selector = id.to_string();
        card.id(id)
            .debug_selector(|| selector)
            .role(Role::Group)
            .aria_label(question.title.clone())
            .into_any_element()
    }

    /// A question that waits for an answer, or for the server to take the one
    /// that was `sent`.
    fn render_open(
        &self,
        workflows: &Workflows,
        question: &WorkflowQuestion,
        sent: Option<&Command>,
        cx: &Context<Self>,
    ) -> Div {
        let text = t(cx);
        let theme = cx.theme();
        let can_answer = sent.is_none() && workflows.can_decide();
        let asked = question.asked_at.parse().ok();
        let asked = asked.map(|at| (text.asked)(Ago::between(at, Timestamp::now())));
        let closes = question.deadline.as_ref().and_then(|at| at.parse().ok());
        let closes = closes.map(|at| {
            let when = timestamps::ahead_now(at, tern_ui::text::locale(cx));
            aside(&(text.closes)(&when), cx)
        });
        let picked = match sent {
            Some(Command::Answer(answer)) => Some(answer.choice.as_str()),
            _ => workflows
                .draft(&question.question_id)
                .and_then(|draft| draft.picked()),
        };
        let choices = question.choices.iter().enumerate().map(|(index, choice)| {
            // One stands out: what was picked, and the first until then.
            let is_picked = picked == Some(choice.value.as_str());
            let filled = is_picked || picked.is_none() && index == 0;
            self.render_choice(question, choice, filled, is_picked, can_answer, cx)
        });
        tinted(theme.warning)
            .child(
                h_flex()
                    .gap_1p5()
                    .text_xs()
                    .child(
                        Icon::new(Lucide::MessageCircleQuestionMark)
                            .size_3p5()
                            .flex_none()
                            .text_color(theme.warning),
                    )
                    .child(
                        div()
                            .font_medium()
                            .text_color(theme.warning)
                            .child(text.needs_you),
                    )
                    .children(
                        asked.map(|asked| div().text_color(theme.muted_foreground).child(asked)),
                    ),
            )
            .child(title(question))
            .children(question.text.as_ref().map(|body| {
                let id = format!("workflow-question-text-{}", question.question_id);
                let body = SharedString::from(body.clone());
                let body = TextView::markdown(SharedString::from(id), body);
                div().text_sm().child(web_links(body))
            }))
            .children(self.render_evidence(workflows, question, cx))
            .child(
                h_flex()
                    .flex_wrap()
                    .items_start()
                    .mt_1()
                    .gap_2()
                    .children(choices),
            )
            .child(self.render_reason(workflows, question, can_answer, cx))
            .children(closes)
            .children(self.render_progress(workflows, question, sent, cx))
    }

    fn render_choice(
        &self,
        question: &WorkflowQuestion,
        choice: &WorkflowChoice,
        filled: bool,
        picked: bool,
        enabled: bool,
        cx: &Context<Self>,
    ) -> Div {
        let id = format!("workflow-choice-{}-{}", question.question_id, choice.value);
        let label = match &choice.description {
            Some(description) => format!("{}. {description}", choice.value),
            None => choice.value.clone(),
        };
        let (app, view) = (self.app.clone(), cx.weak_entity());
        let (asked, value) = (question.question_id.clone(), choice.value.clone());
        let button = Button::new(SharedString::from(id.clone()))
            .small()
            .map(|button| match filled {
                true => button.primary(),
                false => button.outline(),
            })
            .label(choice.value.clone())
            .accessibility_label(label)
            .selected(picked)
            .disabled(!enabled)
            .on_click(move |_, window, cx| {
                app.answer(&asked, &value, cx);
                let draft = app
                    .workflows(cx)
                    .and_then(|workflows| workflows.draft(&asked));
                if draft.is_some_and(|draft| draft.unexplained().is_some()) {
                    // The view outlives its buttons.
                    let _ = view.update(cx, |view, cx| view.write(&asked, window, cx));
                }
            });
        v_flex()
            .items_start()
            .gap_1()
            .max_w(px(CHOICE_WIDTH))
            .child(self.stops.button(id, button, cx))
            .children(choice.description.as_ref().map(|description| {
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(description.clone())
            }))
    }

    /// The reason for the answer, once the user starts one or a choice needs
    /// it.
    fn render_reason(
        &self,
        workflows: &Workflows,
        question: &WorkflowQuestion,
        can_answer: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let text = t(cx);
        let id = &question.question_id;
        // What was sent stays as it was. Without a connection the user can go
        // on writing.
        let sent = workflows.is_deciding(id);
        let (Some(draft), Some(reason)) = (workflows.draft(id), self.reasons.get(id)) else {
            let (app, view, asked) = (self.app.clone(), cx.weak_entity(), id.clone());
            let id = format!("workflow-add-reason-{id}");
            let button = Button::new(SharedString::from(id.clone()))
                .ghost()
                .xsmall()
                .icon(Lucide::Plus)
                .label(text.add_reason)
                .disabled(sent)
                .on_click(move |_, window, cx| {
                    app.write_reason(&asked, String::new(), cx);
                    // The view outlives its buttons.
                    let _ = view.update(cx, |view, cx| view.write(&asked, window, cx));
                });
            return h_flex()
                .child(self.stops.button(id, button, cx))
                .into_any_element();
        };
        let note = match (draft.unexplained(), draft.picked()) {
            _ if draft.is_too_long() => Some(text.reason_too_long.to_owned()),
            (Some(choice), _) => Some((text.needs_reason)(choice)),
            (None, Some(choice)) if can_answer => Some((text.enter_sends)(choice)),
            _ => None,
        };
        let field = Input::new(&reason.input)
            .small()
            .aria_label((text.reason_for)(&question.title))
            .disabled(sent);
        let focus = reason.input.focus_handle(cx);
        v_flex()
            .w_full()
            .gap_1()
            .child(
                self.stops
                    .field(format!("workflow-reason-{id}"), focus, field),
            )
            .children(note.map(|note| aside(&note, cx)))
            .into_any_element()
    }

    /// What the server makes of the answer, or why none can be sent.
    fn render_progress(
        &self,
        workflows: &Workflows,
        question: &WorkflowQuestion,
        sent: Option<&Command>,
        cx: &Context<Self>,
    ) -> Option<AnyElement> {
        let text = t(cx);
        if let Some(sent) = sent {
            let line = match sent {
                Command::Answer(answer) => (text.sending)(&answer.choice),
                _ => text.cancelling.to_owned(),
            };
            return Some(working(line, cx));
        }
        let failure = workflows
            .failed_answer(&question.question_id)
            .and_then(|sent| sent.failure());
        let failure = failure.map(|failure| match failure {
            Failure::Offline => text.not_sent.to_owned(),
            Failure::Unanswered if workflows.can_decide() => text.unconfirmed_open.to_owned(),
            Failure::Unanswered => text.unconfirmed.to_owned(),
            Failure::Refused(_) | Failure::Failed(_) => (text.answer_failed)(&text.cause(failure)),
        });
        let waits = match workflows.standing() {
            Standing::Loaded => None,
            Standing::Loading => Some(text.updating),
            _ => Some(text.offline),
        };
        if failure.is_none() && waits.is_none() {
            return None;
        }
        let progress = v_flex()
            .gap_1()
            .children(failure.map(|failure| complaint(failure, cx)))
            .children(waits.map(|waits| aside(waits, cx)));
        Some(progress.into_any_element())
    }

    /// What the steps before the question said, with their threads.
    fn render_evidence(
        &self,
        workflows: &Workflows,
        question: &WorkflowQuestion,
        cx: &Context<Self>,
    ) -> Option<Div> {
        let evidence = workflows.evidence(question);
        if evidence.is_empty() {
            return None;
        }
        let text = t(cx);
        let theme = cx.theme();
        let unread = workflows
            .open_run()
            .is_some_and(|open| open.detail().is_none() && open.failure().is_some());
        Some(
            v_flex()
                .w_full()
                .gap_1p5()
                .child(
                    div()
                        .text_xs()
                        .font_medium()
                        .text_color(theme.muted_foreground)
                        .child(text.evidence),
                )
                .children(unread.then(|| aside(text.results_unread, cx)))
                .children(
                    evidence
                        .iter()
                        .map(|evidence| self.render_result(question, evidence, unread, cx)),
                ),
        )
    }

    fn render_result(
        &self,
        question: &WorkflowQuestion,
        evidence: &Evidence<'_>,
        unread: bool,
        cx: &Context<Self>,
    ) -> Div {
        let text = t(cx);
        let theme = cx.theme();
        let step = evidence.step;
        let id = |what: &str| {
            SharedString::from(format!("workflow-{what}-{}-{step}", question.question_id))
        };
        let thread = evidence.thread.cloned().map(|thread| {
            let app = self.app.clone();
            let label = (text.open_thread)(step);
            let button = look::row_icon_button(id("thread"), Lucide::MessageCircle, label.clone())
                .accessibility_label(label)
                .on_click(move |_, window, cx| app.open_thread(thread.clone(), window, cx));
            self.stops.button(id("thread"), button, cx)
        });
        let key = (question.question_id.clone(), step.to_owned());
        let whole = self.whole.contains(&key);
        let said = self
            .said
            .get(&key)
            .filter(|_| matches!(evidence.result, Finding::Text(_)));
        let folds = said.is_some_and(|said| whole || said.view.read(cx).is_clamped());
        let fold = folds.then(|| {
            let (label, icon, of) = match whole {
                true => (text.show_less, IconName::ChevronUp, text.show_less_of),
                false => (text.show_all, IconName::ChevronDown, text.show_all_of),
            };
            let key = key.clone();
            let button = Button::new(id("fold"))
                .ghost()
                .xsmall()
                .icon(icon)
                .label(label)
                .accessibility_label(of(step))
                .on_click(cx.listener(move |view, _, _, cx| {
                    if !view.whole.remove(&key) {
                        view.whole.insert(key.clone());
                    }
                    cx.notify();
                }));
            self.stops.button(id("fold"), button, cx)
        });
        let body = match (&evidence.result, said) {
            (Finding::Unread, _) if unread => None,
            (Finding::Unread, _) => Some(loading(text.loading_result, id("loading"), cx)),
            (Finding::Nothing, _) => Some(aside(text.no_result, cx).into_any_element()),
            (Finding::Text(_), said) => said.map(|said| {
                let view = web_links(TextView::new(&said.view));
                match whole {
                    true => view,
                    false => view.max_lines(RESULT_LINES),
                }
                .into_any_element()
            }),
        };
        v_flex()
            .w_full()
            .px_2p5()
            .py_1p5()
            .gap_1()
            .rounded(px(look::RADIUS_MD))
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(
                h_flex()
                    .min_h_5()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .font_medium()
                            .child(step.to_owned()),
                    )
                    .children(thread),
            )
            .children(body.map(|body| div().w_full().text_sm().child(body)))
            .children(fold.map(|fold| h_flex().child(fold)))
    }
}

fn title(question: &WorkflowQuestion) -> Div {
    div()
        .text_sm()
        .font_semibold()
        .child(question.title.clone())
}

fn working(line: String, cx: &App) -> AnyElement {
    h_flex()
        .id("workflow-decision-progress")
        .role(Role::Status)
        .aria_label(line.clone())
        .gap_1p5()
        .child(
            look::Spinner::new()
                .small()
                .color(cx.theme().muted_foreground),
        )
        .child(aside(&line, cx))
        .into_any_element()
}

fn loading(label: &'static str, id: SharedString, cx: &App) -> AnyElement {
    v_flex()
        .id(id)
        .role(Role::ProgressIndicator)
        .aria_label(label)
        .py_1()
        .gap_2()
        .children([0.9, 0.6].map(|width| {
            look::skeleton(SkeletonShape::Line, cx)
                .w(relative(width))
                .h_3()
        }))
        .into_any_element()
}

/// Only opens a link to the web. A step names files of its server's machine,
/// which its thread opens.
fn web_links(view: TextView) -> TextView {
    view.selectable(true).link(|link, _| {
        let web = link.url.starts_with("https://") || link.url.starts_with("http://");
        web.then(|| link.clone())
    })
}

/// How a question ended, also when it was not here.
fn render_decided(
    workflows: &Workflows,
    question: &WorkflowQuestion,
    decision: &WorkflowDecision,
    own: bool,
    cx: &App,
) -> Div {
    let text = t(cx);
    let theme = cx.theme();
    let who = match &decision.by {
        _ if own => Some(text.decided_here.to_owned()),
        Some(by) => Some((text.decided_by)(by)),
        // How it ended says that nobody answered.
        None if decision.choice.is_none() => None,
        None => Some(text.decided_elsewhere.to_owned()),
    };
    let when = timestamps::day_aware_now(&decision.at, tern_ui::text::locale(cx));
    let unused = workflows
        .failed_answer(&question.question_id)
        .and_then(|sent| match (sent.command(), sent.failure()) {
            // The connection was lost, and the answer had got through.
            (Command::Answer(answer), Some(Failure::Unanswered))
                if decision.choice.as_ref() == Some(&answer.choice) =>
            {
                None
            }
            (Command::Answer(answer), _) => Some((text.answer_unused)(&answer.choice)),
            _ => None,
        });
    let outcome = text.outcome(decision).to_owned();
    let told = match &who {
        Some(who) => format!("{outcome}. {who}"),
        None => outcome.clone(),
    };
    closed(question, cx)
        .child(
            h_flex()
                .id("workflow-decision")
                .role(Role::Status)
                .aria_label(told)
                .gap_1p5()
                .text_sm()
                .child(
                    Icon::new(Lucide::CircleCheck)
                        .size_3p5()
                        .flex_none()
                        .text_color(theme.success),
                )
                .child(div().font_medium().child(outcome)),
        )
        .children(
            decision
                .reason
                .as_ref()
                .map(|reason| div().text_sm().child(reason.clone())),
        )
        .child(
            h_flex()
                .flex_wrap()
                .gap_x_2()
                .text_xs()
                .text_color(theme.muted_foreground)
                .children(who)
                .children(when),
        )
        .children(unused.map(|unused| aside(&unused, cx)))
}

fn render_closed(question: &WorkflowQuestion, line: &'static str, cx: &App) -> Div {
    closed(question, cx).child(aside(line, cx))
}

/// The box of a question that takes no answer any more.
fn closed(question: &WorkflowQuestion, cx: &App) -> Div {
    let theme = cx.theme();
    tinted(theme.foreground)
        .border_color(theme.border)
        .bg(theme.muted)
        .child(title(question))
}
