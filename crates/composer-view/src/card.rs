//! How the composer is drawn: one card with the text on top and its controls
//! along the bottom, as `docs/ui.md` describes the composer every chat app
//! shares, with the banners it sits under, the lines above it and the `@`, `/`
//! and `$` menu over it. What other features have of it the view that it is in
//! gives it ([`Parts`]).

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonRounded, ButtonVariants as _};
use gpui_kit::component::input::{Escape, TextareaState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_composer::dispatch::{DispatchMode, FollowUp};
use tern_ui::look::{self, Lucide};

use crate::composer::{Ask, Composer, is_alternate};
use crate::field::{self, SuggestionKey};
use crate::text::{Text, t};
use crate::{attachments, links, menu};

#[cfg(test)]
mod tests;

/// The key context of the composer's text, which takes the alternate send
/// shortcut before the text field does.
pub const CONTEXT: &str = "Composer";

/// The button at the end of the card's controls.
pub(crate) enum SendButton {
    /// While a question waits: back, next or submit with `label`, and stop
    /// while the run goes.
    Question {
        /// Whether there is a question before it to go back to.
        previous: bool,
        /// Back's label.
        previous_label: &'static str,
        label: &'static str,
        /// Whether its answers are on their way.
        responding: bool,
        /// Whether it can move on.
        can_advance: bool,
        working: bool,
    },
    /// Stops the run, as nothing is there to send.
    Stop,
    /// Goes on with a queue a stop held, as upstream's Resume thread.
    Resume,
    /// Saves the queued message being edited.
    UpdateQueued,
    /// Nothing to send: a quiet gray disc, as chat apps show it.
    Idle,
    /// Sends, with what a click does.
    Send { icon: Lucide, tooltip: SharedString },
}

/// What the send button goes by while no question waits.
pub(crate) struct Sending {
    /// Whether nothing is typed or attached.
    pub empty: bool,
    /// Whether a run goes.
    pub working: bool,
    /// Whether the button goes on with a queue a stop held.
    pub resumes: bool,
    /// Whether a queued message is being edited.
    pub editing: bool,
    /// Whether there is a thread or a new thread to send to, and nothing is
    /// still on its way in.
    pub ready: bool,
}

/// How a message sent now meets the run under way.
pub(crate) struct Follow {
    /// What a click does, with the modifiers held now.
    pub mode: DispatchMode,
    /// What a click with the modifier held does, or `None` while the run
    /// cannot take a steer and every message queues.
    pub alternate: Option<FollowUp>,
    /// The alternate send's shortcut, if it has one.
    pub shortcut: Option<String>,
}

impl SendButton {
    /// The button while no question waits. `follow` says how a message meets
    /// the run under way, if one is, and is asked only when the button sends.
    pub(crate) fn for_message(
        sending: Sending,
        follow: impl FnOnce() -> Option<Follow>,
        t: &Text,
    ) -> Self {
        // While a run goes and there is nothing to send, the button stops
        // it. Anything typed meanwhile is sent, and queues behind the run.
        if sending.working && sending.empty {
            return Self::Stop;
        }
        if sending.resumes {
            return Self::Resume;
        }
        if sending.editing && !sending.empty {
            return Self::UpdateQueued;
        }
        if sending.empty || !sending.ready {
            return Self::Idle;
        }
        let Some(follow) = follow() else {
            return Self::Send {
                icon: Lucide::ArrowUp,
                tooltip: t.send.into(),
            };
        };
        // During a run the button shows what a click does, steer or queue,
        // and flips while the primary modifier is held.
        let icon = if follow.mode == DispatchMode::Queue {
            Lucide::ListPlus
        } else {
            Lucide::CornerUpRight
        };
        let shortcut = follow.shortcut.as_deref();
        let tooltip = match follow.alternate {
            Some(FollowUp::Queue) => (t.click_to_steer)(shortcut),
            Some(FollowUp::Steer) => (t.click_to_queue)(shortcut),
            None => t.follow_up_queue.to_owned(),
        };
        Self::Send {
            icon,
            tooltip: tooltip.into(),
        }
    }
}

/// What other features and the conversation have of a composer, as it is drawn.
pub struct Parts {
    /// The permission mode, on the left of the controls.
    pub mode: Option<AnyElement>,
    /// The model and its effort, on the right.
    pub model: Option<AnyElement>,
    /// Why the provider the composer sends to cannot run, above the card.
    pub notice: Option<AnyElement>,
    /// The usage limit's banner the card sits under.
    pub limit_banner: Option<AnyElement>,
    /// The question waiting, in a banner the card sits over.
    pub question_banner: Option<AnyElement>,
    /// What is said of that question.
    pub question: Option<QuestionWords>,
    /// What became of the edit of a queued message.
    pub queue_notice: Option<SharedString>,
    pub failure: Option<Failure>,
    pub gallery: attachments::Gallery,
    /// Whether something over the conversation, such as find, closes by Escape before a run
    /// stops by it.
    pub leaves_escape: bool,
}

/// What the composer says while a question waits for its answer there.
pub struct QuestionWords {
    pub placeholder: &'static str,
    /// The button back to the question before.
    pub previous: &'static str,
    /// The button on to the next one, or that sends the answers.
    pub next: &'static str,
}

/// Something that failed, above the card.
pub struct Failure {
    pub says: String,
    /// What the user can do about it, right after the text. The lines of the
    /// text then go on one line where they fit.
    pub action: Option<AnyElement>,
}

/// The button that stops the run under way.
fn stop_button(stopping: bool, cx: &mut Context<Composer>) -> Button {
    look::stop_button("stop", t(cx).stop, stopping, cx)
        .on_click(cx.listener(|composer, _, _, cx| composer.stop(cx)))
}

/// Over the composer's text, the hand the pointer shows on a link
/// while ⌘ is held. It lets every press through to the text.
fn link_pointer(field: Entity<TextareaState>, hover: Rc<Cell<bool>>) -> impl IntoElement {
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, cx| {
            let over_link = window.modifiers().secondary(cx)
                && links::link_under(field.read(cx), window.mouse_position()).is_some();
            hover.set(over_link);
            if over_link {
                window.set_cursor_style(CursorStyle::PointingHand, &hitbox);
            }
        },
    )
    .absolute()
    .inset_0()
}

