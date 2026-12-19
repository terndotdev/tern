//! The conversation as rows: messages, plans, and steps of work.

use std::ops::Range;

use tern_conversation::markdown::composed_link_labels;
use tern_conversation::tool_output::ToolInput;
use tern_core::label_text::composed;

use super::*;

#[cfg(test)]
mod tests;

impl ThreadView {
    /// Refreshes context usage, rebuilds the rows from the thread and tells the
    /// list which rows changed.
    pub(super) fn set_rows(&mut self, cx: &mut Context<Self>) {
        let _span = crate::perf::span("rows");
        self.rows_stale = false;
        let mcp_notices = self.mcp_sign_ins(cx);
        self.settle_outbox();
        self.end_stale_queued_edit(cx);
        let usage = self.thread.context_usage();
        if self.context != usage {
            self.context = usage;
            cx.emit(ThreadViewEvent::ContextUsageChanged);
        }
        let rewinds = self.thread.rewind_targets(self.rewind_supported);
        // The Changes tab shows the turns of the thread on screen, so the
        // side chat pane offers no card that opens it.
        let summaries = self
            .thread
            .projection
            .as_ref()
            .filter(|_| !self.side_pane)
            .map(|projection| {
                let turns = changes::turns(&projection.checkpoints);
                changes::after_items(&projection.visible_turn_items, &turns)
            })
            .unwrap_or_default();
        let retry = self
            .thread
            .restart_retry(jiff::Timestamp::now())
            .map(|retry| (retry.notice.clone(), retry.run.clone()));
        // A retry that went out ends once its notice no longer offers one.
        if self.retrying.as_ref() != retry.as_ref().map(|(_, run)| run) {
            self.retrying = None;
        }
        let retry = retry.map(|(notice, run)| {
            let pending = self.retrying.as_ref() == Some(&run);
            (notice, StepRetry { run, pending })
        });
        let mut rows: Vec<Row> = Vec::new();
        let shown_thread = self.shown_thread().cloned();
        let working = self.working();
        let mut entries = tern_conversation::timeline::without_muted(
            self.thread
                .timeline_with(&self.fetched, self.folder.as_deref(), self.locale),
            &self.muted_notices,
        );
        // Find searches what the server holds, not what was just sent.
        let searched = self.find.is_some().then_some(entries.len());
        // What was just sent shows after the conversation until the
        // server's copy takes its place, as upstream's optimistic rows.
        entries.extend(
            self.outbox
                .shown(shown_thread.as_ref())
                .map(|sent| tern_conversation::timeline::Entry::Message(sent.as_message())),
        );
        #[cfg(debug_assertions)]
        let entries = entries
            .into_iter()
            .chain(tern_conversation::timeline::without_muted(
                debug_mcp::entries(self.locale),
                &self.muted_notices,
            ))
            .collect::<Vec<_>>();
        let runs = self
            .thread
            .projection
            .as_ref()
            .map(|projection| projection.runs.as_slice())
            .unwrap_or_default();
        let closing = work_log::closing_answers(&entries);
        if let (Some(find), Some(searched)) = (&mut self.find, searched) {
            find.read_rows(&entries[..searched.min(entries.len())], self.locale);
        }
        let shown = work_log::rows(
            entries,
            work_log::Context {
                runs,
                working,
                open_turns: &self.open_turns,
                open_groups: &self.open_groups,
                locale: self.locale,
            },
        );
        if let Some(find) = &mut self.find {
            // The finished turn each row is folded in, for find to open.
            find.set_folds(shown.iter().filter_map(|row| match row {
                work_log::Row::Turn(turn) => Some(turn),
                _ => None,
            }));
        }
        // What a folded turn changed shows after the rows of its turn that
        // stay, as it would after its last row.
        let mut folded: Option<TurnChanges> = None;
        // The user's message before, for a run of steers that shows one mark.
        let mut previous_message: Option<(Option<Attribution>, bool)> = None;
        for shown in shown {
            let this_message = match &shown {
                work_log::Row::Message(message) if message.author == Author::User => {
                    Some((message.attribution, message.steer.is_some()))
                }
                _ => None,
            };
            let continues = this_message
                .is_some_and(|this| user_message::continues_steer(previous_message.take(), this));
            previous_message = this_message;
            let starts_turn = matches!(
                &shown,
                work_log::Row::Turn(_)
                    | work_log::Row::Working { .. }
                    | work_log::Row::Message(tern_conversation::Message {
                        author: Author::User,
                        ..
                    })
            );
            if starts_turn && let Some(turn) = folded.take() {
                rows.push(changes_row(turn));
            }
            let summary = row_ids(&shown).find_map(|id| summaries.get(id)).cloned();
            let fold = matches!(&shown, work_log::Row::Turn(turn) if !turn.open);
            let built = row(
                self.rows.get(rows.len()),
                shown,
                &rewinds,
                &closing,
                &mcp_notices,
                retry.as_ref(),
                self.locale,
            );
            let mut built = with_live_output(built, &self.live_output);
            if continues && let Row::Message { steer, .. } = &mut built {
                *steer = None;
            }
            rows.push(built);
            match summary {
                Some(turn) if fold => folded = Some(turn),
                Some(turn) => rows.push(changes_row(turn)),
                None => {}
            }
        }
        if let Some(turn) = folded {
            rows.push(changes_row(turn));
        }
        // The approvals the provider waits on end the conversation, as
        // upstream's pending approval rows; their steps are left out above.
        rows.extend(
            self.thread
                .pending_approvals(self.locale)
                .into_iter()
                .map(|approval| Row::Approval {
                    id: SharedString::from(format!("approval-{}", approval.request_id.0)),
                    request: approval.request_id.clone(),
                    kind: approval.kind,
                    prompt: approval
                        .prompt
                        .map(|prompt| SharedString::from(prompt.to_owned())),
                    server: approval.server,
                    reason: approval
                        .reason
                        .map(|reason| SharedString::from(reason.to_owned())),
                    options: approval.options,
                    can_respond: approval.can_respond,
                }),
        );
        let has_queue = self.has_queued_rows();
        rows.extend(has_queue.then_some(Row::Queue));
        let rows: Rc<[Row]> = rows.into();

        let unchanged = self
            .rows
            .iter()
            .zip(rows.iter())
            .take_while(|(old, new)| old == new)
            .count();
        let (old, new) = (self.rows.len(), rows.len());
        // The rows at the end that are still there, and of those the ones
        // that did not change. Older rows that land before them are then a
        // splice at the top, which keeps the rows on screen in place.
        let kept: Vec<bool> = self.rows[unchanged..]
            .iter()
            .rev()
            .zip(rows[unchanged..].iter().rev())
            .map_while(|(old, new)| (old.id() == new.id()).then_some(old == new))
            .collect();
        let kept_tail = kept.len();
        let same_tail = kept.iter().take_while(|same| **same).count();
        self.rows = rows;
        self.keep_texts(cx);
        self.scroller.update(cx, |scroller, cx| {
            if old != new || kept_tail != new - unchanged {
                scroller.splice(unchanged..old - kept_tail, new - unchanged - kept_tail, cx);
            }
            // Rows that only changed keep their place and get a new height.
            let changed = new - kept_tail..new - same_tail;
            if !changed.is_empty() {
                scroller.remeasure_items(changed, cx);
            }
            // The footer's contents come from the current queue and outbox.
            if has_queue {
                scroller.remeasure_items(new - 1..new, cx);
            }
        });
        self.load_sent_images(cx);
        self.load_pages(cx);
        self.find_refresh(cx);
    }

