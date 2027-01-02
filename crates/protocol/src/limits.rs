//! The numbers the user can set: what each may be, and what it is until they set
//! another. All but [`HIDDEN_TAB_MINUTES`] are a server's settings, and the
//! server and the settings page go by the same ones.

use std::ops::RangeInclusive;

/// A whole number the user can set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limit {
    pub range: RangeInclusive<u32>,
    pub default: u32,
}

impl Limit {
    /// What `written`, the number in an edited settings file, counts as.
    ///
    /// More than the most there is counts as the most, and part of one as a
    /// whole: with the default in their place, threads that were to stay for
    /// a year would settle at once, and close their terminals. What is under
    /// the range or no number counts as the default.
    pub fn nearest(&self, written: Option<f64>) -> u32 {
        let (least, most) = self.range.clone().into_inner();
        let number = written.filter(|number| *number >= f64::from(least));
        number.map_or(self.default, |number| {
            number.ceil().min(f64::from(most)) as u32
        })
    }
}

/// After how many days without activity a thread settles by itself
/// (`sidebarAutoSettleAfterDays`), which can be turned off. The range is
/// upstream's.
pub const SETTLE_AFTER_DAYS: Limit = Limit {
    range: 1..=90,
    default: 7,
};

/// How often the providers are checked, in minutes. The setting has it in
/// milliseconds (`providerHealthRefreshInterval`).
pub const PROVIDER_CHECK_MINUTES: Limit = Limit {
    range: 1..=60,
    default: 5,
};

/// How many minutes after its turn ended an agent is stopped
/// (`idleAgentReleaseMinutes`), which can be turned off. The
/// server keeps one that cannot resume its conversation for longer.
pub const IDLE_AGENT_MINUTES: Limit = Limit {
    range: 1..=240,
    default: 2,
};

/// For how many minutes Claude may only retry, or send nothing, before its
/// turn is stopped (`claudeRetryLimitMinutes`). A long conversation can take
/// more than a minute to its first answer, so the least is well over that.
pub const CLAUDE_RETRY_MINUTES: Limit = Limit {
    range: 5..=180,
    default: 10,
};

/// For how many minutes Antigravity may make no progress before its turn is
/// stopped (`antigravitySilenceLimitMinutes`).
pub const ANTIGRAVITY_SILENCE_MINUTES: Limit = Limit {
    range: 5..=180,
    default: 15,
};

/// After how many minutes without an answer a conversation says so of an agent
/// over ACP (`agentSilenceNoticeMinutes`). Its turn goes on.
pub const SILENCE_NOTICE_MINUTES: Limit = Limit {
    range: 1..=60,
    default: 2,
};

/// How many times in a row comments alone may wake the agent that watches a
/// pull request, before the watch ends (`pullRequestWatchCommentLimit`). It
/// cannot be turned off, or two bots could wake each other forever.
pub const WATCH_COMMENT_WAKES: Limit = Limit {
    range: 1..=100,
    default: 10,
};

/// How many lines above its screen a terminal keeps
/// (`terminalScrollbackLines`), on the server and in the window alike. Each
/// takes up to 3 KB in the window, so 50,000 of 120 columns take 144 MB.
pub const TERMINAL_LINES: Limit = Limit {
    range: 1_000..=50_000,
    default: 10_000,
};

/// After how many minutes the window unloads a browser tab that does not show
/// (`unloadHiddenTabsAfterMinutes` in its own settings), which can be turned
/// off.
pub const HIDDEN_TAB_MINUTES: Limit = Limit {
    range: 1..=240,
    default: 1,
};

pub const MINUTE_MILLIS: u32 = 60_000;

/// What `automaticGitFetchInterval` is while the server fetches from remotes,
/// and nobody has set it: upstream's. 0 turns it off.
pub const GIT_FETCH_MILLIS: u32 = 30_000;