impl Composer {
    /// Takes the suggested prompt with Right Arrow, or puts it away with Escape,
    /// before the text field sees the key.
    fn suggestion_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = SuggestionKey::of(&event.keystroke) else {
            return;
        };
        let Some(suggestion) = self.suggestion(cx) else {
            return;
        };
        match key {
            SuggestionKey::Take => {
                let text = suggestion.text.clone();
                field::take_suggestion(&self.held.field, text, window, cx)
            }
            SuggestionKey::Dismiss => self.dismiss_suggestion(cx),
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Stops the run going with Escape, as the stop button does, once the `@` and `/` menu,
    /// the suggestion and the text field have had it.
    fn escape_stops(&mut self, leaves: bool, cx: &mut Context<Self>) {
        if !leaves && self.shown.working && !self.shown.stopping {
            self.stop(cx);
        } else {
            cx.propagate();
        }
    }

    /// Shows the suggested prompt as the placeholder while one is offered, as
    /// upstream's composer does, so offering it or putting it away never moves
    /// anything. The placeholder shows only while the composer is empty, which is
    /// when the suggestion is offered.
    fn sync_placeholder(
        &self,
        question: Option<&QuestionWords>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = t(cx);
        let suggestion = self.shown.suggestion.as_ref();
        let suggestion = suggestion.filter(|_| self.held.attachments.is_empty());
        let placeholder: SharedString = match (question, suggestion) {
            // While a question waits, the composer takes the typed answer.
            (Some(words), _) => words.placeholder.into(),
            // Sending declines the approvals, as upstream's composer says.
            (None, _) if self.shown.declines => t.decline_and_redirect.into(),
            (None, Some(suggestion)) => suggestion.text.clone().into(),
            (None, None) => t.composer_placeholder.into(),
        };
        self.held.field.update(cx, |field, cx| {
            if *field.presentation().placeholder() != placeholder {
                field.set_placeholder(placeholder, window, cx);
            }
        });
    }

    /// The button at the end of its controls.
    fn send_button(&self, words: Option<&QuestionWords>, window: &Window, cx: &App) -> SendButton {
        let shown = &self.shown;
        if let (Some(words), Some(question)) = (words, &shown.question) {
            // While a question waits, the button moves on to the next one or
            // sends the answers, with a way back, as upstream's.
            return SendButton::Question {
                previous: question.has_previous,
                previous_label: words.previous,
                label: words.next,
                responding: question.responding,
                can_advance: question.can_advance(&self.held.attachments),
                working: shown.working,
            };
        }
        let text = self.held.field.read(cx).value();
        let empty = text.trim().is_empty() && self.held.attachments.is_empty();
        let sending = Sending {
            empty,
            working: shown.working,
            resumes: empty && shown.resumes,
            editing: shown.editing.is_some(),
            ready: self.is_somewhere() && !self.held.attachments.preparing(),
        };
        let follow = || {
            let run = shown.under_way?;
            let settings = (self.uses.settings)(cx);
            Some(Follow {
                mode: self.dispatch_mode(is_alternate(window.modifiers()), cx),
                alternate: run.can_steer.then(|| settings.follow_up.alternate()),
                shortcut: settings.alternate_keys,
            })
        };
        SendButton::for_message(sending, follow, t(cx))
    }

    /// The composer with what shows above it. `keys` adds the app's own keys to the column.
    pub fn render(
        &mut self,
        parts: Parts,
        keys: impl FnOnce(Div) -> Div,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        if self.held.history.is_open() && self.shown.question.is_some() {
            self.held.end_browsing();
        }
        self.held.show_waiting(window, cx);
        menu::sync(self, window, cx);
        self.sync_placeholder(parts.question.as_ref(), window, cx);
        let composer_t = t(cx);
        let locale = tern_ui::text::locale(cx);
        let field = self.held.field.clone();
        let focused = self.is_focused(window, cx);
        let files = &self.held.attachments;
        let attachments = attachments::strip(files.items(), parts.gallery, locale, cx);
        let (text, code_background) = field::render(&field, files, locale, cx);
        let menu = menu::render(self, window, cx);
        // The keys that take or put away the suggested prompt, which the
        // placeholder shows, in the controls row's free room.
        let suggestion_keys = self.suggestion(cx).is_some().then(|| {
            div()
                .min_w_0()
                .truncate()
                .px_1()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(composer_t.suggestion_keys)
        });
        let stopping = self.shown.stopping;
        let send = match self.send_button(parts.question.as_ref(), window, cx) {
            SendButton::Question {
                previous,
                previous_label,
                label,
                responding,
                can_advance,
                working,
            } => h_flex()
                .flex_none()
                .gap_2()
                .when(previous, |this| {
                    this.child(
                        Button::new("question-previous")
                            .outline()
                            .small()
                            .label(previous_label)
                            .disabled(responding)
                            .on_click(cx.listener(|composer, _, window, cx| {
                                composer.previous_question(window, cx)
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
                        .disabled(responding || !can_advance)
                        .on_click(cx.listener(|composer, _, window, cx| {
                            composer.advance_question(window, cx)
                        })),
                )
                .when(working, |this| this.child(stop_button(stopping, cx)))
                .into_any_element(),
            SendButton::Stop => stop_button(stopping, cx).into_any_element(),
            SendButton::Resume => Button::new("resume-thread")
                .primary()
                .icon(Icon::new(Lucide::Play).size_4())
                .tooltip(composer_t.resume_thread)
                .on_click(cx.listener(|composer, _, _, cx| composer.ask(Ask::Resume, cx)))
                .size_8()
                .rounded(ButtonRounded::Size(px(16.)))
                .into_any_element(),
            SendButton::UpdateQueued => Button::new("update-queued")
                .primary()
                .icon(Icon::new(Lucide::Check).size_4())
                .tooltip(composer_t.update_queued_message)
                .on_click(cx.listener(|composer, _, _, cx| composer.save_edit(cx)))
                .size_8()
                .rounded(ButtonRounded::Size(px(16.)))
                .into_any_element(),
            SendButton::Idle => {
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
            }
            SendButton::Send { icon, tooltip } => Button::new("send")
                .primary()
                .icon(Icon::new(icon).size_4())
                .tooltip(tooltip)
                .on_click(cx.listener(|composer, event: &ClickEvent, _, cx| {
                    composer.send_clicked(event.modifiers(), cx)
                }))
                .size_8()
                .rounded(ButtonRounded::Size(px(16.)))
                .into_any_element(),
        };
        let theme = cx.theme();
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
            .on_click(cx.listener(|composer, _, window, cx| {
                composer.focus(window, cx);
            }))
            .children(attachments)
            .child(
                // The text starts where the + icon below starts.
                div()
                    .key_context(CONTEXT)
                    .capture_action({
                        let (field, settings) = (field.clone(), self.uses.settings);
                        move |action, window, cx| {
                            if field::markdown_newline(
                                &field,
                                action,
                                settings(cx).continues_lists,
                                window,
                                cx,
                            ) {
                                cx.stop_propagation();
                            }
                        }
                    })
                    .relative()
                    .ml(px(-4.5))
                    .pt_1()
                    // ⌘-click opens a link in the text, before the
                    // text places the caret, and ⌘⇧-click opens it the
                    // other way; any other click edits.
                    .capture_any_mouse_down({
                        let field = field.clone();
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            if event.button != MouseButton::Left || !event.modifiers.secondary(cx) {
                                return;
                            }
                            let Some(href) = links::link_under(field.read(cx), event.position)
                            else {
                                return;
                            };
                            window.prevent_default();
                            cx.stop_propagation();
                            let open = Ask::OpenLink {
                                href: href.to_string(),
                                other_way: event.modifiers.shift,
                            };
                            this.ask(open, cx);
                        })
                    })
                    .on_mouse_move({
                        let (field, hover) = (field.clone(), self.link_hover.clone());
                        cx.listener(move |_, event: &MouseMoveEvent, _, cx| {
                            let over = event.modifiers.secondary(cx)
                                && links::link_under(field.read(cx), event.position).is_some();
                            if over != hover.get() {
                                cx.notify();
                            }
                        })
                    })
                    .children(code_background)
                    .child(text)
                    .child(link_pointer(field.clone(), self.link_hover.clone())),
            )
            .child(
                h_flex()
                    .gap_1()
                    .cursor_default()
                    .child(
                        look::icon_button("attach", Lucide::Plus, composer_t.attach_tooltip)
                            .disabled(!self.is_somewhere())
                            .on_click(cx.listener(|composer, _, _, cx| composer.pick_files(cx))),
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
        let card = attachments::drop_highlight(card, cx);
        let card = div().relative().child(card).children(menu);
        // A question waiting shows in a banner the card sits over.
        let card = v_flex()
            .children(parts.limit_banner)
            .children(parts.question_banner)
            .child(card);
        // The composer with what shows above it, such as approvals and
        // notices, which the floating player keeps clear of.
        let bounds = self.bounds.clone();
        let leaves_escape = parts.leaves_escape;
        let column =
            v_flex()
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
                .capture_key_down(cx.listener(|composer, event, window, cx| {
                    composer.suggestion_key(event, window, cx)
                }))
                .on_action(cx.listener(move |composer, _: &Escape, _, cx| {
                    composer.escape_stops(leaves_escape, cx)
                }))
                .capture_action(cx.listener(Self::composition_enter))
                // The send button previews what a modified click does.
                .on_modifiers_changed(cx.listener(|_, _, _, cx| cx.notify()));
        menu::keys(keys(column), cx)
            .children(parts.notice)
            .when_some(parts.queue_notice, |this, notice| {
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
            .when_some(parts.failure, |this, failure| {
                let row = h_flex()
                    .gap_1p5()
                    .px_1()
                    .text_xs()
                    .text_color(cx.theme().danger)
                    .child(Icon::new(Lucide::CircleAlert).size_3p5().flex_none());
                // A long reason wraps.
                this.child(match failure.action {
                    None => row.child(div().flex_1().min_w_0().child(failure.says)),
                    Some(action) => {
                        let lines = failure.says.lines().map(str::to_owned);
                        let text = h_flex()
                            .flex_wrap()
                            .min_w_0()
                            .gap_x_1()
                            .children(lines.map(|line| div().min_w_0().child(line)));
                        row.child(text)
                            .child(div().flex_none().ml_0p5().child(action))
                    }
                })
            })
            .child(card)
    }
}
