//! Branded string ids. On the wire each is a plain non-blank string.

use serde::{Deserialize, Serialize};

macro_rules! string_id {
	($($(#[$meta:meta])* $name:ident),+ $(,)?) => {
		$(
			$(#[$meta])*
			#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
			#[serde(transparent)]
			pub struct $name(pub String);

			impl $name {
				pub fn as_str(&self) -> &str {
					&self.0
				}
			}

			impl std::fmt::Display for $name {
				fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
					f.write_str(&self.0)
				}
			}
		)+
	};
}

string_id!(
    ProjectId,
    ThreadId,
    MessageId,
    RuntimeRequestId,
    RunId,
    RunAttemptId,
    NodeId,
    TurnItemId,
    CommandId,
    ProviderSessionId,
    ProviderThreadId,
    ScheduledTaskId,
    WorkflowRunId,
    WorkflowQuestionId,
    WorkflowTriggerId,
);