    /// Sets the thread's folder, which step labels show paths relative to
    /// and the images steps opened are found in.
    pub fn set_folder(&mut self, folder: Option<String>, cx: &mut Context<Self>) {
        let folder = folder.map(SharedString::from);
        if self.folder != folder {
            self.folder = folder;
            self.set_rows(cx);
            cx.notify();
        }
    }

    /// Keeps a clock running while a run is under way, so the working time
    /// counts up, and stops it after.
    pub(super) fn tick_while_working(&mut self, cx: &mut Context<Self>) {
        match (self.working(), self.clock.is_some()) {
            (true, false) => {
                self.clock = Some(cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor()
                            .timer(std::time::Duration::from_secs(1))
                            .await;
                        if this.update(cx, |_, cx| cx.notify()).is_err() {
                            break;
                        }
                    }
                }));
            }
            (false, true) => self.clock = None,
            _ => {}
        }
    }

    /// Opens or closes a finished turn's work.
    pub(super) fn toggle_turn(&mut self, key: SharedString, cx: &mut Context<Self>) {
        let key = key.to_string();
        if !self.open_turns.remove(&key) {
            self.open_turns.insert(key);
        }
        self.set_rows(cx);
        cx.notify();
    }

    /// Opens or closes a group to show each of its steps. Its row changes
    /// height in place.
    pub(super) fn toggle_group(&mut self, id: SharedString, cx: &mut Context<Self>) {
        let id = id.to_string();
        if !self.open_groups.remove(&id) {
            self.open_groups.insert(id);
        }
        self.set_rows(cx);
        cx.notify();
    }

    /// The MCP sign-ins, with this thread's notices that ask for one kept as
    /// the latest for their servers, which the settings sign in from.
    fn mcp_sign_ins(&self, cx: &mut Context<Self>) -> Notices {
        let mut notices = cx
            .try_global::<McpSignIns>()
            .map(|sign_ins| sign_ins.0.clone())
            .unwrap_or_default();
        let items = self
            .thread
            .projection
            .as_ref()
            .map(|projection| projection.visible_turn_items.as_slice())
            .unwrap_or_default();
        let mut changed = false;
        for request in sign_in_requests(items) {
            changed |= notices.ask(request);
        }
        #[cfg(debug_assertions)]
        for request in sign_in_requests(debug_mcp::items()) {
            changed |= notices.ask(request);
        }
        // Only a change is told, so the redraw it brings settles here.
        if changed {
            cx.set_global(McpSignIns(notices.clone()));
        }
        notices
    }

    /// Keeps a parsed text for each answer and plan in the rows and lets go
    /// of those whose rows are gone. A text that changed, as an answer does
    /// while it streams, is handed to its parsed text, which parses only what
    /// was added when the text grew.
    fn keep_texts(&mut self, cx: &mut Context<Self>) {
        let mut texts = self.texts.borrow_mut();
        let mut kept = HashMap::with_capacity(texts.len());
        for row in self.rows.iter() {
            let (id, text) = match row {
                Row::Message {
                    id,
                    author: Author::Assistant,
                    text,
                    ..
                } => (id, text),
                Row::Plan { id, markdown } => (id, markdown),
                _ => continue,
            };
            let state = match texts.remove(id) {
                Some((given, state)) => {
                    if given != *text {
                        state.update(cx, |state, cx| state.set_text(text, cx));
                    }
                    state
                }
                None => cx.new(|cx| base::text::TextViewState::markdown(text, cx)),
            };
            kept.insert(id.clone(), (text.clone(), state));
        }
        *texts = kept;
    }

    /// Asks for the page before the loaded rows once the user has scrolled
    /// within a few rows of the top, or while the rows do not fill the view
    /// and so cannot be scrolled. Each page that lands is laid out before
    /// the next is asked for, so pages come one at a time until the view is
    /// full or there is nothing older.
    pub(super) fn load_older_near_top(&mut self, cx: &mut Context<Self>) {
        const NEAR_TOP: usize = 3;
        let scroller = self.scroller.read(cx);
        let near_top =
            !scroller.is_following_tail() && scroller.logical_scroll_top().item_ix < NEAR_TOP;
        if !near_top && !scroller.falls_short() {
            return;
        }
        // After a failure the user asks again, so a scroll does not retry forever.
        if self.thread.older_error().is_none() {
            self.load_older(cx);
        }
    }

    /// Asks for the page before the loaded rows, unless one is on its way or
    /// there is none.
    pub(super) fn load_older(&mut self, cx: &mut Context<Self>) {
        if let Some(thread) = self.open.clone()
            && let Some(cursor) = self.thread.request_older()
        {
            cx.emit(ThreadViewEvent::LoadOlder(thread, cursor));
            cx.notify();
        }
    }

    /// Puts a fetched page before the loaded rows, or shows why it did not load.
    pub fn older_page(
        &mut self,
        thread: &ThreadId,
        cursor: &str,
        result: Result<ThreadHistoryPage, String>,
        cx: &mut Context<Self>,
    ) {
        if self.open.as_ref() != Some(thread) {
            return;
        }
        let _span = crate::perf::span("older page");
        match result {
            Ok(page) => {
                // What showed at the top still shows once older rows land
                // before it, though they bring the prompt that folds its turn
                // or steps that join its group.
                let top = self.top_of_rows();
                if self.thread.apply_older(cursor, page) {
                    self.keep_showing(&top);
                    self.set_rows(cx);
                }
                // A page that left the rows as they were tells the list
                // nothing, so the next is asked for here while they still
                // fall short. Rows that changed wait for their layout.
                self.load_older_near_top(cx);
            }
            Err(error) => {
                self.thread.older_failed(cursor, error);
                self.find_refresh(cx);
            }
        }
        cx.notify();
    }

    /// What shows at the top of the loaded rows.
    fn top_of_rows(&self) -> work_log::Top {
        work_log::top(&self.conversation(), self.work_context())
    }

    /// Opens what would fold away `top`, what showed at the top of the rows
    /// before older ones landed.
    fn keep_showing(&mut self, top: &work_log::Top) {
        let reopen = work_log::keep_showing(top, &self.conversation(), self.work_context());
        self.open_turns.extend(reopen.turns);
        self.open_groups.extend(reopen.group);
    }

    /// The conversation the server holds, without the notices muted.
    fn conversation(&self) -> Vec<tern_conversation::timeline::Entry<'_>> {
        tern_conversation::timeline::without_muted(
            self.thread
                .timeline_with(&self.fetched, self.folder.as_deref(), self.locale),
            &self.muted_notices,
        )
    }

    /// What the rows depend on beyond the conversation itself.
    fn work_context(&self) -> work_log::Context<'_> {
        work_log::Context {
            runs: self
                .thread
                .projection
                .as_ref()
                .map(|projection| projection.runs.as_slice())
                .unwrap_or_default(),
            working: self.working(),
            open_turns: &self.open_turns,
            open_groups: &self.open_groups,
            locale: self.locale,
        }
    }

    /// Adds a frame of a running command's output.
    pub fn command_output(
        &mut self,
        thread: &ThreadId,
        item: TurnItemId,
        frame: &CommandOutputFrame,
        cx: &mut Context<Self>,
    ) {
        if self.open.as_ref() != Some(thread) {
            return;
        }
        let (output, text) = self.live_output.entry(item).or_default();
        output.apply(frame);
        *text = CommandText::new(SharedString::default(), output);
        self.set_rows(cx);
        cx.notify();
    }

    /// Keeps an item fetched whole and shows what it adds.
    pub fn fetched(&mut self, thread: &ThreadId, item: TurnItem, cx: &mut Context<Self>) {
        if self.open.as_ref() != Some(thread) {
            return;
        }
        self.fetched.insert(item.id.clone(), item);
        self.set_rows(cx);
        cx.notify();
    }

    /// Opens or closes a step's detail, fetching what the stream left out the
    /// first time. Its row changes height.
    pub(super) fn toggle_step(
        &mut self,
        step: SharedString,
        need: Need,
        row: usize,
        cx: &mut Context<Self>,
    ) {
        let expanded = Rc::make_mut(&mut self.expanded);
        if !expanded.remove(&step) {
            expanded.insert(step.clone());
            let item = TurnItemId(step.to_string());
            if need != Need::Nothing
                && let Some(thread) = self.open.clone()
                && self.requested.insert(item.clone())
            {
                cx.emit(match need {
                    Need::Fetch => ThreadViewEvent::FetchItem(thread, item),
                    _ => ThreadViewEvent::FollowOutput(thread, item),
                });
            }
        }
        self.scroller.update(cx, |scroller, cx| {
            scroller.remeasure_items(row..row + 1, cx)
        });
        cx.notify();
    }

    pub(super) fn render_conversation(&self, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.rows.clone();
        let expanded = self.expanded.clone();
        let view = cx.weak_entity();
        let images = self.sent_images.clone();
        let width = column_width(cx);
        let heights = self.message_heights.clone();
        let paint = self.find_paint(cx);
        let scroller_state = self.scroller.clone();
        // The list asks only for rows it was told about, and `set_rows` tells it
        // in the same update that replaces `rows`. The list spans the main
        // area and each row is centered. The message rail beside the column
        // stands in for a scrollbar, drawn over the conversation.
        let scroller = Scroller::new(
            "conversation",
            self.scroller.clone(),
            move |index, window, cx| {
                // The selected match scrolls into its row once the list has
                // brought the row into view.
                let positioning = scroller_state.read(cx).is_positioning();
                let marks = paint
                    .as_ref()
                    .and_then(|paint| paint.marks(&rows[index], positioning, window, cx));
                let draw = RowDraw {
                    expanded: &expanded,
                    heights: &heights,
                    view: &view,
                    images: &images,
                };
                in_lane(
                    render_row(index, &rows[index], &draw, marks.as_ref(), window, cx),
                    width,
                )
                .pb(row_gap(&rows[index], rows.get(index + 1)))
                .into_any_element()
            },
        )
        .size_full();
        div()
            .relative()
            .size_full()
            .child(scroller)
            .children(self.render_older_status(cx))
            .into_any_element()
    }

    /// Over the top of the list: that older rows are on their way, or why
    /// they did not come with a way to ask again. Older rows otherwise come
    /// without being asked for, as the list nears its top or falls short.
    fn render_older_status(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let t = t(cx);
        let content = if self.thread.loading_older() {
            h_flex()
                .gap_2()
                .child(Spinner::new())
                .child(t.loading_earlier)
                .into_any_element()
        } else {
            let error = self.thread.older_error()?;
            h_flex()
                .gap_2()
                .child(
                    div()
                        .text_color(cx.theme().danger)
                        .child((t.earlier_failed)(error)),
                )
                .child(self.load_earlier_button(t.earlier_retry, cx))
                .into_any_element()
        };
        Some(
            h_flex()
                .absolute()
                .top_2()
                .left_0()
                .right_0()
                .justify_center()
                .child(
                    h_flex()
                        .px_3()
                        .py_1()
                        .rounded_full()
                        .border_1()
                        .border_color(cx.theme().border)
                        .bg(cx.theme().background)
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(content),
                )
                .into_any_element(),
        )
    }

    /// The retry after a page failed, drawn as the conversation's other
    /// retries are, with an edge and an icon, so it reads apart from the
    /// reason beside it.
    fn load_earlier_button(&self, label: &'static str, cx: &mut Context<Self>) -> AnyElement {
        look::row_button("load-earlier", Lucide::RotateCcw, label)
            .on_click(cx.listener(|this, _, _, cx| this.load_older(cx)))
            .into_any_element()
    }
}

