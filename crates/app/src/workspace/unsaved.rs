//! Asking before edits not saved go out of sight, with auto save off:
//! closing the last tab of a file, switching servers and quitting ask
//! whether to save the edits, discard them or stay. T3 Code saves every
//! edit on its own and has no such question (`docs/ui.md`).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use tern_conversation::file_save::SaveTarget;
use tern_core::panel::PanelTab;

use super::*;

/// What goes on once the user answered to save or discard.
type Then = Box<dyn FnOnce(&mut Workspace, &mut Context<Workspace>)>;

/// The files a question is about and what goes on after it, taken by the
/// first answer.
type Asked = Rc<RefCell<Option<(Vec<SaveTarget>, Then)>>>;

/// What the user chose for edits not saved. Cancel leaves everything as
/// it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Answer {
    Save,
    Discard,
}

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
        let t = conversation_text(cx);
        let title = match targets.as_slice() {
            [one] => (t.unsaved_one_title)(file_name(one)),
            many => (t.unsaved_many_title)(many.len()),
        };
        let asked: Asked = Rc::new(RefCell::new(Some((targets, Box::new(then)))));
        let workspace = cx.weak_entity();
        let handle = self.window;
        // The window can be borrowed while it handles the click or key that
        // asked.
        cx.defer(move |cx| {
            let _ = handle.update(cx, move |_, window, cx| {
                unsaved_dialog(title, asked, workspace, window, cx)
            });
        });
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

    /// Saves or discards the edits of `targets`, as the user answered.
    pub(super) fn answer_unsaved(
        &mut self,
        targets: &[SaveTarget],
        answer: Answer,
        cx: &mut Context<Self>,
    ) {
        for target in targets {
            match answer {
                Answer::Save => self.save_file(target, cx),
                Answer::Discard => self.discard_file(target, cx),
            }
        }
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

/// The name of the file a question is about.
fn file_name(target: &SaveTarget) -> &str {
    target
        .relative_path
        .rsplit('/')
        .next()
        .unwrap_or(&target.relative_path)
}

/// The question about edits not saved: Save, Don't Save or Cancel, as
/// desktop editors ask it. Enter saves.
fn unsaved_dialog(
    title: String,
    asked: Asked,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_dialog(cx, move |dialog, _, cx| {
        let t = conversation_text(cx);
        let answer = |answer: Answer| {
            let (asked, workspace) = (asked.clone(), workspace.clone());
            move |window: &mut Window, cx: &mut App| {
                window.close_dialog(cx);
                answered(&workspace, &asked, answer, cx);
            }
        };
        let (save, enter, discard) = (
            answer(Answer::Save),
            answer(Answer::Save),
            answer(Answer::Discard),
        );
        tern_ui::surfaces::dialog(dialog, cx)
            .title(title.clone())
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t.unsaved_body),
            )
            .on_ok(move |_, window, cx| {
                enter(window, cx);
                false
            })
            .footer(
                DialogFooter::new()
                    .child(
                        Button::new("unsaved-discard")
                            .outline()
                            .label(t.dont_save)
                            .on_click(move |_, window, cx| discard(window, cx)),
                    )
                    .child(tern_ui::surfaces::dialog_cancel(t.cancel))
                    .child(
                        Button::new("unsaved-save")
                            .primary()
                            .label(t.save)
                            .on_click(move |_, window, cx| save(window, cx)),
                    ),
            )
    });
}

/// The user answered the question `asked`: the edits are saved or
/// discarded, then what waited goes on, once.
fn answered(workspace: &WeakEntity<Workspace>, asked: &Asked, answer: Answer, cx: &mut App) {
    let Some((targets, then)) = asked.borrow_mut().take() else {
        return;
    };
    let _ = workspace.update(cx, |this, cx| {
        this.answer_unsaved(&targets, answer, cx);
        match answer {
            Answer::Save => this.when_saved(targets, then, cx),
            Answer::Discard => then(this, cx),
        }
    });
}

#[cfg(test)]
mod tests;
