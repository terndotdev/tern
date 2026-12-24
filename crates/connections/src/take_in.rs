//! Taking in the backup file the user opened before tern restarted
//! (`docs/backup.md`): the import replaces the settings and the lists the app
//! reads as it starts, so tern's server puts it in place first.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use tern_protocol::backup::{BackupLastImport, BackupOutcome, STAGED_IMPORT};

/// How long it may take: the database is opened, and brought up to date when
/// it is an older one's.
const TIMEOUT: Duration = Duration::from_secs(120);

/// Has the server at `binary` take in the import staged in `base_dir`, and
/// gives how that went. `None` when none is staged. After an error the server
/// tries again when it starts, but the app may have read the files by then.
pub fn take_in_import(binary: &Path, base_dir: &Path) -> Option<Result<BackupOutcome, String>> {
    if !base_dir.join(STAGED_IMPORT).exists() {
        return None;
    }
    let mut command = Command::new(binary);
    command.arg("take-in-import").arg(base_dir);
    Some(crate::node::run(command, TIMEOUT).and_then(|output| {
        if !output.status.success() {
            let error = String::from_utf8_lossy(&output.stderr);
            return Err(error.lines().last().unwrap_or_default().to_owned());
        }
        let last: BackupLastImport =
            serde_json::from_slice(&output.stdout).map_err(|error| error.to_string())?;
        last.outcome
            .ok_or_else(|| "the server took nothing in".to_owned())
    }))
}