/// The room under a row, as upstream's timeline gives each kind: steps sit
/// close together, and the last before something else keeps `pb-2` under it.
fn row_gap(row: &Row, next: Option<&Row>) -> Pixels {
    match row {
        // Upstream's `pb-4` under the user's message and its actions, and
        // `pb-2` under the assistant's.
        Row::Message {
            author: Author::User,
            ..
        } => px(16.),
        Row::Message { .. } => px(8.),
        Row::Plan { .. } | Row::Page { .. } => px(16.),
        Row::Approval { .. } => px(8.),
        Row::Queue => px(0.),
        Row::Changes { .. } => px(12.),
        Row::Turn { .. } | Row::Working { .. } => px(6.),
        Row::Work(_) if matches!(next, Some(Row::Work(_))) => px(0.),
        Row::Work(_) => px(8.),
    }
}

/// The turn items a row stands for: those it draws, or those a folded turn
/// hides.
fn row_ids<'a>(row: &work_log::Row<'a>) -> impl Iterator<Item = &'a TurnItemId> {
    let ids: Vec<&'a TurnItemId> = match row {
        work_log::Row::Message(message) => vec![message.id],
        work_log::Row::Plan { id, .. } | work_log::Row::Page { id, .. } => vec![*id],
        work_log::Row::Work(group) => group.steps.iter().map(|step| step.id).collect(),
        work_log::Row::Turn(turn) if !turn.open => turn.hidden.clone(),
        work_log::Row::Turn(_) | work_log::Row::Working { .. } => Vec::new(),
    };
    ids.into_iter()
}

