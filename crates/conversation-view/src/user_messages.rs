//! The user's messages as the conversation shows them: the bubble with its
//! words as typed, the long message that folds past a height, the line a
//! message another sender sent folds to with what opens its source, the
//! mark over a steer, and the actions and time under it while the pointer is
//! on it. The thread view keeps which messages are open and how tall each
//! measured, draws a message's chips and images, asks before a rewind, and
//! knows the threads and scheduled tasks; it gives them through [`Host`].

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_conversation::user_message::{self, Attribution, Fold, SteerMark};
use tern_protocol::ids::{ScheduledTaskId, ThreadId};
use tern_ui::live_tooltip::LiveTooltip as _;
use tern_ui::look::{self, Lucide};

use crate::find_marks::RowMarks;
use crate::message_actions;
use crate::rewind_dialog::Rewind;
use crate::text::t;

/// The view the user's messages show in: it opens and closes a message and
/// measures its row again, asks before a rewind, and names and opens the
/// threads and scheduled tasks a message came from.
pub trait Host: Sized + 'static {
    /// Opens or closes what `key` names in the row `row`, a folded message
    /// or a long one's full text, whose height changes.
    fn toggle(&mut self, key: SharedString, row: usize, cx: &mut Context<Self>);

    /// Stops the conversation from following its newest rows, as opening a
    /// folded message does, so it stays where the user is reading.
    fn pause_following_tail(&self, cx: &App);

    /// Measures the row `row` again, after its height changed.
    fn remeasure_row(&mut self, row: usize, cx: &mut Context<Self>);

    /// Asks how to do `rewind`, which goes to before a message.
    fn ask_rewind(&mut self, rewind: Rewind, window: &mut Window, cx: &mut Context<Self>);

    /// The text size the user chose, in pixels, which a long message's fold
    /// is measured in.
    fn text_size(cx: &App) -> f32;

    /// The title of `thread` while it is a thread of this server.
    fn thread_title(thread: &ThreadId, cx: &App) -> Option<String>;

    /// Opens `thread`, the thread another agent's message came from.
    fn open_thread(thread: ThreadId, window: &mut Window, cx: &mut App);

    /// The title of the scheduled task `task`, once the tasks are known.
    fn task_title(task: &ScheduledTaskId, cx: &App) -> Option<String>;

    /// Opens the scheduled tasks, where a schedule's prompt came from.
    fn open_scheduled_tasks(window: &mut Window, cx: &mut App);

    /// What the line of a schedule's prompt says it is, and what its link to
    /// the scheduled tasks says, as the scheduled tasks name them.
    fn schedule_labels(cx: &App) -> ScheduleLabels;

    /// `text` as a message shows it: each file mention as its file's name,
    /// with where those names sit in the result.
    fn show_mentions(text: &str) -> (String, Vec<Range<usize>>);
}

/// What the line of a schedule's prompt and its link say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduleLabels {
    /// What the line says the message is.
    pub message: &'static str,
    /// The link to the scheduled tasks.
    pub open_task: &'static str,
}

/// What the thread view draws for a message of the user's itself.
type Draw<'a> = Box<dyn FnOnce(&App) -> AnyElement + 'a>;

/// What the thread view draws for the images above a message, told whether a
/// bubble sits under them.
type DrawImages<'a> = Box<dyn FnOnce(bool, &App) -> AnyElement + 'a>;

/// A message of the user's, as its row shows it.
pub struct UserMessage<'a> {
    /// The row it is in.
    pub index: usize,
    pub id: &'a SharedString,
    pub text: &'a SharedString,
    pub streaming: bool,
    /// The names of the files that came with it, less those its chips stand
    /// for.
    pub attachments: &'a Option<SharedString>,
    /// The thread that a rewind to before it is of, and the turn count it goes to.
    pub rewind: &'a Option<(ThreadId, u64)>,
    /// When it last changed, once it stopped streaming.
    pub time: &'a Option<SharedString>,
    /// For a message a schedule sent, its task.
    pub scheduled_task: Option<&'a ScheduledTaskId>,
    /// Who sent it when it was not the user.
    pub attribution: Option<Attribution>,
    /// For a message an agent sent: its thread, the title the message
    /// carries, and whether it is on a linked server.
    pub sender: &'a Option<(ThreadId, Option<SharedString>, bool)>,
    /// For a message that steered a running turn, its mark.
    pub steer: Option<SteerMark>,
    /// Draws its text with its chips in its lines, for a message whose
    /// context links show as chips.
    pub chips: Option<Draw<'a>>,
    /// Draws the images it carries, for a message with images.
    pub images: Option<DrawImages<'a>>,
}

