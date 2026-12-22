//! The conversation's rows: when they are read again, the older ones it
//! loads, and what they ask of the thread view.
//! `tern_conversation_view::rows` reads them from the thread's work log and
//! draws them.

use std::ops::Range;

use tern_conversation_view::chip_text;
use tern_conversation_view::rows::{self, Changes, List, Source};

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
            .into_iter()
            .flatten()
            .map(|(item, turn)| (item, changes_of(turn)))
            .collect();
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
            find.read_rows::<ThreadView>(&entries[..searched.min(entries.len())], self.locale);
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
        let has_queue = self.has_queued_rows();
        let rows: Rc<[Row]> = rows::build::<Self>(
            shown,
            Source {
                old: &self.rows,
                rewinds: &rewinds,
                closing: &closing,
                notices: &mcp_notices,
                retry: retry.as_ref(),
                live: &self.live_output,
                changes: &summaries,
                approvals: self.thread.pending_approvals(self.locale),
                queue: has_queue,
                locale: self.locale,
            },
        )
        .into();
        let new = rows.len();
        let relayout = rows::relayout(&self.rows, &rows);
        self.rows = rows;
        self.texts.keep(&self.rows, cx);
        self.scroller.update(cx, |scroller, cx| {
            if let Some((gone, count)) = relayout.spliced {
                scroller.splice(gone, count, cx);
            }
            // Rows that only changed keep their place and get a new height.
            if let Some(resized) = relayout.resized {
                scroller.remeasure_items(resized, cx);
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
        self.live_output.apply(item, frame);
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
        // The list asks only for rows it was told about, and `set_rows` tells it
        // in the same update that replaces `rows`. The list spans the main
        // area and each row is centered in it.
        let scroller = rows::list(
            List {
                rows: self.rows.clone(),
                scroller: self.scroller.clone(),
                expanded: self.expanded.clone(),
                heights: self.message_heights.clone(),
                images: self.sent_images.clone(),
                find: self.find_paint(cx),
                width: column_width(cx),
            },
            cx.weak_entity(),
        )
        .size_full();
        let this = cx.entity();
        div()
            .relative()
            .size_full()
            .child(scroller)
            .children(self.render_painter(&this, cx))
            .children(self.render_older_status(cx))
            .into_any_element()
    }

    /// Over the top of the list: that older rows are on their way, or why
    /// they did not come with a way to ask again.
    fn render_older_status(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        older::status(
            self.thread.loading_older(),
            self.thread.older_error(),
            &cx.weak_entity(),
            cx,
        )
    }
}

/// What the status of older rows asks of the thread view.
impl older::Host for ThreadView {
    fn load_older(&mut self, cx: &mut Context<Self>) {
        ThreadView::load_older(self, cx);
    }
}

/// What a turn changed, for the card after its last row.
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
        title: &SharedString,
        height: f32,
        view: &Entity<Self>,
        cx: &App,
    ) -> AnyElement {
        ThreadView::render_page(self, attachment, title, height, view, cx)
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
        self.texts.get(id)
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
            // Shift opens a web page the other way from the user's choice.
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