fn changes_row(turn: TurnChanges) -> Row {
    Row::Changes {
        id: format!("changes-{}", turn.run_id).into(),
        turn_count: turn.turn_count,
        files: turn.files,
        additions: turn.additions,
        deletions: turn.deletions,
    }
}

/// `row` with the streamed output of its running commands. A finished command
/// shows what the server keeps instead, once fetched.
pub(super) fn with_live_output(
    row: Row,
    live: &HashMap<TurnItemId, (CommandOutput, CommandText)>,
) -> Row {
    let Row::Work(group) = &row else {
        return row;
    };
    let streamed = |step: &Step| {
        live.get(&TurnItemId(step.id.to_string()))
            .map(|(_, text)| text)
    };
    if !group.steps.iter().any(|step| {
        matches!(step.detail, Some(StepDetail::Command { output: None, .. }))
            && streamed(step).is_some()
    }) {
        return row;
    }
    Row::Work(Group {
        steps: group
            .steps
            .iter()
            .map(|step| match (&step.detail, streamed(step)) {
                (
                    Some(StepDetail::Command {
                        input,
                        output: None,
                    }),
                    Some(output),
                ) if !output.text.is_empty() => Step {
                    detail: Some(StepDetail::Command {
                        input: input.clone(),
                        output: Some(output.clone()),
                    }),
                    ..step.clone()
                },
                _ => step.clone(),
            })
            .collect(),
        ..group.clone()
    })
}

