//! Whether an agent may change a thread (`UpdateError`, the answer when it may not), from the
//! shell of the calling thread and the target `tern-server-threads`' `threads::metadata` reads
//! in the change's own transaction: what the calling thread may still do (`caller`) and whether
//! the target is one it may change (`may_change`). Its title, pull request and issue tools check
//! both again before they apply a command or replay its receipt.

use serde_json::Value;
use tern_server_projection_model::thread::{Thread, Unreadable};

use crate::turns::intake::Limit;

/// Why an agent's write is refused: the code its tool answers with, and the message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateError {
    pub code: &'static str,
    pub message: String,
}

impl UpdateError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// The code of a refusal for the mode `Limit::exceeded` names.
pub fn mode_code(mode: &str) -> &'static str {
    if mode == "interaction" {
        "interaction_mode_escalation_denied"
    } else {
        "runtime_mode_escalation_denied"
    }
}

/// What the calling thread may do now.
#[derive(Debug, Clone, PartialEq)]
pub struct Caller {
    /// Its current modes, which the thread it changes may not exceed.
    pub limit: Limit,
    /// The linked environment's session it is held to, unless it has full access.
    pub link_session: Option<String>,
}

/// The calling thread from its `shell`, when `owns` says its provider still owns it.
pub fn caller(
    shell: Option<&Value>,
    owns: impl FnOnce(&Value) -> bool,
) -> Result<Caller, UpdateError> {
    let Some(shell) = shell else {
        return Err(UpdateError::new(
            "thread_not_found",
            "The calling thread was not found.",
        ));
    };
    if !owns(shell) {
        return Err(UpdateError::new(
            "parent_not_active",
            "The calling provider no longer owns an active thread run.",
        ));
    }
    let origin = &shell["linkOrigin"];
    let link_session = if origin["access"] == "full-access" {
        None
    } else {
        origin["sessionId"].as_str().map(str::to_owned)
    };
    Ok(Caller {
        limit: Limit {
            runtime_mode: shell["runtimeMode"].as_str().unwrap_or_default().to_owned(),
            interaction_mode: shell["interactionMode"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        },
        link_session,
    })
}

/// Whether the thread `thread_id`, as stored, may be changed within `limit`, the modes the
/// request was made with, and by `caller`, the calling thread as it is now, if there is one.
pub fn may_change(
    thread_id: &str,
    target: Option<Result<Thread, Unreadable>>,
    limit: &Limit,
    caller: Option<&Caller>,
) -> Result<(), UpdateError> {
    let missing = || {
        UpdateError::new(
            "thread_not_found",
            format!("Thread {thread_id} was not found."),
        )
    };
    let target = target.ok_or_else(missing)?.map_err(|_| {
        UpdateError::new(
            "orchestration_error",
            format!("Unable to read thread {thread_id}."),
        )
    })?;
    if target.deleted() {
        return Err(missing());
    }
    if let Some(session) = caller.and_then(|caller| caller.link_session.as_deref())
        && target
            .get("linkOrigin")
            .and_then(|origin| origin["sessionId"].as_str())
            != Some(session)
    {
        return Err(UpdateError::new(
            "capability_denied",
            "This agent can only change threads started by the same linked environment.",
        ));
    }
    let runtime = target.text("runtimeMode").unwrap_or_default();
    let interaction = target.text("interactionMode").unwrap_or_default();
    for limit in [Some(limit), caller.map(|caller| &caller.limit)]
        .into_iter()
        .flatten()
    {
        if let Some(mode) = limit.exceeded(runtime, interaction) {
            return Err(UpdateError::new(
                mode_code(mode),
                format!(
                    "Thread {thread_id} now runs in {runtime}/{interaction} mode, above what this caller may change."
                ),
            ));
        }
    }
    Ok(())
}
