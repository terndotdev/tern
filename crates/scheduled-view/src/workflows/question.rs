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
use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::ids::{WorkflowQuestionId, WorkflowRunId};
use tern_scheduled::workflows::names::Names;
use tern_scheduled::workflows::state::Workflows;
use tern_scheduled::workflows::state::decisions::{Finding, Stage};

use super::inspector::Asks;
use super::said::Said;
use super::stops::Stops;
use super::{Link, names};

mod card;
mod choices;
mod course;
pub(super) mod text;

pub(super) use card::{aside, complaint, tinted};
pub use course::failure_note;
pub(super) use course::{
    cancel_button, confirm_cancel, course, failure_card, is_sent, pause_button,
};

/// How much [`Decisions`] shows of the open run.
pub(super) fn asks(workflows: &Workflows) -> Asks {
    let waits = |stage: &Stage| matches!(stage, Stage::Open | Stage::Sent(_));
    let questions = workflows.asked();
    let open = questions.iter().filter(|(_, stage)| waits(stage)).count();
    Asks {
        open: usize::from(course::paused(workflows).is_some()) + workflows.failures().len() + open,
        closed: questions.len() - open,
    }
}

/// The field a reason is written in.
struct Reason {
    input: Entity<InputState>,
    _typed: Subscription,
}

/// A step's result under one of the questions.
type SaidBy = (WorkflowQuestionId, String);

/// The open run's questions, and above them why it is paused and what failed.
/// Empty when there is none of it.
pub(super) struct Decisions {
    app: Rc<Link>,
    /// The question whose reason the user is to write, until its field is there.
    writes: Option<WorkflowQuestionId>,
    reasons: HashMap<WorkflowQuestionId, Reason>,
    said: HashMap<SaidBy, Said>,
    /// What the fields show while they are empty, in the window's language.
    placeholder: &'static str,
    pub(super) stops: Rc<Stops>,
}

impl Decisions {
    /// The server of `link` can ask the same as the one before, but what was written there is
    /// not for it. That is in the drafts of its own, which the fields are made from again.
    pub(super) fn ask_by(&mut self, link: Rc<Link>) {
        if self.app.of() != link.of() {
            self.reasons.clear();
            self.writes = None;
        }
        self.app = link;
    }

    pub(super) fn new(app: Rc<Link>, stops: Rc<Stops>) -> Self {
        Self {
            app,
            writes: None,
            reasons: HashMap::new(),
            said: HashMap::new(),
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
                let names = self.names(&question.run_id, cx);
                for evidence in workflows.evidence(question) {
                    let Finding::Text(text) = evidence.result else {
                        continue;
                    };
                    let words = names.text(&text);
                    let key = (id.clone(), evidence.step.to_owned());
                    let before = self.said.get(&key);
                    if before.is_none_or(|said| said.source() != words.text) {
                        said.push((key.clone(), words.into_owned()));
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
        let field = self.writes.as_ref().and_then(|id| self.reasons.get(id));
        if let Some(reason) = field {
            reason.input.update(cx, |input, cx| input.focus(window, cx));
            self.writes = None;
        }
        self.said.retain(|key, _| kept.contains(key));
        for (key, words) in said {
            let said = Said::new(words, self.said.get(&key), cx);
            self.said.insert(key, said);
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
        let typed = cx.subscribe_in(&input, window, move |_, input, event, _, cx| {
            let (app, question) = (app.clone(), question.clone());
            match event {
                InputEvent::Change => {
                    let reason = input.read(cx).value().to_string();
                    app.write_reason(&question, reason, cx);
                }
                // Sends what was picked before it had its reason.
                InputEvent::PressEnter { .. } => {
                    let draft = app
                        .workflows(cx)
                        .filter(|workflows| workflows.can_decide())
                        .and_then(|workflows| workflows.draft(&question));
                    let picked = draft.and_then(|draft| draft.picked()).map(str::to_owned);
                    if let Some(picked) = picked {
                        app.answer(&question, &picked, cx);
                    }
                }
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

    /// Whether each result was last drawn with a button for the rest of it if
    /// it needs one ([`Said::is_settled`]).
    pub(super) fn is_settled(&self, cx: &App) -> bool {
        self.said.values().all(|said| said.is_settled(cx))
    }

    /// What the first of the fields holds.
    #[cfg(test)]
    pub(super) fn written(&self, cx: &App) -> Option<String> {
        let reason = self.reasons.values().next()?;
        Some(reason.input.read(cx).value().to_string())
    }

    /// Goes to the field for `question`'s reason, where the user is to write, once it is
    /// there.
    fn write(&mut self, question: &WorkflowQuestionId, cx: &mut Context<Self>) {
        self.writes = Some(question.clone());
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
