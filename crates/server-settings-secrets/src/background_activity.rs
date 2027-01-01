//! How much the server does by itself while nobody asks (`backgroundActivity`), ported from
//! `shared/backgroundActivitySettings.ts`: a profile, and the values that were set beside it.
//!
//! Older settings have `backgroundActivityProfile` and a key for each interval at the top
//! instead. They hold while `backgroundActivity` is as it comes ([`untouched`]), so which of the
//! two a number is in is decided here alone.

use std::time::Duration;

use serde_json::{Map, Value, json};
use tern_protocol::limits::{GIT_FETCH_MILLIS, MINUTE_MILLIS, PROVIDER_CHECK_MINUTES};

pub const SETTING: &str = "backgroundActivity";
/// How often the providers are checked, in milliseconds. 0 is never.
pub const PROVIDER_CHECKS: &str = "providerHealthRefreshInterval";
/// Whether a Git status fetches from the remote first, in milliseconds as upstream has it. Only
/// 0, which is never, differs from the rest.
pub const GIT_FETCH: &str = "automaticGitFetchInterval";

/// What the server goes by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resolved {
    /// The `performance` profile runs scope work for leases in the background too.
    pub performance: bool,
    /// How often the providers are checked, zero for never.
    pub provider_health_interval: Duration,
    /// Zero for never.
    pub git_fetch_interval: Duration,
    pub pause_when_client_low_power: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Profile {
    Performance,
    Balanced,
    BatterySaver,
}

impl Profile {
    fn parse(value: &Value) -> Option<Self> {
        match value.as_str()? {
            "performance" => Some(Self::Performance),
            "balanced" => Some(Self::Balanced),
            "battery-saver" => Some(Self::BatterySaver),
            _ => None,
        }
    }

    fn preset(self) -> Resolved {
        let (checks, fetch) = match self {
            Self::Performance => (MINUTE_MILLIS, 15_000),
            Self::Balanced => (
                PROVIDER_CHECK_MINUTES.default * MINUTE_MILLIS,
                GIT_FETCH_MILLIS,
            ),
            Self::BatterySaver => (15 * MINUTE_MILLIS, 0),
        };
        Resolved {
            performance: self == Self::Performance,
            provider_health_interval: Duration::from_millis(checks.into()),
            git_fetch_interval: Duration::from_millis(fetch.into()),
            pause_when_client_low_power: self != Self::Performance,
        }
    }
}

/// `resolveServerBackgroundActivitySettings`.
pub fn resolve(settings: &Value) -> Resolved {
    let activity = &settings[SETTING];
    let (profile, intervals) = if untouched(activity) {
        // Each of the older keys has a default of its own, so they win over their profile.
        (&settings["backgroundActivityProfile"], settings)
    } else if activity["profile"] == "custom" {
        (&activity["baseProfile"], &activity["overrides"])
    } else {
        (&activity["profile"], &Value::Null)
    };
    let preset = Profile::parse(profile)
        .unwrap_or(Profile::Balanced)
        .preset();
    Resolved {
        provider_health_interval: interval(&intervals[PROVIDER_CHECKS])
            // More time than can be set is as much as can be, so that an edited file that asked for
            // fewer checks does not get more of them.
            .map(|interval| interval.min(minutes(*PROVIDER_CHECK_MINUTES.range.end())))
            .filter(|interval| interval.is_zero() || can_be_set(interval))
            .unwrap_or(preset.provider_health_interval),
        git_fetch_interval: interval(&intervals[GIT_FETCH]).unwrap_or(preset.git_fetch_interval),
        pause_when_client_low_power: activity["overrides"]["pauseWhenClientLowPower"]
            .as_bool()
            .filter(|_| activity["profile"] == "custom")
            .unwrap_or(preset.pause_when_client_low_power),
        ..preset
    }
}

/// Puts what the server goes by in the keys at the top of `settings`, which is where clients look,
/// so that none has to know of the profiles. It resolves to the same again.
pub fn say(settings: &mut Value) {
    let resolved = resolve(settings);
    for (key, interval) in [
        (PROVIDER_CHECKS, resolved.provider_health_interval),
        (GIT_FETCH, resolved.git_fetch_interval),
    ] {
        settings[key] = json!(u64::try_from(interval.as_millis()).unwrap_or(u64::MAX));
    }
}

