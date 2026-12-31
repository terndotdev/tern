//! The stashes of the thread's folder, in the Source Control tab, and
//! stashing the working changes from the Git actions menu.
//!
//! The server offers no stash call, so tern runs the local `git` in the
//! folder, which it reaches only while the server runs on this Mac. The state
//! says when, and this runs it, asks the user first where that is needed and
//! has the panels follow. The tab itself is `tern_git_view::stash_list`.

use std::path::PathBuf;
use std::rc::Rc;

use tern_core::panel::owners::Owner;
use tern_core::panel::{PanelTab, ToolTab};
use tern_git::cli as git_cli;
use tern_git::stash::{self, Action, Blocked, Op, Stash};
use tern_git_view::changes_panel::StashActions;
use tern_git_view::stash as git_stash;
use tern_git_view::stash_list::{self, Act, ChooseGit, Refresh, ShowChanges, StashChanges};

use super::*;
use crate::state::{GitChange, Slot, StashChange, StashEnded, StashPlace, StashRequest};

#[cfg(test)]
mod tests;

impl Workspace {
    /// The `git` CLI to run, looked up again when its setting changes.
    fn git_cli(&self, cx: &App) -> Option<PathBuf> {
        self.stage.git_cli.get(prefs::get(cx).git_cli)
    }

    /// Where tern stands to run stash commands on the thread's folder.
    fn stash_context(&self, cx: &App) -> stash::Context<'_> {
        self.state.stash_context(self.git_cli(cx).is_some())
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

    fn change_stashes(&mut self, change: StashChange, cx: &mut Context<Self>) {
        self.take(Input::Git(GitChange::Stashes(change)), cx);
    }

    /// Shows the Source Control tab, or hides it when it shows.
    pub(super) fn toggle_source_control(&mut self, cx: &mut Context<Self>) {
        let tab = PanelTab::Tool(ToolTab::SourceControl);
        if self.panel().tabs.is_active(&tab) {
            self.close_panel_tab(&tab, cx);
        } else {
            self.open_source_control(cx);
        }
    }

    /// Shows the Source Control tab and reads the stashes again.
    pub(super) fn open_source_control(&mut self, cx: &mut Context<Self>) {
        self.place_source_control(self.panel().slot, cx);
        self.change_stashes(StashChange::Opened, cx);
    }

    fn place_source_control(&mut self, slot: Slot, cx: &App) {
        self.open_tab(slot, PanelTab::Tool(ToolTab::SourceControl), cx);
    }

    /// The stash whose changes the Changes tab of the panel on screen shows, by its
    /// commit.
    fn shown_stash(&self, cx: &App) -> Option<String> {
        let panel = self.changes_panel()?.read(cx);
        panel.shown_stash().map(str::to_owned)
    }

    /// Goes back from a stash's changes to the thread's.
    fn leave_stash(&self, cx: &mut Context<Self>) {
        if let Some(panel) = self.changes_panel() {
            panel.update(cx, |panel, cx| panel.leave_stash(cx));
        }
    }

    /// Follows the thread's folder: a stash of another folder no longer shows, and the
    /// state hears whether the stashes are looked at, by which it reads them.
    pub(super) fn sync_stashes(&mut self, cx: &mut Context<Self>) {
        // A thread that shows a stash keeps it until its folder changes.
        let folder = &self.panel().stash_folder;
        if folder.is_some() && *folder != self.thread_folder() {
            self.panel_mut().stash_folder = None;
            self.leave_stash(cx);
        }
        let tab = PanelTab::Tool(ToolTab::SourceControl);
        let show = StashChange::Show {
            tab: self.panel().tabs.contains(&tab),
            changes: self.shown_stash(cx).is_some(),
        };
        self.take_quietly(Input::Git(GitChange::Stashes(show)), cx);
    }

    /// Does what the state asks this computer's `git`.
    pub(super) fn ask_git_cli(&self, request: StashRequest, cx: &mut Context<Self>) {
        let git = self.git_cli(cx);
        let input = |change| Input::Git(GitChange::Stashes(change));
        let missing = git_stash::blocked_text(Blocked::NoGit, cx);
        let job = match request {
            StashRequest::List { folder, ticket } => {
                let list = cx.background_spawn(async move {
                    let git = git.as_ref();
                    git.map(|git| git_cli::list(git, &folder)).transpose()
                });
                ticket.read(list, move |answer| input(StashChange::Listed(answer)))
            }
            StashRequest::Run { folder, op, ticket } => {
                let run = cx.background_spawn(async move {
                    let git = git.ok_or(missing)?;
                    Ok(git_cli::perform(&git, &folder, &op))
                });
                ticket.write(run, move |answer| input(StashChange::Ran(answer)))
            }
            StashRequest::ReadChanges {
                folder,
                oid,
                ticket,
            } => {
                let read = cx.background_spawn(async move {
                    let git = git.ok_or(missing)?;
                    git_cli::show(&git, &folder, &oid)
                });
                ticket.read(read, move |answer| input(StashChange::ChangesRead(answer)))
            }
        };
        self.run_job(job, cx);
    }

    /// The stash whose changes show may be gone, as when another app dropped it.
    pub(super) fn leave_gone_stash(&mut self, cx: &mut Context<Self>) {
        if let Some(shown) = self.shown_stash(cx)
            && let Some(Ok(list)) = self.state.stashes().list()
            && !stash::still_listed(list, &shown)
        {
            self.leave_stash(cx);
        }
    }

