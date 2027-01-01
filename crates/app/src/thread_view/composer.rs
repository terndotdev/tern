//! The composer: sending, stopping, side chats, drafts, and the suggested
//! prompt. `tern_composer_view::card` draws it.

use gpui_kit::component::input::Escape;
use tern_composer::dispatch::{self, DispatchMode};
use tern_composer_view::card::{self, SendButton};
use tern_conversation::side_chat::{self, Blocked};
use tern_protocol::thread::PromptSuggestion;

use crate::state::TalkFailure;
use crate::{SendAlternate, keymap};

use super::*;
use composition::Marked;

mod composition;
#[cfg(test)]
mod list_tests;

impl ThreadView {
    /// Sends what the composer holds and empties it, during a run the way
    /// the setting says. The message shows at once, and the server's copy
    /// takes its place once it echoes it back. Nothing goes while an
    /// attachment is still on its way in.
    pub(super) fn send(&mut self, cx: &mut Context<Self>) {
        self.send_with(false, cx);
    }

    /// How a message sent now goes: `alternate` is the other way from the
    /// setting during a run.
    pub(super) fn dispatch_mode(&self, alternate: bool, cx: &App) -> DispatchMode {
        dispatch::resolve(
            self.conversation.thread.run_under_way(),
            alternate,
            prefs::get(cx).follow_up,
            self.conversation.thread.can_steer(),
        )
    }

    /// Sends what the composer holds, the other way from the setting during
    /// a run when `alternate`. What that comes to the state decides.
    pub(super) fn send_with(&mut self, alternate: bool, cx: &mut Context<Self>) {
        if let Some(place) = self.held.place().cloned() {
            cx.emit(ThreadViewEvent::Send {
                place,
                question: self.question().map(|shown| shown.active.key()),
                editing: self.talk.editing().cloned(),
                alternate,
            });
        }
    }

    /// What the composer holds to send, how that goes to a run under way, and,
    /// with an empty composer, what sends the first queued message into the
    /// run instead, as upstream's alternate send that steers.
    pub fn offer(
        &self,
        alternate: bool,
        cx: &App,
    ) -> (
        drafts::Draft<Staged<attach::Preview>>,
        DispatchMode,
        Option<Command>,
    ) {
        let mode = self.dispatch_mode(alternate, cx);
        let steers = alternate && mode == DispatchMode::Steer;
        let next = steers.then(|| self.first_queued_now()).flatten();
        (self.held.draft(cx), mode, next)
    }

    /// Why the thread on screen cannot start a side chat, if it cannot.
    pub(super) fn side_chat_blocked(&self) -> Option<Blocked> {
        side_chat::blocked_on_screen(
            self.open.as_ref(),
            self.talk.row(),
            self.side_pane,
            self.side_chat_support,
        )
    }

    /// The alternate send shortcut: during a run, sends the other way from
    /// the setting. Otherwise the key does what it does in the text.
    fn send_alternate(&mut self, _: &SendAlternate, window: &mut Window, cx: &mut Context<Self>) {
        let marked = self.marked(window, cx);
        if !self.conversation.thread.run_under_way() || marked == Some(Marked::Candidate) {
            cx.propagate();
            return;
        }
        if marked.is_some() {
            self.keep_marked(window, cx);
        }
        // The field tells of the text it keeps once this returns. Sending
        // waits for that, as a plain Enter does, so the attachments and a
        // waiting question's answer match what is sent.
        cx.defer_in(window, |this, _, cx| this.send_with(true, cx));
    }

    pub(super) fn stop(&mut self, cx: &mut Context<Self>) {
        self.ask(TalkAsk::Stop, cx);
    }

    /// Puts `prompt` in the composer of the new thread on screen, under the
    /// unsent draft it held (`tern_composer::drafts::with_prompt`), and
    /// focuses it.
    pub fn fill_draft(&mut self, prompt: String, window: &mut Window, cx: &mut Context<Self>) {
        let held = self.held.text(cx);
        self.held.put_text(drafts::with_prompt(&held, &prompt));
        self.focus_composer(window, cx);
        cx.notify();
    }

