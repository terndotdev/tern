//! The composer: one card with the text on top and its controls along the
//! bottom, as `docs/ui.md` describes the composer every chat app shares,
//! with the banners it sits under, the lines above it and the `@`, `/` and
//! `$` menu over it. The thread view keeps what is attached, the run, the
//! question and the queue, says what the composer shows ([`Composer`]), and
//! acts on its buttons and keys through [`Host`].

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonRounded, ButtonVariants as _};
use gpui_kit::component::input::{Escape, TextareaState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_composer::composer_attachments::ComposerAttachments;
use tern_composer::dispatch::{DispatchMode, FollowUp};
use tern_l10n::Locale;
use tern_ui::look::{self, Lucide};

use crate::field::{self, SuggestionKey};
use crate::intake::Preview;
use crate::text::{Text, t};
use crate::{attachments, intake, links, menu};

#[cfg(test)]
mod tests;

/// The key context of the composer's text, which takes the alternate send
/// shortcut before the text field does.
pub const CONTEXT: &str = "Composer";

/// The view the composer shows in: it sends, stops, answers the question
/// waiting, goes on with a held queue, saves a queued message's edit,
/// offers a suggested prompt and opens a link in the text.
pub trait Host: attachments::Host + menu::Host {
    /// Puts the caret in the composer.
    fn focus_composer(&self, window: &mut Window, cx: &mut App);

    /// Stops the run under way.
    fn stop(&mut self, cx: &mut Context<Self>);

    /// Goes back to the question before the one shown.
    fn previous_question(&mut self, window: &mut Window, cx: &mut Context<Self>);

    /// Moves on to the next question, or sends the answers after the last.
    fn advance_question(&mut self, window: &mut Window, cx: &mut Context<Self>);

    /// Goes on with the queue a stop held.
    fn resume_queue(&mut self, cx: &mut Context<Self>);

    /// Saves the edit of the queued message in the composer.
    fn save_queued_edit(&mut self, cx: &mut Context<Self>);

    /// Sends what the composer holds, as a click on the send button with
    /// `modifiers` held does.
    fn send_clicked(&mut self, modifiers: Modifiers, window: &mut Window, cx: &mut Context<Self>);

    /// Whether a newline at the end of a Markdown list item goes on with the
    /// list, as the setting says.
    fn continues_lists(cx: &App) -> bool;

    /// The suggested prompt offered now, if one is.
    fn suggestion(&self, cx: &App) -> Option<String>;

    /// Puts the suggested prompt offered now away.
    fn dismiss_suggestion(&mut self, cx: &mut Context<Self>);

    /// Takes Escape once the menu, the suggestion and the text had it.
    fn escape_stops(&mut self, action: &Escape, window: &mut Window, cx: &mut Context<Self>);

    /// Opens `href`, a link ⌘-clicked in the text. `other_way` is a
    /// ⌘⇧-click, which opens a web page the other way from the user's
    /// choice.
    fn open_link(href: &str, other_way: bool, window: &mut Window, cx: &mut App);
}

/// The button at the end of the card's controls.
pub enum SendButton {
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
pub struct Sending {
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
pub struct Follow {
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
    pub fn for_message(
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

/// What the composer shows.
pub struct Composer<'a> {
    /// Whether the pointer is over a link in the text while ⌘ is held.
    pub link_hover: Rc<Cell<bool>>,
    /// Whether there is a thread or a new thread to attach to.
    pub somewhere: bool,
    /// Whether a stop is on its way.
    pub stopping: bool,
    pub send: SendButton,
    /// What is attached, at the top of the card and as chips in the text.
    pub attachments: &'a ComposerAttachments<Preview>,
    /// The language sizes are written in.
    pub locale: Locale,
    /// The permission mode, on the left of the controls.
    pub mode: Option<AnyElement>,
    /// The model and its effort, on the right.
    pub model: Option<AnyElement>,
    /// The usage limit's banner the card sits under.
    pub limit_banner: Option<AnyElement>,
    /// The question waiting, in a banner the card sits over.
    pub question_banner: Option<AnyElement>,
    /// Where the composer and what shows above it are, which the floating
    /// player keeps clear of.
    pub bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Why the provider the composer sends to cannot run, above the card.
    pub notice: Option<AnyElement>,
    pub queue_notice: Option<SharedString>,
    pub attach_error: Option<SharedString>,
    pub command_error: Option<Failure>,
}

/// Something that failed, above the card.
pub struct Failure {
    pub says: String,
    /// What the user can do about it, right after the text. The lines of the
    /// text then go on one line where they fit.
    pub action: Option<AnyElement>,
}

/// The button that stops the run under way.
fn stop_button<V: Host>(stopping: bool, cx: &mut Context<V>) -> Button {
    look::stop_button("stop", t(cx).stop, stopping, cx)
        .on_click(cx.listener(|this: &mut V, _, _, cx| this.stop(cx)))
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

/// Takes the suggested prompt with Right Arrow, or puts it away with Escape,
/// before the text field sees the key.
fn suggestion_key<V: Host>(
    view: &mut V,
    field: &Entity<TextareaState>,
    event: &KeyDownEvent,
    window: &mut Window,
    cx: &mut Context<V>,
) {
    let Some(key) = SuggestionKey::of(&event.keystroke) else {
        return;
    };
    let Some(suggestion) = view.suggestion(cx) else {
        return;
    };
    match key {
        SuggestionKey::Take => field::take_suggestion(field, suggestion, window, cx),
        SuggestionKey::Dismiss => view.dismiss_suggestion(cx),
    }
    cx.stop_propagation();
    cx.notify();
}

/// The composer of `view`, with what shows above it. `keys` adds the view's
/// own keys to the column.
pub fn composer<V: Host>(
    view: &V,
    composer: Composer,
    keys: impl FnOnce(Div, &mut Context<V>) -> Div,
    window: &Window,
    cx: &mut Context<V>,
) -> Div {
    let composer_t = t(cx);
    let field = view.field().clone();
    let focused = field.read(cx).focus_handle(cx).is_focused(window);
    let attachments = attachments::strip(composer.attachments.items(), composer.locale, cx);
    let (text, code_background) = field::render(&field, composer.attachments, composer.locale, cx);
    let menu = menu::render(view, window, cx);
    // The keys that take or put away the suggested prompt, which the
    // placeholder shows, in the controls row's free room.
    let suggestion_keys = view.suggestion(cx).is_some().then(|| {
        div()
            .min_w_0()
            .truncate()
            .px_1()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(composer_t.suggestion_keys)
    });
    let stopping = composer.stopping;
    let send =
        match composer.send {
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
                            .on_click(cx.listener(|this: &mut V, _, window, cx| {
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
                        .disabled(responding || !can_advance)
                        .on_click(cx.listener(|this: &mut V, _, window, cx| {
                            this.advance_question(window, cx)
                        })),
                )
                .when(working, |this| this.child(stop_button(stopping, cx)))
                .into_any_element(),
            SendButton::Stop => stop_button(stopping, cx).into_any_element(),
            SendButton::Resume => Button::new("resume-thread")
                .primary()
                .icon(Icon::new(Lucide::Play).size_4())
                .tooltip(composer_t.resume_thread)
                .on_click(cx.listener(|this: &mut V, _, _, cx| this.resume_queue(cx)))
                .size_8()
                .rounded(ButtonRounded::Size(px(16.)))
                .into_any_element(),
            SendButton::UpdateQueued => Button::new("update-queued")
                .primary()
                .icon(Icon::new(Lucide::Check).size_4())
                .tooltip(composer_t.update_queued_message)
                .on_click(cx.listener(|this: &mut V, _, _, cx| this.save_queued_edit(cx)))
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
                .on_click(cx.listener(|this: &mut V, event: &ClickEvent, window, cx| {
                    this.send_clicked(event.modifiers(), window, cx)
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
        .on_click(cx.listener(|this: &mut V, _, window, cx| {
            this.focus_composer(window, cx);
        }))
        .children(attachments)
        .child(
            // The text starts where the + icon below starts.
            div()
                .key_context(CONTEXT)
                .capture_action({
                    let field = field.clone();
                    move |action, window, cx| {
                        if field::markdown_newline(
                            &field,
                            action,
                            V::continues_lists(cx),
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
                    move |event, window, cx| {
                        if event.button != MouseButton::Left || !event.modifiers.secondary(cx) {
                            return;
                        }
                        let Some(href) = links::link_under(field.read(cx), event.position) else {
                            return;
                        };
                        window.prevent_default();
                        cx.stop_propagation();
                        V::open_link(&href, event.modifiers.shift, window, cx);
                    }
                })
                .on_mouse_move({
                    let (field, hover) = (field.clone(), composer.link_hover.clone());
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
                .child(link_pointer(field.clone(), composer.link_hover)),
        )
        .child(
            h_flex()
                .gap_1()
                .cursor_default()
                .child(
                    look::icon_button("attach", Lucide::Plus, composer_t.attach_tooltip)
                        .disabled(!composer.somewhere)
                        .on_click(cx.listener(|this: &mut V, _, window, cx| {
                            intake::pick(this, window, cx)
                        })),
                )
                .children(composer.mode)
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .justify_end()
                        .children(suggestion_keys),
                )
                .children(composer.model)
                .child(send),
        );
    let card = attachments::drop_highlight(card, cx);
    let card = div().relative().child(card).children(menu);
    // A question waiting shows in a banner the card sits over.
    let card = v_flex()
        .children(composer.limit_banner)
        .children(composer.question_banner)
        .child(card);
    // The composer with what shows above it, such as approvals and
    // notices, which the floating player keeps clear of.
    let bounds = composer.bounds;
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
        .capture_key_down(cx.listener(move |view, event, window, cx| {
            suggestion_key(view, &field, event, window, cx)
        }))
        .on_action(cx.listener(V::escape_stops));
    menu::keys(keys(column, cx), cx)
        .children(composer.notice)
        .when_some(composer.queue_notice, |this, notice| {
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
        .when_some(composer.attach_error, |this, reason| {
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
        .when_some(composer.command_error, |this, failure| {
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
