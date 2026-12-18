//! The conversation as rows: messages, plans, and steps of work.

use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::tooltip::Tooltip;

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
        let had_rail = self.has_rail();
        let prompts = rows
            .iter()
            .filter(|row| {
                matches!(
                    row,
                    Row::Message {
                        author: Author::User,
                        ..
                    }
                )
            })
            .count();
        self.turns = prompts;
        self.rows = rows;
        self.keep_texts(cx);
        let rewrap = had_rail != self.has_rail();
        self.scroller.update(cx, |scroller, cx| {
            if old != new || kept_tail != new - unchanged {
                scroller.splice(unchanged..old - kept_tail, new - unchanged - kept_tail, cx);
            }
            // The column narrows or widens for the rail, so every row wraps anew.
            if rewrap {
                scroller.remeasure(cx);
                return;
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
        let inset = self.lane_inset();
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
                    inset,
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
    marks: Option<&find::RowMarks>,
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
            let message = Message::new().id(id.clone());
            let target = menus::MessageTarget {
                author: *author,
                text: text.clone(),
                fork: fork.clone(),
                rewind: *rewind,
            };
            let theme = cx.theme();
            let copy = (!*streaming && !text.is_empty()).then(|| {
                tern_ui::copy_feedback::CopyButton::new(
                    SharedString::from(format!("copy-{id}")),
                    t(cx).copy_tooltip,
                    text.clone(),
                )
            });
            // The actions and the time show while the pointer is on the
            // message, as upstream's do. They keep their room, so the row's
            // height does not change. With an id, the row repaints itself
            // when the pointer comes or goes, without waiting for anything
            // else to repaint it.
            let actions = h_flex()
                .id(SharedString::from(format!("actions-{id}")))
                .invisible()
                .group_hover(MESSAGE_GROUP, |style| style.visible());
            let time = time
                .clone()
                .map(|time| div().px_1().text_color(theme.muted_foreground).child(time));
            let message = match author {
                // The user's words are shown as typed, not read as Markdown.
                Author::User => {
                    let rewind = rewind.map(|turn_count| {
                        let (view, text) = (view.clone(), text.clone());
                        look::icon_button(
                            SharedString::from(format!("rewind-{id}")),
                            Lucide::Undo2,
                            t(cx).rewind_tooltip,
                        )
                        .on_click(move |_, window, cx| {
                            let text = text.clone();
                            // The view outlives its list, so the update only fails while it closes.
                            let _ = view.update(cx, |view, cx| {
                                view.ask_rewind(turn_count, text, window, cx)
                            });
                        })
                    });
                    let t = t(cx);
                    // Messages from another agent, scheduled prompts and
                    // long server messages fold to one line.
                    let fold = user_message::fold(*attribution, scheduled_task.is_some(), text);
                    let open = expanded.contains(id);
                    let header = fold.map(|fold| {
                        let sender_title = sender.as_ref().and_then(|(thread, title, linked)| {
                            sender_title(thread, title.clone(), *linked, cx)
                        });
                        let (view, toggle) = (view.clone(), id.clone());
                        fold_header(
                            SharedString::from(format!("fold-{id}")),
                            fold,
                            sender_title,
                            scheduled_task.as_ref(),
                            text,
                            open,
                            cx,
                        )
                        .on_click(move |_, _, cx| {
                            let toggle = toggle.clone();
                            // The view outlives its list, so the update only fails while it closes.
                            let _ = view.update(cx, |view, cx| {
                                if !open {
                                    view.scroller.read(cx).pause_following_tail();
                                }
                                view.toggle_step(toggle, Need::Nothing, index, cx)
                            });
                        })
                    });
                    let show_text = (fold.is_none() || open) && !text.is_empty();
                    let source = fold.and_then(|fold| {
                        fold_source(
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
                    let rem = f32::from(crate::prefs::get(cx).text_size.get());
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
                                        height.is_some_and(|height| {
                                            user_message::tall_enough_to_fold(height, rem)
                                        })
                                    };
                                    // Folding changes the row's height, so the list
                                    // measures it again.
                                    if folds(before) != folds(Some(height)) {
                                        let view = view.clone();
                                        cx.defer(move |cx| {
                                            let _ = view.update(cx, |view, cx| {
                                                view.scroller.update(cx, |scroller, cx| {
                                                    scroller.remeasure_items(index..index + 1, cx)
                                                });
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
                                        Some(chips) => chips::chip_text_view(
                                            id,
                                            chips,
                                            sent,
                                            images,
                                            view,
                                            marks.and_then(|marks| marks.text.as_ref()),
                                            cx,
                                        ),
                                        None => user_text(
                                            text,
                                            marks.map_or(&[][..], |marks| &marks.plain[..]),
                                            cx,
                                        ),
                                    })
                                    .when(fold.is_none(), |this| this.child(measure)),
                            )
                            .when(collapsed, |this| {
                                this.child(
                                    div()
                                        .absolute()
                                        .bottom_0()
                                        .left_0()
                                        .right_0()
                                        .h(rems(user_message::FOLD_FADE_REMS))
                                        .bg(linear_gradient(
                                            180.,
                                            linear_color_stop(surface.opacity(0.), 0.),
                                            linear_color_stop(surface, 1.),
                                        )),
                                )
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
                                    let _ = view.update(cx, |view, cx| {
                                        view.toggle_step(toggle, Need::Nothing, index, cx)
                                    });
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
                            .tooltip(move |window, cx| {
                                Tooltip::new(tooltip.clone()).build(window, cx)
                            })
                    });
                    let server_mark = (*attribution == Some(Attribution::Server)
                        && fold != Some(Fold::Server))
                    .then(|| {
                        div()
                            .mr_1()
                            .text_size(px(11.))
                            .text_color(theme.muted_foreground.opacity(0.7))
                            .child(t.sent_by_server)
                    });
                    // Images sit above the bubble as their own shape, and
                    // images alone need no bubble, as upstream shows them.
                    let has_bubble =
                        fold.is_some() || show_text || attachments.is_some() || sent.is_empty();
                    let shown_images = (!sent.is_empty())
                        .then(|| attach::sent_images(id, sent, images, has_bubble, view, cx));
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
                Author::Assistant => {
                    let fork = fork.clone().map(|(thread, run)| {
                        let view = view.clone();
                        look::icon_button(
                            SharedString::from(format!("fork-{id}")),
                            Lucide::GitFork,
                            t(cx).fork_tooltip,
                        )
                        .on_click(move |_, _, cx| {
                            let (thread, run) = (thread.clone(), run.clone());
                            // The view outlives its list, so the update only fails while it closes.
                            let _ = view
                                .update(cx, |_, cx| cx.emit(ThreadViewEvent::Fork(thread, run)));
                        })
                    });
                    message
                        .content(
                            MessageContent::new().bubble(
                                Bubble::new().with_variant(BubbleVariant::Ghost).child(
                                    // The answer's text sits a step under the
                                    // foreground, as upstream's.
                                    markdown(
                                        id.clone(),
                                        text.clone(),
                                        cx.theme().foreground.opacity(0.9),
                                        *streaming,
                                        view,
                                        marks,
                                        cx,
                                    )
                                    .on_link_click(|href, event, window, cx| {
                                        if menus::is_right_click(event) {
                                            menus::note_link(href, cx)
                                        } else {
                                            crate::workspace::open_link(href, window, cx)
                                        }
                                    })
                                    .motion(stream_fade(*streaming)),
                                ),
                            ),
                        )
                        // Only the answer that closes its response shows its
                        // actions, as upstream's `showAssistantMeta`, and an
                        // answer with nothing under it has no footer to keep
                        // room for.
                        .when(*closing || unfinished.is_some(), |this| {
                            this.footer(
                                MessageFooter::new()
                                    .font_normal()
                                    .children(unfinished.map(|status| {
                                        h_flex()
                                            .gap_1()
                                            .px_1p5()
                                            .h_5()
                                            .rounded_full()
                                            .bg(theme.warning.opacity(0.1))
                                            .text_color(theme.warning)
                                            .child(Icon::new(Lucide::CircleAlert).size_3())
                                            .child(status)
                                    }))
                                    .when(*closing, |this| {
                                        this.child(
                                            actions
                                                .gap_2()
                                                .children(copy)
                                                .children(fork)
                                                .children(time),
                                        )
                                    }),
                            )
                        })
                        .into_any_element()
                }
            };
            menus::with_menu(message, id, target, view)
        }
        Row::Plan { id, markdown: text } => {
            let theme = cx.theme();
            v_flex()
                .gap_2()
                .px_3p5()
                .py_3()
                .rounded(px(look::RADIUS_XL))
                .border_1()
                .border_color(theme.border)
                .bg(theme.background)
                .child(
                    h_flex()
                        .gap_1p5()
                        .text_xs()
                        .font_medium()
                        .text_color(theme.muted_foreground)
                        .child(Icon::new(Lucide::ListTodo).size_3p5())
                        .child(t(cx).plan),
                )
                .child(markdown(
                    id.clone(),
                    text.clone(),
                    theme.foreground,
                    false,
                    view,
                    marks,
                    cx,
                ))
                .into_any_element()
        }
        Row::Changes {
            id,
            turn_count,
            files,
            additions,
            deletions,
        } => {
            let (view, turn_count) = (view.clone(), *turn_count);
            let theme = cx.theme();
            h_flex()
                .child(
                    h_flex()
                        .id(id.clone())
                        .gap_1p5()
                        .h_7()
                        .px_2p5()
                        .rounded_md()
                        .border_1()
                        .border_color(theme.border)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .cursor_pointer()
                        .hover(|style| style.bg(look::hover_fill(cx)).text_color(theme.foreground))
                        .tooltip(|window, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(t(cx).show_changes_tooltip)
                                .build(window, cx)
                        })
                        .child(Icon::new(Lucide::FileText).size_3p5())
                        .child((t(cx).files_changed)(*files))
                        .child(tern_git_view::changes_panel::counts(
                            *additions, *deletions, cx,
                        ))
                        .on_click(move |_, _, cx| {
                            // The view outlives its list, so the update only fails while it closes.
                            let _ = view.update(cx, |_, cx| {
                                cx.emit(ThreadViewEvent::ShowChanges(turn_count))
                            });
                        }),
                )
                .into_any_element()
        }
        Row::Work(group) => render_group(index, group, expanded, view, cx),
        Row::Approval {
            request,
            kind,
            prompt,
            server,
            reason,
            options,
            can_respond,
            ..
        } => requests::approval_row(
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
        } => {
            let (view, key) = (view.clone(), key.clone());
            let theme = cx.theme();
            // Upstream's turn fold: the time in muted text, a chevron, and a
            // line under it that closes off the turn's header.
            div()
                .pt_1()
                .pb_2()
                .border_b_1()
                .border_color(theme.border.opacity(0.6))
                .child(
                    h_flex()
                        .id(SharedString::from(format!("turn-{key}")))
                        .h_6()
                        .gap_1()
                        .px_1()
                        .rounded_md()
                        .text_sm()
                        .line_height(relative(1.625))
                        .text_color(theme.muted_foreground)
                        .cursor_pointer()
                        .hover(|style| style.text_color(theme.foreground))
                        .child(label.clone())
                        .child(
                            Icon::new(if *open {
                                Lucide::ChevronDown
                            } else {
                                Lucide::ChevronRight
                            })
                            .size_3p5(),
                        )
                        .on_click(move |_, _, cx| {
                            let key = key.clone();
                            // The view outlives its list, so the update only fails while it closes.
                            let _ = view.update(cx, |view, cx| view.toggle_turn(key, cx));
                        }),
                )
                .into_any_element()
        }
        Row::Working { since } => {
            let theme = cx.theme();
            let stopping = view.upgrade().is_some_and(|view| view.read(cx).stopping);
            let t = t(cx);
            let label: SharedString = if stopping {
                t.stopping.into()
            } else {
                match since {
                    Some(since) => (t.working_for)(&work_log::working_for(
                        since,
                        jiff::Timestamp::now(),
                        text::locale(cx),
                    ))
                    .into(),
                    None => t.working.into(),
                }
            };
            div()
                .pt_1()
                .pb_2()
                .border_b_1()
                .border_color(theme.border.opacity(0.6))
                .child(
                    h_flex()
                        .h_6()
                        .px_1()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(label),
                )
                .into_any_element()
        }
    }
}

/// The icon of a kind of step, as upstream's `toolGroupSummaryIconName`.
fn action_icon(action: Option<Action>) -> Lucide {
    match action {
        Some(Action::Thinking) => Lucide::Brain,
        Some(Action::Command) => Lucide::Terminal,
        Some(Action::Read) => Lucide::Eye,
        Some(Action::Edit) => Lucide::SquarePen,
        Some(Action::CodeSearch) => Lucide::Search,
        Some(Action::WebSearch) => Lucide::Globe,
        Some(Action::Subagent) => Lucide::Bot,
        Some(Action::ThreadCreate) => Lucide::MessagesSquare,
        Some(Action::Approval) => Lucide::MessageCircle,
        Some(Action::Mcp | Action::Tool) => Lucide::Wrench,
        Some(Action::Update) => Lucide::Zap,
        None => Lucide::Hammer,
    }
}

/// A group of steps: one step as it is, or a line that sums them up and
/// opens to show each, then the images they opened.
fn render_group(
    row: usize,
    group: &Group,
    expanded: &HashSet<SharedString>,
    view: &WeakEntity<ThreadView>,
    cx: &App,
) -> AnyElement {
    let steps = || {
        group
            .steps
            .iter()
            .map(|step| render_step(row, step, expanded.contains(&step.id), view, cx))
    };
    let header = match &group.shape {
        GroupShape::Single => None,
        GroupShape::Summary {
            text,
            failed,
            action,
        } => Some(group_line(
            group,
            action_icon(*action),
            text.clone(),
            *failed,
            false,
            view,
            cx,
        )),
        GroupShape::Live {
            label,
            action,
            running,
        } => Some(group_line(
            group,
            action_icon(Some(*action)),
            label.clone(),
            0,
            *running,
            view,
            cx,
        )),
    };
    let show_steps = header.is_none() || group.open;
    v_flex()
        .children(header)
        .when(show_steps, |this| this.children(steps()))
        .when(!group.images.is_empty(), |this| {
            this.child(render_images(row, &group.images, view, cx))
        })
        .into_any_element()
}

/// A group's own line: its icon, what it did, how many steps failed, and a
/// chevron. The line of the turn under way names the step it is on, with a
/// spinner while that step runs.
fn group_line(
    group: &Group,
    icon: Lucide,
    label: SharedString,
    failed: usize,
    running: bool,
    view: &WeakEntity<ThreadView>,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let live = matches!(group.shape, GroupShape::Live { .. });
    let hover = SharedString::from(format!("group-{}", group.id));
    let (view, id) = (view.clone(), group.id.clone());
    // Upstream's `WorkLogLine`: a 24px icon slot, then the label, in a row
    // at least 24px high, with no fill on hover.
    h_flex()
        .id(SharedString::from(format!("group-line-{}", group.id)))
        .group(hover.clone())
        .gap_1p5()
        .min_w_0()
        .min_h_6()
        .px(px(2.))
        .py_0p5()
        .rounded_md()
        .text_sm()
        .line_height(relative(1.625))
        .cursor_pointer()
        .child(h_flex().flex_none().w_6().justify_center().child(
            Icon::new(icon).size_4().text_color(if live {
                theme.foreground
            } else {
                theme.muted_foreground
            }),
        ))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(if live {
                    theme.foreground
                } else {
                    theme.muted_foreground
                })
                .child(label),
        )
        .when(running, |this| {
            this.child(
                div()
                    .flex_none()
                    .child(Spinner::new().xsmall().color(theme.muted_foreground)),
            )
        })
        .when(failed > 0, |this| {
            this.child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .text_xs()
                    .text_color(theme.danger)
                    .child(Icon::new(Lucide::CircleX).size_3())
                    .child((t(cx).steps_failed)(failed)),
            )
        })
        .child(
            div()
                .id(SharedString::from(format!("group-chevron-{}", group.id)))
                .flex_none()
                .text_color(theme.muted_foreground)
                .when(!group.open, |this| {
                    this.invisible()
                        .group_hover(hover.clone(), |style| style.visible())
                })
                .child(
                    Icon::new(if group.open {
                        Lucide::ChevronDown
                    } else {
                        Lucide::ChevronRight
                    })
                    .size_3p5(),
                ),
        )
        .on_click(move |_, _, cx| {
            let id = id.clone();
            // The view outlives its list, so the update only fails while it closes.
            let _ = view.update(cx, |view, cx| view.toggle_group(id, cx));
        })
        .into_any_element()
}

/// The images a group's steps opened, as upstream's
/// `ViewedImagesTimelineRow`: thumbnails at most 10rem high in their own
/// shape, which open in the viewer among the group's other images. A path
/// the thread's folder does not hold shows nothing.
fn render_images(
    row: usize,
    images: &[SharedString],
    view: &WeakEntity<ThreadView>,
    cx: &App,
) -> AnyElement {
    let folder = view.upgrade().and_then(|view| view.read(cx).folder.clone());
    let gallery: images::Items = images
        .iter()
        .filter_map(|path| image_path(path, folder.as_deref()))
        .map(images::ViewerItem::file)
        .collect();
    let rem = prefs::get(cx).text_size.pixels();
    let most = tern_conversation::image_viewer::Extent::new(30. * rem, 10. * rem);
    h_flex()
        .flex_wrap()
        .items_start()
        .gap_2()
        .pt_1()
        .px(px(2.))
        .children(gallery.iter().enumerate().filter_map(|(index, item)| {
            let id = SharedString::from(format!("step-image-{row}-{index}"));
            let thumbnail = images::thumbnail(id, item, most, cx)?;
            Some(images::viewable(thumbnail, &gallery, index, view))
        }))
        .into_any_element()
}

/// Where an image a step opened is on this computer: its path, under the
/// thread's folder when relative, or `None` when it is not there.
pub(super) fn image_path(path: &str, folder: Option<&str>) -> Option<std::path::PathBuf> {
    let path = std::path::Path::new(path);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::path::Path::new(folder?).join(path)
    };
    path.is_file().then_some(path)
}

/// Ported from `WorkLogRow` in `upstream/apps/web`, as one line per step.
pub(super) fn render_step(
    row: usize,
    step: &Step,
    expanded: bool,
    view: &WeakEntity<ThreadView>,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    // Upstream's work row: the status, then the label in muted text that
    // brightens on hover, then a chevron at the end when there is more to
    // show.
    let status = match (&step.sign_in, step.status) {
        (Some(sign_in), _) => sign_in_status(&sign_in.state, cx),
        (None, WorkStatus::InProgress) => Spinner::new()
            .xsmall()
            .color(theme.muted_foreground)
            .into_any_element(),
        // An error or a notice says what it is by its color.
        (None, _) if step.tone == Tone::Error => Icon::new(Lucide::CircleAlert)
            .size_4()
            .text_color(theme.danger)
            .into_any_element(),
        (None, _) if step.tone == Tone::Warning => Icon::new(Lucide::CircleAlert)
            .size_4()
            .text_color(theme.warning)
            .into_any_element(),
        // A step shows what kind it is, as upstream's tool icons, in the
        // danger color when it failed.
        (None, WorkStatus::Completed | WorkStatus::Idle | WorkStatus::Failed) => {
            Icon::new(match (step.tone, step.action) {
                (Tone::Info, Action::Update) => Lucide::Zap,
                (_, action) => action_icon(Some(action)),
            })
            .size_4()
            .text_color(if step.failed {
                theme.danger
            } else {
                theme.muted_foreground
            })
            .into_any_element()
        }
        (None, WorkStatus::Declined | WorkStatus::Stopped) => Icon::new(Lucide::Ban)
            .size_3p5()
            .text_color(theme.warning)
            .into_any_element(),
    };
    let label_color = match step.tone {
        Tone::Error => theme.danger,
        Tone::Warning => theme.warning,
        _ if step.status == WorkStatus::InProgress => theme.foreground,
        _ => theme.muted_foreground,
    };
    let group = SharedString::from(format!("step-{}", step.id));
    let line = h_flex()
        .id(step.id.clone())
        .group(group.clone())
        .gap_1p5()
        .min_w_0()
        .min_h_6()
        .px(px(2.))
        .py_0p5()
        .rounded_md()
        .text_sm()
        .line_height(relative(1.625))
        .child(
            div()
                .flex_none()
                .w_6()
                .h_4()
                .flex()
                .items_center()
                .justify_center()
                .child(status),
        )
        .map(|this| match &step.sign_in {
            Some(sign_in) => this.child(sign_in_label(sign_in, cx)),
            None => this.child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(label_color)
                    .child(step.label.clone()),
            ),
        })
        .when_some(step.server.clone(), |this, server| {
            this.child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(server),
            )
        })
        .when_some(
            step.sign_in
                .as_ref()
                .and_then(|sign_in| sign_in_action(row, sign_in, view, cx)),
            |this, action| this.child(action),
        )
        .when_some(switch_account_action(step, cx), |this, action| {
            this.child(action)
        })
        .when_some(step.mute.as_ref(), |this, (server, failure)| {
            this.child(mute_action(row, server, *failure, cx))
        })
        .when_some(
            step.retry
                .as_ref()
                .map(|retry| restart_retry_action(row, retry, view, cx)),
            |this, action| this.child(action),
        )
        .when(step.detail.is_some() || step.fetch, |this| {
            let need = if step.fetch {
                Need::Fetch
            } else if step.status == WorkStatus::InProgress
                && matches!(step.detail, Some(StepDetail::Command { .. }))
            {
                Need::Follow
            } else {
                Need::Nothing
            };
            let (view, id) = (view.clone(), step.id.clone());
            let foreground = theme.foreground;
            this.cursor_pointer()
                .child(
                    // At the row's end, always shown, as upstream's work
                    // rows end with their disclosure.
                    div()
                        .flex_none()
                        .ml_auto()
                        .pl_2()
                        .text_color(theme.muted_foreground)
                        .child(
                            Icon::new(if expanded {
                                Lucide::ChevronDown
                            } else {
                                Lucide::ChevronRight
                            })
                            .size_3p5(),
                        ),
                )
                .on_click(move |_, _, cx| {
                    let id = id.clone();
                    // The view outlives its list, so the update only fails while it closes.
                    let _ = view.update(cx, |view, cx| view.toggle_step(id, need, row, cx));
                })
                .group_hover(group.clone(), move |style| style.text_color(foreground))
        });
    let line = match &step.detail {
        Some(StepDetail::Command { input, output }) => {
            let (input, output) = (input.clone(), output.clone());
            line.context_menu(move |menu, _, cx| {
                menus::command_menu(menu, &input, output.as_ref().map(|output| &output.text), cx)
            })
            .into_any_element()
        }
        _ => line.into_any_element(),
    };
    let mono = theme.mono_font_family.clone();
    let detail = step.detail.as_ref().filter(|_| expanded).map(|detail| {
        let body = div()
            .ml(px(28.))
            .px_3()
            .py_2()
            .rounded(px(look::RADIUS_LG))
            .border_1()
            .border_color(look::code_border(cx))
            .bg(look::code_surface(cx))
            .text_xs()
            .whitespace_normal();
        match detail {
            StepDetail::Code(text) => body
                .font_family(mono.clone())
                .child(text.clone())
                .into_any_element(),
            StepDetail::Command { input, output } => body
                .font_family(mono.clone())
                .child(div().child(format!("$ {input}")))
                .when_some(output.as_ref(), |this, output| {
                    this.child(
                        div()
                            .mt_2()
                            .text_color(theme.muted_foreground)
                            .child(styled_output(output, cx)),
                    )
                })
                .when(output.is_none() && step.fetch, |this| {
                    this.child(
                        div()
                            .mt_2()
                            .text_color(theme.muted_foreground)
                            .child(t(cx).loading_output),
                    )
                })
                .into_any_element(),
            StepDetail::Lines(text) => body
                .font_family(mono.clone())
                .child(text.clone())
                .into_any_element(),
            StepDetail::Tool { input, output, app } => body
                .font_family(mono.clone())
                .map(|this| match input {
                    StepInput::None => this,
                    StepInput::Text(text) => this.child(div().child(text.clone())),
                    // Each field's name in muted text, then its value, as upstream lists them.
                    StepInput::Fields(fields) => this.child(v_flex().gap_0p5().children(
                        fields.iter().map(|(key, value)| {
                            h_flex()
                                .items_start()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_none()
                                        .text_color(theme.muted_foreground)
                                        .child(key.clone()),
                                )
                                .child(div().min_w_0().child(value.clone()))
                        }),
                    )),
                })
                .when_some(output.clone(), |this, output| {
                    this.child(
                        div()
                            .when(*input != StepInput::None, |this| this.mt_2())
                            .text_color(theme.muted_foreground)
                            .child(output),
                    )
                })
                .when(*app, |this| {
                    this.child(
                        h_flex()
                            .mt_2()
                            .gap_1p5()
                            .items_start()
                            .font_family(theme.font_family.clone())
                            .text_color(theme.muted_foreground)
                            .child(Icon::new(Lucide::AppWindow).size_3p5().flex_none().mt_0p5())
                            .child(div().min_w_0().child(t(cx).mcp_app_note)),
                    )
                })
                .when(output.is_none() && step.fetch, |this| {
                    this.child(
                        div()
                            .mt_2()
                            .text_color(theme.muted_foreground)
                            .child(t(cx).loading_output),
                    )
                })
                .into_any_element(),
            StepDetail::Diff(text) => body
                .font_family(mono.clone())
                .children(text.lines().map(|line| {
                    let color = if line.starts_with("+++") || line.starts_with("---") {
                        theme.muted_foreground
                    } else if line.starts_with('+') {
                        theme.success
                    } else if line.starts_with('-') {
                        theme.danger
                    } else if line.starts_with("@@") {
                        theme.info
                    } else {
                        theme.foreground
                    };
                    div()
                        .text_color(color)
                        .child(SharedString::from(line.to_owned()))
                }))
                .into_any_element(),
            StepDetail::Text(text) => body
                .text_color(theme.muted_foreground)
                .child(
                    TextView::markdown(
                        SharedString::from(format!("{}-detail", step.id)),
                        text.clone(),
                    )
                    .selectable(true),
                )
                .into_any_element(),
        }
    });
    // A diff the stream left out has nothing to show until it arrives.
    let loading = (expanded && step.fetch && step.detail.is_none()).then(|| {
        div()
            .ml(px(28.))
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(t(cx).loading)
    });
    v_flex()
        .gap_1()
        .child(line)
        .children(detail)
        .children(loading)
}

