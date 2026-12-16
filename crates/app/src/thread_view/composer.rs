//! The composer: sending, stopping, images, drafts, and the suggested prompt.

use gpui_kit::component::button::ButtonRounded;
use gpui_kit::component::input::{Enter, Escape};
use tern_composer::command;
use tern_composer::dispatch::{self, DispatchMode, FollowUp};
use tern_composer::list_continuation;
use tern_composer_view::links;
use tern_protocol::thread::ApprovalDecision;

use crate::{SendAlternate, keymap};

use super::*;

#[cfg(test)]
mod list_tests;

impl ThreadView {
    /// Replaces the textarea's newline with one Markdown list edit.
    fn continue_list(&mut self, action: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        // The composer submits on Enter. Only the textarea's newline gesture
        // reaches the list rule, so either send action keeps its normal path.
        if !action.shift || action.secondary || !prefs::get(cx).continue_markdown_lists {
            return;
        }
        let edited = self.composer.update(cx, |composer, cx| {
            if !composer.is_editable() || composer.marked_text_range(window, cx).is_some() {
                return false;
            }
            let Some(edit) =
                list_continuation::at_newline(&composer.value(), composer.selected_range())
            else {
                return false;
            };
            // The input records one undo step and restores the original caret.
            let text = composer.text();
            let range = text.offset_to_offset_utf16(edit.range.start)
                ..text.offset_to_offset_utf16(edit.range.end);
            composer.replace_text_in_range(Some(range), &edit.replacement, window, cx);
            true
        });
        if edited {
            cx.stop_propagation();
        }
    }

