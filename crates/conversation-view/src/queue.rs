//! Messages waiting for the run under way, as upstream's
//! `QueuedRunsControl`: each a dashed bubble with Send now, edit in the
//! composer and remove, and a long queue folded to its first two. The thread
//! view keeps the queue, what is open and what the composer edits, and acts
//! on it; it gives them through [`Host`].

use std::collections::HashSet;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_conversation::user_message::{self, Attribution};
use tern_conversation::{QueuedMessage, SentAttachment};
use tern_protocol::ids::RunId;
use tern_ui::look::Lucide;
use tern_ui::pictures::cover;

use crate::images::{self, ImageHost, SentImage, SentImageRef};
use crate::user_messages;

/// A longer queue shows its first messages and a button that shows the
/// rest, as upstream's `QUEUE_VISIBLE_ROWS`.
const QUEUE_VISIBLE_ROWS: usize = 3;

/// The view the queue shows in: it sends, edits and removes a queued
/// message, opens a folded one, and shows the whole queue. A queued message
/// names its sender as a sent one does, and its images open as a sent
/// message's do.
pub trait Host: ImageHost + user_messages::Host {
    /// Starts the run of the queued message that starts `run`, or sends it
    /// into the run under way.
    fn send_queued_now(&mut self, run: &RunId, cx: &mut Context<Self>);

    /// Puts the queued message that starts `run` in the composer to edit.
    fn begin_queued_edit(&mut self, run: RunId, window: &mut Window, cx: &mut Context<Self>);

    /// Ends the edit and gives the composer back what it held before.
    fn cancel_queued_edit(&mut self, cx: &mut Context<Self>);

    /// Takes the queued message that starts `run` off the queue.
    fn cancel_queued(&mut self, run: RunId, cx: &mut Context<Self>);

    /// Opens or closes the folded queued message that starts `run`.
    fn toggle_queued_fold(&mut self, run: &RunId, cx: &mut Context<Self>);

    /// Shows the whole queue, or folds it to its first messages again.
    fn toggle_show_all(&mut self, cx: &mut Context<Self>);

    /// What the queue's buttons say, as the composer names them.
    fn labels(cx: &App) -> Labels;
}

/// What the queue's buttons and lines say.
#[derive(Clone, Copy)]
pub struct Labels {
    pub send_now: &'static str,
    /// Send now's tooltip for a message that starts a run, with its
    /// shortcut.
    pub send_now_start_tooltip: fn(Option<&str>) -> String,
    /// Send now's tooltip for a message that joins the run under way, with
    /// its shortcut.
    pub send_now_steer_tooltip: fn(Option<&str>) -> String,
    /// What a message just sent shows while the server takes it.
    pub saving: &'static str,
    pub editing_in_composer: &'static str,
    pub cancel: &'static str,
    /// The edit button's tooltip, with its shortcut.
    pub edit_in_composer: fn(Option<&str>) -> String,
    pub remove_from_queue: &'static str,
    /// What shows the rest of a queue of this many.
    pub show_all_queued: fn(usize) -> String,
    pub show_fewer: &'static str,
}

/// A message just sent to the queue, before the server has it.
pub struct Sending<'a> {
    /// What names its elements.
    pub key: &'a str,
    pub text: &'a str,
    pub attachments: Vec<SentAttachment<'a>>,
}

/// The queue as it shows.
pub struct Queue<'a> {
    /// The messages the server holds, in order.
    pub queued: Vec<QueuedMessage<'a>>,
    /// Those just sent, which show at once, without their actions until the
    /// server has them, as upstream's pending queued rows.
    pub sending: Vec<Sending<'a>>,
    /// Whether a long queue shows all its messages.
    pub show_all: bool,
    /// The run of the message the composer edits.
    pub editing: Option<RunId>,
    /// Why queued messages cannot be edited now, if they cannot.
    pub blocked: Option<&'static str>,
    /// The runs of the folded messages open.
    pub open: &'a HashSet<RunId>,
    /// The shortcut that sends the first message now.
    pub steer_shortcut: Option<String>,
    /// The shortcut that edits the last message.
    pub edit_shortcut: Option<String>,
}