/// The hover group of a message, whose actions show while it is pointed at.
pub(super) const MESSAGE_GROUP: &str = "message";

/// Markdown as the conversation shows it, as upstream's `.chat-markdown`
/// (`index.css`): selectable, code blocks drawn by [`code_block`], images
/// on lines of their own drawn by [`images::render_media`] and the others by
/// [`images::InlineMedia`], in the style
/// [`chat_style`](tern_conversation_view::markdown_style::chat_style) gives
/// it. The body text is `foreground`.
pub(super) fn markdown(
    id: SharedString,
    text: SharedString,
    foreground: Hsla,
    streaming: bool,
    view: &WeakEntity<ThreadView>,
    marks: Option<&find::RowMarks>,
    cx: &App,
) -> base::text::TextView {
    let thread_view = view.upgrade();
    let folder = thread_view
        .as_ref()
        .and_then(|view| view.read(cx).folder.clone());
    let kept = thread_view.as_ref().and_then(|view| {
        let texts = view.read(cx).texts.borrow();
        texts.get(&id).map(|(_, state)| state.clone())
    });
    // A shell command runs in a terminal of the thread, as upstream's run
    // button: once the message has stopped streaming, and only when the
    // thread has a folder to run it in.
    let run: Option<code_block::RunCommand> = (!streaming && folder.is_some()).then(|| {
        let view = view.clone();
        std::sync::Arc::new(move |command: String, _: &mut Window, cx: &mut App| {
            // The view outlives its list, so the update only fails while it closes.
            let _ = view.update(cx, |_, cx| cx.emit(ThreadViewEvent::RunInTerminal(command)));
        }) as code_block::RunCommand
    });
    let media = images::MediaContext {
        message: id.clone(),
        text: text.clone(),
        folder,
        view: view.clone(),
    };
    let style = tern_conversation_view::markdown_style::chat_style(foreground, cx);
    let message = id.clone();
    let code_find = marks.and_then(|marks| marks.code.clone());
    // A row with matches in its text is drawn from the state find marks,
    // any other from its parsed text, kept while the thread is open.
    match (marks.and_then(|marks| marks.text.as_ref()), kept) {
        (Some(state), _) => base::text::TextView::new(state),
        (None, Some(state)) => base::text::TextView::new(&state),
        (None, None) => base::text::TextView::markdown(id, text),
    }
    .selectable(true)
    .style(style)
    // List markers in the text's own color, as the browser draws them.
    .list_style(StyleRefinement::default().text_color(foreground))
    .markdown_block_parser(code_block::parse)
    .markdown_block_renderer(code_block::NAME, move |node, window, cx| {
        code_block::render(&message, node, run.clone(), code_find.as_ref(), window, cx)
    })
    .plugin(images::InlineMedia::new(media.clone()))
    .markdown_block_parser(images::parse_media)
    .markdown_block_renderer(images::MEDIA, move |node, window, cx| {
        images::render_media(&media, node, window, cx)
    })
}

