//! The stashes of the thread's folder, in the Source Control tab, and
//! stashing the working changes from the Git actions menu.
//!
//! The server offers no stash call, so tern runs the local `git` in the
//! folder, which it reaches only while the server runs on this Mac. The tab
//! itself is `tern_git_view::stash_list`, which reads the stashes and asks
//! for commands through its `Host`.

use std::cell::RefCell;
use std::path::PathBuf;

use tern_core::panel::{PanelTab, ToolTab};
use tern_git::cli as git_cli;
use tern_git::stash::{self, Action, Blocked, Done, Failure, Op, Stash};
use tern_git_view::stash as git_stash;
use tern_git_view::stash_list;

use super::*;
use tern_git_view::text::t;

/// The stashes of the thread's folder, and the command running on them.
#[derive(Default)]
pub(super) struct ThreadStashes {
    /// The `git` CLI found, with the path setting it was looked up for.
    git: RefCell<Option<(Option<String>, Option<PathBuf>)>>,
    /// The folder the list is of.
    folder: Option<String>,
    /// The list once read, or why it could not be.
    list: Option<Result<Vec<Stash>, String>>,
    running: Option<Op>,
    /// How the last command ended, in the folder it ran in.
    report: Option<(String, Op, Result<Done, Failure>)>,
    _list_task: Option<Task<()>>,
    _run_task: Option<Task<()>>,
    _show_task: Option<Task<()>>,
}

impl Workspace {
    /// The `git` CLI to run, looked up again when its setting changes.
    fn git_cli(&self, cx: &App) -> Option<PathBuf> {
        let chosen = prefs::get(cx).git_cli;
        let mut cached = self.stashes.git.borrow_mut();
        match &*cached {
            Some((setting, found)) if *setting == chosen => found.clone(),
            _ => {
                let found = git_cli::locate(chosen.as_deref());
                *cached = Some((chosen, found.clone()));
                found
            }
        }
    }

