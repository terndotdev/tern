//! Answering the approvals and questions the provider waits on. An
//! approval's row is `tern_conversation_view::approvals` and the question
//! banner `tern_conversation_view::question_banner`.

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

    /// The pending question with this id, with the request it belongs to.
    pub(super) fn pending_question(
        &self,
        request: &RuntimeRequestId,
        question: &str,
    ) -> Option<UserInputQuestion> {
        self.thread
            .pending_questions()
            .into_iter()
            .find(|pending| pending.request_id == request)?
            .questions
            .iter()
            .find(|candidate| candidate.id == question)
            .cloned()
    }

    pub(super) fn toggle_option(
        &mut self,
        request: RuntimeRequestId,
        question: String,
        value: String,
        cx: &mut Context<Self>,
    ) {
        let Some(found) = self.pending_question(&request, &question) else {
            return;
        };
        let drafts = self.question_drafts.entry(request.clone()).or_default();
        let draft = questions::toggle(&found, drafts.get(&question), &value);
        drafts.insert(question.clone(), draft);
        cx.notify();
    }

    pub(super) fn set_typed_answer(
        &mut self,
        request: RuntimeRequestId,
        question: String,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(found) = self.pending_question(&request, &question) else {
            return;
        };
        let drafts = self.question_drafts.entry(request).or_default();
        let draft = questions::set_custom(&found, drafts.get(&question), text);
        drafts.insert(question, draft);
        cx.notify();
    }

    pub(super) fn answer(&mut self, request: RuntimeRequestId, cx: &mut Context<Self>) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        let answers = {
            let Some(pending) = self
                .thread
                .pending_questions()
                .into_iter()
                .find(|pending| pending.request_id == &request)
            else {
                return;
            };
            let empty = HashMap::new();
            let drafts = self.question_drafts.get(&request).unwrap_or(&empty);
            questions::answers(pending.questions, drafts)
        };
        let Some(answers) = answers else {
            return;
        };
        if !self.responding.insert(request.clone()) {
            return;
        }
        self.command_error = None;
        // The files attached to each answer go with it, as upstream's
        // `attachmentsByQuestionId`: the question on screen has the
        // composer's, the others those put away with them.
        let active = self
            .active_question()
            .filter(|active| active.request == request)
            .map(|active| active.question.id);
        let attached: Vec<(String, Vec<Outgoing>)> = answers
            .keys()
            .filter_map(|question| {
                let items = if active.as_ref() == Some(question) {
                    self.attachments.items().to_vec()
                } else {
                    self.question_attachments
                        .get(&(request.clone(), question.clone()))?
                        .clone()
                };
                let (_, outgoing) = attach::Attachments::from_items(items).outgoing("");
                (!outgoing.is_empty()).then(|| (question.clone(), outgoing))
            })
            .collect();
        // They leave the composer with the answer, and come back should it
        // fail.
        if let Some(active) = active {
            self.put_away_question_attachments(&request, &active);
        }
        cx.emit(ThreadViewEvent::Answer(
            command::answer_questions(thread, request, answers),
            attached,
        ));
        cx.notify();
    }

    /// Keeps the composer's attachments with the answer to `question` of
    /// `request`, as upstream keeps a draft for each question.
    fn put_away_question_attachments(&mut self, request: &RuntimeRequestId, question: &str) {
        let items = self.attachments.take();
        let key = (request.clone(), question.to_owned());
        if items.is_empty() {
            self.question_attachments.remove(&key);
        } else {
            self.question_attachments.insert(key, items);
        }
    }

    /// Brings the attachments of the answer to `question` of `request` into
    /// the composer.
    pub(super) fn show_question_attachments(&mut self, request: &RuntimeRequestId, question: &str) {
        let items = self
            .question_attachments
            .remove(&(request.clone(), question.to_owned()))
            .unwrap_or_default();
        self.attachments = attach::Attachments::from_items(items);
    }

    /// Notes on the question shown whether the composer holds files for
    /// its answer, which answer it on their own.
    fn sync_attached(&mut self) {
        let Some(active) = self.active_question() else {
            return;
        };
        let attached = self.attachments.any_ready();
        let draft = self
            .question_drafts
            .entry(active.request)
            .or_default()
            .entry(active.question.id)
            .or_default();
        draft.attached = attached;
    }

    /// Gives each pending question its starting draft.
    pub(super) fn prepare_questions(&mut self) {
        for pending in self.thread.pending_questions() {
            let drafts = self
                .question_drafts
                .entry(pending.request_id.clone())
                .or_default();
            for question in pending.questions {
                drafts
                    .entry(question.id.clone())
                    .or_insert_with(|| questions::initial_draft(question));
            }
        }
        self.sync_attached();
    }

    /// The question shown: of the oldest request waiting on answers, the one
    /// the user is on, with its place among the request's questions.
    pub(super) fn active_question(&self) -> Option<ActiveQuestion> {
        let pending = self.thread.pending_questions().into_iter().next()?;
        let last = pending.questions.len().checked_sub(1)?;
        let index = self
            .question_index
            .get(pending.request_id)
            .copied()
            .unwrap_or(0)
            .min(last);
        Some(ActiveQuestion {
            request: pending.request_id.clone(),
            index,
            count: pending.questions.len(),
            question: pending.questions[index].clone(),
            can_respond: pending.can_respond,
        })
    }

    /// Takes what is typed in the composer as the answer to the question
    /// shown, when it takes typed answers.
    pub(super) fn type_answer(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(active) = self.active_question() else {
            return;
        };
        if active.question.allow_custom_answer == Some(false) {
            return;
        }
        self.set_typed_answer(active.request, active.question.id, text, cx);
    }

    /// Picks `value` for the question shown, as a click or a digit key does.
    /// A single choice moves on 200ms later, as upstream's; picking clears
    /// what was typed.
    pub(super) fn pick_option(
        &mut self,
        value: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = self.active_question() else {
            return;
        };
        if !active.can_respond || self.responding.contains(&active.request) {
            return;
        }
        self.toggle_option(
            active.request.clone(),
            active.question.id.clone(),
            value,
            cx,
        );
        if !self.composer.read(cx).value().is_empty() {
            self.composer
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
        self.sync_attached();
        let Some(active) = self.active_question() else {
            return;
        };
        let Some(pending) = self
            .thread
            .pending_questions()
            .into_iter()
            .find(|pending| pending.request_id == &active.request)
        else {
            return;
        };
        let empty = HashMap::new();
        let drafts = self.question_drafts.get(&active.request).unwrap_or(&empty);
        let next = match questions::advance(pending.questions, drafts, active.index) {
            questions::Advance::Next(next) => {
                let question = &pending.questions[next];
                let typed = drafts
                    .get(&question.id)
                    .and_then(|draft| draft.custom.clone());
                Some((next, question.id.clone(), typed.unwrap_or_default()))
            }
            questions::Advance::Submit => None,
            questions::Advance::Stay => return,
        };
        match next {
            Some((next, question, typed)) => {
                self.put_away_question_attachments(&active.request, &active.question.id);
                self.show_question_attachments(&active.request, &question);
                self.question_index.insert(active.request, next);
                self.composer
                    .update(cx, |composer, cx| composer.set_value(typed, window, cx));
            }
            None => {
                self.answer(active.request, cx);
                self.composer
                    .update(cx, |composer, cx| composer.set_value("", window, cx));
            }
        }
        cx.notify();
    }

    /// What was typed for the question at `index` of `request`.
    pub(super) fn typed_answer(&self, request: &RuntimeRequestId, index: usize) -> String {
        let question = self
            .thread
            .pending_questions()
            .into_iter()
            .find(|pending| pending.request_id == request)
            .and_then(|pending| {
                pending
                    .questions
                    .get(index)
                    .map(|question| question.id.clone())
            });
        question
            .and_then(|question| {
                self.question_drafts
                    .get(request)?
                    .get(&question)?
                    .custom
                    .clone()
            })
            .unwrap_or_default()
    }

    /// Goes back to the question before the one shown.
    pub(super) fn previous_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(active) = self.active_question() else {
            return;
        };
        let Some(previous) = active.index.checked_sub(1) else {
            return;
        };
        self._question_advance = None;
        let typed = self.typed_answer(&active.request, previous);
        let question = self
            .thread
            .pending_questions()
            .into_iter()
            .find(|pending| pending.request_id == &active.request)
            .and_then(|pending| pending.questions.get(previous))
            .map(|question| question.id.clone());
        self.put_away_question_attachments(&active.request, &active.question.id);
        if let Some(question) = question {
            self.show_question_attachments(&active.request, &question);
        }
        self.question_index.insert(active.request, previous);
        self.composer
            .update(cx, |composer, cx| composer.set_value(typed, window, cx));
        cx.notify();
    }

    /// Whether the question shown can move on, or be sent when it is the
    /// last, as it stands.
    pub(super) fn question_can_advance(&self, active: &ActiveQuestion) -> bool {
        let Some(pending) = self
            .thread
            .pending_questions()
            .into_iter()
            .find(|pending| pending.request_id == &active.request)
        else {
            return false;
        };
        let empty = HashMap::new();
        let drafts = self.question_drafts.get(&active.request).unwrap_or(&empty);
        questions::advance(pending.questions, drafts, active.index) != questions::Advance::Stay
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
            || self.composer.read(cx).focus_handle(cx).is_focused(window)
        {
            return;
        }
        let Some(active) = self.active_question() else {
            return;
        };
        if self.question_folded.as_ref() == Some(&(active.request.clone(), active.index)) {
            return;
        }
        let Some(digit) = event
            .keystroke
            .key
            .parse::<usize>()
            .ok()
            .filter(|d| (1..=9).contains(d))
        else {
            return;
        };
        let Some(option) = active.question.options.get(digit - 1) else {
            return;
        };
        let value = questions::option_value(option).to_owned();
        cx.stop_propagation();
        self.pick_option(value, window, cx);
    }

    /// The question shown, as a banner attached above the composer, drawn
    /// by `tern_conversation_view::question_banner`.
    pub(super) fn render_question_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let active = self.active_question()?;
        let key = (active.request.clone(), active.index);
        let folded = self.question_folded.as_ref() == Some(&key);
        let drafts = self.question_drafts.get(&active.request);
        let draft = drafts.and_then(|drafts| drafts.get(&active.question.id));
        let responding = self.responding.contains(&active.request);
        Some(question_banner::banner(
            &active,
            folded,
            draft,
            responding,
            &self.question_focus,
            &cx.weak_entity(),
            cx,
        ))
    }
}

/// What the question banner asks of the thread view.
impl question_banner::Host for ThreadView {
    fn toggle_question_fold(&mut self, key: (RuntimeRequestId, usize), cx: &mut Context<Self>) {
        self.question_folded = if self.question_folded.as_ref() == Some(&key) {
            None
        } else {
            Some(key)
        };
        cx.notify();
    }

    fn option_clicked(&mut self, value: String, window: &mut Window, cx: &mut Context<Self>) {
        self.question_focus.focus(window, cx);
        self.pick_option(value, window, cx)
    }

    fn question_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        ThreadView::question_key(self, event, window, cx);
    }
}
