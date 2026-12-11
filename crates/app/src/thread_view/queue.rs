//! Messages waiting for the run under way, as upstream's
//! `QueuedRunsControl`: each a dashed bubble with Send now, edit in the
//! composer and remove, a long queue folded to its first two, and the
//! composer's Resume thread for a queue a stop held.

use super::*;
use crate::keymap;
use tern_composer::command;
use tern_composer_view::text::t;

#[cfg(test)]
mod tests;

/// A longer queue shows its first messages and a button that shows the
/// rest, as upstream's `QUEUE_VISIBLE_ROWS`.
const QUEUE_VISIBLE_ROWS: usize = 3;

/// A queued message the composer holds for editing, with what the composer
/// held before, which comes back once the edit is saved or cancelled.
pub(super) struct QueuedEdit {
    pub run: RunId,
    /// The message's text when the edit began, to tell whether it changed.
    original: String,
    stash: drafts::Draft<Staged<attach::Preview>>,
}

impl ThreadView {
    /// Lets a queue a stop held go on: the composer's Resume thread.
    pub(super) fn resume_queue(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        self.command_error = None;
        cx.emit(ThreadViewEvent::Dispatch(command::resume_queue(thread)));
        cx.notify();
    }

    /// Whether the composer's button resumes a queue a stop held: nothing
    /// typed, nothing running, and messages held, as upstream's
    /// `canResume && !hasSendableContent`.
    pub(super) fn shows_resume(&self, empty: bool) -> bool {
        empty && self.queued_edit.is_none() && !self.working() && self.thread.queue_held()
    }

