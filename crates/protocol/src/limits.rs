//! The numbers the user can set in a server's settings: what each may be, and
//! what it is until they set another. The server and the settings page go by
//! the same ones.

use std::ops::RangeInclusive;

/// A whole number the user can set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limit {
    pub range: RangeInclusive<u32>,
    pub default: u32,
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

pub const MINUTE_MILLIS: u32 = 60_000;

/// What `automaticGitFetchInterval` is while the server fetches from remotes,
/// and nobody has set it: upstream's. 0 turns it off.
pub const GIT_FETCH_MILLIS: u32 = 30_000;
