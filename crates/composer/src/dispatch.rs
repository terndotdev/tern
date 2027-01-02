//! Whether a message sent while a run goes steers it or waits for it.
//!
//! Ported from `resolveComposerDispatchMode` and
//! `alternateComposerDispatchAction` in
//! `upstream/packages/client-runtime/src/state/composerDispatch.ts`.

pub use tern_conversation_interface::UnderWay;

/// What a message sent during a run does by default, the setting upstream
/// calls `followUpBehavior`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FollowUp {
    /// Waits for the run and goes after it.
    Queue,
    /// Joins the run and changes what it does.
    #[default]
    Steer,
}

impl FollowUp {
    pub const ALL: [FollowUp; 2] = [FollowUp::Queue, FollowUp::Steer];

    /// The value upstream's settings store.
    pub fn key(self) -> &'static str {
        match self {
            FollowUp::Queue => "queue",
            FollowUp::Steer => "steer",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|choice| choice.key() == key)
    }

    /// What the alternate send does: the other one.
    pub fn alternate(self) -> Self {
        match self {
            FollowUp::Queue => FollowUp::Steer,
            FollowUp::Steer => FollowUp::Queue,
        }
    }
}

/// How one message is sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchMode {
    /// No run goes: the message starts one, and the server decides should
    /// one start meanwhile.
    Auto,
    Queue,
    Steer,
}

/// How a message is sent: `Auto` while no run goes, a queue while the run
/// cannot take a steer, and otherwise `default`, or the other one when the
/// user sends the alternate way (the modifier held on the send button, or
/// the alternate send shortcut).
pub fn resolve(under_way: Option<UnderWay>, alternate: bool, default: FollowUp) -> DispatchMode {
    let Some(run) = under_way else {
        return DispatchMode::Auto;
    };
    if !run.can_steer {
        return DispatchMode::Queue;
    }
    let follow_up = if alternate {
        default.alternate()
    } else {
        default
    };
    match follow_up {
        FollowUp::Queue => DispatchMode::Queue,
        FollowUp::Steer => DispatchMode::Steer,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A run that a message can steer.
    const STEERED: Option<UnderWay> = Some(UnderWay { can_steer: true });

    #[test]
    fn with_no_run_a_message_starts_one() {
        for default in FollowUp::ALL {
            for alternate in [false, true] {
                assert_eq!(resolve(None, alternate, default), DispatchMode::Auto);
            }
        }
    }

    #[test]
    fn during_a_run_the_setting_decides_and_the_alternate_send_flips_it() {
        assert_eq!(
            resolve(STEERED, false, FollowUp::Steer),
            DispatchMode::Steer
        );
        assert_eq!(resolve(STEERED, true, FollowUp::Steer), DispatchMode::Queue);
        assert_eq!(
            resolve(STEERED, false, FollowUp::Queue),
            DispatchMode::Queue
        );
        assert_eq!(resolve(STEERED, true, FollowUp::Queue), DispatchMode::Steer);
    }

    #[test]
    fn a_run_that_cannot_take_a_steer_queues_either_way() {
        let run = Some(UnderWay { can_steer: false });
        for default in FollowUp::ALL {
            for alternate in [false, true] {
                assert_eq!(resolve(run, alternate, default), DispatchMode::Queue);
            }
        }
    }
}