/// The row for `shown`, reusing what `old` already holds of it.
pub(super) fn row(
    old: Option<&Row>,
    shown: work_log::Row<'_>,
    rewinds: &std::collections::HashMap<&TurnItemId, u64>,
    closing: &HashSet<&TurnItemId>,
    notices: &Notices,
    retry: Option<&(TurnItemId, StepRetry)>,
    locale: Locale,
) -> Row {
    match shown {
        work_log::Row::Message(message) => {
            let rewind = rewinds.get(message.id).copied();
            let old_text = match old {
                Some(Row::Message { id, text, .. }) if id.as_ref() == message.id.as_str() => {
                    Some(text)
                }
                _ => None,
            };
            let chips = match message.author {
                Author::User => {
                    chips::chip_text(message.text, message.context, &message.attachments, locale)
                }
                Author::Assistant => None,
            };
            Row::Message {
                id: share(old.map(Row::id), message.id.as_str()),
                author: message.author,
                text: match message.author {
                    Author::User => share(old_text, &relocate::display_text(message.text)),
                    Author::Assistant => share(old_text, &answer_text(message.text)),
                },
                streaming: message.streaming,
                attachments: {
                    // A file its chip stands for shows there, as upstream's.
                    let chipped: Vec<&str> = chips
                        .iter()
                        .flat_map(|chips| chips.attachments())
                        .map(SharedString::as_ref)
                        .collect();
                    let files: Vec<&str> = message
                        .attachments
                        .iter()
                        .filter(|sent| !sent.image && !chipped.contains(&sent.id))
                        .map(|sent| sent.name)
                        .collect();
                    (!files.is_empty()).then(|| {
                        (conversation_text::text(locale).attached)(&composed(&files.join(", ")))
                            .into()
                    })
                },
                images: message
                    .attachments
                    .iter()
                    .filter(|sent| sent.image)
                    .map(|sent| attach::SentImageRef {
                        id: sent.id.to_owned().into(),
                        name: sent.name.to_owned().into(),
                    })
                    .collect(),
                fork: message
                    .fork
                    .map(|(thread, run)| (thread.clone(), run.clone())),
                unfinished: message.unfinished,
                rewind,
                time: message
                    .updated_at
                    .filter(|_| !message.streaming)
                    .and_then(|at| timestamps::day_aware_now(at, locale))
                    .map(SharedString::from),
                scheduled_task: message.scheduled_task.cloned(),
                attribution: message.attribution,
                sender: message.sender.map(|sender| {
                    (
                        sender.thread.clone(),
                        sender
                            .title
                            .map(|title| SharedString::from(title.to_owned())),
                        sender.linked,
                    )
                }),
                steer: message.steer,
                closing: closing.contains(message.id),
                chips,
            }
        }
        work_log::Row::Plan { id, markdown } => {
            let old_markdown = match old {
                Some(Row::Plan { markdown, .. }) => Some(markdown),
                _ => None,
            };
            Row::Plan {
                id: share(old.map(Row::id), id.as_str()),
                markdown: share(old_markdown, &composed_link_labels(markdown)),
            }
        }
        work_log::Row::Page { id, page } => Row::Page {
            id: share(old.map(Row::id), id.as_str()),
            attachment: page.attachment.to_owned().into(),
            title: composed(page.title).into(),
            height: page.height,
        },
        work_log::Row::Turn(turn) => {
            let id = format!("turn-{}", turn.key);
            Row::Turn {
                id: share(old.map(Row::id), &id),
                key: turn.key.into(),
                label: turn.label.into(),
                open: turn.open,
            }
        }
        work_log::Row::Working { since } => Row::Working {
            since: since.map(|since| SharedString::from(since.to_owned())),
        },
        work_log::Row::Work(group) => {
            let group_id = group.id().as_str().to_owned();
            let old = match old {
                Some(Row::Work(old)) if old.id.as_ref() == group.id().as_str() => Some(old),
                _ => None,
            };
            let old_steps = old.map(|old| &old.steps[..]).unwrap_or_default();
            let steps: Rc<[Step]> = group
                .steps
                .iter()
                .enumerate()
                .map(|(index, work)| step(old_steps.get(index), work, notices, retry))
                .collect();
            let steps = match old {
                Some(old) if old.steps == steps => old.steps.clone(),
                _ => steps,
            };
            let shape = match group.shape {
                work_log::Shape::Single => GroupShape::Single,
                work_log::Shape::Summary(summary) => GroupShape::Summary {
                    text: summary.text.into(),
                    failed: summary.failed,
                    action: summary.action,
                },
                work_log::Shape::Live {
                    label,
                    action,
                    running,
                } => GroupShape::Live {
                    label: label.into(),
                    action,
                    running,
                },
            };
            let images: Rc<[SharedString]> = group
                .images
                .iter()
                .map(|path| SharedString::from((*path).to_owned()))
                .collect();
            Row::Work(Group {
                id: share(old.map(|old| &old.id), &group_id),
                steps,
                shape,
                open: group.open,
                images: match old {
                    Some(old) if old.images == images => old.images.clone(),
                    _ => images,
                },
            })
        }
    }
}

pub(super) fn step(
    old: Option<&Step>,
    work: &Work<'_>,
    notices: &Notices,
    retry: Option<&(TurnItemId, StepRetry)>,
) -> Step {
    let old = old.filter(|old| old.id.as_ref() == work.id.as_str());
    let old_detail = old.and_then(|old| match &old.detail {
        Some(
            StepDetail::Text(text)
            | StepDetail::Code(text)
            | StepDetail::Diff(text)
            | StepDetail::Lines(text)
            | StepDetail::Command { input: text, .. },
        ) => Some(text),
        Some(StepDetail::Tool { .. }) | None => None,
    });
    let old_output = old.and_then(|old| match &old.detail {
        Some(StepDetail::Command { output, .. }) => output.as_ref(),
        _ => None,
    });
    Step {
        id: share(old.map(|old| &old.id), work.id.as_str()),
        label: share(old.map(|old| &old.label), &work.label),
        action: work.action,
        failed: work.failed,
        detail: work.detail.clone().map(|detail| match detail {
            Detail::Text(text) => StepDetail::Text(share(old_detail, text)),
            Detail::Code(text) => StepDetail::Code(share(old_detail, text)),
            Detail::Diff(text) => StepDetail::Diff(share(old_detail, text)),
            Detail::Command { input, output } => StepDetail::Command {
                input: share(old_detail, input),
                output: debug_output()
                    .or(output)
                    .map(|output| CommandText::finished(old_output, output)),
            },
            Detail::Tool { input, output, app } => StepDetail::Tool {
                input: match input {
                    ToolInput::None => StepInput::None,
                    ToolInput::Text(text) => StepInput::Text(text.into()),
                    ToolInput::Fields(fields) => StepInput::Fields(
                        fields
                            .into_iter()
                            .map(|(key, value)| (key.into(), value.into()))
                            .collect(),
                    ),
                },
                output: output.map(SharedString::from),
                app,
            },
            Detail::Lines(lines) => StepDetail::Lines(share(old_detail, &lines)),
        }),
        fetch: work.fetch,
        status: work.status,
        tone: work.tone,
        server: work
            .server
            .map(|server| share(old.and_then(|old| old.server.as_ref()), server)),
        usage_limit: work.run.filter(|_| work.usage_limit).cloned(),
        sign_in: work.sign_in.map(|notice| StepSignIn {
            target: McpSignInStartInput {
                thread_id: notice.thread.clone(),
                provider_thread_id: notice.provider_thread.clone(),
                server: notice.server.to_owned(),
            },
            notice_at: notice.at.map(str::to_owned),
            state: notices.state(notice.thread, notice.server, notice.at),
        }),
        mute: work
            .startup
            .map(|notice| (notice.server.clone().into(), notice.failure)),
        retry: retry
            .filter(|(notice, _)| notice == work.id)
            .map(|(_, retry)| retry.clone()),
    }
}