/// An answer's Markdown as its row shows it, which find reads too, so their
/// positions agree: context links as their labels, and the labels of its
/// other links composed.
pub(super) fn answer_text(text: &str) -> String {
    composed_link_labels(&relocate::display_text(text)).into_owned()
}

/// How the answer's text fades in as it streams, as Component's
/// `stream_fade`.
fn stream_fade(streaming: bool) -> base::text::TextViewMotion {
    let motion = base::text::TextViewMotion::default();
    if !streaming {
        return motion;
    }
    motion
        .with_stream_fade(std::time::Duration::from_millis(280))
        .with_stream_fade_stagger(std::time::Duration::from_millis(10))
        .with_stream_fade_easing(base::Easing::EaseOut)
}

/// The title of the thread whose agent sent a message: the one the message
/// carries, or this server's thread's own.
pub(super) fn sender_title(
    thread: &ThreadId,
    title: Option<SharedString>,
    linked: bool,
    cx: &App,
) -> Option<SharedString> {
    title.or_else(|| {
        (!linked)
            .then(|| crate::workspace::thread_title(thread, cx))
            .flatten()
            .map(SharedString::from)
    })
}

/// The one line a message another sender sent folds to: its sender and
/// what it says, as upstream's `FoldedMessageHeader`. Clicking it opens or
/// closes the message.
pub(super) fn fold_header(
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
            SharedString::from(tern_scheduled_view::text::t(cx).message_label),
            true,
        ),
        Fold::Server => (Lucide::Server, t(cx).sent_by_server.into(), true),
    };
    let summary: SharedString = match (fold, scheduled_task) {
        (Fold::Automation, Some(task)) => {
            tern_scheduled_view::scheduled_tasks::task_title(task, cx)
                .unwrap_or_else(|| user_message::fold_summary(text).to_owned())
                .into()
        }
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
pub(super) fn fold_source(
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
            link(tern_scheduled_view::text::t(cx).open_task)
                .on_click(|_, window, cx| {
                    window.dispatch_action(Box::new(crate::OpenScheduledTasks), cx)
                })
                .into_any_element(),
        ),
        Fold::Agent => sender
            .filter(|(thread, linked)| {
                !linked && crate::workspace::thread_title(thread, cx).is_some()
            })
            .map(|(thread, _)| {
                link(t(cx).open_sender_thread)
                    .on_click(move |_, window, cx| {
                        crate::workspace::open_thread(thread.clone(), window, cx)
                    })
                    .into_any_element()
            }),
    }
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