    /// The suggestion to offer now: only while the composer is empty.
    pub(super) fn offered_suggestion(&self, cx: &App) -> Option<&PromptSuggestion> {
        let empty = self.held.field.read(cx).value().is_empty() && self.held.attachments.is_empty();
        self.talk.suggestion().filter(|_| empty)
    }

    /// Shows the suggested prompt as the composer's placeholder while one
    /// is offered, as upstream's composer does, so offering it or putting it
    /// away never moves anything. The placeholder shows only while the
    /// composer is empty, which is when the suggestion is offered.
    pub(super) fn sync_placeholder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // While a question waits, the composer takes the typed answer.
        let question = self
            .question()
            .map(|shown| question_banner::placeholder(&shown.active, self.conversation.locale));
        let approvals = self
            .conversation
            .thread
            .pending_approvals(self.conversation.locale)
            .iter()
            .any(|approval| approval.can_respond);
        let placeholder: SharedString = match question {
            Some(placeholder) => placeholder.into(),
            // Sending declines the approvals, as upstream's composer says.
            None if approvals => composer_text::text(self.conversation.locale)
                .decline_and_redirect
                .into(),
            None => self
                .talk
                .suggestion()
                .filter(|_| self.held.attachments.is_empty())
                .map_or_else(
                    || {
                        composer_text::text(self.conversation.locale)
                            .composer_placeholder
                            .into()
                    },
                    |suggestion| suggestion.text.clone().into(),
                ),
        };
        self.held.field.update(cx, |composer, cx| {
            if *composer.presentation().placeholder() != placeholder {
                composer.set_placeholder(placeholder, window, cx);
            }
        });
    }

    /// What the empty composer says.
    #[cfg(test)]
    pub(crate) fn shown_placeholder(&self, cx: &App) -> SharedString {
        let composer = self.held.field.read(cx);
        composer.presentation().placeholder().clone()
    }

    /// The composer, as `tern_composer_view::card` draws it.
    pub(super) fn render_composer(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let parts = self
            .composer_controls
            .as_ref()
            .map(|controls| controls(cx))
            .unwrap_or_default();
        let composer = card::Composer {
            link_hover: self.composer_link_hover.clone(),
            somewhere: self.can_attach(),
            stopping: self.talk.stopping(),
            send: self.send_button(window, cx),
            attachments: &self.held.attachments,
            locale: self.conversation.locale,
            mode: parts.mode,
            model: parts.model,
            limit_banner: self.render_limit_banner(cx),
            question_banner: self.render_question_banner(cx),
            bounds: self.composer_bounds.clone(),
            notice: parts.notice,
            queue_notice: self.queue_notice(cx),
            attach_error: self.attach_error.clone(),
            command_error: self.failure_notice(cx),
        };
        card::composer(
            self,
            composer,
            |column, cx| {
                column
                    .capture_action(cx.listener(Self::composition_enter))
                    .on_action(cx.listener(Self::send_alternate))
                    .on_action(cx.listener(Self::edit_last_queued))
                    // The send button previews what a modified click does.
                    .on_modifiers_changed(cx.listener(|_, _, _, cx| cx.notify()))
            },
            window,
            cx,
        )
    }

    /// What failed, above the composer. A new thread that did not find its
    /// project's folder has the button that changes the folder.
    fn failure_notice(&self, cx: &mut Context<Self>) -> Option<card::Failure> {
        Some(match self.talk.failure()? {
            TalkFailure::NoFolder(_) => {
                let change =
                    |_: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                        cx.emit(ThreadViewEvent::ChangeProjectFolder)
                    };
                let change = Button::new("change-project-folder")
                    .outline()
                    .xsmall()
                    .label(t(cx).change_folder)
                    .on_click(cx.listener(change));
                card::Failure {
                    says: folder_change::missing(cx).to_owned(),
                    action: Some(change.into_any_element()),
                }
            }
            TalkFailure::Of(attempt, reason) => card::Failure {
                says: composer_text::t(cx).failed(*attempt, reason),
                action: None,
            },
            TalkFailure::Cannot(why) => card::Failure {
                says: composer_text::t(cx).failed(why.attempt(), &sending::reason(*why, cx)),
                action: None,
            },
        })
    }

    /// The button at the end of the composer's controls.
    fn send_button(&self, window: &Window, cx: &App) -> SendButton {
        if let Some(shown) = self.question() {
            // While a question waits, the button moves on to the next one or
            // sends the answers, with a way back, as upstream's.
            return SendButton::Question {
                previous: shown.active.index > 0,
                previous_label: t(cx).previous_question,
                label: question_banner::next_label(&shown.active, shown.responding, cx),
                responding: shown.responding,
                can_advance: self.question_can_advance(shown),
                working: self.conversation.thread.is_working(),
            };
        }
        let empty =
            self.held.field.read(cx).value().trim().is_empty() && self.held.attachments.is_empty();
        let sending = card::Sending {
            empty,
            working: self.conversation.thread.is_working(),
            resumes: self.shows_resume(empty),
            editing: self.talk.editing().is_some(),
            ready: self.can_attach() && !self.held.attachments.preparing(),
        };
        let follow = || {
            self.conversation
                .thread
                .run_under_way()
                .then(|| card::Follow {
                    mode: self.dispatch_mode(keymap::primary_modifier(window.modifiers()), cx),
                    alternate: self
                        .conversation
                        .thread
                        .can_steer()
                        .then(|| prefs::get(cx).follow_up.alternate()),
                    shortcut: keymap::symbols_for("composer.sendAlternate", cx),
                })
        };
        SendButton::for_message(sending, follow, composer_text::t(cx))
    }
}

