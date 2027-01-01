//! Answering the approvals and questions the provider waits on. An
//! approval's row is `tern_conversation_view::approvals` and the question
//! banner `tern_conversation_view::question_banner`; which question shows and
//! what was given for each the state knows. The composer holds the answer to
//! the one that shows.
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use super::*;
use crate::state::{AnswerAsk, QuestionKey, ShownQuestion};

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

    /// Picks `value` for the question shown, as a click or a digit key does.
    fn pick_option(&self, value: String, cx: &mut Context<Self>) {
        if let Some(shown) = self.question() {
            let question = shown.active.key();
            self.ask(TalkAsk::Answer(AnswerAsk::Pick { question, value }), cx);
        }
    }

    /// Picks an option of the question shown with its digit, 1 to 9, while
    /// the composer does not have focus, as upstream's shortcuts.
    pub(super) fn question_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.modifiers.modified() || self.composer.read(cx).is_focused(window, cx) {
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
