//! Answering the approvals and questions the provider waits on. An
//! approval's row is `tern_conversation_view::approvals` and the question
//! banner `tern_conversation_view::question_banner`; which question shows and
//! what was given for each the state knows. The composer holds the answer to
//! the one that shows, and hands it over as the user goes on from it.
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use super::*;
use crate::state::{AnswerAsk, AnswerStep, QuestionKey, ShownQuestion};

impl ThreadView {
    pub(super) fn respond(
        &mut self,
        request: RuntimeRequestId,
        decision: ApprovalDecision,
        cx: &mut Context<Self>,
    ) {
        self.ask(
            TalkAsk::Answer(AnswerAsk::Respond { request, decision }),
            cx,
        );
    }

    /// The question that waits for its answer in the composer.
    pub(super) fn question(&self) -> Option<&ShownQuestion> {
        self.talk.question()
    }

    /// Takes what is typed in the composer as the answer to the question
    /// shown, when it takes typed answers.
    pub(super) fn type_answer(&self, text: &str, cx: &mut Context<Self>) {
        if let Some(shown) = self.question() {
            let typed = AnswerAsk::Type {
                question: shown.active.key(),
                text: text.to_owned(),
            };
            self.ask(TalkAsk::Answer(typed), cx);
        }
    }

    /// Picks `value` for the question shown, as a click or a digit key does.
    fn pick_option(&self, value: String, cx: &mut Context<Self>) {
        if let Some(shown) = self.question() {
            let question = shown.active.key();
            self.ask(TalkAsk::Answer(AnswerAsk::Pick { question, value }), cx);
        }
    }

    /// Moves on from the question shown: to the next one, or, after the
    /// last, sends the answers.
    pub(crate) fn advance_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_question(AnswerStep::Next, window, cx);
    }

    /// Goes back to the question before the one shown.
    pub(super) fn previous_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_question(AnswerStep::Previous, window, cx);
    }

    /// Hands the answer to the question shown over, and has the composer hold that of the one
    /// at `step` from it.
    fn leave_question(&mut self, step: AnswerStep, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(shown), Some(stream)) = (self.question(), self.talk.stream()) else {
            return;
        };
        let question = shown.active.key();
        let composed = self.text_composed(window, cx);
        cx.emit(ThreadViewEvent::LeaveQuestion {
            stream,
            question,
            step,
            composed,
            files: self.held.attachments.items().to_vec(),
        });
    }

    /// Asks for the answer that was refused, for as much of it as the composer has room for.
    pub(crate) fn answer_refused(&mut self, cx: &mut Context<Self>) {
        if self.held.attachments.is_empty() {
            let text = self.held.text(cx).is_empty();
            self.ask(TalkAsk::Answer(AnswerAsk::BringBack { text }), cx);
        }
    }

    /// Whether the question shown can move on, or be sent when it is the
    /// last, as it stands.
    pub(super) fn question_can_advance(&self, shown: &ShownQuestion) -> bool {
        let files = &self.held.attachments;
        let moves_on = if files.any_ready() {
            shown.moves_on_with_files
        } else {
            shown.moves_on
        };
        moves_on && !files.preparing()
    }

    /// Picks an option of the question shown with its digit, 1 to 9, while
    /// the composer does not have focus, as upstream's shortcuts.
    pub(super) fn question_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.modifiers.modified()
            || self.held.field.read(cx).focus_handle(cx).is_focused(window)
        {
            return;
        }
        let Some(shown) = self.question().filter(|shown| !shown.folded) else {
            return;
        };
        if let Some(value) = shown.active.option_for_key(&event.keystroke.key) {
            let value = value.to_owned();
            cx.stop_propagation();
            self.pick_option(value, cx);
        }
    }

    /// The question shown, as a banner attached above the composer, drawn
    /// by `tern_conversation_view::question_banner`.
    pub(super) fn render_question_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let shown = self.question()?;
        Some(question_banner::banner(
            &shown.active,
            shown.folded,
            shown.draft.as_ref(),
            shown.responding,
            &self.question_focus,
            &cx.weak_entity(),
            cx,
        ))
    }
}

/// What the question banner asks of the thread view.
impl question_banner::Host for ThreadView {
    fn toggle_question_fold(&mut self, key: QuestionKey, cx: &mut Context<Self>) {
        self.ask(TalkAsk::Answer(AnswerAsk::Fold(key)), cx);
    }

    fn option_clicked(&mut self, value: String, window: &mut Window, cx: &mut Context<Self>) {
        self.question_focus.focus(window, cx);
        self.pick_option(value, cx)
    }

    fn question_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        ThreadView::question_key(self, event, window, cx);
    }
}