/// What the composer's card asks of the thread view.
impl card::Host for ThreadView {
    fn focus_composer(&self, window: &mut Window, cx: &mut App) {
        ThreadView::focus_composer(self, window, cx);
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        ThreadView::stop(self, cx);
    }

    fn previous_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        ThreadView::previous_question(self, window, cx);
    }

    fn advance_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        ThreadView::advance_question(self, window, cx);
    }

    fn resume_queue(&mut self, cx: &mut Context<Self>) {
        ThreadView::resume_queue(self, cx);
    }

    fn save_queued_edit(&mut self, cx: &mut Context<Self>) {
        // The button can still be there for a moment as the edit is over. What the composer
        // holds then was not to go.
        if self.talk.editing().is_some() {
            self.send(cx);
        }
    }

    fn send_clicked(&mut self, modifiers: Modifiers, _: &mut Window, cx: &mut Context<Self>) {
        self.send_with(keymap::primary_modifier(modifiers), cx)
    }

    fn continues_lists(cx: &App) -> bool {
        prefs::get(cx).continue_markdown_lists
    }

    fn suggestion(&self, cx: &App) -> Option<String> {
        self.offered_suggestion(cx)
            .map(|suggestion| suggestion.text.clone())
    }

    fn dismiss_suggestion(&mut self, cx: &mut Context<Self>) {
        let offered = self.offered_suggestion(cx);
        if let Some(run) = offered.map(|suggestion| suggestion.run_id.clone()) {
            self.ask(TalkAsk::Dismiss(run), cx);
        }
    }

    /// Escape closes find while it is open, else stops the run going, as the
    /// stop button does, once the `@` and `/` menu, the suggestion and the
    /// text field have had it.
    fn escape_stops(&mut self, _: &Escape, window: &mut Window, cx: &mut Context<Self>) {
        if self.conversation.find_open() {
            self.close_find(window, cx);
        } else if self.conversation.thread.is_working() && !self.talk.stopping() {
            self.stop(cx);
        } else {
            cx.propagate();
        }
    }

    fn open_link(href: &str, other_way: bool, window: &mut Window, cx: &mut App) {
        crate::workspace::open_link(href, other_way, window, cx);
    }
}