/// A message of the user's: its words as typed, not read as Markdown, in a
/// bubble, with its images above it, and under it, while the pointer is on
/// it, the source it came from, its time, the rewind and copy. `expanded`
/// are the messages open and `heights` how tall each measured.
pub fn message<V: Host>(
    message: UserMessage<'_>,
    expanded: &HashSet<SharedString>,
    heights: &Rc<RefCell<HashMap<SharedString, f32>>>,
    view: &WeakEntity<V>,
    marks: Option<&RowMarks>,
    cx: &App,
) -> AnyElement {
    let UserMessage {
        index,
        id,
        text,
        streaming,
        attachments,
        rewind,
        time,
        scheduled_task,
        attribution,
        sender,
        steer,
        chips,
        images,
    } = message;
    let theme = cx.theme();
    let copy = message_actions::copy_button(id, text, streaming, cx);
    let actions = message_actions::actions(id);
    let time = message_actions::time(time.clone(), cx);
    let rewind = rewind.clone().map(|(thread, turn_count)| {
        let (view, text) = (view.clone(), text.clone());
        let rewind = Rewind {
            thread,
            turn_count,
            text,
        };
        look::icon_button(
            SharedString::from(format!("rewind-{id}")),
            Lucide::Undo2,
            t(cx).rewind_tooltip,
        )
        .on_click(move |_, window, cx| {
            let rewind = rewind.clone();
            // The view outlives its list, so the update only fails while it closes.
            let _ = view.update(cx, |view, cx| view.ask_rewind(rewind, window, cx));
        })
    });
    let t = t(cx);
    // Messages from another agent, scheduled prompts and
    // long server messages fold to one line.
    let fold = user_message::fold(attribution, scheduled_task.is_some(), text);
    let open = expanded.contains(id);
    let header = fold.map(|fold| {
        let sender_title = sender.as_ref().and_then(|(thread, title, linked)| {
            sender_title::<V>(thread, title.clone(), *linked, cx)
        });
        let (view, toggle) = (view.clone(), id.clone());
        fold_header::<V>(
            SharedString::from(format!("fold-{id}")),
            fold,
            sender_title,
            scheduled_task,
            text,
            open,
            cx,
        )
        .on_click(move |_, _, cx| {
            let toggle = toggle.clone();
            // The view outlives its list, so the update only fails while it closes.
            let _ = view.update(cx, |view, cx| {
                if !open {
                    view.pause_following_tail(cx);
                }
                view.toggle(toggle, index, cx)
            });
        })
    });
    let show_text = (fold.is_none() || open) && !text.is_empty();
    let source = fold.and_then(|fold| {
        fold_source::<V>(
            SharedString::from(format!("source-{id}")),
            fold,
            sender
                .as_ref()
                .map(|(thread, _, linked)| (thread.clone(), *linked)),
            cx,
        )
    });
    // A long message of the user's folds past upstream's
    // `max-h-44`, its foot fading out, once it measures
    // twice that, as `CollapsibleUserMessageBody`.
    let rem = V::text_size(cx);
    let full_key = SharedString::from(format!("full-{id}"));
    let foldable = fold.is_none()
        && heights
            .borrow()
            .get(id)
            .is_some_and(|height| user_message::tall_enough_to_fold(*height, rem));
    let collapsed = foldable && !expanded.contains(&full_key);
    let body = show_text.then(|| {
        let measure = {
            let (heights, key, view) = (heights.clone(), id.clone(), view.clone());
            canvas(
                move |bounds, _, cx| {
                    let height = f32::from(bounds.size.height);
                    let before = heights.borrow_mut().insert(key.clone(), height);
                    let folds = |height: Option<f32>| {
                        height.is_some_and(|height| user_message::tall_enough_to_fold(height, rem))
                    };
                    // Folding changes the row's height, so the list
                    // measures it again.
                    if folds(before) != folds(Some(height)) {
                        let view = view.clone();
                        cx.defer(move |cx| {
                            let _ = view.update(cx, |view, cx| {
                                view.remeasure_row(index, cx);
                                cx.notify();
                            });
                        });
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full()
        };
        let surface = look::message_surface(cx);
        div()
            .id(SharedString::from(format!("body-{id}")))
            .relative()
            .when(fold.is_some(), |this| this.px_3().pb_3())
            .when(collapsed, |this| {
                this.max_h(rems(user_message::FOLDED_HEIGHT_REMS))
                    .overflow_hidden()
            })
            .child(
                div()
                    .relative()
                    .whitespace_normal()
                    .child(match chips {
                        Some(chips) => chips(cx),
                        None => user_text::<V>(
                            text,
                            marks.map_or(&[][..], |marks| &marks.plain[..]),
                            cx,
                        ),
                    })
                    .when(fold.is_none(), |this| this.child(measure)),
            )
            .when(collapsed, |this| {
                this.child(look::foot_fade(surface).h(rems(user_message::FOLD_FADE_REMS)))
            })
    });
    let show_more = foldable.then(|| {
        let (view, toggle) = (view.clone(), full_key.clone());
        h_flex().justify_end().mt_1p5().child(
            Button::new(SharedString::from(format!("show-more-{id}")))
                .ghost()
                .xsmall()
                .text_color(theme.muted_foreground)
                .label(if collapsed {
                    t.show_full_message
                } else {
                    t.show_less
                })
                .on_click(move |_, _, cx| {
                    let toggle = toggle.clone();
                    // The view outlives its list, so the update only fails while it closes.
                    let _ = view.update(cx, |view, cx| view.toggle(toggle, index, cx));
                }),
        )
    });
    // The mark over a steer, as upstream's
    // `UserMessageIntentMarker`.
    let steer_mark = steer.map(|mark| {
        let tooltip: SharedString = if mark.unread {
            t.steer_unread_tooltip
        } else if mark.promoted {
            t.steer_promoted_tooltip
        } else {
            t.steer_tooltip
        }
        .into();
        h_flex()
            .id(SharedString::from(format!("steer-{id}")))
            .mr_1()
            .gap_1()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(Icon::new(Lucide::Redo2).size_3())
            .child(if mark.unread {
                t.steer_unread
            } else {
                t.steer_mark
            })
            .live_tooltip(tooltip)
    });
    let server_mark = (attribution == Some(Attribution::Server) && fold != Some(Fold::Server))
        .then(|| {
            div()
                .mr_1()
                .text_size(px(11.))
                .text_color(theme.muted_foreground.opacity(0.7))
                .child(t.sent_by_server)
        });
    // Images sit above the bubble as their own shape, and
    // images alone need no bubble, as upstream shows them.
    let has_bubble = fold.is_some() || show_text || attachments.is_some() || images.is_none();
    let shown_images = images.map(|images| images(has_bubble, cx));
    let bubble = v_flex()
        .when(fold.is_some() && open, |this| this.w(relative(0.8)))
        .max_w(relative(0.8))
        .min_w_0()
        .gap_1()
        .when(fold.is_none(), |this| this.p_3())
        .rounded(px(look::RADIUS_2XL))
        .bg(look::message_surface(cx))
        .text_sm()
        .line_height(relative(1.625))
        .children(header)
        .children(body)
        .children(show_more)
        .when_some(attachments.clone(), |this, attachments| {
            this.child(
                h_flex()
                    .gap_1()
                    .when(fold.is_some(), |this| this.px_3().pb_3())
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(Icon::new(Lucide::Paperclip).size_3())
                    .child(attachments),
            )
        });
    v_flex()
        .w_full()
        .items_end()
        .gap_1()
        .children(server_mark)
        .children(steer_mark)
        .children(shown_images)
        .when(has_bubble, |this| this.child(bubble))
        // Upstream's order: the time, then the buttons close
        // together (`gap-0.5`). A folded message shows them
        // only while open.
        .when(fold.is_none() || open, |this| {
            this.child(
                h_flex().text_xs().child(
                    actions
                        .gap_2()
                        .children(source)
                        .children(time)
                        .child(h_flex().gap_0p5().children(rewind).children(copy)),
                ),
            )
        })
        .into_any_element()
}

/// The title of the thread whose agent sent a message: the one the message
/// carries, or this server's thread's own.
pub fn sender_title<V: Host>(
    thread: &ThreadId,
    title: Option<SharedString>,
    linked: bool,
    cx: &App,
) -> Option<SharedString> {
    title.or_else(|| {
        (!linked)
            .then(|| V::thread_title(thread, cx))
            .flatten()
            .map(SharedString::from)
    })
}

/// The one line a message another sender sent folds to: its sender and
/// what it says, as upstream's `FoldedMessageHeader`. Clicking it opens or
/// closes the message.
pub fn fold_header<V: Host>(
    id: SharedString,
    fold: Fold,
    sender_title: Option<SharedString>,
    scheduled_task: Option<&ScheduledTaskId>,
    text: &str,
    open: bool,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let (icon, label, fit) = match fold {
        Fold::Agent => (
            Lucide::MessagesSquare,
            sender_title
                .clone()
                .unwrap_or_else(|| SharedString::from(t(cx).agent_sender)),
            sender_title.is_none(),
        ),
        Fold::Automation => (
            Lucide::CalendarClock,
            SharedString::from(V::schedule_labels(cx).message),
            true,
        ),
        Fold::Server => (Lucide::Server, t(cx).sent_by_server.into(), true),
    };
    let summary: SharedString = match (fold, scheduled_task) {
        (Fold::Automation, Some(task)) => V::task_title(task, cx)
            .unwrap_or_else(|| user_message::fold_summary(text).to_owned())
            .into(),
        _ => user_message::fold_summary(text).to_owned().into(),
    };
    h_flex()
        .id(id)
        .when(fold == Fold::Server, |this| {
            this.role(Role::Button).tab_index(0).aria_expanded(open)
        })
        .w_full()
        .min_w_0()
        .gap_1p5()
        .px_3()
        .py_2()
        .rounded(px(look::RADIUS_2XL))
        .cursor_pointer()
        .child(
            Icon::new(icon)
                .size_4()
                .flex_none()
                .text_color(theme.muted_foreground),
        )
        .child(
            div()
                .flex_none()
                .when(!fit, |this| this.max_w(relative(0.5)).truncate())
                .text_color(theme.muted_foreground)
                .child(label),
        )
        .child(div().min_w_0().flex_1().truncate().child(summary))
        .child(
            Icon::new(if open {
                Lucide::ChevronUp
            } else {
                Lucide::ChevronDown
            })
            .size_3p5()
            .flex_none()
            .text_color(theme.muted_foreground),
        )
}

/// What opens the thread or the task a folded message came from, as
/// upstream's muted `InlineButton`: the scheduled tasks for a schedule's
/// prompt, the sender's thread for another agent's message while it is on
/// this server. `sender` is the sender's thread and whether it is linked.
pub fn fold_source<V: Host>(
    id: SharedString,
    fold: Fold,
    sender: Option<(ThreadId, bool)>,
    cx: &App,
) -> Option<AnyElement> {
    let muted = cx.theme().muted_foreground;
    let link = |label: &'static str| {
        div()
            .id(id.clone())
            .text_color(muted)
            .cursor_pointer()
            .hover(|style| style.underline())
            .child(label)
    };
    match fold {
        Fold::Server => None,
        Fold::Automation => Some(
            link(V::schedule_labels(cx).open_task)
                .on_click(|_, window, cx| V::open_scheduled_tasks(window, cx))
                .into_any_element(),
        ),
        Fold::Agent => sender
            .filter(|(thread, linked)| !linked && V::thread_title(thread, cx).is_some())
            .map(|(thread, _)| {
                link(t(cx).open_sender_thread)
                    .on_click(move |_, window, cx| V::open_thread(thread.clone(), window, cx))
                    .into_any_element()
            }),
    }
}

// Determine the fold before placing the row. Otherwise the first frame
// uses the full height and the next one moves the reader when it folds.
pub(super) fn body_height<V: Host>(
    text: &SharedString,
    lane: Pixels,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    let width = (lane * 0.8 - window.rem_size() * 1.5).max(px(1.));
    let mut body = div()
        .w(width)
        .text_sm()
        .line_height(relative(1.625))
        .whitespace_normal()
        .child(user_text::<V>(text, &[], cx))
        .into_any_element();
    f32::from(
        body.layout_as_root(size(width.into(), AvailableSpace::MinContent), window, cx)
            .height,
    )
}

/// The user's words as typed, with each file mention shown by its file's
/// name on a chip-like fill, as upstream draws it.
/// A message of the user's as typed, its mentions named, with `found`, the
/// ranges find marks and whether each is the selected match.
fn user_text<V: Host>(text: &SharedString, found: &[(Range<usize>, bool)], cx: &App) -> AnyElement {
    let (shown, names) = V::show_mentions(text);
    if names.is_empty() && found.is_empty() {
        return text.clone().into_any_element();
    }
    let style = HighlightStyle {
        font_weight: Some(FontWeight::MEDIUM),
        background_color: Some(cx.theme().input),
        ..Default::default()
    };
    let colors = look::find_match(cx);
    let marks = found.iter().map(|(range, active)| {
        let (fill, text) = if *active {
            (colors.active_fill, colors.active_text)
        } else {
            (colors.fill, colors.text)
        };
        (
            range.clone(),
            HighlightStyle {
                color: Some(text),
                background_color: Some(fill),
                ..Default::default()
            },
        )
    });
    let highlights: Vec<_> =
        combine_highlights(names.into_iter().map(|range| (range, style)), marks)
            .filter(|(range, _)| range.end <= shown.len())
            .collect();
    StyledText::new(shown)
        .with_highlights(highlights)
        .into_any_element()
}