/// What the steps ask of the thread view.
impl steps::Host for ThreadView {
    fn toggle_step(&mut self, step: SharedString, need: Need, row: usize, cx: &mut Context<Self>) {
        ThreadView::toggle_step(self, step, need, row, cx);
    }

    fn toggle_group(&mut self, group: SharedString, cx: &mut Context<Self>) {
        ThreadView::toggle_group(self, group, cx);
    }

    fn retry_restarted_run(&mut self, run: RunId, cx: &mut Context<Self>) {
        ThreadView::retry_restarted_run(self, run, cx);
    }

    fn sign_in(
        &mut self,
        target: McpSignInStartInput,
        notice_at: Option<String>,
        cx: &mut Context<Self>,
    ) {
        cx.emit(ThreadViewEvent::McpSignIn(target, notice_at));
    }

    fn folder(&self) -> Option<SharedString> {
        self.folder.clone()
    }

    fn text_size(cx: &App) -> f32 {
        prefs::get(cx).text_size.pixels()
    }

    fn mute_notices(server: &str, failure: McpStartupFailure, cx: &mut App) {
        prefs::set_mcp_notice_muted(server, failure, true, cx);
    }

    fn switch_account(step: &SharedString, run: &RunId, cx: &App) -> Option<AnyElement> {
        if !tern_providers_view::host::accounts_shown(cx)
            .limited_runs
            .contains(run)
        {
            return None;
        }
        tern_providers_view::switch::switch_control(step, true, cx)
    }
}

/// What the answers and plans ask of the thread view.
impl answers::Host for ThreadView {
    fn folder(&self) -> Option<SharedString> {
        self.folder.clone()
    }

    fn kept_text(&self, id: &SharedString) -> Option<Entity<base::text::TextViewState>> {
        let texts = self.texts.borrow();
        texts.get(id).map(|(_, state)| state.clone())
    }

    fn run_in_terminal(&mut self, command: String, cx: &mut Context<Self>) {
        cx.emit(ThreadViewEvent::RunInTerminal(command));
    }

    fn chat_diagrams(cx: &App) -> bool {
        prefs::get(cx).chat_diagrams
    }

    fn fork(&mut self, thread: ThreadId, run: RunId, cx: &mut Context<Self>) {
        cx.emit(ThreadViewEvent::Fork(thread, run));
    }

    fn link_clicked(href: &SharedString, event: &ClickEvent, window: &mut Window, cx: &mut App) {
        if menus::is_right_click(event) {
            menus::note_link(href, cx)
        } else {
            crate::workspace::open_link(href, window, cx)
        }
    }
}

/// What the card of a turn's changes asks of the thread view.
impl changes_card::Host for ThreadView {
    fn show_changes(&mut self, turn_count: u64, cx: &mut Context<Self>) {
        cx.emit(ThreadViewEvent::ShowChanges(turn_count));
    }

    fn counts(additions: u64, deletions: u64, cx: &App) -> AnyElement {
        tern_git_view::changes_panel::counts(additions, deletions, cx).into_any_element()
    }
}

/// What the approvals ask of the thread view.
impl approvals::Host for ThreadView {
    fn responding(&self, request: &RuntimeRequestId) -> bool {
        self.responding.contains(request)
    }

    fn respond(
        &mut self,
        request: RuntimeRequestId,
        decision: ApprovalDecision,
        cx: &mut Context<Self>,
    ) {
        ThreadView::respond(self, request, decision, cx);
    }
}

/// What the turn lines ask of the thread view.
impl turns::Host for ThreadView {
    fn toggle_turn(&mut self, key: SharedString, cx: &mut Context<Self>) {
        ThreadView::toggle_turn(self, key, cx);
    }

    fn stopping(&self) -> bool {
        self.stopping
    }
}

/// What the user's messages ask of the thread view.
impl user_messages::Host for ThreadView {
    fn toggle(&mut self, key: SharedString, row: usize, cx: &mut Context<Self>) {
        ThreadView::toggle_step(self, key, Need::Nothing, row, cx);
    }

    fn pause_following_tail(&self, cx: &App) {
        self.scroller.read(cx).pause_following_tail();
    }

    fn remeasure_row(&mut self, row: usize, cx: &mut Context<Self>) {
        self.scroller.update(cx, |scroller, cx| {
            scroller.remeasure_items(row..row + 1, cx)
        });
    }

    fn ask_rewind(
        &mut self,
        turn_count: u64,
        text: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        ThreadView::ask_rewind(self, turn_count, text, window, cx);
    }

