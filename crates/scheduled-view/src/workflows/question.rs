//! What a person decides about the open run: the answers to its questions,
//! whether it goes on after a pause, and whether it ends. Ported from the
//! question and the pause in upstream's `WorkflowRunFeed`.
//!
//! - A question can be read and answered here alone: it comes with what the
//!   steps before it said and with their threads, in the order Tab goes
//!   through them.
//! - What is sent waits for the server. Meanwhile nothing else can be sent
//!   for the same question, and one that is closed says who decided what.
//! - What was written stays with the workflows' state, so it outlives this
//!   view (`tern_scheduled::workflows::state::decisions`).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::text::TextViewState;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::ids::{WorkflowQuestionId, WorkflowRunId};
use tern_scheduled::workflows::names::Names;
use tern_scheduled::workflows::state::decisions::{Finding, Stage};

use super::stops::Stops;
use super::{Host, names};

mod card;
mod choices;
mod course;
mod text;

pub(super) use course::cancel_button;

/// The field a reason is written in.
struct Reason {
    input: Entity<InputState>,
    _typed: Subscription,
}

/// What a step said, as Markdown.
struct Said {
    source: String,
    view: Entity<TextViewState>,
    _clamped: Subscription,
}

/// A step's result under one of the questions.
type SaidBy = (WorkflowQuestionId, String);

/// The open run's questions, and above them why it is paused and what failed.
/// Empty when there is none of it.
pub(super) struct Decisions {
    app: Rc<dyn Host>,
    reasons: HashMap<WorkflowQuestionId, Reason>,
    said: HashMap<SaidBy, Said>,
    /// The results shown in full.
    whole: HashSet<SaidBy>,
    /// What the fields show while they are empty, in the window's language.
    placeholder: &'static str,
    stops: Rc<Stops>,
}

impl Decisions {
    pub(super) fn new(app: Rc<dyn Host>, stops: Rc<Stops>) -> Self {
        Self {
            app,
            reasons: HashMap::new(),
            said: HashMap::new(),
            whole: HashSet::new(),
            placeholder: "",
            stops,
        }
    }

    /// Makes a field for each reason that is being written and a view for
    /// each result, and lets go of those that are gone.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = text::t(cx).reason_placeholder;
        if self.placeholder != placeholder {
            self.placeholder = placeholder;
            for reason in self.reasons.values() {
                reason.input.update(cx, |input, cx| {
                    input.set_placeholder(placeholder, window, cx)
                });
            }
        }
        let mut reasons = Vec::new();
        let mut said = Vec::new();
        let mut kept = HashSet::new();
        let app = self.app.clone();
        if let Some(workflows) = app.workflows(cx) {
            for (question, stage) in workflows.asked() {
                if !matches!(stage, Stage::Open | Stage::Sent(_)) {
                    continue;
                }
                let id = &question.question_id;
                if let Some(draft) = workflows.draft(id)
                    && !self.reasons.contains_key(id)
                {
                    reasons.push((id.clone(), draft.reason().to_owned()));
                }
                for evidence in workflows.evidence(question) {
                    let Finding::Text(text) = evidence.result else {
                        continue;
                    };
                    let key = (id.clone(), evidence.step.to_owned());
                    if self.said.get(&key).is_none_or(|said| said.source != text) {
                        said.push((key.clone(), text.into_owned()));
                    }
                    kept.insert(key);
                }
            }
            self.reasons.retain(|id, _| workflows.draft(id).is_some());
        }
        for (id, reason) in reasons {
            let field = self.reason_field(id.clone(), reason, window, cx);
            self.reasons.insert(id, field);
        }
        self.said.retain(|key, _| kept.contains(key));
        self.whole.retain(|key| kept.contains(key));
        for (key, source) in said {
            let view = cx.new(|cx| TextViewState::markdown(&source, cx));
            // Whether it all fits is known once it is drawn.
            let clamped = cx.observe(&view, |_, _, cx| cx.notify());
            self.said.insert(
                key,
                Said {
                    source,
                    view,
                    _clamped: clamped,
                },
            );
        }
    }

    fn reason_field(
        &self,
        question: WorkflowQuestionId,
        reason: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Reason {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(self.placeholder)
                .default_value(reason)
        });
        let app = self.app.clone();
        let typed = cx.subscribe_in(&input, window, move |_, input, event, window, cx| {
            let (app, question) = (app.clone(), question.clone());
            match event {
                InputEvent::Change => {
                    let reason = input.read(cx).value().to_string();
                    cx.defer(move |cx| app.write_reason(&question, reason, cx));
                }
                // Sends what was picked before it had its reason.
                InputEvent::PressEnter { .. } => window.defer(cx, move |_, cx| {
                    let draft = app
                        .workflows(cx)
                        .filter(|workflows| workflows.can_decide())
                        .and_then(|workflows| workflows.draft(&question));
                    let picked = draft.and_then(|draft| draft.picked()).map(str::to_owned);
                    if let Some(picked) = picked {
                        app.answer(&question, &picked, cx);
                    }
                }),
                InputEvent::Focus | InputEvent::Blur => {}
            }
        });
        Reason {
            input,
            _typed: typed,
        }
    }

    /// What the parts of `run` are called.
    fn names<'a>(&self, run: &WorkflowRunId, cx: &'a App) -> Names<'a> {
        let run = self
            .app
            .workflows(cx)
            .and_then(|workflows| workflows.run(run));
        names(run.map_or("", |run| &run.workflow), cx)
    }

    /// What the first of the fields holds.
    #[cfg(test)]
    pub(super) fn written(&self, cx: &App) -> Option<String> {
        let reason = self.reasons.values().next()?;
        Some(reason.input.read(cx).value().to_string())
    }

    /// Goes to the field for `question`'s reason, where the user is to write.
    fn write(
        &mut self,
        question: &WorkflowQuestionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.follow(window, cx);
        if let Some(reason) = self.reasons.get(question) {
            reason.input.update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }
}

impl Render for Decisions {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.follow(window, cx);
        let app = self.app.clone();
        let Some(workflows) = app.workflows(cx) else {
            return v_flex();
        };
        let mut cards: Vec<AnyElement> = Vec::new();
        cards.extend(self.render_pause(workflows, cx));
        cards.extend(self.render_failures(workflows, cx));
        let questions = workflows.asked().into_iter();
        cards.extend(
            questions.map(|(question, stage)| self.render_question(workflows, question, stage, cx)),
        );
        let any = !cards.is_empty();
        let cards = v_flex().w_full().gap_3().children(cards);
        if any { cards.pb_4() } else { cards }
    }
}
