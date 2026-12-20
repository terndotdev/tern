//! The composer: one card with the text on top and its controls along the
//! bottom, as `docs/ui.md` describes the composer every chat app shares,
//! with the banners it sits under and the lines above it. The thread view
//! keeps the text, what is attached, the run, the question and the queue,
//! picks the send button, and acts on its buttons and keys; it gives them
//! through [`Host`].

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonRounded, ButtonVariants as _};
use gpui_kit::component::input::{Enter, Escape, TextareaState};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_core::command::Attempt;
use tern_ui::look::{self, Lucide};

use crate::links;
use crate::text::t;

/// The key context of the composer's text, which takes the alternate send
/// shortcut before the text field does.
pub const CONTEXT: &str = "Composer";

/// The view the composer shows in: it sends, stops, answers the question
/// waiting, goes on with a held queue, saves a queued message's edit,
/// attaches, opens a link in the text, and takes the composer's keys.
pub trait Host: Sized + 'static {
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

    /// Asks for files and attaches them.
    fn pick_attachments(&mut self, window: &mut Window, cx: &mut Context<Self>);

    /// Takes the textarea's newline, which may continue a Markdown list.
    fn continue_list(&mut self, action: &Enter, window: &mut Window, cx: &mut Context<Self>);

    /// Takes a key before the composer sees it, for the suggested prompt.
    fn suggestion_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>);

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

/// What the composer shows.
pub struct Composer {
    /// The text field, as the thread view builds it.
    pub text: AnyElement,
    /// The text field's state, for its links.
    pub field: Entity<TextareaState>,
    /// Whether the pointer is over a link in the text while ⌘ is held.
    pub link_hover: Rc<Cell<bool>>,
    /// Whether the text field has focus.
    pub focused: bool,
    /// Whether there is a thread or a new thread to attach to.
    pub somewhere: bool,
    /// Whether a stop is on its way.
    pub stopping: bool,
    /// Whether a suggested prompt is offered.
    pub suggestion: bool,
    pub send: SendButton,
    /// What is attached, at the top of the card.
    pub attachments: Option<AnyElement>,
    /// The permission mode, on the left of the controls.
    pub mode: Option<AnyElement>,
    /// The model and its effort, on the right.
    pub model: Option<AnyElement>,
    /// The `@`, `/` and `$` menu over the card.
    pub menu: Option<AnyElement>,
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
    pub command_error: Option<(Attempt, SharedString)>,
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

/// The composer, with what shows above it. `keys` adds the thread view's
/// own keys and those of the open menu to the column.
pub fn composer<V: Host>(
    composer: Composer,
    keys: impl FnOnce(Div, &mut Context<V>) -> Div,
    cx: &mut Context<V>,
) -> Div {
    let composer_t = t(cx);
    // The keys that take or put away the suggested prompt, which the
    // placeholder shows, in the controls row's free room.
    let suggestion_keys = composer.suggestion.then(|| {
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
    let field = composer.field.clone();
    let card = v_flex()
        .id("composer")
        .w_full()
        .p_1p5()
        .gap_1()
        .rounded(px(look::RADIUS_COMPOSER))
        .border_1()
        .border_color(if composer.focused {
            theme.ring
        } else {
            theme.input
        })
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
        .children(composer.attachments)
        .child(
            // The text starts where the + icon below starts.
            div()
                .key_context(CONTEXT)
                .capture_action(cx.listener(V::continue_list))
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
                .child(composer.text)
                .child(link_pointer(field, composer.link_hover)),
        )
        .child(
            h_flex()
                .gap_1()
                .cursor_default()
                .child(
                    look::icon_button("attach", Lucide::Plus, composer_t.attach_tooltip)
                        .disabled(!composer.somewhere)
                        .on_click(cx.listener(|this: &mut V, _, window, cx| {
                            this.pick_attachments(window, cx)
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
    let card = crate::attachments::drop_highlight(card, cx);
    let card = div().relative().child(card).children(composer.menu);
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
        .capture_key_down(cx.listener(V::suggestion_key))
        .on_action(cx.listener(V::escape_stops));
    keys(column, cx)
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
        .when_some(composer.command_error, |this, (attempt, reason)| {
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