/// A command's output in its colors and styles, on the step's background.
fn styled_output(output: &CommandText, cx: &App) -> StyledText {
    let highlights = tern_command_output::view::highlights(
        output.spans.iter().copied(),
        tern_ui::look::code_surface(cx),
        cx,
    );
    StyledText::new(output.text.clone()).with_highlights(highlights)
}

/// The user's words as typed, with each file mention shown by its file's
/// name on a chip-like fill, as upstream draws it.
/// A message of the user's as typed, its mentions named, with `found`, the
/// ranges find marks and whether each is the selected match.
fn user_text(text: &SharedString, found: &[(Range<usize>, bool)], cx: &App) -> AnyElement {
    let (shown, names) = tern_composer::composer_menu::show_mentions(text);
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

/// A sign-in notice's status: a key while it needs a sign-in, a spinner
/// while one is under way, and how the last one ended.
fn sign_in_status(state: &NoticeState, cx: &App) -> AnyElement {
    let theme = cx.theme();
    match state {
        NoticeState::Needed => Icon::new(Lucide::KeyRound)
            .size_3p5()
            .text_color(theme.warning)
            .into_any_element(),
        NoticeState::Running => Spinner::new()
            .xsmall()
            .color(theme.muted_foreground)
            .into_any_element(),
        NoticeState::Failed(_) => Icon::new(Lucide::CircleX)
            .size_3p5()
            .text_color(theme.danger)
            .into_any_element(),
        NoticeState::SignedIn => Icon::new(Lucide::Check)
            .size_3()
            .text_color(theme.success)
            .into_any_element(),
    }
}

/// A sign-in notice's sentence, built from its server's name, which stands
/// out from the rest, then why the last attempt failed, if it did.
fn sign_in_label(sign_in: &StepSignIn, cx: &App) -> AnyElement {
    let t = t(cx);
    let theme = cx.theme();
    let (before, after) = match &sign_in.state {
        NoticeState::Needed => t.mcp_needs_sign_in,
        NoticeState::Running => t.mcp_signing_in,
        NoticeState::Failed(_) => t.mcp_sign_in_failed,
        NoticeState::SignedIn => t.mcp_signed_in,
    };
    let reason = match &sign_in.state {
        NoticeState::Failed(reason) => Some(
            div()
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(theme.danger)
                .child(SharedString::from(reason.clone())),
        ),
        _ => None,
    };
    h_flex()
        .min_w_0()
        .gap_2()
        .child({
            let server = &sign_in.target.server;
            let text = format!("{before}{server}{after}");
            let name = HighlightStyle {
                color: Some(theme.foreground),
                font_weight: Some(FontWeight::MEDIUM),
                ..Default::default()
            };
            let range = before.len()..before.len() + server.len();
            div()
                .min_w_0()
                .truncate()
                .text_color(theme.muted_foreground)
                .child(StyledText::new(text).with_highlights([(range, name)]))
        })
        .children(reason)
        .into_any_element()
}

/// What a sign-in notice offers: Sign In while it needs one, Try Again once
/// one failed, and nothing while one is under way or done, as upstream's
/// `McpSignInAction`.
fn sign_in_action(
    row: usize,
    sign_in: &StepSignIn,
    view: &WeakEntity<ThreadView>,
    cx: &App,
) -> Option<AnyElement> {
    let t = t(cx);
    let (icon, label) = match sign_in.state {
        NoticeState::Needed => (Lucide::KeyRound, t.mcp_sign_in),
        NoticeState::Failed(_) => (Lucide::RotateCcw, t.mcp_try_again),
        NoticeState::Running | NoticeState::SignedIn => return None,
    };
    let (view, target, at) = (
        view.clone(),
        sign_in.target.clone(),
        sign_in.notice_at.clone(),
    );
    Some(
        look::row_button(("mcp-sign-in", row), icon, label)
            .flex_none()
            .tooltip((t.mcp_sign_in_title)(&sign_in.target.server))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let event = ThreadViewEvent::McpSignIn(target.clone(), at.clone());
                let _ = view.update(cx, |_, cx| cx.emit(event));
            })
            .into_any_element(),
    )
}