    fn text_size(cx: &App) -> f32 {
        f32::from(crate::prefs::get(cx).text_size.get())
    }

    fn thread_title(thread: &ThreadId, cx: &App) -> Option<String> {
        crate::workspace::thread_title(thread, cx)
    }

    fn open_thread(thread: ThreadId, window: &mut Window, cx: &mut App) {
        crate::workspace::open_thread(thread, window, cx)
    }

    fn task_title(task: &ScheduledTaskId, cx: &App) -> Option<String> {
        tern_scheduled_view::scheduled_tasks::task_title(task, cx)
    }

    fn open_scheduled_tasks(window: &mut Window, cx: &mut App) {
        window.dispatch_action(Box::new(crate::OpenScheduledTasks), cx)
    }

    fn schedule_labels(cx: &App) -> user_messages::ScheduleLabels {
        let text = tern_scheduled_view::text::t(cx);
        user_messages::ScheduleLabels {
            message: text.message_label,
            open_task: text.open_task,
        }
    }

    fn show_mentions(text: &str) -> (String, Vec<Range<usize>>) {
        tern_composer::composer_menu::show_mentions(text)
    }
}

/// Shared state each row reads while drawing.
pub(super) struct RowDraw<'a> {
    pub expanded: &'a HashSet<SharedString>,
    pub heights: &'a Rc<RefCell<HashMap<SharedString, f32>>>,
    pub view: &'a WeakEntity<ThreadView>,
    pub images: &'a attach::SentImages,
}

fn render_row(
    index: usize,
    row: &Row,
    draw: &RowDraw<'_>,
    marks: Option<&RowMarks>,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let RowDraw {
        expanded,
        heights,
        view,
        images,
    } = *draw;
    match row {
        Row::Queue => view
            .upgrade()
            .map(|view| view.read(cx).render_queued(&view, window, cx))
            .unwrap_or_else(|| div().into_any_element()),
        Row::Page {
            attachment,
            title,
            height,
            ..
        } => view
            .upgrade()
            .map(|view| {
                view.read(cx)
                    .render_page(attachment, title, *height, &view, cx)
            })
            .unwrap_or_else(|| div().into_any_element()),
        Row::Message {
            id,
            author,
            text,
            chips,
            streaming,
            attachments,
            images: sent,
            fork,
            unfinished,
            rewind,
            time,
            scheduled_task,
            attribution,
            sender,
            steer,
            closing,
        } => {
            let target = menus::MessageTarget {
                author: *author,
                text: text.clone(),
                fork: fork.clone(),
                rewind: *rewind,
            };
            let message = match author {
                // The user's words are shown as typed, not read as Markdown.
                Author::User => user_messages::message(
                    user_messages::UserMessage {
                        index,
                        id,
                        text,
                        streaming: *streaming,
                        attachments,
                        rewind: *rewind,
                        time,
                        scheduled_task: scheduled_task.as_ref(),
                        attribution: *attribution,
                        sender,
                        steer: *steer,
                        chips: chips.as_ref().map(|chips| {
                            Box::new(move |cx: &App| {
                                chips::chip_text_view(
                                    id,
                                    chips,
                                    sent,
                                    images,
                                    view,
                                    marks.and_then(|marks| marks.text.as_ref()),
                                    cx,
                                )
                            }) as Box<dyn FnOnce(&App) -> AnyElement>
                        }),
                        images: (!sent.is_empty()).then(|| {
                            Box::new(move |has_bubble, cx: &App| {
                                attach::sent_images(id, sent, images, has_bubble, view, cx)
                            })
                                as Box<dyn FnOnce(bool, &App) -> AnyElement>
                        }),
                    },
                    expanded,
                    heights,
                    view,
                    marks,
                    cx,
                ),
                Author::Assistant => answers::answer(
                    answers::Answer {
                        id,
                        text,
                        streaming: *streaming,
                        fork,
                        unfinished: *unfinished,
                        time,
                        closing: *closing,
                    },
                    view,
                    marks,
                    cx,
                ),
            };
            menus::with_menu(message, id, target, view)
        }
        Row::Plan { id, markdown: text } => answers::plan(id, text, view, marks, cx),
        Row::Changes {
            id,
            turn_count,
            files,
            additions,
            deletions,
        } => changes_card::card(id, *turn_count, *files, *additions, *deletions, view, cx),
        Row::Work(group) => steps::render_group(index, group, expanded, view, cx),
        Row::Approval {
            request,
            kind,
            prompt,
            server,
            reason,
            options,
            can_respond,
            ..
        } => approvals::approval_row(
            index,
            request,
            *kind,
            prompt.as_ref(),
            *server,
            reason.as_ref(),
            options,
            *can_respond,
            view,
            cx,
        ),
        Row::Turn {
            key, label, open, ..
        } => turns::turn_line(key, label, *open, view, cx),
        Row::Working { since } => turns::working_line(since.as_ref(), view, cx),
    }
}

/// An answer's Markdown as its row shows it, which find reads too, so their
/// positions agree: context links as their labels, and the labels of its
/// other links composed.
pub(super) fn answer_text(text: &str) -> String {
    composed_link_labels(&relocate::display_text(text)).into_owned()
}

/// In a debug build, `TERN_DEBUG_COMMAND_OUTPUT` names a file of recorded
/// output that every finished command shows in place of its own, to check how
/// output is drawn.
#[cfg(debug_assertions)]
fn debug_output() -> Option<&'static str> {
    static OUTPUT: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    OUTPUT
        .get_or_init(|| {
            let path = std::env::var_os("TERN_DEBUG_COMMAND_OUTPUT")?;
            std::fs::read_to_string(path).ok()
        })
        .as_deref()
}

#[cfg(not(debug_assertions))]
fn debug_output() -> Option<&'static str> {
    None
}