    /// Where tern stands to run stash commands on the thread's folder.
    fn stash_context(&self, cx: &App) -> stash::Context<'_> {
        stash::Context {
            local: self.on_this_mac(),
            git_found: self.git_cli(cx).is_some(),
            status: self.git_status(),
            unsettled: self
                .git_target()
                .and_then(|(_, _, cwd)| self.git_status_unsettled(&cwd)),
            busy: self.stashes.running.is_some(),
        }
    }

    /// Why the working changes cannot be stashed now, if they cannot.
    pub(super) fn stash_push_blocked(&self, cx: &App) -> Option<Blocked> {
        self.stash_context(cx).push_blocked()
    }

    /// Whether the stashes can be shown, which needs the server on this
    /// Mac.
    pub(super) fn offers_stashes(&self) -> bool {
        self.on_this_mac()
    }

    /// Shows the Source Control tab, or hides it when it shows.
    pub(super) fn toggle_source_control(&mut self, cx: &mut Context<Self>) {
        let tab = PanelTab::Tool(ToolTab::SourceControl);
        if self.panel.tabs.is_active(&tab) {
            self.close_panel_tab(&tab, cx);
        } else {
            self.open_source_control(cx);
        }
    }

    /// Shows the Source Control tab and reads the stashes again.
    pub(super) fn open_source_control(&mut self, cx: &mut Context<Self>) {
        self.panel.tabs.open(
            PanelTab::Tool(ToolTab::SourceControl),
            &prefs::get(cx).panel_tools,
        );
        self.load_stashes(cx);
        cx.notify();
    }

    fn source_control_open(&self) -> bool {
        self.panel
            .tabs
            .tabs()
            .contains(&PanelTab::Tool(ToolTab::SourceControl))
    }

    /// Follows the thread's folder: another folder forgets the stashes of
    /// the last one, and reads its own while the tab is open.
    pub(super) fn sync_stashes(&mut self, cx: &mut Context<Self>) {
        let folder = self.thread_folder().filter(|_| self.draft.is_none());
        // A thread that shows a stash keeps it until its folder changes.
        if self.panel.stash_folder.is_some() && self.panel.stash_folder != folder {
            self.panel.stash_folder = None;
            if let Some((panel, _)) = &self.panel.changes {
                panel.update(cx, |panel, cx| panel.leave_stash(cx));
            }
        }
        // An agent may have opened the tab of a thread in the same folder while
        // another thread showed, with nothing read yet.
        let unread = self.source_control_open()
            && self.stashes.list.is_none()
            && self.stashes._list_task.is_none();
        if folder == self.stashes.folder && !unread {
            return;
        }
        self.stashes.folder = folder;
        self.stashes.list = None;
        // How a command that ran while another thread showed ended still shows.
        self.stashes
            .report
            .take_if(|(ran_in, _, _)| Some(&*ran_in) != self.stashes.folder.as_ref());
        self.stashes._list_task = None;
        let shows_stash = self
            .panel
            .changes
            .as_ref()
            .is_some_and(|(panel, _)| panel.read(cx).shown_stash().is_some());
        if self.source_control_open() || shows_stash {
            self.load_stashes(cx);
        }
    }

    /// Reads the stashes of the thread's folder.
    fn load_stashes(&mut self, cx: &mut Context<Self>) {
        let folder = self.thread_folder().filter(|_| self.draft.is_none());
        self.stashes.folder = folder.clone();
        let (Some(folder), Some(git), true) = (folder, self.git_cli(cx), self.on_this_mac()) else {
            self.stashes._list_task = None;
            self.stashes.list = None;
            return;
        };
        let read = {
            let folder = folder.clone();
            cx.background_spawn(async move { git_cli::list(&git, &folder) })
        };
        self.stashes._list_task = Some(cx.spawn(async move |this, cx| {
            let list = read.await;
            let _ = this.update(cx, |this, cx| {
                if this.stashes.folder.as_deref() != Some(folder.as_str()) {
                    return;
                }
                this.stashes._list_task = None;
                // The stash whose changes show is gone, as when another app
                // dropped it.
                if let (Ok(list), Some((panel, _))) = (&list, &this.panel.changes) {
                    let shown = panel.read(cx).shown_stash().map(str::to_owned);
                    if shown.is_some_and(|shown| !stash::still_listed(list, &shown)) {
                        panel.update(cx, |panel, cx| panel.leave_stash(cx));
                    }
                }
                this.stashes.list = Some(list);
                cx.notify();
            });
        }));
    }

    /// Runs `op` on the thread's folder, then reads again what it moved.
    fn run_stash(&mut self, op: Op, cx: &mut Context<Self>) {
        let context = self.stash_context(cx);
        let blocked = match &op {
            Op::Push { .. } => context.push_blocked(),
            Op::Entry(..) => context.entries_blocked(),
        };
        let (None, Some(folder), Some(git)) = (blocked, self.thread_folder(), self.git_cli(cx))
        else {
            return;
        };
        self.stashes.running = Some(op.clone());
        self.stashes.report = None;
        let owner = self.panels.on_screen().clone();
        let run = {
            let (folder, op) = (folder.clone(), op.clone());
            cx.background_spawn(async move { git_cli::perform(&git, &folder, &op) })
        };
        self.stashes._run_task = Some(cx.spawn(async move |this, cx| {
            let result = run.await;
            let _ = this.update(cx, |this, cx| {
                // Its outcome shows in the thread it ran in.
                this.stashes.running = None;
                this.on_panel_of(owner, cx, |this, cx| this.end_stash(folder, op, result, cx));
            });
        }));
        cx.notify();
    }

    fn end_stash(
        &mut self,
        folder: String,
        op: Op,
        result: Result<Done, Failure>,
        cx: &mut Context<Self>,
    ) {
        let shown = self
            .panel
            .changes
            .as_ref()
            .and_then(|(panel, _)| panel.read(cx).shown_stash().map(str::to_owned));
        let followup = stash::followup(&op, &result, shown.as_deref());
        if let Some((panel, _)) = &self.panel.changes {
            panel.update(cx, |panel, cx| {
                if followup.leave_shown {
                    panel.leave_stash(cx);
                }
                if followup.refresh_status {
                    panel.reload(cx);
                }
            });
        }
        if followup.refresh_status {
            self.refresh_git();
        }
        self.stashes.report = Some((folder, op, result));
        // The line saying how it went shows in the Source Control tab, even
        // when the command ran from the Changes tab.
        self.panel.tabs.open(
            PanelTab::Tool(ToolTab::SourceControl),
            &prefs::get(cx).panel_tools,
        );
        if followup.reload_list {
            self.load_stashes(cx);
        }
        cx.notify();
    }

    /// Shows the changes of `picked` in the Changes tab.
    fn show_stash(&mut self, picked: &Stash, cx: &mut Context<Self>) {
        let (Some(folder), Some(git)) = (self.thread_folder(), self.git_cli(cx)) else {
            return;
        };
        self.open_changes(None, cx);
        let Some(panel) = self.panel.changes.as_ref().map(|(panel, _)| panel.clone()) else {
            return;
        };
        let label = (t(cx).stash_scope)(&git_stash::title(picked, cx));
        let oid = picked.oid.clone();
        let actions: tern_git_view::changes_panel::StashActions = {
            let (workspace, picked) = (cx.weak_entity(), picked.clone());
            std::rc::Rc::new(move |action, window, cx| {
                let _ = workspace.update(cx, |this, cx| {
                    this.stash_action(action, &picked, window, cx)
                });
            })
        };
        self.panel.stash_folder = Some(folder.clone());
        panel.update(cx, |panel, cx| {
            panel.show_stash(oid.clone(), label, actions, cx)
        });
        let read = {
            let oid = oid.clone();
            cx.background_spawn(async move { git_cli::show(&git, &folder, &oid) })
        };
        self.stashes._show_task = Some(cx.spawn(async move |_, cx| {
            let patch = read.await;
            panel.update(cx, |panel, cx| panel.receive_stash(&oid, patch, cx));
        }));
        cx.notify();
    }

    /// Asks for a message and whether to take the untracked files, then
    /// stashes the working changes and shows the Source Control tab.
    pub(super) fn ask_stash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.stash_push_blocked(cx).is_some() {
            return;
        }
        let workspace = cx.weak_entity();
        let stash: git_stash::Run = std::rc::Rc::new(move |op, cx| {
            // The workspace outlives its dialogs.
            let _ = workspace.update(cx, |this, cx| {
                this.open_source_control(cx);
                this.run_stash(op, cx);
            });
        });
        git_stash::ask(stash, window, cx);
    }

    /// Asks before dropping `picked`, which cannot be undone.
    fn confirm_drop_stash(&mut self, picked: &Stash, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = cx.weak_entity();
        let drop: git_stash::Run = std::rc::Rc::new(move |op, cx| {
            let _ = workspace.update(cx, |this, cx| this.run_stash(op, cx));
        });
        git_stash::confirm_drop(picked, drop, window, cx);
    }

    /// What the Source Control tab shows: its stashes, with the controls
    /// to stash the working changes and to act on each.
    pub(super) fn render_source_control(&self, cx: &mut Context<Self>) -> AnyElement {
        stash_list::render(self, cx)
    }

    fn stash_action(
        &mut self,
        action: Action,
        picked: &Stash,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            Action::Drop => self.confirm_drop_stash(picked, window, cx),
            _ => self.run_stash(Op::Entry(action, picked.oid.clone()), cx),
        }
    }
}

