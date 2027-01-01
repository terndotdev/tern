//! Answering the approvals and questions the provider waits on. An
//! approval's row is `tern_conversation_view::approvals` and the question
//! banner `tern_conversation_view::question_banner`; which question shows and
//! what was given for each the state knows. The composer holds the answer to
//! the one that shows.

use tern_conversation_view::question_banner::QuestionAsk;

use super::*;
use crate::state::{AnswerAsk, ShownQuestion};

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

    /// The question shown, as a banner attached above the composer.
    pub(super) fn render_question_banner(&self, cx: &App) -> Option<AnyElement> {
        let (shown, stream) = (self.question()?, self.talk.stream()?);
        let asks = self.asks.with(move |ask| {
            let answer = match ask {
                QuestionAsk::Fold(question) => AnswerAsk::Fold(question),
                QuestionAsk::Pick { question, value } => AnswerAsk::Pick { question, value },
            };
            PaneAsk::Talk(stream, TalkAsk::Answer(answer))
        });
        Some(question_banner::banner(
            shown,
            &self.question_focus,
            &asks,
            cx,
        ))
    }
}
