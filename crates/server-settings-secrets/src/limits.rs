//! The numbers a user can set (`tern_protocol::limits`) as the settings hold them: reading one from
//! the file, and checking one a client asks for.

use std::time::Duration;

use serde_json::{Value, json};
use tern_protocol::limits::{
    ANTIGRAVITY_SILENCE_MINUTES, CLAUDE_RETRY_MINUTES, IDLE_AGENT_MINUTES, Limit,
    SETTLE_AFTER_DAYS, SILENCE_NOTICE_MINUTES, WATCH_COMMENT_WAKES,
};

/// A setting that is a whole number.
#[derive(Debug)]
pub struct Number {
    pub key: &'static str,
    pub limit: Limit,
    /// Whether `null` turns off what it is for.
    pub can_be_off: bool,
}

pub const SETTLE: Number = Number {
    key: "sidebarAutoSettleAfterDays",
    limit: SETTLE_AFTER_DAYS,
    can_be_off: true,
};
pub const IDLE_AGENTS: Number = Number {
    key: "idleAgentReleaseMinutes",
    limit: IDLE_AGENT_MINUTES,
    can_be_off: true,
};
pub const CLAUDE_RETRY: Number = Number {
    key: "claudeRetryLimitMinutes",
    limit: CLAUDE_RETRY_MINUTES,
    can_be_off: false,
};
pub const ANTIGRAVITY_SILENCE: Number = Number {
    key: "antigravitySilenceLimitMinutes",
    limit: ANTIGRAVITY_SILENCE_MINUTES,
    can_be_off: false,
};
pub const SILENCE_NOTICE: Number = Number {
    key: "agentSilenceNoticeMinutes",
    limit: SILENCE_NOTICE_MINUTES,
    can_be_off: false,
};
pub const WATCH_COMMENTS: Number = Number {
    key: "pullRequestWatchCommentLimit",
    limit: WATCH_COMMENT_WAKES,
    can_be_off: false,
};

/// Each of them. Upstream has the first too. That the others are there tells clients that they can
/// be set here.
pub const ALL: [Number; 6] = [
    SETTLE,
    IDLE_AGENTS,
    CLAUDE_RETRY,
    ANTIGRAVITY_SILENCE,
    SILENCE_NOTICE,
    WATCH_COMMENTS,
];

impl Number {
    /// The number as `settings` have it, `None` while it is off.
    ///
    /// An edited file can hold anything. More than the most there is counts as the most, and part
    /// of one as a whole: with the default in their place, threads that were to stay for a year
    /// would settle at once, and close their terminals. What is under the range or no number
    /// counts as the default.
    pub fn of(&self, settings: &Value) -> Option<u32> {
        let number = settings.get(self.key);
        if self.can_be_off && number.is_some_and(Value::is_null) {
            return None;
        }
        let (least, most) = self.limit.range.clone().into_inner();
        let number = number.and_then(Value::as_f64);
        let number = number.filter(|number| *number >= f64::from(least));
        Some(number.map_or(self.limit.default, |number| {
            number.ceil().min(f64::from(most)) as u32
        }))
    }

    /// [`Self::of`] of one that cannot be off.
    pub fn always(&self, settings: &Value) -> u32 {
        self.of(settings).unwrap_or(self.limit.default)
    }

    /// [`Self::always`] of one that counts minutes.
    pub fn minutes(&self, settings: &Value) -> Duration {
        Duration::from_secs(u64::from(self.always(settings)) * 60)
    }

    /// The number a client asks for as the file keeps it, or why it cannot be that.
    pub fn checked(&self, asked: &Value) -> Result<Value, String> {
        let number = asked.as_u64().and_then(|number| u32::try_from(number).ok());
        let off = self.can_be_off && asked.is_null();
        if off || number.is_some_and(|number| self.limit.range.contains(&number)) {
            return Ok(json!(number));
        }
        let (key, (least, most)) = (self.key, self.limit.range.clone().into_inner());
        let off = if self.can_be_off {
            ", or null to turn it off"
        } else {
            ""
        };
        Err(format!(
            "{key} must be a whole number from {least} to {most}{off}"
        ))
    }
}