impl stash_list::Host for Workspace {
    fn stash_tab(&self, cx: &App) -> stash_list::Tab<'_> {
        stash_list::Tab {
            context: self.stash_context(cx),
            folder: self.stashes.folder.as_deref(),
            list: self.stashes.list.as_ref(),
            reading: self.stashes._list_task.is_some(),
            running: self.stashes.running.as_ref(),
            report: self.stashes.report.as_ref(),
        }
    }

    fn shown_stash(&self, cx: &App) -> Option<String> {
        self.panel
            .changes
            .as_ref()
            .and_then(|(panel, _)| panel.read(cx).shown_stash().map(str::to_owned))
    }

    fn stash_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_stash(window, cx);
    }

    fn reload_stashes(&mut self, cx: &mut Context<Self>) {
        self.stashes.report = None;
        self.load_stashes(cx);
        self.refresh_git();
        cx.notify();
    }

    fn open_stash(&mut self, picked: &Stash, cx: &mut Context<Self>) {
        self.show_stash(picked, cx);
    }

    fn act_on_stash(
        &mut self,
        action: Action,
        picked: &Stash,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.stash_action(action, picked, window, cx);
    }

    fn choose_git_cli(cx: &mut App) {
        crate::settings_page::choose_git_cli(cx);
    }
}
