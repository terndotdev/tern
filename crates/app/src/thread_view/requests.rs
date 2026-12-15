//! Approvals and questions the provider waits on.

use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use tern_protocol::thread::ApprovalOption;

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

    /// The question shown, as a banner attached above the composer: upstream's
    /// `ComposerPendingUserInputPanel`. Its header line folds it; under it the
    /// question and its options, each with its digit.
    pub(super) fn render_question_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let active = self.active_question()?;
        let theme = cx.theme();
        let t = t(cx);
        let key = (active.request.clone(), active.index);
        let folded = self.question_folded.as_ref() == Some(&key);
        let drafts = self.question_drafts.get(&active.request);
        let draft = drafts.and_then(|drafts| drafts.get(&active.question.id));
        let responding = self.responding.contains(&active.request);
        let disabled = responding || !active.can_respond;
        let multi = active.question.multi_select == Some(true);
        let row_hover = theme.foreground.opacity(0.05);
        let header = h_flex()
            .id("question-header")
            .w_full()
            .min_w_0()
            .gap_1()
            // The header starts where the question under it starts.
            .pl(px(21.))
            .pr_4()
            .py_1p5()
            .rounded(px(look::RADIUS_XL))
            .text_xs()
            .cursor_pointer()
            .hover(move |style| style.bg(row_hover))
            .child(
                div()
                    .min_w_0()
                    .when(folded, |this| this.max_w(relative(0.5)).truncate())
                    .text_color(theme.muted_foreground)
                    .child(active.question.header.clone()),
            )
            .when(folded, |this| {
                this.child(div().text_color(theme.muted_foreground).child("·"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .child(active.question.question.clone()),
                    )
            })
            .child(div().flex_1())
            .when(active.count > 1, |this| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("{}/{}", active.index + 1, active.count)),
                )
            })
            .child(
                Icon::new(if folded {
                    Lucide::ChevronUp
                } else {
                    Lucide::ChevronDown
                })
                .size_3p5()
                .text_color(theme.muted_foreground),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.question_folded = if this.question_folded.as_ref() == Some(&key) {
                    None
                } else {
                    Some(key.clone())
                };
                cx.notify();
            }));
        let options = active
            .question
            .options
            .iter()
            .enumerate()
            .map(|(index, option)| {
                let value = questions::option_value(option).to_owned();
                let selected = questions::is_selected(&active.question, draft, &value);
                let hover = theme.muted.opacity(0.3);
                let mark = if multi {
                    div()
                        .size_4()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(4.))
                        .border_1()
                        .border_color(if selected {
                            theme.primary
                        } else {
                            theme.foreground.opacity(0.55)
                        })
                        .when(selected, |this| {
                            this.bg(theme.primary).child(
                                Icon::new(Lucide::Check)
                                    .size_3()
                                    .text_color(theme.primary_foreground),
                            )
                        })
                } else {
                    div()
                        .size_4()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .border_1()
                        .border_color(if selected {
                            theme.primary
                        } else {
                            theme.foreground.opacity(0.55)
                        })
                        .when(selected, |this| {
                            this.bg(theme.primary).child(
                                div()
                                    .size(px(6.))
                                    .rounded_full()
                                    .bg(theme.primary_foreground),
                            )
                        })
                };
                h_flex()
                    .id(("question-option", index))
                    .w_full()
                    .items_start()
                    .gap(px(10.))
                    .py_1p5()
                    .pl_1p5()
                    .rounded(px(look::RADIUS_MD))
                    .text_color(if selected {
                        theme.foreground
                    } else {
                        theme.foreground.opacity(0.7)
                    })
                    .when(disabled, |this| this.opacity(0.5))
                    .when(!disabled, |this| {
                        this.cursor_pointer()
                            .when(!selected, |this| this.hover(move |style| style.bg(hover)))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.question_focus.focus(window, cx);
                                this.pick_option(value.clone(), window, cx)
                            }))
                    })
                    .child(h_flex().flex_none().h_5().items_center().child(mark))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(div().text_sm().font_medium().child(option.label.clone()))
                            .when(
                                !option.description.trim().is_empty()
                                    && option.description.trim() != option.label.trim(),
                                |this| {
                                    this.child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(theme.muted_foreground)
                                            .child(option.description.clone()),
                                    )
                                },
                            ),
                    )
                    .when(index < 9, |this| {
                        this.child(
                            h_flex()
                                .flex_none()
                                .w_6()
                                .h_5()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .min_w_5()
                                        .h_5()
                                        .px_1()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(4.))
                                        .bg(theme.foreground.opacity(0.07))
                                        .text_xs()
                                        .font_medium()
                                        .text_color(theme.muted_foreground)
                                        .child((index + 1).to_string()),
                                ),
                        )
                    })
            });
        let body = v_flex()
            .pl(px(22.))
            .pr_4()
            .pb_1()
            .child(
                div()
                    .pt_1()
                    .text_sm()
                    .text_color(theme.foreground.opacity(0.85))
                    .child(active.question.question.clone()),
            )
            .child(
                v_flex()
                    .ml(px(-6.))
                    .mt_1p5()
                    .children(options.collect::<Vec<_>>()),
            )
            .when(!active.can_respond, |this| {
                this.child(
                    div()
                        .pt_1()
                        .text_xs()
                        .text_color(theme.warning)
                        .child(t.provider_gone),
                )
            });
        Some(
            v_flex()
                .id("question-banner")
                .track_focus(&self.question_focus)
                .on_key_down(cx.listener(Self::question_key))
                // Tucked under the composer card, which covers its bottom
                // edge, as upstream's attached banner.
                .mx(px(BANNER_INSET))
                .mb(px(-(BANNER_TUCK)))
                .px_1()
                .pt_1()
                .pb(px(BANNER_TUCK + 4.))
                .rounded_t(px(look::RADIUS_COMPOSER))
                .border_1()
                .border_color(theme.border)
                // The composer card's own surface.
                .bg(if theme.is_dark() {
                    theme.popover
                } else {
                    theme.background
                })
                .overflow_hidden()
                .child(header)
                .when(!folded, |this| this.child(body))
                .into_any_element(),
        )
    }
}