/// On a notice that an MCP server failed to start: hides that server's
/// notices of this kind in every thread, which Settings shows again.
fn mute_action(
    row: usize,
    server: &SharedString,
    failure: McpStartupFailure,
    cx: &App,
) -> AnyElement {
    let t = t(cx);
    let server = server.clone();
    look::row_button(("mcp-notice-mute", row), Lucide::BellOff, t.mcp_notice_mute)
        .flex_none()
        .tooltip((t.mcp_notice_mute_title)(&server))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            prefs::set_mcp_notice_muted(&server, failure, true, cx);
        })
        .into_any_element()
}

/// On the latest notice that a server restart cancelled a turn, while the
/// turn can be continued: Retry, which continues it as the server's own
/// continuation does, spinning until the run starts or the server refuses.
fn restart_retry_action(
    row: usize,
    retry: &StepRetry,
    view: &WeakEntity<ThreadView>,
    cx: &App,
) -> AnyElement {
    let t = t(cx);
    let label = if retry.pending {
        t.restart_retrying
    } else {
        t.restart_retry
    };
    let (view, run) = (view.clone(), retry.run.clone());
    look::row_button(("restart-retry", row), Lucide::RotateCcw, label)
        .flex_none()
        .loading(retry.pending)
        .disabled(retry.pending)
        .tooltip(t.restart_retry_title)
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            let run = run.clone();
            let _ = view.update(cx, |view, cx| view.retry_restarted_run(run, cx));
        })
        .into_any_element()
}

/// On the notice of a Claude run a usage limit stopped, while it stays
/// stopped: a switch to another account, or a way to add one.
fn switch_account_action(step: &Step, cx: &App) -> Option<AnyElement> {
    let run = step.usage_limit.as_ref()?;
    if !tern_providers_view::host::accounts_shown(cx)
        .limited_runs
        .contains(run)
    {
        return None;
    }
    tern_providers_view::switch::switch_control(&step.id, true, cx)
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
