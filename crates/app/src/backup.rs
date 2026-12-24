//! Moving tern to another computer (`docs/backup.md`): the settings section
//! `tern-backup-view` draws, over this computer's server, and taking in the
//! opened backup file as tern starts again.

use std::rc::Rc;

use gpui_kit::{App, AppContext as _, Entity, Global, Window};
use serde_json::{Value, json};
use tern_backup_view::{Answer, BackupView, Host};
use tern_connections::{front, take_in};
use tern_core::dirs;
use tern_protocol::backup::*;

use crate::workspace::{self, local_backend};

/// How the import went that this start took in, or why it is not finished.
pub type Taken = Result<BackupOutcome, String>;

/// Takes in the import the user made ready before the restart. It replaces
/// the settings, the servers and the accounts, so it goes before tern reads
/// any of them. `None` when there is none.
pub fn take_in_import() -> Option<Taken> {
    let binary = front::binary_beside(&std::env::current_exe().ok()?)?;
    take_in::take_in_import(&binary, &front::own_dir()?)
}

/// Says how that went, in the window tern opened.
pub fn show_taken_in(taken: Taken, window: &mut Window, cx: &mut App) {
    // The window draws its dialogs once it has drawn itself.
    window.defer(cx, move |window, cx| {
        tern_backup_view::show_taken_in(taken, window, cx);
    });
}

/// The section, one for as long as tern runs: an export goes on when the
/// settings close.
struct Section(Entity<BackupView>);

impl Global for Section {}

pub fn view(cx: &mut App) -> Entity<BackupView> {
    if let Some(Section(view)) = cx.try_global::<Section>() {
        return view.clone();
    }
    let view = cx.new(|_| BackupView::new(Rc::new(ThisComputer)));
    cx.set_global(Section(view.clone()));
    view
}

/// The section's way to the server tern runs on this computer.
struct ThisComputer;

impl Host for ThisComputer {
    fn connected(&self, cx: &App) -> bool {
        local_backend(cx).is_some()
    }

    fn folders(&self) -> Option<BackupFolders> {
        Some(BackupFolders {
            config: dirs::config()?.display().to_string(),
            data: dirs::data()?.display().to_string(),
        })
    }

    fn survey(&self, input: BackupFolders, cx: &App) -> Option<Answer<BackupSurvey>> {
        Some(local_backend(cx)?.call(SURVEY_BACKUP, input))
    }

    fn export(&self, input: BackupExportInput, cx: &App) -> Option<Answer<BackupExported>> {
        Some(local_backend(cx)?.call(EXPORT_BACKUP, input))
    }

    fn inspect(&self, input: BackupInspectInput, cx: &App) -> Option<Answer<BackupPreview>> {
        Some(local_backend(cx)?.call(INSPECT_BACKUP, input))
    }

    fn import(&self, input: BackupImportInput, cx: &App) -> Option<Answer<BackupStaged>> {
        Some(local_backend(cx)?.call(IMPORT_BACKUP, input))
    }

    fn discard(&self, input: BackupRef, cx: &App) -> Option<Answer<Value>> {
        Some(local_backend(cx)?.call(DISCARD_BACKUP, input))
    }

    fn last_import(&self, cx: &App) -> Option<Answer<BackupLastImport>> {
        Some(local_backend(cx)?.call(LAST_BACKUP_IMPORT, json!({})))
    }

    fn restart(&self, cx: &mut App) {
        workspace::restart_when_saved(cx);
    }
}
