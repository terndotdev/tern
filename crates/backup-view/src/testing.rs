//! A made-up computer for the section, whose server answers at once
//! (`tern_backup::testing`). Nothing is read, written or restarted.

use std::cell::{Cell, RefCell};

use gpui_kit::App;
use serde_json::Value;
use tern_backup::testing;
use tern_core::RpcError;
use tern_protocol::backup::*;
use tokio::sync::oneshot;

use crate::{Answer, Host};

/// The computer, and what the section asked of it.
#[derive(Default)]
pub struct Computer {
    pub disconnected: Cell<bool>,
    /// Refuses the next export, import or file with this.
    pub refuses: RefCell<Option<BackupErrorReason>>,
    pub exports: RefCell<Vec<BackupExportInput>>,
    pub opened: RefCell<Vec<String>>,
    pub imports: RefCell<Vec<BackupImportInput>>,
    /// Keeps the next import waiting, in `preparing`, until that is dropped.
    pub slow: Cell<bool>,
    pub preparing: RefCell<Option<oneshot::Sender<Result<BackupStaged, RpcError>>>>,
    pub discarded: Cell<u32>,
    pub restarts: Cell<u32>,
}

fn answer<T>(result: Result<T, RpcError>) -> Answer<T> {
    let (reply, answer) = oneshot::channel();
    let _ = reply.send(result);
    answer
}

impl Computer {
    fn give<T>(&self, value: T) -> Option<Answer<T>> {
        if self.disconnected.get() {
            return None;
        }
        let refused = self.refuses.take().map(|reason| BackupError {
            tag: BACKUP_ERROR.into(),
            reason,
            message: "No space left on device (os error 28)".into(),
            paths: vec!["/Users/bo/Developer".into()],
        });
        Some(answer(match refused {
            Some(error) => Err(RpcError::Failed(
                serde_json::to_value(error).unwrap_or_default(),
            )),
            None => Ok(value),
        }))
    }
}

impl Host for Computer {
    fn connected(&self, _: &App) -> bool {
        !self.disconnected.get()
    }

    fn folders(&self) -> Option<BackupFolders> {
        let folder = "/Users/bo/Library/Application Support/tern".to_owned();
        Some(BackupFolders {
            config: folder.clone(),
            data: folder,
        })
    }

    fn survey(&self, _: BackupFolders, _: &App) -> Option<Answer<BackupSurvey>> {
        Some(answer(Ok(testing::survey())))
    }

    fn export(&self, input: BackupExportInput, _: &App) -> Option<Answer<BackupExported>> {
        let exported = testing::exported(input.path.clone());
        self.exports.borrow_mut().push(input);
        self.give(exported)
    }

    fn inspect(&self, input: BackupInspectInput, _: &App) -> Option<Answer<BackupPreview>> {
        self.opened.borrow_mut().push(input.path);
        self.give(testing::preview())
    }

    fn import(&self, input: BackupImportInput, _: &App) -> Option<Answer<BackupStaged>> {
        let staged = BackupStaged {
            import_id: input.import_id.clone(),
            backup: testing::outcome(None).backup,
        };
        self.imports.borrow_mut().push(input);
        if self.slow.take() {
            let (reply, answer) = oneshot::channel();
            self.preparing.replace(Some(reply));
            return Some(answer);
        }
        self.give(staged)
    }

    fn discard(&self, _: BackupRef, _: &App) -> Option<Answer<Value>> {
        self.discarded.set(self.discarded.get() + 1);
        self.give(Value::Null)
    }

    fn last_import(&self, _: &App) -> Option<Answer<BackupLastImport>> {
        Some(answer(Ok(BackupLastImport { outcome: None })))
    }

    fn restart(&self, _: &mut App) {
        self.restarts.set(self.restarts.get() + 1);
    }
}