    /// Hands the changes of a stash to the panels that show it, on screen or not.
    pub(super) fn stash_changes_read(
        &mut self,
        oid: &str,
        changes: &Result<String, String>,
        cx: &mut Context<Self>,
    ) {
        let views = self.all_views();
        for (panel, _) in views.filter_map(|views| views.changes.as_ref()) {
            panel.update(cx, |panel, cx| {
                panel.receive_stash(oid, changes.clone(), cx)
            });
        }
    }

    /// Says how a command ended in the panel of the thread it ran in.
    pub(super) fn stash_ended(&mut self, ended: StashEnded, cx: &mut Context<Self>) {
        let StashEnded { thread, op, result } = ended;
        self.on_panel_of(Owner::Thread(thread), cx, |this, slot, cx| {
            let views = this.stage.panels.views(slot);
            if let Some((panel, _)) = views.and_then(|views| views.changes.as_ref()) {
                panel.update(cx, |panel, cx| {
                    let followup = stash::followup(&op, &result, panel.shown_stash());
                    if followup.leave_shown {
                        panel.leave_stash(cx);
                    }
                    if followup.refresh_status {
                        panel.reload(cx);
                    }
                });
            }
            // The line saying how it went shows in the Source Control tab, even
            // when the command ran from the Changes tab.
            this.place_source_control(slot, cx);
        });
    }

    /// Shows the changes of `picked` in the Changes tab.
    fn show_stash(&mut self, picked: &Stash, cx: &mut Context<Self>) {
        let (Some(at), true) = (self.state.stash_place(), self.git_cli(cx).is_some()) else {
            return;
        };
        self.open_changes(None, cx);
        let Some(panel) = self.changes_panel().cloned() else {
            return;
        };
        self.panel_mut().stash_folder = self.thread_folder();
        // They stay with the tab, wherever the window goes meanwhile.
        let wanted = picked.clone();
        let actions: StashActions = self.sending(
            move |action| (at.clone(), action, wanted.clone()),
            |this, (at, action, picked), window, cx| {
                this.stash_action(at, action, &picked, window, cx);
            },
            cx,
        );
        panel.update(cx, |panel, cx| {
            panel.show_stash(picked.clone(), actions, cx)
        });
        let oid = picked.oid.clone();
        self.change_stashes(StashChange::ChangesShow { oid }, cx);
    }

    /// Asks for a message and whether to take the untracked files, then
    /// stashes the working changes and shows the Source Control tab.
    pub(super) fn ask_stash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.stash_push_blocked(cx).is_some() {
            return;
        }
        let Some(at) = self.state.stash_place() else {
            return;
        };
        git_stash::ask(Self::run_confirmed(at, true, cx), window, cx);
    }

    /// Runs what a dialog asked about where that was opened, wherever the window is by
    /// then. With `opens` the Source Control tab shows how it goes, if its thread is
    /// still on screen.
    fn run_confirmed(at: StashPlace, opens: bool, cx: &Context<Self>) -> git_stash::Run {
        #[expect(
            clippy::disallowed_methods,
            reason = "the dialog uses it once this update is over"
        )]
        let workspace = cx.weak_entity();
        Rc::new(move |op, cx| {
            // The workspace outlives its dialogs.
            let _ = workspace.update(cx, |this, cx| {
                if opens && this.state.stash_place().as_ref() == Some(&at) {
                    this.open_source_control(cx);
                }
                this.run_stash(at.clone(), op, cx);
            });
        })
    }

    fn run_stash(&mut self, at: StashPlace, op: Op, cx: &mut Context<Self>) {
        if self.git_cli(cx).is_some() {
            self.change_stashes(StashChange::Run { at, op }, cx);
        }
    }

    /// Does `action` to `picked`, for which it asks before dropping it, as that cannot be
    /// undone.
    fn stash_action(
        &mut self,
        at: StashPlace,
        action: Action,
        picked: &Stash,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            Action::Drop => {
                git_stash::confirm_drop(picked, Self::run_confirmed(at, false, cx), window, cx);
            }
            Action::Apply | Action::Pop => {
                self.run_stash(at, Op::Entry(action, picked.oid.clone()), cx);
            }
        }
    }

    /// What the Source Control tab shows: its stashes, with the controls
    /// to stash the working changes and to act on each.
    pub(super) fn render_source_control(&self, cx: &Context<Self>) -> AnyElement {
        let shown = self.state.stashes();
        let tab = stash_list::Tab {
            context: self.stash_context(cx),
            folder: shown.folder(),
            list: shown.list(),
            reading: self.state.reads_stashes(),
            running: shown.running(),
            report: shown.report(),
            shown: self.shown_stash(cx),
        };
        let asks = stash_list::Asks::new(
            self.on_click(
                |this, StashChanges, window, cx| this.ask_stash(window, cx),
                cx,
            ),
            self.on_click(
                |this, Refresh, _, cx| this.change_stashes(StashChange::Refreshed, cx),
                cx,
            ),
            self.on_click(
                |this, ShowChanges(picked), _, cx| this.show_stash(&picked, cx),
                cx,
            ),
            self.on_click(
                |this, Act { action, stash }, window, cx| {
                    if let Some(at) = this.state.stash_place() {
                        this.stash_action(at, action, &stash, window, cx);
                    }
                },
                cx,
            ),
            self.on_click(
                |_, ChooseGit, _, cx| tern_git_view::cli_setting::choose(cx),
                cx,
            ),
        );
        stash_list::render(&tab, &asks, cx)
    }
}