    /// Why queued messages cannot be edited now, if they cannot: an open
    /// question holds the composer.
    fn edit_blocked(&self, cx: &App) -> Option<&'static str> {
        self.active_question()
            .is_some()
            .then(|| t(cx).edit_blocked_by_question)
    }

    /// Puts the queued message that starts `run` in the composer to edit,
    /// keeping what the composer held until the edit ends.
    pub(super) fn begin_queued_edit(
        &mut self,
        run: RunId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.edit_blocked(cx).is_some() {
            return;
        }
        let Some(text) = self
            .thread
            .queued_messages()
            .into_iter()
            .find(|message| *message.run == run)
            .map(|message| message.text.to_owned())
        else {
            return;
        };
        self.finish_composer_history();
        let stash = match self.queued_edit.take() {
            // Moving to another message keeps the composer's own draft.
            Some(edit) => edit.stash,
            None => drafts::Draft {
                text: self
                    .restore
                    .take()
                    .unwrap_or_else(|| self.composer.read(cx).value().to_string()),
                attachments: self.attachments.take(),
            },
        };
        self.queued_edit = Some(QueuedEdit {
            run,
            original: text.clone(),
            stash,
        });
        self.queue_notice = None;
        let end = text.len();
        self.composer.update(cx, |composer, cx| {
            composer.set_value(text, window, cx);
            composer.set_selected_range(end..end, cx);
        });
        self.composer.focus_handle(cx).focus(window, cx);
        self.remeasure_queue(cx);
        cx.notify();
    }

    /// Ends the edit and gives the composer back what it held before.
    pub(super) fn cancel_queued_edit(&mut self, cx: &mut Context<Self>) {
        if let Some(edit) = self.queued_edit.take() {
            self.restore_stash(edit.stash);
            self.remeasure_queue(cx);
            cx.notify();
        }
    }

    fn restore_stash(&mut self, stash: drafts::Draft<Staged<attach::Preview>>) {
        self.attachments = attach::Attachments::from_items(stash.attachments);
        self.restore = Some(stash.text);
    }

    /// Saves the edit with the composer's text, as the composer's Update
    /// queued message, and gives the composer back what it held before.
    pub(super) fn save_queued_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.queued_edit.take() else {
            return;
        };
        let text = self.composer.read(cx).value().to_string();
        if let Some(thread) = self.open.clone() {
            let queued = self.thread.queued_messages();
            if let Some(message) = queued.iter().find(|message| *message.run == edit.run)
                && let Some(command) = command::edit_queued(thread, message, &text)
            {
                self.command_error = None;
                cx.emit(ThreadViewEvent::Dispatch(command));
            }
        }
        self.restore_stash(edit.stash);
        self.remeasure_queue(cx);
        cx.notify();
    }

    /// Ends an edit whose message left the queue, as when its run started:
    /// a changed text stays in the composer, as upstream's, and an
    /// unchanged one gives the composer back what it held.
    pub(super) fn end_stale_queued_edit(&mut self, cx: &mut Context<Self>) {
        let Some(run) = self.queued_edit.as_ref().map(|edit| edit.run.clone()) else {
            return;
        };
        if self
            .thread
            .queued_messages()
            .iter()
            .any(|message| *message.run == run)
        {
            return;
        }
        let Some(edit) = self.queued_edit.take() else {
            return;
        };
        let text = self
            .restore
            .clone()
            .unwrap_or_else(|| self.composer.read(cx).value().to_string());
        let kept = text != edit.original && !text.trim().is_empty();
        let t = t(cx);
        if kept {
            // The draft the edit set aside follows the kept edit.
            let draft = edit.stash.text.trim();
            self.restore = Some(if draft.is_empty() {
                text
            } else {
                format!("{text}\n\n{draft}")
            });
            self.attachments = attach::Attachments::from_items(edit.stash.attachments);
            self.queue_notice = Some(t.edit_kept.into());
        } else {
            self.restore_stash(edit.stash);
            self.queue_notice = Some(t.edit_discarded.into());
        }
        cx.notify();
    }

    /// Edits the last queued message in the composer, as upstream's
    /// `thread.editQueuedMessage`. Otherwise the key moves the caret.
    pub(super) fn edit_last_queued(
        &mut self,
        _: &crate::EditQueued,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let last = self
            .thread
            .queued_messages()
            .last()
            .map(|message| message.run.clone());
        match last {
            Some(run) if self.queued_edit.is_none() && self.edit_blocked(cx).is_none() => {
                self.queue_show_all = true;
                self.begin_queued_edit(run, window, cx);
            }
            _ => cx.propagate(),
        }
    }

    /// Sends the first queued message now, as upstream's
    /// `thread.steerQueuedMessage` does, when it can go.
    pub fn steer_next(&mut self, cx: &mut Context<Self>) {
        let first = self
            .thread
            .queued_messages()
            .first()
            .map(|message| message.run.clone());
        if let Some(run) = first {
            self.send_queued_now(&run, cx);
        }
    }

    /// Starts the run of the queued message that starts `run`, or sends it
    /// into the run under way.
    pub(super) fn send_queued_now(&mut self, run: &RunId, cx: &mut Context<Self>) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        let queued = self.thread.queued_messages();
        let Some(message) = queued.iter().find(|message| message.run == run) else {
            return;
        };
        if let Some(command) = command::send_queued_now(thread, message) {
            self.command_error = None;
            cx.emit(ThreadViewEvent::Dispatch(command));
            cx.notify();
        }
    }

    pub(super) fn cancel_queued(&mut self, run: RunId, cx: &mut Context<Self>) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        self.command_error = None;
        cx.emit(ThreadViewEvent::Dispatch(command::cancel_queued(
            thread, run,
        )));
        cx.notify();
    }

    pub(super) fn has_queued_rows(&self) -> bool {
        self.outbox.queued(self.shown_thread()).next().is_some()
            || !self.thread.queued_messages().is_empty()
    }

    /// Local changes to the queue can change the footer's height before the
    /// next server update.
    fn remeasure_queue(&self, cx: &mut Context<Self>) {
        if matches!(self.rows.last(), Some(Row::Queue)) {
            let end = self.rows.len();
            self.scroller.update(cx, |scroller, cx| {
                scroller.remeasure_items(end - 1..end, cx);
            });
        }
    }

    /// The messages waiting behind the run in the timeline footer.
    pub(super) fn render_queued(
        &self,
        view: &Entity<Self>,
        window: &Window,
        cx: &App,
    ) -> AnyElement {
        let queued = self.thread.queued_messages();
        // Those just sent show at once, without their actions until the
        // server has them, as upstream's pending queued rows.
        let sending: Vec<_> = self.outbox.queued(self.shown_thread()).collect();
        let total = queued.len() + sending.len();
        if total == 0 {
            return div().into_any_element();
        }
        let collapsible = total > QUEUE_VISIBLE_ROWS;
        let visible = if collapsible && !self.queue_show_all {
            QUEUE_VISIBLE_ROWS - 1
        } else {
            total
        };
        let t = t(cx);
        let blocked = self.edit_blocked(cx);
        let editing = self.queued_edit.as_ref().map(|edit| edit.run.clone());
        let steer_shortcut = keymap::symbols_for("thread.steerQueuedMessage", cx);
        let edit_shortcut = keymap::symbols_for("thread.editQueuedMessage", cx);
        let last = queued.len().saturating_sub(1);
        let mut items: Vec<AnyElement> = Vec::new();
        for (index, message) in queued.iter().enumerate() {
            if items.len() == visible {
                break;
            }
            let run = message.run.clone();
            let is_editing = editing.as_ref() == Some(&run);
            let thumbnails =
                self.render_queued_images(run.as_str(), &message.attachments, view, cx);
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
                controls = controls.child(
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
                controls =
                    controls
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
                                .on_click(window.listener_for(view, |this, _, _, cx| {
                                    this.cancel_queued_edit(cx)
                                })),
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
                let open = self.queue_open.contains(&run);
                let sender_title = message.sender.and_then(|sender| {
                    rows::sender_title(
                        sender.thread,
                        sender
                            .title
                            .map(|title| SharedString::from(title.to_owned())),
                        sender.linked,
                        cx,
                    )
                });
                let toggle = run.clone();
                let header = rows::fold_header(
                    SharedString::from(format!("queued-fold-{}", run.as_str())),
                    fold,
                    sender_title,
                    message.scheduled_task,
                    message.text,
                    open,
                    cx,
                )
                .on_click(window.listener_for(view, move |this, _, _, cx| {
                    if !this.queue_open.remove(&toggle) {
                        this.queue_open.insert(toggle.clone());
                    }
                    this.remeasure_queue(cx);
                    cx.notify();
                }));
                let source = rows::fold_source(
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
            let attachments = sent.sent_attachments();
            let thumbnails = self.render_queued_images(&sent.message.0, &attachments, view, cx);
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
                &sent.message.0,
                &sent.text,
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
            let label: SharedString = if self.queue_show_all {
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
                    Icon::new(if self.queue_show_all {
                        Lucide::ChevronUp
                    } else {
                        Lucide::ChevronDown
                    })
                    .size_3p5(),
                )
                .on_click(window.listener_for(view, |this, _, _, cx| {
                    this.queue_show_all = !this.queue_show_all;
                    this.remeasure_queue(cx);
                    cx.notify();
                }))
        });
        v_flex()
            .w_full()
            .gap_2()
            .child(v_flex().w_full().items_end().gap_3().children(items))
            .children(toggle)
            .into_any_element()
    }

    /// A queued message's images, as upstream's `QueuedRunsControl`: 32px
    /// squares that open in the viewer, among the message's images.
    fn render_queued_images(
        &self,
        key: &str,
        attachments: &[tern_conversation::SentAttachment<'_>],
        view: &Entity<Self>,
        cx: &App,
    ) -> Option<AnyElement> {
        let refs: Vec<attach::SentImageRef> = attachments
            .iter()
            .filter(|sent| sent.image)
            .map(|sent| attach::SentImageRef {
                id: sent.id.to_owned().into(),
                name: sent.name.to_owned().into(),
            })
            .collect();
        if refs.is_empty() {
            return None;
        }
        let theme = cx.theme();
        let (border, background, muted) = (theme.border, theme.background, theme.muted);
        let view = view.downgrade();
        let cache = self.sent_images.borrow();
        let ready: Vec<usize> = (0..refs.len())
            .filter(|&index| {
                matches!(
                    cache.get(&refs[index].id),
                    Some(attach::SentImage::Ready(..))
                )
            })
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
                        .size_8()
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
                        (Some(attach::SentImage::Ready(preview, _)), Some(at)) => {
                            let tile = tile
                                .child(
                                    img(preview.clone())
                                        .size_full()
                                        .object_fit(ObjectFit::Cover),
                                )
                                .tooltip(move |window, cx| {
                                    gpui_kit::component::tooltip::Tooltip::new(tooltip.clone())
                                        .build(window, cx)
                                });
                            images::viewable(tile, &gallery, at, &view).into_any_element()
                        }
                        _ => tile.bg(muted.opacity(0.6)).into_any_element(),
                    }
                }))
                .into_any_element(),
        )
    }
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
/// shows its text only while open, scrolling past upstream's `max-h-96`.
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
            .when(folded, |this| {
                this.max_h(px(rows::FOLDED_BODY_MAX_HEIGHT))
                    .overflow_y_scroll()
                    .px_3()
                    .pb_2()
            })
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
                    .child(tern_conversation_view::text::t(cx).sent_by_server),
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
