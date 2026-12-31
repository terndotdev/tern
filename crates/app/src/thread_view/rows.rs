//! The conversation's rows: what the thread view brings to them from the
//! composer, Git and its settings, and what they ask of it.
//! `tern_conversation_view::conversation` keeps the thread and what is open,
//! and reads and draws the rows.

use std::ops::Range;

use tern_conversation::outbox::Sent;
use tern_conversation_view::chip_text;
use tern_conversation_view::conversation::Given;
use tern_conversation_view::rows::{self, Changes};
use tern_protocol::thread::ThreadProjection;

use super::*;

#[cfg(test)]
mod tests;

impl ThreadView {
    /// Refreshes context usage, reads the rows from the thread and loads the
    /// images and pages they newly show.
    pub(super) fn set_rows(&mut self, cx: &mut Context<Self>) {
        let _span = crate::perf::span("rows");
        self.settle_outbox();
        self.end_stale_queued_edit(cx);
        if self.conversation.read_context_usage() {
            cx.emit(ThreadViewEvent::ContextUsageChanged);
        }
        let thread = self.shown_thread().cloned();
        let given = Given {
            sent: self
                .outbox
                .shown(thread.as_ref())
                .map(Sent::as_message)
                .collect(),
            working: self.working(),
            queue: self.has_queued_rows(),
            rewinds: self.rewind_supported,
            // The Changes tab shows the turns of the thread on screen, so
            // the side chat pane offers no card that opens it.
            changes: if self.side_pane {
                |_| HashMap::new()
            } else {
                turn_changes
            },
        };
        self.conversation.read::<Self>(given, cx);
        self.load_sent_images(cx);
        self.load_pages(cx);
        finding::refresh(self, cx);
    }

    /// Sets the thread's folder, which step labels show paths relative to
    /// and the images steps opened are found in.
    pub fn set_folder(&mut self, folder: Option<String>, cx: &mut Context<Self>) {
        if self.conversation.set_folder(folder.map(SharedString::from)) {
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
        conversation::older_page(self, cursor, result, cx);
        crate::perf::mark_with(|| format!("older page, {} rows", self.conversation.rows().len()));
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
        self.conversation.command_output(item, frame);
        self.set_rows(cx);
        cx.notify();
    }

    /// Keeps an item fetched whole and shows what it adds.
    pub fn fetched(&mut self, thread: &ThreadId, item: TurnItem, cx: &mut Context<Self>) {
        if self.open.as_ref() != Some(thread) {
            return;
        }
        self.conversation.fetched(item);
        self.set_rows(cx);
        cx.notify();
    }
}

/// What the conversation asks of the thread view.
impl conversation::Host for ThreadView {
    fn conversation(&self) -> &Conversation {
        &self.conversation
    }

    fn conversation_mut(&mut self) -> &mut Conversation {
        &mut self.conversation
    }

    fn working(&self) -> bool {
        ThreadView::working(self)
    }

    /// A side chat and a subagent's tab are narrow, and have less.
    fn gutter(&self) -> Rems {
        if self.side_pane { rems(0.75) } else { GUTTER }
    }

    fn set_rows(&mut self, cx: &mut Context<Self>) {
        ThreadView::set_rows(self, cx);
    }

    fn fetch_older(&mut self, cursor: String, cx: &mut Context<Self>) {
        if let Some(thread) = self.open.clone() {
            crate::perf::mark("older page asked for");
            cx.emit(ThreadViewEvent::LoadOlder(thread, cursor));
        }
    }

    fn fetch_step(&mut self, item: TurnItemId, need: Need, cx: &mut Context<Self>) {
        if let Some(thread) = self.open.clone() {
            cx.emit(match need {
                Need::Fetch => ThreadViewEvent::FetchItem(thread, item),
                _ => ThreadViewEvent::FollowOutput(thread, item),
            });
        }
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        ThreadView::close_find(self, window, cx);
    }
}

/// What the status of older rows asks of the thread view.
impl older::Host for ThreadView {
    fn load_older(&mut self, cx: &mut Context<Self>) {
        conversation::load_older(self, cx);
    }
}

/// What each turn changed, for the card after its last row.
fn turn_changes(projection: &ThreadProjection) -> HashMap<&TurnItemId, Changes> {
    let turns = changes::turns(&projection.checkpoints);
    changes::after_items(&projection.visible_turn_items, &turns)
        .into_iter()
        .map(|(item, turn)| (item, changes_of(turn)))
        .collect()
}

fn changes_of(turn: TurnChanges) -> Changes {
    Changes {
        id: format!("changes-{}", turn.run_id).into(),
        turn_count: turn.turn_count,
        files: turn.files,
        additions: turn.additions,
        deletions: turn.deletions,
    }
}

/// What the rows ask of the thread view beyond what each kind asks.
impl rows::Host for ThreadView {
    fn render_queue(&self, view: &Entity<Self>, window: &Window, cx: &App) -> AnyElement {
        self.render_queued(view, window, cx)
    }

    fn render_page(
        &self,
        attachment: &SharedString,
        height: f32,
        view: &Entity<Self>,
        cx: &App,
    ) -> AnyElement {
        self.pages.render_page(attachment, height, view, cx)
    }
}

/// What the steps ask of the thread view.
impl steps::Host for ThreadView {
    fn toggle_step(&mut self, step: SharedString, need: Need, row: usize, cx: &mut Context<Self>) {
        conversation::toggle_step(self, step, need, row, cx);
    }

    fn toggle_group(&mut self, group: SharedString, cx: &mut Context<Self>) {
        conversation::toggle_group(self, &group, cx);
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
        self.conversation.folder().cloned()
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

    fn change_project_folder(&mut self, cx: &mut Context<Self>) {
        cx.emit(ThreadViewEvent::ChangeProjectFolder);
    }
}

/// What the answers and plans ask of the thread view.
impl answers::Host for ThreadView {
    fn folder(&self) -> Option<SharedString> {
        self.conversation.folder().cloned()
    }

    fn kept_text(&self, id: &SharedString) -> Option<Entity<base::text::TextViewState>> {
        self.conversation.kept_text(id)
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
        if message_menu::is_right_click(event) {
            message_menu::note_link(href, cx)
        } else {
            // Shift opens a web page or an HTML file the other way from the
            // user's choice.
            crate::workspace::open_link(href, event.modifiers().shift, window, cx)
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
        conversation::toggle_turn(self, &key, cx);
    }

    fn stopping(&self) -> bool {
        self.stopping
    }
}

/// What the user's messages ask of the thread view.
impl user_messages::Host for ThreadView {
    fn toggle(&mut self, key: SharedString, row: usize, cx: &mut Context<Self>) {
        conversation::toggle_step(self, key, Need::Nothing, row, cx);
    }

    fn pause_following_tail(&self, cx: &App) {
        self.conversation.pause_following_tail(cx);
    }

    fn remeasure_row(&mut self, row: usize, cx: &mut Context<Self>) {
        self.conversation.remeasure_row(row, cx);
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

/// What a sent message's chips ask of the thread view.
impl chip_text::Host for ThreadView {
    fn open_attachment(&mut self, attachment: String, file_name: String, cx: &mut Context<Self>) {
        cx.emit(ThreadViewEvent::OpenAttachment(attachment, file_name));
    }

    fn open_link(href: &str, other_way: bool, window: &mut Window, cx: &mut App) {
        crate::workspace::open_link(href, other_way, window, cx)
    }

    fn size_label(bytes: u64, locale: Locale) -> String {
        tern_composer::attachments::format_size(bytes, locale)
    }
}
