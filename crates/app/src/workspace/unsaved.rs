//! Asking before edits not saved go out of sight, with auto save off:
//! closing the last tab of a file, switching servers and quitting ask
//! whether to save the edits, discard them or stay. T3 Code saves every
//! edit on its own and has no such question (`docs/ui.md`). The question is
//! `tern_conversation_view::unsaved`'s; which files it is about and what goes
//! on after it are here.

use std::time::{Duration, Instant};

use tern_conversation::file_save::SaveTarget;
use tern_conversation_view::unsaved::{self, Answer};
use tern_core::panel::PanelTab;

use super::*;

/// What goes on once the user answered to save or discard.
type Then = Box<dyn FnOnce(&mut Workspace, &mut Context<Workspace>)>;

impl Workspace {
    /// Every file with edits not saved, with auto save off: what quitting
    /// would lose.
    pub(super) fn unsaved_files(&self, cx: &App) -> Vec<SaveTarget> {
        if prefs::auto_save(cx) {
            return Vec::new();
        }
        let mut unsaved: Vec<SaveTarget> = self
            .file_saves
            .keys()
            .filter(|target| self.file_pending(Some(target)))
            .cloned()
            .collect();
        unsaved.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        unsaved
    }

    /// The files with edits not saved that a panel shows, with auto save
    /// off: what leaving the server would close.
    pub(super) fn unsaved_shown(&self, cx: &App) -> Vec<SaveTarget> {
        let shown: Vec<&SaveTarget> = self
            .all_panels()
            .flat_map(own_panel::ThreadPanel::open_files)
            .filter_map(FilePanel::save_target)
            .collect();
        let mut unsaved = self.unsaved_files(cx);
        unsaved.retain(|target| shown.contains(&target));
        unsaved
    }

    /// The file `tab` shows, when it has edits not saved with auto save off
    /// and no other tab, here or in a thread put away, still shows it.
    pub(super) fn unsaved_in_tab(&self, tab: &PanelTab, cx: &App) -> Option<SaveTarget> {
        if prefs::auto_save(cx) {
            return None;
        }
        let file = match tab {
            PanelTab::File(path) => self.panel.files.get(path),
            PanelTab::Files(id) => self.files_tab(*id)?.preview.as_ref(),
            _ => None,
        }?;
        let target = file.save_target()?;
        if !self.file_pending(Some(target)) {
            return None;
        }
        let tabs = self
            .all_panels()
            .flat_map(own_panel::ThreadPanel::open_files)
            .filter(|open| open.save_target() == Some(target))
            .count();
        (tabs == 1).then(|| target.clone())
    }

    /// Runs `then` now when `targets` is empty. Otherwise asks whether to
    /// save or discard their edits, and runs it after either. Cancel, or
    /// closing the question, does nothing.
    pub(super) fn ask_unsaved(
        &mut self,
        targets: Vec<SaveTarget>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if targets.is_empty() {
            then(self, cx);
            return;
        }
        let workspace = cx.weak_entity();
        let handle = self.window;
        // The window can be borrowed while it handles the click or key that
        // asked.
        cx.defer(move |cx| {
            let _ = handle.update(cx, move |_, window, cx| {
                unsaved::ask(targets, window, cx, move |targets, answer, cx| {
                    let _ = workspace.update(cx, |this, cx| {
                        this.answered(targets, answer, Box::new(then), cx)
                    });
                })
            });
        });
    }

    /// The user answered about `targets`: their edits are saved or
    /// discarded, then what waited goes on.
    fn answered(
        &mut self,
        targets: Vec<SaveTarget>,
        answer: Answer,
        then: Then,
        cx: &mut Context<Self>,
    ) {
        for target in &targets {
            match answer {
                Answer::Save => self.save_file(target, cx),
                Answer::Discard => self.discard_file(target, cx),
            }
        }
        match answer {
            Answer::Save => self.when_saved(targets, then, cx),
            Answer::Discard => then(self, cx),
        }
    }

    /// Goes on with `then` once the saves of `targets` the user asked for
    /// are written, since what follows can close the connection they go
    /// through. One that fails, finds its file changed on disk, or gets no
    /// answer in time is asked about again instead, where Don't Save still
    /// lets it go.
    fn when_saved(&mut self, targets: Vec<SaveTarget>, then: Then, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let deadline = Instant::now() + file_saves::QUIT_WAIT;
            loop {
                let settled = this.read_with(cx, |this, _| {
                    targets.iter().all(|target| this.file_settled(target))
                });
                if settled.unwrap_or(true) || Instant::now() >= deadline {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
            }
            let _ = this.update(cx, |this, cx| {
                let left: Vec<SaveTarget> = targets
                    .into_iter()
                    .filter(|target| this.file_pending(Some(target)))
                    .collect();
                this.ask_unsaved(left, then, cx);
            });
        })
        .detach();
    }

    /// Makes `key` the active server, then runs `then`, asking first about
    /// the edits not saved of the files the panels show, which close.
    pub(super) fn switch_server(
        &mut self,
        key: ServerKey,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if self.servers.is_active(&key) {
            then(self, cx);
            return;
        }
        let unsaved = self.unsaved_shown(cx);
        self.ask_unsaved(
            unsaved,
            move |this, cx| {
                // The server may have gone while the question was open.
                if !this.servers.contains(&key) {
                    return;
                }
                if !this.servers.is_active(&key) {
                    this.switch_to(&key, cx);
                }
                then(this, cx);
            },
            cx,
        );
    }
}

#[cfg(test)]
mod tests;
