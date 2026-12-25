//! What tern's workflows decide without I/O (`pure`): the execution [`plan`] a run follows, the
//! shape an agent step [`returns`] its result in, which issues and pull requests on [`github`]
//! start one, what a [`pull_request`] of its own is published as and waited for, and the names the
//! records of runs, steps and worktrees are kept under.
//! `tern-server-scheduled` builds the plans, carries them out and re-exports these where it uses
//! them.

pub mod github;
pub mod plan;
pub mod pull_request;
pub mod returns;
pub mod unseen;

/// A closed set of names as the tables spell them, with the conversions both ways.
macro_rules! names {
    ($(#[$meta:meta])* $name:ident { $($(#[$doc:meta])* $variant:ident => $text:literal,)+ }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name {
            $($(#[$doc])* $variant,)+
        }

        impl $name {
            pub fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $text,)+
                }
            }

            pub fn parse(text: &str) -> Option<Self> {
                match text {
                    $($text => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }
    };
}

names! {
    /// Where a run is in its life (`WorkflowRunStatus`).
    RunStatus {
        Running => "running",
        /// Waiting on something outside the run: an agent, a person or a timer.
        Waiting => "waiting",
        /// Stopped by a failure until it is resumed.
        Paused => "paused",
        Completed => "completed",
        /// Ended by the workflow before its last step.
        Stopped => "stopped",
        /// Ended by the workflow as not its to do.
        Skipped => "skipped",
        Cancelled => "cancelled",
    }
}

impl RunStatus {
    /// Whether the run has ended, after which nothing of it changes.
    pub fn has_ended(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Stopped | Self::Skipped | Self::Cancelled
        )
    }
}

names! {
    /// How a run ended (`runEnded`'s statuses).
    Outcome {
        Completed => "completed",
        Stopped => "stopped",
        Skipped => "skipped",
        Cancelled => "cancelled",
    }
}

names! {
    /// What a step does (`WorkflowStep.kind`).
    StepKind {
        /// Work the server does itself.
        Step => "step",
        /// Waiting for something outside the server, such as a pull request's checks.
        Wait => "wait",
        /// An agent's turn in a thread.
        Agent => "agent",
        /// A question to a person.
        Ask => "ask",
        Sleep => "sleep",
        /// Waiting for a place in a pool.
        Queue => "queue",
    }
}

names! {
    /// Where a step is (`WorkflowStep.status`).
    StepStatus {
        /// It waits for a place in a pool, and has not started.
        Queued => "queued",
        Running => "running",
        Completed => "completed",
        Failed => "failed",
        /// It acted outside the server, which lost sight of it before learning how it ended, so
        /// a person checks what it did before it is run again.
        Interrupted => "interrupted",
    }
}

names! {
    /// What became of a worktree a run made.
    WorktreeState {
        /// It is being made, or was when the server stopped or Git failed.
        Making => "making",
        /// It is whole, and stays until a person removes it.
        Kept => "kept",
        /// Only part of it was made. It stays as it is, and the run made another instead.
        Unfinished => "unfinished",
        /// A person removed it, and its branch stays, which Git does not see merged.
        BranchKept => "branch-kept",
        /// A person removed it with its branch.
        Removed => "removed",
    }
}
