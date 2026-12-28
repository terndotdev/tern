//! Answering the approvals and questions the provider waits on. An
//! approval's row is `tern_conversation_view::approvals` and the question
//! banner `tern_conversation_view::question_banner`; which question shows and
//! what was given for each is `tern_conversation::questions::Answering`.
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use super::*;

impl ThreadView {
    pub(super) fn respond(
        &mut self,
        request: RuntimeRequestId,
        decision: ApprovalDecision,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        if !self.responding.insert(request.clone()) {
            return;
        }
        self.command_error = None;
        cx.emit(ThreadViewEvent::Dispatch(command::respond_to_approval(
            thread, request, decision,
        )));
        cx.notify();
    }

    /// Sends the answers to `request`, once every question that needs one
    /// has it.
    fn answer(&mut self, request: RuntimeRequestId, cx: &mut Context<Self>) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        let pending = self.conversation.thread.pending_questions();
        let Some(answers) = self.answering.answers(&pending, &request) else {
            return;
        };
        if !self.responding.insert(request.clone()) {
            return;
        }
        self.command_error = None;
        // The question shown has the composer's files. They leave it with
        // the answer, and come back should it fail.
        if let Some(active) = self
            .answering
            .active(&pending)
            .filter(|active| active.request == request)
        {
            self.answering
                .put_away(&active, self.held.attachments.take());
        }
        // The files attached to each answer go with it, as upstream's
        // `attachmentsByQuestionId`.
        let attached: Vec<(String, Vec<Outgoing>)> = answers
            .keys()
            .filter_map(|question| {
                let items = self.answering.attached(&request, question).to_vec();
                let (_, outgoing) = attach::Attachments::from_items(items).outgoing("");
                (!outgoing.is_empty()).then(|| (question.clone(), outgoing))
            })
            .collect();
        cx.emit(ThreadViewEvent::Answer(
            command::answer_questions(thread, request, answers),
            attached,
        ));
        cx.notify();
    }

    /// Gives each pending question its starting draft, and notes whether the
    /// composer holds files for the answer to the one shown.
    pub(super) fn prepare_questions(&mut self) {
        self.answering.prepare(
            &self.conversation.thread.pending_questions(),
            self.held.attachments.any_ready(),
        );
    }

    /// The question shown, with its place among its request's questions.
    pub(super) fn active_question(&self) -> Option<ActiveQuestion> {
        self.answering
            .active(&self.conversation.thread.pending_questions())
    }

    /// Takes what is typed in the composer as the answer to the question
    /// shown, when it takes typed answers.
    pub(super) fn type_answer(&mut self, text: &str, cx: &mut Context<Self>) {
        if self
            .answering
            .type_answer(&self.conversation.thread.pending_questions(), text)
        {
            cx.notify();
        }
    }

    /// Picks `value` for the question shown, as a click or a digit key does.
    /// A single choice moves on 200ms later, as upstream's; picking clears
    /// what was typed.
    fn pick_option(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(active) = self.active_question() else {
            return;
        };
        if !active.can_respond || self.responding.contains(&active.request) {
            return;
        }
        self.answering.pick(&active, value);
        cx.notify();
        if !self.held.field.read(cx).value().is_empty() {
            self.held
                .field
                .update(cx, |composer, cx| composer.set_value("", window, cx));
        }
        if active.question.multi_select == Some(true) {
            return;
        }
        let shown = (active.request, active.index);
        self._question_advance = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(200))
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                // Only if the user is still on that question.
                if this
                    .active_question()
                    .is_some_and(|active| (active.request, active.index) == shown)
                {
                    this.advance_question(window, cx);
                }
            });
        }));
    }

    /// Moves on from the question shown: to the next one, or, after the
    /// last, sends the answers.
    pub(super) fn advance_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pending = self.conversation.thread.pending_questions();
        self.answering
            .set_attached(&pending, self.held.attachments.any_ready());
        match self.answering.advance(&pending) {
            questions::Advance::Next(next) => self.show_question(next, window, cx),
            questions::Advance::Submit => {
                let Some(active) = self.active_question() else {
                    return;
                };
                self.answer(active.request, cx);
                self.held
                    .field
                    .update(cx, |composer, cx| composer.set_value("", window, cx));
                cx.notify();
            }
            questions::Advance::Stay => {}
        }
    }

    /// Goes back to the question before the one shown.
    pub(super) fn previous_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let previous = self
            .active_question()
            .and_then(|active| active.index.checked_sub(1));
        if let Some(previous) = previous {
            self._question_advance = None;
            self.show_question(previous, window, cx);
        }
    }

    /// Shows the question at `index` of the request the user is on, with
    /// what was typed and attached for it in the composer.
    fn show_question(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let mut items = self.held.attachments.take();
        let typed = self.answering.show(
            &self.conversation.thread.pending_questions(),
            index,
            &mut items,
        );
        self.held.attachments = attach::Attachments::from_items(items);
        if let Some(typed) = typed {
            self.held
                .field
                .update(cx, |composer, cx| composer.set_value(typed, window, cx));
        }
        cx.notify();
    }

    /// Brings what was typed and attached for the question shown back to the
    /// composer, as when its answer failed.
    pub(super) fn restore_answer(&mut self, cx: &App) {
        if let Some(active) = self.active_question()
            && self.held.attachments.is_empty()
        {
            let items = self.answering.bring_back(&active);
            self.held.attachments = attach::Attachments::from_items(items);
            let typed = self.answering.typed(&active);
            if !typed.is_empty() && self.held.field.read(cx).value().is_empty() {
                self.held.put_text(typed);
            }
        }
    }

    /// Whether the question shown can move on, or be sent when it is the
    /// last, as it stands.
    pub(super) fn question_can_advance(&self) -> bool {
        self.answering
            .advance(&self.conversation.thread.pending_questions())
            != questions::Advance::Stay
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
        let Some(active) = self
            .active_question()
            .filter(|active| !self.answering.is_folded(active))
        else {
            return;
        };
        if let Some(value) = active.option_for_key(&event.keystroke.key) {
            cx.stop_propagation();
            self.pick_option(value, window, cx);
        }
    }

    /// The question shown, as a banner attached above the composer, drawn
    /// by `tern_conversation_view::question_banner`.
    pub(super) fn render_question_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let active = self.active_question()?;
        Some(question_banner::banner(
            &active,
            self.answering.is_folded(&active),
            self.answering.draft(&active),
            self.responding.contains(&active.request),
            &self.question_focus,
            &cx.weak_entity(),
            cx,
        ))
    }
}

/// What the question banner asks of the thread view.
impl question_banner::Host for ThreadView {
    fn toggle_question_fold(&mut self, key: (RuntimeRequestId, usize), cx: &mut Context<Self>) {
        self.answering.toggle_fold(key);
        cx.notify();
    }

    fn option_clicked(&mut self, value: String, window: &mut Window, cx: &mut Context<Self>) {
        self.question_focus.focus(window, cx);
        self.pick_option(&value, window, cx)
    }

    fn question_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        ThreadView::question_key(self, event, window, cx);
    }
}