/// The settings that have to change for the intervals in `patch` to hold, and what to, or why one
/// cannot be: the keys at the top, or what the user set beside the profile that holds.
pub fn changes(
    settings: &Value,
    patch: &Map<String, Value>,
) -> Result<Vec<(&'static str, Value)>, String> {
    let mut asked = Vec::new();
    if let Some(checks) = patch.get(PROVIDER_CHECKS) {
        let interval = checks.as_u64().map(Duration::from_millis);
        if !interval.as_ref().is_some_and(can_be_set) {
            let (least, most) = PROVIDER_CHECK_MINUTES.range.into_inner();
            return Err(format!(
                "{PROVIDER_CHECKS} must be {least} to {most} minutes, in whole milliseconds"
            ));
        }
        asked.push((PROVIDER_CHECKS, checks.clone()));
    }
    if let Some(fetch) = patch.get(GIT_FETCH) {
        if fetch.as_u64().is_none() {
            return Err(format!(
                "{GIT_FETCH} must be whole milliseconds, or 0 to turn it off"
            ));
        }
        asked.push((GIT_FETCH, fetch.clone()));
    }
    let activity = &settings[SETTING];
    if asked.is_empty() || untouched(activity) {
        return Ok(asked);
    }
    let (profile, overrides) = if activity["profile"] == "custom" {
        (&activity["baseProfile"], activity["overrides"].as_object())
    } else {
        (&activity["profile"], None)
    };
    let mut overrides = overrides.cloned().unwrap_or_default();
    overrides.extend(
        asked
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value)),
    );
    let activity = json!({
        "schemaVersion": 1,
        "profile": "custom",
        "baseProfile": profile.as_str().unwrap_or("balanced"),
        "overrides": overrides,
    });
    Ok(vec![(SETTING, activity)])
}

fn minutes(minutes: u32) -> Duration {
    Duration::from_secs(60 * u64::from(minutes))
}

fn can_be_set(interval: &Duration) -> bool {
    let (least, most) = PROVIDER_CHECK_MINUTES.range.into_inner();
    (minutes(least)..=minutes(most)).contains(interval)
}

/// Whether `activity` is as it comes, so the keys at the top hold.
fn untouched(activity: &Value) -> bool {
    activity["profile"]
        .as_str()
        .is_none_or(|profile| profile == "balanced")
        && activity["baseProfile"].is_null()
        && activity["overrides"]
            .as_object()
            .is_none_or(|overrides| overrides.is_empty())
}

fn interval(value: &Value) -> Option<Duration> {
    let millis = value.as_f64().filter(|millis| *millis >= 0.0)?;
    Some(Duration::from_millis(millis as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How often the providers are checked and whether a status fetches, in seconds.
    fn seconds(settings: Value) -> (u64, u64) {
        let resolved = resolve(&settings);
        (
            resolved.provider_health_interval.as_secs(),
            resolved.git_fetch_interval.as_secs(),
        )
    }

    #[test]
    fn the_intervals_are_the_profiles_until_one_is_set_beside_it() {
        assert_eq!(seconds(json!({})), (300, 30));
        let profile = |name| json!({ "backgroundActivity": { "profile": name, "overrides": {} } });
        assert_eq!(seconds(profile("balanced")), (300, 30));
        assert_eq!(seconds(profile("performance")), (60, 15));
        assert_eq!(seconds(profile("battery-saver")), (900, 0));
        assert_eq!(seconds(profile("turbo")), (300, 30));
        let custom = |overrides| {
            json!({ "backgroundActivity": {
                "profile": "custom", "baseProfile": "performance", "overrides": overrides
            } })
        };
        assert_eq!(seconds(custom(json!({}))), (60, 15));
        let fetch = json!({ "automaticGitFetchInterval": 0 });
        assert_eq!(seconds(custom(fetch)), (60, 0));
        let checks = json!({ "providerHealthRefreshInterval": 120_000 });
        assert_eq!(seconds(custom(checks.clone())), (120, 15));
        assert!(resolve(&custom(checks)).performance);
    }

    #[test]
    fn the_older_keys_hold_while_no_profile_was_chosen() {
        let older = json!({ "providerHealthRefreshInterval": 600_000 });
        assert_eq!(seconds(older), (600, 30));
        assert_eq!(seconds(json!({ "automaticGitFetchInterval": 0 })), (300, 0));
        // As an older client saved a profile, with its intervals beside it.
        let saver = json!({
            "backgroundActivityProfile": "performance",
            "providerHealthRefreshInterval": 300_000,
            "automaticGitFetchInterval": 30_000,
        });
        assert_eq!(seconds(saver.clone()), (300, 30));
        assert!(resolve(&saver).performance);
        let chosen = json!({
            "backgroundActivity": { "profile": "battery-saver" },
            "providerHealthRefreshInterval": 600_000,
        });
        assert_eq!(seconds(chosen), (900, 0));
    }

    #[test]
    fn a_client_on_low_power_pauses_it_as_the_profile_says_or_the_user_did() {
        let pauses = |settings| resolve(&settings).pause_when_client_low_power;
        assert!(pauses(json!({})));
        assert!(!pauses(
            json!({ "backgroundActivity": { "profile": "performance" } })
        ));
        let custom = json!({ "backgroundActivity": {
            "profile": "custom", "overrides": { "pauseWhenClientLowPower": false }
        } });
        assert!(!pauses(custom));
    }
}
