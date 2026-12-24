//! Exports and imports on the socket (`tern_protocol::backup`). They read and write whole folders
//! of this computer, so only the tern app that runs this server may ask for one.

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tern_protocol::backup::{
    BackupErrorReason, DISCARD_BACKUP, EXPORT_BACKUP, IMPORT_BACKUP, INSPECT_BACKUP,
    LAST_BACKUP_IMPORT, SURVEY_BACKUP,
};
use tern_server_backup::{Backup, Failure};

use super::{RequestKey, Socket};

/// How a call ends: `None` when what it was given is not what the method takes.
type Answer = Option<Result<Value, Failure>>;

pub(super) async fn call(socket: &Socket, id: &RequestKey, method: &str, input: Option<Value>) {
    let (access, backup) = (socket.own.access.clone(), socket.own.backup.clone());
    let session = socket.caller.auth_session_id.clone();
    let asked = method.to_owned();
    // They read and write many files.
    let answer = tokio::task::spawn_blocking(move || {
        if !access.is_app_session(&session) {
            let message = "Only the tern app that runs this server can do this.";
            return Some(Err(Failure::new(BackupErrorReason::NotAllowed, message)));
        }
        answer(&backup, &asked, input.unwrap_or(Value::Null))
    });
    let outcome = match answer.await {
        Ok(Some(answer)) => answer,
        Ok(None) => {
            let defect = format!("{method} payload does not match its schema");
            return socket.finish_defect(id, &defect).await;
        }
        Err(error) => Err(Failure::new(BackupErrorReason::Disk, error.to_string())),
    };
    let outcome = outcome.map_err(|failure| failure.to_json());
    socket.finish(id, outcome).await;
}

fn answer(backup: &Backup, method: &str, input: Value) -> Answer {
    match method {
        SURVEY_BACKUP => with(input, |input| backup.survey(&input)),
        EXPORT_BACKUP => with(input, |input| backup.export(&input)),
        INSPECT_BACKUP => with(input, |input| backup.inspect(&input)),
        IMPORT_BACKUP => with(input, |input| backup.import(&input)),
        DISCARD_BACKUP => with(input, |input| backup.discard(&input).map(|()| json!({}))),
        LAST_BACKUP_IMPORT => Some(told(backup.last_import())),
        _ => None,
    }
}

fn with<T: DeserializeOwned, U: Serialize>(
    input: Value,
    run: impl FnOnce(T) -> Result<U, Failure>,
) -> Answer {
    let input = serde_json::from_value(input).ok()?;
    Some(run(input).and_then(told))
}

fn told(value: impl Serialize) -> Result<Value, Failure> {
    serde_json::to_value(value)
        .map_err(|error| Failure::new(BackupErrorReason::Disk, error.to_string()))
}