/// The messages waiting behind the run in the timeline footer.
pub fn queue<V: Host>(queue: Queue<'_>, view: &Entity<V>, window: &Window, cx: &App) -> AnyElement {
    let Queue {
        queued,
        sending,
        show_all,
        editing,
        blocked,
        open,
        steer_shortcut,
        edit_shortcut,
    } = queue;
    let total = queued.len() + sending.len();
    if total == 0 {
        return div().into_any_element();
    }
    let collapsible = total > QUEUE_VISIBLE_ROWS;
    let visible = if collapsible && !show_all {
        QUEUE_VISIBLE_ROWS - 1
    } else {
        total
    };
    let t = V::labels(cx);
    let last = queued.len().saturating_sub(1);
    let mut items: Vec<AnyElement> = Vec::new();
    for (index, message) in queued.iter().enumerate() {
        if items.len() == visible {
            break;
        }
        let run = message.run.clone();
        let is_editing = editing.as_ref() == Some(&run);
        let thumbnails = queued_images(run.as_str(), &message.attachments, view, cx);
        let theme = cx.theme();
        // Upstream's `ghost-muted` buttons.
        let muted = theme.muted_foreground;
        let mut controls = h_flex()
            .flex_none()
            .items_center()
            .gap_0p5()
            .pr_1()
            .text_xs()
            .text_color(theme.muted_foreground);
        if message.can_send_now() && !is_editing {
            let shortcut = (index == 0).then_some(steer_shortcut.as_deref()).flatten();
            let tooltip = if message.starts_now {
                (t.send_now_start_tooltip)(shortcut)
            } else {
                (t.send_now_steer_tooltip)(shortcut)
            };
            let run = run.clone();
            controls =
                controls.child(
                    Button::new(SharedString::from(format!("send-now-{}", run.as_str())))
                        .ghost()
                        .xsmall()
                        .text_color(muted)
                        .icon(Icon::new(Lucide::ArrowUp).size_3p5())
                        .label(t.send_now)
                        .tooltip(tooltip)
                        .on_click(window.listener_for(view, move |this, _, _, cx| {
                            this.send_queued_now(&run, cx)
                        })),
                );
        }
        if is_editing {
            controls = controls
                .child(
                    div()
                        .px_1()
                        .text_color(theme.foreground)
                        .child(t.editing_in_composer),
                )
                .child(
                    Button::new("cancel-queued-edit")
                        .ghost()
                        .xsmall()
                        .label(t.cancel)
                        .on_click(
                            window.listener_for(view, |this, _, _, cx| this.cancel_queued_edit(cx)),
                        ),
                );
        } else {
            let shortcut = (index == last)
                .then_some(edit_shortcut.as_deref())
                .flatten();
            let tooltip: SharedString = match blocked {
                Some(reason) => reason.into(),
                None => (t.edit_in_composer)(shortcut).into(),
            };
            let edit_run = run.clone();
            let remove_run = run.clone();
            controls = controls
                .child(
                    Button::new(SharedString::from(format!("edit-{}", run.as_str())))
                        .ghost()
                        .xsmall()
                        .text_color(muted)
                        .icon(Icon::new(Lucide::Pencil).size_3p5())
                        .disabled(blocked.is_some())
                        .tooltip(tooltip)
                        .on_click(window.listener_for(view, move |this, _, window, cx| {
                            this.begin_queued_edit(edit_run.clone(), window, cx)
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("remove-{}", run.as_str())))
                        .ghost()
                        .xsmall()
                        .text_color(muted)
                        .icon(Icon::new(Lucide::X).size_3p5())
                        .tooltip(t.remove_from_queue)
                        .on_click(window.listener_for(view, move |this, _, _, cx| {
                            this.cancel_queued(remove_run.clone(), cx)
                        })),
                );
        }
        // A queued message from another sender folds as a sent one does.
        let fold = user_message::fold(
            message.attribution,
            message.scheduled_task.is_some(),
            message.text,
        )
        .map(|fold| {
            let open = open.contains(&run);
            let sender_title = message.sender.and_then(|sender| {
                user_messages::sender_title::<V>(
                    sender.thread,
                    sender
                        .title
                        .map(|title| SharedString::from(title.to_owned())),
                    sender.linked,
                    cx,
                )
            });
            let toggle = run.clone();
            let header = user_messages::fold_header::<V>(
                SharedString::from(format!("queued-fold-{}", run.as_str())),
                fold,
                sender_title,
                message.scheduled_task,
                message.text,
                open,
                cx,
            )
            .on_click(window.listener_for(view, move |this, _, _, cx| {
                this.toggle_queued_fold(&toggle, cx)
            }));
            let source = user_messages::fold_source::<V>(
                SharedString::from(format!("queued-source-{}", run.as_str())),
                fold,
                message
                    .sender
                    .map(|sender| (sender.thread.clone(), sender.linked)),
                cx,
            );
            QueuedFold {
                header: header.into_any_element(),
                open,
                source,
            }
        });
        items.push(queued_item(
            run.as_str(),
            message.text,
            thumbnails,
            is_editing,
            message.attribution == Some(Attribution::Server) && fold.is_none(),
            fold,
            controls.into_any_element(),
            cx,
        ));
    }
    for sent in sending {
        if items.len() == visible {
            break;
        }
        let thumbnails = queued_images(sent.key, &sent.attachments, view, cx);
        let theme = cx.theme();
        let saving = h_flex()
            .flex_none()
            .items_center()
            .gap_1()
            .px_1()
            .pr_2()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(Icon::new(Lucide::Clock3).size_3())
            .child(t.saving);
        items.push(queued_item(
            sent.key,
            sent.text,
            thumbnails,
            false,
            false,
            None,
            saving.into_any_element(),
            cx,
        ));
    }
    let theme = cx.theme();
    let toggle = collapsible.then(|| {
        let label: SharedString = if show_all {
            t.show_fewer.into()
        } else {
            (t.show_all_queued)(total).into()
        };
        h_flex()
            .id("queue-show-all")
            .self_end()
            .pr_1()
            .gap_0p5()
            .items_center()
            .text_xs()
            .font_medium()
            .text_color(theme.muted_foreground)
            .cursor_pointer()
            .hover(|style| style.underline().text_color(theme.foreground))
            .child(label)
            .child(
                Icon::new(if show_all {
                    Lucide::ChevronUp
                } else {
                    Lucide::ChevronDown
                })
                .size_3p5(),
            )
            .on_click(window.listener_for(view, |this, _, _, cx| this.toggle_show_all(cx)))
    });
    v_flex()
        .w_full()
        .gap_2()
        .child(v_flex().w_full().items_end().gap_3().children(items))
        .children(toggle)
        .into_any_element()
}

/// How large a queued message's images show.
const QUEUED_IMAGE: Pixels = px(32.);

/// A queued message's images, as upstream's `QueuedRunsControl`: 32px
/// squares that open in the viewer, among the message's images.
fn queued_images<V: ImageHost>(
    key: &str,
    attachments: &[SentAttachment<'_>],
    view: &Entity<V>,
    cx: &App,
) -> Option<AnyElement> {
    let refs: Vec<SentImageRef> = attachments
        .iter()
        .filter(|sent| sent.image)
        .map(|sent| SentImageRef {
            id: sent.id.to_owned().into(),
            name: sent.name.to_owned().into(),
        })
        .collect();
    if refs.is_empty() {
        return None;
    }
    let theme = cx.theme();
    let (border, background, muted) = (theme.border, theme.background, theme.muted);
    let cache = view.read(cx).sent_images().borrow();
    let view = view.downgrade();
    let ready: Vec<usize> = (0..refs.len())
        .filter(|&index| matches!(cache.get(&refs[index].id), Some(SentImage::Ready(..))))
        .collect();
    let gallery: images::Items = ready
        .iter()
        .map(|&index| images::ViewerItem::sent(&refs[index].id, &refs[index].name))
        .collect();
    let run = key.to_owned();
    Some(
        h_flex()
            .flex_none()
            .flex_wrap()
            .gap_1()
            .children(refs.iter().enumerate().map(|(index, image)| {
                let tile = div()
                    .id(SharedString::from(format!("queued-image-{run}-{index}")))
                    .flex_none()
                    .size(QUEUED_IMAGE)
                    .overflow_hidden()
                    .rounded_md()
                    .border_1()
                    .border_color(border.opacity(0.7))
                    .bg(background);
                let tooltip = image.name.clone();
                match (
                    cache.get(&image.id),
                    ready.iter().position(|&at| at == index),
                ) {
                    (Some(SentImage::Ready(preview, _)), Some(at)) => {
                        let tile = tile
                            .child(
                                img(cover(preview, size(QUEUED_IMAGE, QUEUED_IMAGE)))
                                    .size_full()
                                    .object_fit(ObjectFit::Cover),
                            )
                            .tooltip(move |window, cx| {
                                Tooltip::new(tooltip.clone()).build(window, cx)
                            });
                        images::viewable(tile, &gallery, at, &view).into_any_element()
                    }
                    _ => tile.bg(muted.opacity(0.6)).into_any_element(),
                }
            }))
            .into_any_element(),
    )
}

/// What a folded queued message shows: its one line, whether it is open,
/// and what opens the task or thread it came from.
struct QueuedFold {
    header: AnyElement,
    open: bool,
    source: Option<AnyElement>,
}

/// The hover group of a queued message, whose link to its sender shows
/// while it is pointed at.
const QUEUED_GROUP: &str = "queued";

/// One queued message: a dashed, unfilled bubble, as a turn not sent yet,
/// with its controls under it, as upstream's `QueuedMessage`. A folded one
/// shows its full text inline while open.
/// One the server sent says so over it, as a sent one does.
#[allow(clippy::too_many_arguments)]
fn queued_item(
    key: &str,
    text: &str,
    thumbnails: Option<AnyElement>,
    editing: bool,
    from_server: bool,
    fold: Option<QueuedFold>,
    controls: AnyElement,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let (border, color) = if editing {
        (theme.primary.opacity(0.6), theme.foreground)
    } else {
        (theme.muted_foreground.opacity(0.4), theme.muted_foreground)
    };
    let text = text.trim();
    let folded = fold.is_some();
    let open = fold.as_ref().is_some_and(|fold| fold.open);
    let (header, source) = match fold {
        Some(fold) => (Some(fold.header), fold.source),
        None => (None, None),
    };
    let body = (!folded || open).then(|| {
        div()
            .id(SharedString::from(format!("queued-body-{key}")))
            .flex()
            .flex_col()
            .gap_2()
            .when(folded, |this| this.px_3().pb_2())
            .children(thumbnails)
            .when(!text.is_empty(), |this| {
                this.child(div().child(SharedString::from(text.to_owned())))
            })
    });
    v_flex()
        .group(QUEUED_GROUP)
        .w_full()
        .items_end()
        .gap_1()
        .when(from_server, |this| {
            this.child(
                div()
                    .mr_1()
                    .text_size(px(11.))
                    .text_color(theme.muted_foreground.opacity(0.7))
                    .child(crate::text::t(cx).sent_by_server),
            )
        })
        .child(
            v_flex()
                .min_w_0()
                .max_w(relative(0.8))
                .when(open, |this| this.w(relative(0.8)))
                .when(!folded, |this| this.px_3().py_2())
                .rounded(px(16.))
                .border_1()
                .border_dashed()
                .border_color(border)
                .text_sm()
                .text_color(color)
                .children(header)
                .children(body),
        )
        .child(
            h_flex()
                .items_center()
                .text_xs()
                .when_some(source, |this, source| {
                    this.child(
                        div()
                            .id(SharedString::from(format!("queued-link-{key}")))
                            .px_1()
                            .mr_1()
                            .invisible()
                            .group_hover(QUEUED_GROUP, |style| style.visible())
                            .child(source),
                    )
                })
                .child(controls),
        )
        .into_any_element()
}