    /// Sends what the composer holds and empties it, during a run the way
    /// the setting says. The message shows at once, and the server's copy
    /// takes its place once it echoes it back. Nothing goes while an
    /// attachment is still on its way in.
    pub(super) fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.send_with(false, window, cx);
    }

    /// How a message sent now goes: `alternate` is the other way from the
    /// setting during a run.
    pub(super) fn dispatch_mode(&self, alternate: bool, cx: &App) -> DispatchMode {
        dispatch::resolve(
            self.thread.run_under_way(),
            alternate,
            prefs::get(cx).follow_up,
            self.thread.can_steer(),
        )
    }

    /// Sends what the composer holds, the other way from the setting during
    /// a run when `alternate`.
    ///
    /// A message sent while approvals wait declines them, so the agent takes
    /// the message in their place, as upstream's `useComposerSend`. With an
    /// empty composer, the alternate send that steers sends the first queued
    /// message into the run instead, as upstream's.
    pub(super) fn send_with(
        &mut self,
        alternate: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.attachments.preparing() {
            return;
        }
        let typed = self.composer.read(cx).value().to_string();
        // While a queued message is edited, sending saves the edit, as
        // upstream's Update queued message. A queued message stays in its
        // thread, so one that says `/side` is not saved.
        if self.queued_edit.is_some() {
            if tern_composer::side_chat::parse(&typed).is_some() {
                self.command_error = Some((Attempt::Change, t(cx).side_chat_not_queued.into()));
                cx.notify();
                return;
            }
            self.save_queued_edit(cx);
            return;
        }
        // `/side` goes to a new side chat, even while a question waits, as
        // upstream's: the question stays for the thread.
        if let Some(question) = tern_composer::side_chat::parse(&typed) {
            self.start_side_chat(question.to_owned(), window, cx);
            return;
        }
        // While a question waits, sending moves on to the next one, or
        // answers them all after the last, as upstream's composer does.
        if self.active_question().is_some() {
            self.advance_question(window, cx);
            return;
        }
        let mode = self.dispatch_mode(alternate, cx);
        if typed.trim().is_empty() && !self.attachments.any_ready() {
            if alternate && mode == DispatchMode::Steer {
                self.steer_next(cx);
            }
            return;
        }
        let mut declines = Vec::new();
        // What the composer held, to give back should the message not go.
        let items = self.attachments.items().to_vec();
        let (event, sent) = match &self.open {
            Some(thread) => {
                let thread = thread.clone();
                let (text, outgoing) = self.attachments.outgoing(&typed);
                let Some(command) =
                    command::send_message(thread.clone(), &text, !outgoing.is_empty(), mode)
                else {
                    self.attachments = attach::Attachments::from_items(items);
                    return;
                };
                let Command::MessageDispatch { message_id, .. } = &command else {
                    unreachable!("a message goes as a message dispatch");
                };
                let sent = (thread.clone(), message_id.clone(), text);
                for approval in self.thread.pending_approvals(self.locale) {
                    // One the provider can no longer answer has nothing to decline.
                    if approval.can_respond && self.responding.insert(approval.request_id.clone()) {
                        declines.push(tern_core::command::respond_to_approval(
                            thread.clone(),
                            approval.request_id.clone(),
                            ApprovalDecision::Decline,
                        ));
                    }
                }
                (
                    ThreadViewEvent::Send(command, outgoing, std::mem::take(&mut declines)),
                    sent,
                )
            }
            None if self.draft.is_some() => {
                let (text, outgoing) = self.attachments.outgoing(&typed);
                // The view names the new thread and its message, so the
                // message shows before the server starts the thread.
                let thread = ThreadId(tern_core::command::new_id().0);
                let message = tern_protocol::ids::MessageId(tern_core::command::new_id().0);
                self.launching = Some(thread.clone());
                (
                    ThreadViewEvent::StartThread(
                        text.clone(),
                        outgoing,
                        thread.clone(),
                        message.clone(),
                    ),
                    (thread, message, text),
                )
            }
            None => return,
        };
        self.composer_history = None;
        self.composer
            .update(cx, |composer, cx| composer.set_value("", window, cx));
        self.command_error = None;
        self.attach_error = None;
        let (thread, message, text) = sent;
        let chips = match &event {
            ThreadViewEvent::Send(_, outgoing, _)
            | ThreadViewEvent::StartThread(_, outgoing, ..) => {
                outgoing.iter().map(|sent| sent.chip.clone()).collect()
            }
            _ => Vec::new(),
        };
        self.show_sent(
            thread,
            message,
            text,
            typed,
            items,
            chips,
            sending::intent(mode),
            cx,
        );
        cx.emit(event);
        cx.notify();
    }

    /// Asks `question`, what followed `/side` or `/btw`, in a new side chat
    /// beside the thread on screen, or says why the thread cannot start one
    /// and leaves the composer as it is.
    fn start_side_chat(&mut self, question: String, window: &mut Window, cx: &mut Context<Self>) {
        use tern_conversation::side_chat::{self, Blocked};
        let t = t(cx);
        let blocked = if self.side_pane {
            Some(Blocked::SideChat)
        } else {
            // A thread the shell does not list yet, such as a new one, has
            // nothing to fork.
            side_chat::blocked(
                self.shell_thread
                    .as_ref()
                    .filter(|shell| Some(&shell.id) == self.open.as_ref()),
                self.side_chat_support,
            )
        };
        let (Some(parent), None) = (self.open.clone(), blocked) else {
            let reason = match blocked {
                Some(Blocked::SideChat) => t.side_chat_in_side_chat,
                Some(Blocked::Subagent) => t.side_chat_in_subagent,
                Some(Blocked::NotReady) => t.side_chat_not_ready,
                Some(Blocked::Unsupported) => t.side_chat_unsupported,
                Some(Blocked::NotStarted) | None => t.side_chat_before_first_message,
            };
            self.command_error = Some((Attempt::Message, reason.into()));
            cx.notify();
            return;
        };
        let Some(place) = self.place.clone() else {
            return;
        };
        // What the composer held, to give back should the side chat not
        // start or its first message not go.
        let items = self.attachments.items().to_vec();
        let (text, outgoing) = self.attachments.outgoing(&question);
        let message = (!text.trim().is_empty() || !outgoing.is_empty()).then_some((text, outgoing));
        let typed = self.composer.read(cx).value().to_string();
        let draft = SideChatDraft {
            place,
            typed,
            question,
            items,
            message,
        };
        self.composer_history = None;
        self.composer
            .update(cx, |composer, cx| composer.set_value("", window, cx));
        self.command_error = None;
        self.attach_error = None;
        cx.emit(ThreadViewEvent::SideChat(parent, draft));
        cx.notify();
    }

    /// Gives a `/side` question whose side chat did not start back to the
    /// composer it was typed in, and says why.
    pub fn side_chat_failed(
        &mut self,
        draft: SideChatDraft,
        reason: String,
        cx: &mut Context<Self>,
    ) {
        self.command_error = Some((Attempt::Message, reason.into()));
        let SideChatDraft {
            place,
            typed,
            items,
            ..
        } = draft;
        self.give_back(
            place,
            drafts::Draft {
                text: typed,
                attachments: items,
            },
            cx,
        );
        cx.notify();
    }

    /// Sends a `/side` question as the first message of its side chat,
    /// `thread`, as any message goes: it shows at once, and one the server
    /// refuses comes back to the side chat's composer.
    pub fn send_side_chat_question(
        &mut self,
        thread: ThreadId,
        draft: SideChatDraft,
        cx: &mut Context<Self>,
    ) {
        let Some((text, outgoing)) = draft.message else {
            return;
        };
        let mode = DispatchMode::Auto;
        let Some(command) =
            command::send_message(thread.clone(), &text, !outgoing.is_empty(), mode)
        else {
            return;
        };
        let Command::MessageDispatch { message_id, .. } = &command else {
            unreachable!("a message goes as a message dispatch");
        };
        let chips = outgoing.iter().map(|sent| sent.chip.clone()).collect();
        self.show_sent_at(
            Place::Thread(thread.clone()),
            thread,
            message_id.clone(),
            text,
            draft.question,
            draft.items,
            chips,
            sending::intent(mode),
            cx,
        );
        cx.emit(ThreadViewEvent::Send(command, outgoing, Vec::new()));
        cx.notify();
    }

    /// The alternate send shortcut: during a run, sends the other way from
    /// the setting. Otherwise the key does what it does in the text.
    fn send_alternate(&mut self, _: &SendAlternate, window: &mut Window, cx: &mut Context<Self>) {
        if !self.thread.run_under_way()
            || self.composer.update(cx, |composer, cx| {
                composer.marked_text_range(window, cx).is_some()
            })
        {
            cx.propagate();
            return;
        }
        self.send_with(true, window, cx);
    }

    pub(super) fn stop(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        if self.stopping {
            return;
        }
        self.stopping = true;
        self.command_error = None;
        cx.emit(ThreadViewEvent::Dispatch(command::stop_thread(thread)));
        cx.notify();
    }

    /// Escape closes find while it is open, else stops the run going, as the
    /// stop button does, once the `@` and `/` menu, the suggestion and the
    /// text field have had it.
    fn escape_stops(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        if self.find_open() {
            self.close_find(window, cx);
        } else if self.thread.is_working() && !self.stopping {
            self.stop(cx);
        } else {
            cx.propagate();
        }
    }

    /// Keeps the composer's draft for where it was, and brings back the one
    /// kept for where it is now.
    pub(super) fn move_draft(&mut self, cx: &mut Context<Self>) {
        let place = match (&self.open, &self.draft) {
            (Some(thread), _) => Some(Place::Thread(thread.clone())),
            (None, Some(project)) => Some(Place::New(project.clone())),
            (None, None) => None,
        };
        if place == self.place {
            return;
        }
        self.finish_composer_history();
        // A restore still waiting for a render is what the composer holds.
        let text = self
            .restore
            .take()
            .unwrap_or_else(|| self.composer.read(cx).value().to_string());
        let current = drafts::Draft {
            text,
            attachments: self.attachments.take(),
        };
        let kept = self
            .drafts
            .switch(self.place.take(), current, place.as_ref());
        self.place = place;
        self.attachments = attach::Attachments::from_items(kept.attachments);
        self.attach_error = None;
        self.restore = Some(kept.text);
        cx.notify();
    }

    /// Puts `prompt` in the composer of the new thread on screen, under the
    /// unsent draft it held (`tern_work_board::issues::with_prompt`), and
    /// focuses it.
    pub fn fill_draft(&mut self, prompt: String, window: &mut Window, cx: &mut Context<Self>) {
        // The draft `start_draft` restored waits for a render; a draft that
        // stayed on screen is in the text field.
        let held = self
            .restore
            .take()
            .unwrap_or_else(|| self.composer.read(cx).value().to_string());
        self.restore = Some(tern_work_board::issues::with_prompt(&held, &prompt));
        self.focus_composer(window, cx);
        cx.notify();
    }

    /// Takes the provider's guess at the next prompt of `thread`.
    pub fn set_suggestion(
        &mut self,
        thread: &ThreadId,
        suggestion: Option<PromptSuggestion>,
        cx: &mut Context<Self>,
    ) {
        if self.open.as_ref() == Some(thread) {
            self.suggestion = suggestion;
            cx.notify();
        }
    }

    /// The suggestion to offer now: only while the composer is empty.
    pub(super) fn offered_suggestion(&self, cx: &App) -> Option<&PromptSuggestion> {
        let empty = self.composer.read(cx).value().is_empty() && self.attachments.is_empty();
        if !empty {
            return None;
        }
        self.thread
            .suggested_prompt(self.suggestion.as_ref(), self.dismissed_suggestion.as_ref())
    }

    /// Shows the suggested prompt as the composer's placeholder while one
    /// is offered, as upstream's composer does, so offering it or putting it
    /// away never moves anything. The placeholder shows only while the
    /// composer is empty, which is when the suggestion is offered.
    pub(super) fn sync_placeholder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let strings = conversation_text::text(self.locale);
        // While a question waits, the composer takes the typed answer.
        let question = self.active_question().map(|active| {
            if active.question.allow_custom_answer == Some(false) {
                strings.choose_option_above
            } else if active.question.options.is_empty() {
                strings.type_your_answer
            } else {
                strings.own_answer_placeholder
            }
        });
        let approvals = self
            .thread
            .pending_approvals(self.locale)
            .iter()
            .any(|approval| approval.can_respond);
        let placeholder: SharedString = match question {
            Some(placeholder) => placeholder.into(),
            // Sending declines the approvals, as upstream's composer says.
            None if approvals => composer_text::text(self.locale).decline_and_redirect.into(),
            None => self
                .thread
                .suggested_prompt(self.suggestion.as_ref(), self.dismissed_suggestion.as_ref())
                .filter(|_| self.attachments.is_empty())
                .map_or_else(
                    || composer_text::text(self.locale).composer_placeholder.into(),
                    |suggestion| suggestion.text.clone().into(),
                ),
        };
        if self.placeholder != placeholder {
            self.placeholder = placeholder.clone();
            self.composer.update(cx, |composer, cx| {
                composer.set_placeholder(placeholder, window, cx)
            });
        }
    }

    /// Takes the suggestion with Right Arrow, or puts it away with Escape,
    /// before the composer sees the key. Tab stays for moving focus.
    pub(super) fn suggestion_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keystroke = &event.keystroke;
        if keystroke.modifiers.modified() {
            return;
        }
        let Some(suggestion) = self.offered_suggestion(cx).cloned() else {
            return;
        };
        match keystroke.key.as_str() {
            "right" => {
                let end = suggestion.text.len();
                self.composer.update(cx, |composer, cx| {
                    composer.set_value(suggestion.text, window, cx);
                    composer.set_selected_range(end..end, cx);
                });
            }
            "escape" => self.dismissed_suggestion = Some(suggestion.run_id),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// The button that stops the run under way.
    fn render_stop_button(&self, cx: &mut Context<Self>) -> Button {
        look::stop_button("stop", composer_text::t(cx).stop, self.stopping, cx)
            .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
    }

    /// Over the composer's text, the hand the pointer shows on a link
    /// while ⌘ is held. It lets every press through to the text.
    fn render_link_pointer(&self) -> impl IntoElement {
        let composer = self.composer.clone();
        let hover = self.composer_link_hover.clone();
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, cx| {
                let over_link = window.modifiers().secondary(cx)
                    && links::link_under(composer.read(cx), window.mouse_position()).is_some();
                hover.set(over_link);
                if over_link {
                    window.set_cursor_style(CursorStyle::PointingHand, &hitbox);
                }
            },
        )
        .absolute()
        .inset_0()
    }

    /// Ported in shape from the composer every chat app shares, as
    /// `docs/ui.md` describes it: one card with the text on top and its
    /// controls along the bottom.
    pub(super) fn render_composer(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // Web links in the text show as the conversation shows a link.
        let link_color = cx.theme().link;
        self.composer.update(cx, |composer, cx| {
            let decorations = links::decorations(&composer.value(), link_color);
            composer.set_decorations(decorations, cx);
        });
        let empty = self.composer.read(cx).value().trim().is_empty() && self.attachments.is_empty();
        let somewhere = self.open.is_some() || self.draft.is_some();
        let focused = self.composer.read(cx).focus_handle(cx).is_focused(window);
        let t = t(cx);
        let composer_t = composer_text::t(cx);
        // The keys that take or put away the suggested prompt, which the
        // placeholder shows, in the controls row's free room.
        let suggestion_keys = self.offered_suggestion(cx).map(|_| {
            div()
                .min_w_0()
                .truncate()
                .px_1()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(composer_t.suggestion_keys)
        });
        let attachments = self.render_attachment_strip(cx);
        // While a run goes and there is nothing to send, the button stops
        // it. Anything typed meanwhile is sent, and queues behind the run.
        let stop = self.thread.is_working() && empty;
        let send = if let Some(active) = self.active_question() {
            // While a question waits, the button moves on to the next one or
            // sends the answers, with a way back, as upstream's.
            let responding = self.responding.contains(&active.request);
            let last = active.index + 1 == active.count;
            let label = if responding {
                t.submitting
            } else if !last {
                t.next_question
            } else if active.index > 0 {
                t.submit_answers
            } else {
                t.submit_answer
            };
            h_flex()
                .flex_none()
                .gap_2()
                .when(active.index > 0, |this| {
                    this.child(
                        Button::new("question-previous")
                            .outline()
                            .small()
                            .label(t.previous_question)
                            .disabled(responding)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.previous_question(window, cx)
                            })),
                    )
                })
                .child(
                    Button::new("question-next")
                        .primary()
                        .small()
                        .h_7()
                        .px_4()
                        .rounded(ButtonRounded::Size(px(14.)))
                        .label(label)
                        .disabled(
                            responding
                                || !active.can_respond
                                || !self.question_can_advance(&active),
                        )
                        .on_click(
                            cx.listener(|this, _, window, cx| this.advance_question(window, cx)),
                        ),
                )
                .when(self.thread.is_working(), |this| {
                    this.child(self.render_stop_button(cx))
                })
                .into_any_element()
        } else if stop {
            self.render_stop_button(cx).into_any_element()
        } else if self.shows_resume(empty) {
            // A queue a stop held goes on from here, as upstream's Resume
            // thread.
            Button::new("resume-thread")
                .primary()
                .icon(Icon::new(Lucide::Play).size_4())
                .tooltip(composer_t.resume_thread)
                .on_click(cx.listener(|this, _, _, cx| this.resume_queue(cx)))
                .size_8()
                .rounded(ButtonRounded::Size(px(16.)))
                .into_any_element()
        } else if self.queued_edit.is_some() && !empty {
            Button::new("update-queued")
                .primary()
                .icon(Icon::new(Lucide::Check).size_4())
                .tooltip(composer_t.update_queued_message)
                .on_click(cx.listener(|this, _, _, cx| this.save_queued_edit(cx)))
                .size_8()
                .rounded(ButtonRounded::Size(px(16.)))
                .into_any_element()
        } else if empty || !somewhere || self.attachments.preparing() {
            // Nothing to send: a quiet gray disc, as chat apps show it.
            let theme = cx.theme();
            div()
                .flex_none()
                .size_8()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(theme.muted_foreground.opacity(0.6))
                .text_color(theme.background)
                .child(Icon::new(Lucide::ArrowUp).size_4())
                .into_any_element()
        } else {
            // During a run the button shows what a click does, steer or
            // queue, and flips while the primary modifier is held.
            let running = self.thread.run_under_way();
            let (icon, tooltip): (Lucide, SharedString) = if running {
                let mode = self.dispatch_mode(keymap::primary_modifier(window.modifiers()), cx);
                let icon = if mode == DispatchMode::Queue {
                    Lucide::ListPlus
                } else {
                    Lucide::CornerUpRight
                };
                let tooltip = if self.thread.can_steer() {
                    let shortcut = keymap::symbols_for("composer.sendAlternate", cx);
                    match prefs::get(cx).follow_up.alternate() {
                        FollowUp::Queue => (composer_t.click_to_steer)(shortcut.as_deref()),
                        FollowUp::Steer => (composer_t.click_to_queue)(shortcut.as_deref()),
                    }
                } else {
                    composer_t.follow_up_queue.to_owned()
                };
                (icon, tooltip.into())
            } else {
                (Lucide::ArrowUp, composer_t.send.into())
            };
            Button::new("send")
                .primary()
                .icon(Icon::new(icon).size_4())
                .tooltip(tooltip)
                .on_click(cx.listener(|this, event: &ClickEvent, window, cx| {
                    this.send_with(keymap::primary_modifier(event.modifiers()), window, cx)
                }))
                .size_8()
                .rounded(ButtonRounded::Size(px(16.)))
                .into_any_element()
        };
        let parts = self
            .composer_controls
            .as_ref()
            .map(|controls| controls(cx))
            .unwrap_or_default();
        let theme = cx.theme();
        let composer = self.composer.clone();
        let card = v_flex()
            .id("composer")
            .w_full()
            .p_1p5()
            .gap_1()
            .rounded(px(look::RADIUS_COMPOSER))
            .border_1()
            .border_color(if focused { theme.ring } else { theme.input })
            .bg(if theme.is_dark() {
                theme.popover
            } else {
                theme.background
            })
            .when(!theme.is_dark(), |this| this.shadow_sm())
            .cursor_text()
            // A click on the card's empty room puts the caret in the text.
            .on_click(cx.listener(|this, _, window, cx| {
                this.composer.focus_handle(cx).focus(window, cx);
            }))
            .children(attachments)
            .child(
                // The text starts where the + icon below starts.
                div()
                    .key_context(COMPOSER_CONTEXT)
                    .capture_action(cx.listener(Self::continue_list))
                    .relative()
                    .ml(px(-4.5))
                    .pt_1()
                    // ⌘-click opens a link in the text, before the
                    // text places the caret; any other click edits.
                    .capture_any_mouse_down({
                        let composer = self.composer.clone();
                        move |event, window, cx| {
                            if event.button != MouseButton::Left || !event.modifiers.secondary(cx) {
                                return;
                            }
                            let Some(href) = links::link_under(composer.read(cx), event.position)
                            else {
                                return;
                            };
                            window.prevent_default();
                            cx.stop_propagation();
                            crate::workspace::open_link(&href, window, cx);
                        }
                    })
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                        let hover = event.modifiers.secondary(cx)
                            && links::link_under(this.composer.read(cx), event.position).is_some();
                        if hover != this.composer_link_hover.get() {
                            cx.notify();
                        }
                    }))
                    .child(
                        Textarea::new(&self.composer)
                            .appearance(false)
                            .token(self.token_renderer())
                            .on_paste(self.paste_handler(cx))
                            .context_menu(move |menu, _, cx| {
                                let selected = !composer.read(cx).selected_range().is_empty();
                                menus::composer_menu(menu, selected, cx)
                            }),
                    )
                    .child(self.render_link_pointer()),
            )
            .child(
                h_flex()
                    .gap_1()
                    .cursor_default()
                    .child(
                        look::icon_button("attach", Lucide::Plus, composer_t.attach_tooltip)
                            .disabled(!somewhere)
                            .on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.pick_attachments(window, cx)
                                }),
                            ),
                    )
                    .children(parts.mode)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .justify_end()
                            .children(suggestion_keys),
                    )
                    .children(parts.model)
                    .child(send),
            );
        let card = attach::drop_highlight(card, cx);
        let menu = self.render_mention_menu(window, cx);
        let card = div().relative().child(card).children(menu);
        // A question waiting shows in a banner the card sits over.
        let card = v_flex()
            .children(self.render_limit_banner(cx))
            .children(self.render_question_banner(cx))
            .child(card);
        // The composer with what shows above it, such as approvals and
        // notices, which the floating player keeps clear of.
        let bounds = self.composer_bounds.clone();
        let column = v_flex()
            .relative()
            .child(
                canvas(move |area, _, _| bounds.set(area), |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
            .flex_none()
            .gap_2()
            .pt_2()
            .pb_4()
            .capture_key_down(cx.listener(Self::suggestion_key))
            .on_action(cx.listener(Self::escape_stops))
            .on_action(cx.listener(Self::send_alternate))
            .on_action(cx.listener(Self::edit_last_queued))
            // The send button previews what a modified click does.
            .on_modifiers_changed(cx.listener(|_, _, _, cx| cx.notify()));
        self.menu_keys(column, cx)
            .children(parts.notice)
            .when_some(self.queue_notice.clone(), |this, notice| {
                this.child(
                    h_flex()
                        .gap_1p5()
                        .px_1()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(Icon::new(Lucide::Info).size_3p5().flex_none())
                        .child(div().flex_1().min_w_0().child(notice)),
                )
            })
            .when_some(self.attach_error.clone(), |this, reason| {
                this.child(
                    h_flex()
                        .gap_1p5()
                        .px_1()
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(Icon::new(Lucide::CircleAlert).size_3p5().flex_none())
                        .child(div().flex_1().min_w_0().child(reason)),
                )
            })
            .when_some(self.command_error.clone(), |this, (attempt, reason)| {
                this.child(
                    h_flex()
                        .gap_1p5()
                        .px_1()
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(Icon::new(Lucide::CircleAlert).size_3p5().flex_none())
                        // A long reason wraps.
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(composer_t.failed(attempt, &reason)),
                        ),
                )
            })
            .child(card)
    }
}

#[cfg(test)]
mod side_chat_tests;