/// How far the question banner reaches under the composer card.
const BANNER_TUCK: f32 = 17.;

/// How far in from the composer card's sides the question banner sits,
/// upstream's `--chat-composer-drawer-inset`.
const BANNER_INSET: f32 = 22.;

/// The question shown and where it is among its request's questions.
pub(super) struct ActiveQuestion {
    pub request: RuntimeRequestId,
    pub index: usize,
    pub count: usize,
    pub question: UserInputQuestion,
    pub can_respond: bool,
}

/// The icon of an approval's kind, as upstream's `APPROVAL_PRESENTATION`.
fn approval_icon(kind: RuntimeRequestKind) -> Lucide {
    match kind {
        RuntimeRequestKind::Command => Lucide::Terminal,
        RuntimeRequestKind::FileChange => Lucide::SquarePen,
        RuntimeRequestKind::FileRead => Lucide::Eye,
        RuntimeRequestKind::McpElicitation => Lucide::Hammer,
        _ => Lucide::Wrench,
    }
}

/// An approval the provider waits on, as a row of the conversation:
/// upstream's `TimelinePendingApprovalRow` with the inline actions of
/// `ComposerPendingApprovalActions`. The step's icon and what it asks, then
/// under it "승인 대기 중 · 거절 승인 더 보기", Cancel and "always allow this
/// session" sitting in the More menu.
#[allow(clippy::too_many_arguments)]
pub(super) fn approval_row(
    index: usize,
    request: &RuntimeRequestId,
    kind: RuntimeRequestKind,
    prompt: Option<&SharedString>,
    server: Option<&'static str>,
    reason: Option<&SharedString>,
    options: &[ApprovalOption],
    can_respond: bool,
    view: &WeakEntity<ThreadView>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let t = t(cx);
    let (label, _) = approval_labels(kind, t);
    let responding = view
        .upgrade()
        .is_some_and(|view| view.read(cx).responding.contains(request));
    let disabled = responding || !can_respond;
    let respond = |decision: ApprovalDecision| {
        let (view, request) = (view.clone(), request.clone());
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            let request = request.clone();
            // The view outlives its list, so the update only fails while it closes.
            let _ = view.update(cx, |view, cx| view.respond(request, decision, cx));
        }
    };
    // Decline and Approve read inline; the rest wait in More.
    let primary = options.iter().filter(|option| {
        matches!(
            option.decision,
            ApprovalDecision::Decline | ApprovalDecision::Accept
        )
    });
    let more: Vec<ApprovalOption> = options
        .iter()
        .filter(|option| {
            !matches!(
                option.decision,
                ApprovalDecision::Decline | ApprovalDecision::Accept
            )
        })
        .cloned()
        .collect();
    let inline = |id: (&'static str, usize), text: SharedString, strong: bool| {
        div()
            .id(id)
            .font_medium()
            .text_color(if strong {
                theme.foreground
            } else {
                theme.muted_foreground
            })
            .when(!disabled, |this| {
                this.cursor_pointer()
                    .hover(|style| style.underline().text_color(theme.foreground))
            })
            .when(disabled, |this| this.opacity(0.64))
            .child(text)
    };
    let actions = h_flex().flex_wrap().gap_x_2().gap_y_1().map(|this| {
        if !can_respond {
            return this.child(div().text_color(theme.warning).child(t.provider_gone));
        }
        this.child(
            h_flex()
                .gap_1()
                .text_color(theme.warning)
                .child(Icon::new(Lucide::Shield).size_3())
                .child(t.waiting_for_approval),
        )
        .child(div().text_color(theme.muted_foreground).child("·"))
        .children(primary.enumerate().map(|(position, option)| {
            let button = inline(
                ("approval-option", index * 16 + position),
                option.label.clone().into(),
                option.decision == ApprovalDecision::Accept,
            );
            if disabled {
                button.into_any_element()
            } else {
                button.on_click(respond(option.decision)).into_any_element()
            }
        }))
        .when(!more.is_empty(), |this| {
            let (view, request) = (view.clone(), request.clone());
            this.child(
                // Upstream's muted `InlineButton`: plain text that turns
                // `foreground` under the pointer, beside Decline and Approve.
                Button::new(("approval-more", index))
                    .text()
                    .xsmall()
                    .font_medium()
                    .text_color(theme.muted_foreground)
                    .label(t.more)
                    .disabled(disabled)
                    .dropdown_menu(move |menu, _, _| {
                        more.iter().fold(menu, |menu, option| {
                            let (view, request, decision) =
                                (view.clone(), request.clone(), option.decision);
                            menu.item(PopupMenuItem::new(option.label.clone()).on_click(
                                move |_, _, cx| {
                                    let request = request.clone();
                                    let _ = view
                                        .update(cx, |view, cx| view.respond(request, decision, cx));
                                },
                            ))
                        })
                    }),
            )
        })
    });
    let text: SharedString = prompt.cloned().unwrap_or_else(|| label.into());
    v_flex()
        .id(("approval-row", index))
        .gap_1()
        .child(
            h_flex()
                .items_start()
                .gap_1p5()
                .min_h_6()
                .px(px(2.))
                .py_0p5()
                .text_sm()
                .line_height(relative(1.625))
                .child(
                    div()
                        .flex_none()
                        .w_6()
                        .h_6()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(approval_icon(kind))
                                .size_4()
                                .text_color(theme.muted_foreground),
                        ),
                )
                .child(
                    div()
                        .min_w_0()
                        .when(server.is_none(), |this| this.flex_1())
                        .text_color(theme.foreground)
                        // tern's own tool reads as a sentence, not as code.
                        .when(prompt.is_some() && server.is_none(), |this| {
                            this.font_family(theme.mono_font_family.clone())
                                .text_size(rems(0.8125))
                        })
                        .child(text),
                )
                // Beside it, as the timeline names the server of a tool.
                .when_some(server, |this, server| {
                    this.child(
                        div()
                            .flex_none()
                            .text_xs()
                            .line_height(px(24.))
                            .text_color(theme.muted_foreground)
                            .child(server),
                    )
                }),
        )
        .child(
            v_flex()
                .ml(px(30.))
                .pb_1()
                .gap_1()
                .text_xs()
                .when_some(reason.cloned(), |this, reason| {
                    this.child(div().text_color(theme.muted_foreground).child(reason))
                })
                .child(actions),
        )
        .into_any_element()
}

/// What an approval of each kind is called, and what its prompt names.
pub(super) fn approval_labels(
    kind: RuntimeRequestKind,
    t: &conversation_text::Text,
) -> (&'static str, &'static str) {
    match kind {
        RuntimeRequestKind::Command => t.command_approval,
        RuntimeRequestKind::FileChange => t.file_change_approval,
        RuntimeRequestKind::FileRead => t.file_read_approval,
        RuntimeRequestKind::Permission => t.permission_approval,
        RuntimeRequestKind::McpElicitation => t.app_access_approval,
        _ => t.other_approval,
    }
}