/// Made-up MCP rows for a debug build run with `TERN_DEBUG_MCP` set, after
/// the thread's own: a sign-in notice, an MCP tool call, a skill and an MCP
/// app, so their rows can be seen without a real MCP server.
#[cfg(debug_assertions)]
pub(super) mod debug_mcp {
    use std::collections::HashMap;
    use std::sync::LazyLock;

    use serde_json::json;
    use tern_conversation::timeline::{self, Entry};
    use tern_l10n::Locale;
    use tern_protocol::thread::ProjectedTurnItem;

    /// The provider thread the made-up notice names, which the sign-in
    /// answers for itself.
    pub const PROVIDER_THREAD: &str = "debug-mcp-provider-thread";

    static ROWS: LazyLock<Vec<ProjectedTurnItem>> = LazyLock::new(|| {
        if std::env::var_os("TERN_DEBUG_MCP").is_none() {
            return Vec::new();
        }
        sample_rows().unwrap_or_else(|error| {
            eprintln!("Could not load the sample MCP rows. Check their format: {error}");
            Vec::new()
        })
    });

    fn sample_rows() -> serde_json::Result<Vec<ProjectedTurnItem>> {
        let item = |ordinal: u64, content: serde_json::Value| {
            let mut item = json!({
                "id": format!("debug-mcp-{ordinal}"),
                "threadId": "debug-mcp-thread",
                "runId": null,
                "nodeId": null,
                "ordinal": ordinal,
                "status": "completed",
                "updatedAt": "2026-01-01T09:00:00.000Z",
                "providerThreadId": PROVIDER_THREAD,
            });
            for (key, value) in content.as_object().into_iter().flatten() {
                item[key] = value.clone();
            }
            serde_json::from_value(json!({
                "position": ordinal,
                "visibility": "local",
                "sourceThreadId": "debug-mcp-thread",
                "sourceItemId": format!("debug-mcp-{ordinal}"),
                "item": item,
            }))
        };
        vec![
            item(
                1,
                json!({
                    "type": "system_notice",
                    "message": "The notion MCP server needs you to sign in.",
                    "mcpSignIn": { "server": "notion" },
                    "mcpStartup": { "server": "notion", "failure": "signIn" },
                }),
            ),
            item(
                5,
                json!({
                    "type": "system_notice",
                    "message": "The node_repl MCP server comes with the ChatGPT desktop app, and its program isn't installed here. Install the ChatGPT app, or turn off the server or the plugin that adds it in the Codex config.",
                    "mcpStartup": { "server": "node_repl", "failure": "missingDesktopApp" },
                }),
            ),
            item(
                2,
                json!({
                    "type": "dynamic_tool",
                    "toolName": "mcp__notion__search",
                    "input": { "query": "Q4 roadmap", "limit": 5 },
                    "output": { "content": [
                        { "type": "text", "text": "Found 2 pages:\n- Q4 roadmap\n- Roadmap archive" },
                    ] },
                }),
            ),
            item(
                3,
                json!({
                    "type": "dynamic_tool",
                    "toolName": "Skill",
                    "input": { "skill": "review", "args": "the last commit" },
                }),
            ),
            item(
                4,
                json!({
                    "type": "dynamic_tool",
                    "toolName": "mcp__charts__show_chart",
                    "input": { "title": "Weekly signups", "points": [3, 5, 8] },
                    "output": {
                        "ternMcpApp": {
                            "attachmentId": "debug-app",
                            "server": "charts",
                            "tool": "show_chart",
                            "resourceUri": "ui://charts/chart.html",
                        },
                        "result": { "content": [
                            { "type": "text", "text": "Drew a line chart of 3 points." },
                        ] },
                    },
                }),
            ),
        ].into_iter().collect()
    }

    static NOTHING_FETCHED: LazyLock<
        HashMap<tern_protocol::ids::TurnItemId, tern_protocol::thread::TurnItem>,
    > = LazyLock::new(HashMap::new);

    /// Made-up skills for the `$` menu, which a scratch server only finds
    /// once a session scans its folder.
    pub fn skills() -> Vec<tern_protocol::server::ProviderSkill> {
        if std::env::var_os("TERN_DEBUG_MCP").is_none() {
            return Vec::new();
        }
        sample_skills().unwrap_or_else(|error| {
            eprintln!("Could not load the sample skills. Check their format: {error}");
            Vec::new()
        })
    }

    fn sample_skills() -> serde_json::Result<Vec<tern_protocol::server::ProviderSkill>> {
        let skill = |name: &str, display: Option<&str>, description: &str, scope: &str| {
            serde_json::from_value(json!({
                "name": name,
                "displayName": display,
                "description": description,
                "scope": scope,
                "path": format!("/skills/{name}/SKILL.md"),
                "enabled": true,
            }))
        };
        vec![
            skill(
                "review",
                Some("Code review"),
                "Review the changes on this branch",
                "project",
            ),
            skill(
                "release-notes",
                None,
                "Write release notes from the merged pull requests",
                "user",
            ),
            skill(
                "refactor-plan",
                None,
                "Plan a refactor before touching the code",
                "user",
            ),
            skill(
                "translate-ko",
                Some("Korean copy"),
                "Rewrite UI text the way a Korean app says it",
                "project",
            ),
        ]
        .into_iter()
        .collect()
    }

    #[test]
    fn sample_data_matches_the_protocol() {
        assert_eq!(sample_rows().unwrap().len(), 5);
        assert_eq!(sample_skills().unwrap().len(), 4);
    }

    /// The made-up rows, for the notices they hold.
    pub fn items() -> &'static [ProjectedTurnItem] {
        &ROWS
    }

    pub fn entries(locale: Locale) -> Vec<Entry<'static>> {
        timeline::entries(&ROWS, &NOTHING_FETCHED, None, locale)
    }
}
