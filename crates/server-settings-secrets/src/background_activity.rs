//! How much the server does by itself while nobody asks (`backgroundActivity`), ported from
//! `shared/backgroundActivitySettings.ts`: a profile, and the values that were set beside it.
//!
//! Older settings have `backgroundActivityProfile` and a key for each interval at the top
//! instead. They hold while `backgroundActivity` is as it comes ([`untouched`]), so which of the
//! two a number is in is decided here alone.

use std::time::Duration;

use serde_json::Value;

const SETTING: &str = "backgroundActivity";
/// How often the providers are checked, in milliseconds. 0 is never.
const PROVIDER_CHECKS: &str = "providerHealthRefreshInterval";
/// Whether a Git status fetches from the remote first, in milliseconds as upstream has it. Only
/// 0, which is never, differs from the rest.
const GIT_FETCH: &str = "automaticGitFetchInterval";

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
            Self::Performance => (60_000, 15_000),
            Self::Balanced => (300_000, 30_000),
            Self::BatterySaver => (900_000, 0),
        };
        Resolved {
            performance: self == Self::Performance,
            provider_health_interval: Duration::from_millis(checks),
            git_fetch_interval: Duration::from_millis(fetch),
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
            .unwrap_or(preset.provider_health_interval),
        git_fetch_interval: interval(&intervals[GIT_FETCH]).unwrap_or(preset.git_fetch_interval),
        pause_when_client_low_power: activity["overrides"]["pauseWhenClientLowPower"]
            .as_bool()
            .filter(|_| activity["profile"] == "custom")
            .unwrap_or(preset.pause_when_client_low_power),
        ..preset
    }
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
    use serde_json::json;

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
