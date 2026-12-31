//! When background provider checks run (`background/BackgroundPolicy.ts` and
//! `shared/backgroundActivitySettings.ts`): a client keeps a lease alive while it shows
//! provider status, and a provider's periodic check runs only while such a lease asks for it.
//!
//! tern-server has no feed of the host's power state (upstream's desktop app reports it), so
//! the host never counts as constrained, as upstream's policy treats a stale reading.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use jiff::Timestamp;
use serde_json::Value;

/// A lease without its own time to live lasts this long.
const DEFAULT_TTL: Duration = Duration::from_millis(45_000);
const MIN_TTL: Duration = Duration::from_millis(1_000);
const MAX_TTL: Duration = Duration::from_millis(120_000);
/// The leases one connection may hold; a new one replaces its oldest.
const MAX_LEASES_PER_CONNECTION: usize = 16;

/// The provider health interval of the default profile (`balanced`).
pub const DEFAULT_PROVIDER_HEALTH_INTERVAL: Duration = Duration::from_secs(5 * 60);
const DEFAULT_GIT_FETCH_INTERVAL_MS: u64 = 30_000;

/// What the provider area reads of the background activity settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resolved {
    /// The `performance` profile runs scope work for leases in the background too.
    pub performance: bool,
    pub provider_health_interval: Duration,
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

    /// The preset's provider health interval and git fetch interval, in milliseconds, and
    /// whether it pauses for a client on low power.
    fn preset(self) -> (u64, u64, bool) {
        match self {
            Self::Performance => (60_000, 15_000, false),
            Self::Balanced => (300_000, DEFAULT_GIT_FETCH_INTERVAL_MS, true),
            Self::BatterySaver => (900_000, 0, true),
        }
    }

    fn resolved(self, interval: Option<u64>, client_low_power: Option<bool>) -> Resolved {
        let (preset_interval, _, preset_low_power) = self.preset();
        Resolved {
            performance: self == Self::Performance,
            provider_health_interval: Duration::from_millis(interval.unwrap_or(preset_interval)),
            pause_when_client_low_power: client_low_power.unwrap_or(preset_low_power),
        }
    }
}

/// `resolveServerBackgroundActivitySettings`, for the provider area: `backgroundActivity`, or
/// the legacy top-level fields while `backgroundActivity` is untouched and they are not.
pub fn resolve(settings: &Value) -> Resolved {
    let activity = &settings["backgroundActivity"];
    let overrides = &activity["overrides"];
    let untouched = activity["profile"]
        .as_str()
        .is_none_or(|profile| profile == "balanced")
        && activity.get("baseProfile").is_none_or(Value::is_null)
        && overrides
            .as_object()
            .is_none_or(|overrides| overrides.is_empty());
    let millis = |value: &Value| {
        value
            .as_f64()
            .filter(|value| *value >= 0.0)
            .map(|value| value as u64)
    };
    let legacy =
        Profile::parse(&settings["backgroundActivityProfile"]).unwrap_or(Profile::Balanced);
    let legacy_interval = millis(&settings["providerHealthRefreshInterval"]).unwrap_or(300_000);
    let legacy_fetch =
        millis(&settings["automaticGitFetchInterval"]).unwrap_or(DEFAULT_GIT_FETCH_INTERVAL_MS);
    if untouched
        && (legacy != Profile::Balanced
            || legacy_interval != 300_000
            || legacy_fetch != DEFAULT_GIT_FETCH_INTERVAL_MS)
    {
        let (preset_interval, _, _) = legacy.preset();
        let interval = (legacy_interval != preset_interval).then_some(legacy_interval);
        return legacy.resolved(interval, None);
    }
    let base = match activity["profile"].as_str() {
        Some("custom") => Profile::parse(&activity["baseProfile"]).unwrap_or(Profile::Balanced),
        _ => Profile::parse(&activity["profile"]).unwrap_or(Profile::Balanced),
    };
    if activity["profile"] != "custom" {
        return base.resolved(None, None);
    }
    base.resolved(
        millis(&overrides["providerHealthRefreshInterval"]),
        overrides["pauseWhenClientLowPower"].as_bool(),
    )
}

/// What a client reports of itself (`ClientActivityReportInput`), as far as the policy reads it.
#[derive(Clone, Debug)]
struct Lease {
    visible: bool,
    focused: bool,
    recently_interacted: bool,
    low_power: bool,
    scopes: Vec<String>,
    updated_at: Timestamp,
    expires_at: Timestamp,
}

impl Lease {
    /// `isForegroundLease`, for a lease that has not expired.
    fn foreground(&self) -> bool {
        self.visible && (self.focused || self.recently_interacted)
    }
}

/// `backgroundScopeKey`: the key a scope is leased by.
pub fn scope_key(scope: &Value) -> Option<String> {
    let text = |key: &str| scope[key].as_str().filter(|value| !value.is_empty());
    Some(match scope["type"].as_str()? {
        kind @ ("server-config" | "diagnostics") => kind.to_owned(),
        "provider-status" => match text("instanceId") {
            Some(instance) => format!("provider-status:{instance}"),
            None => "provider-status".to_owned(),
        },
        kind @ ("vcs-status" | "git-refs") => format!("{kind}:{}", text("cwd")?),
        "thread" => format!("thread:{}", text("threadId")?),
        _ => return None,
    })
}

/// The leases clients hold, by `[session, connection, client]`.
#[derive(Default)]
pub struct Background {
    leases: Mutex<HashMap<(String, u64, String), Lease>>,
}

impl Background {
    fn leases(&self) -> std::sync::MutexGuard<'_, HashMap<(String, u64, String), Lease>> {
        self.leases
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `reportClientActivity`: the client's lease, renewed. `Err` when the report does not read
    /// as one.
    pub fn report(&self, session_id: &str, connection: u64, input: &Value) -> Result<(), String> {
        self.report_at(session_id, connection, input, Timestamp::now())
    }

    /// [`Self::report`] at `now`, from which the lease runs.
    pub(crate) fn report_at(
        &self,
        session_id: &str,
        connection: u64,
        input: &Value,
        now: Timestamp,
    ) -> Result<(), String> {
        let client_id = input["clientId"]
            .as_str()
            .map(str::trim)
            .filter(|id| !id.is_empty() && id.chars().count() <= 128)
            .ok_or("clientId must be 1 to 128 characters")?
            .to_owned();
        let flag = |key: &str| {
            input[key]
                .as_bool()
                .ok_or(format!("{key} must be a boolean"))
        };
        let scopes = input["scopes"]
            .as_array()
            .ok_or("scopes must be a list")?
            .iter()
            .filter_map(scope_key)
            .collect();
        let ttl = input["ttlMs"]
            .as_f64()
            .map_or(
                DEFAULT_TTL,
                |ttl| Duration::from_millis(ttl.max(0.0) as u64),
            )
            .clamp(MIN_TTL, MAX_TTL);
        let lease = Lease {
            visible: flag("visible")?,
            focused: flag("focused")?,
            recently_interacted: flag("recentlyInteracted")?,
            low_power: input["lowPowerMode"] == "true",
            scopes,
            updated_at: now,
            expires_at: now + ttl,
        };
        let key = (session_id.to_owned(), connection, client_id);
        let mut leases = self.leases();
        leases.retain(|_, lease| lease.expires_at > now);
        if !leases.contains_key(&key) {
            let mut held: Vec<_> = leases
                .iter()
                .filter(|(held, _)| held.0 == key.0 && held.1 == key.1)
                .map(|(held, lease)| (held.clone(), lease.updated_at))
                .collect();
            if held.len() >= MAX_LEASES_PER_CONNECTION {
                held.sort_by_key(|(_, updated)| *updated);
                leases.remove(&held[0].0);
            }
        }
        leases.insert(key, lease);
        Ok(())
    }

    /// `removeRpcClient`: a connection closed, so its leases go.
    pub fn remove_connection(&self, session_id: &str, connection: u64) {
        self.leases()
            .retain(|key, _| key.0 != session_id || key.1 != connection);
    }

    /// `shouldRunScopeWork` for `key`: some live lease asks for it, from a client not on low
    /// power when the settings pause for that, and in the foreground unless the profile runs
    /// work in the background too.
    fn should_run(&self, key: &str, settings: &Resolved, now: Timestamp) -> bool {
        self.leases().values().any(|lease| {
            lease.expires_at > now
                && lease.scopes.iter().any(|scope| scope == key)
                && !(settings.pause_when_client_low_power && lease.low_power)
                && (settings.performance || lease.foreground())
        })
    }

    /// Whether some client asks for `instance_id`'s status: for every provider, or for this one.
    pub fn wants_provider_status(&self, instance_id: &str, settings: &Resolved) -> bool {
        self.wants_provider_status_at(instance_id, settings, Timestamp::now())
    }

    fn wants_provider_status_at(
        &self,
        instance_id: &str,
        settings: &Resolved,
        now: Timestamp,
    ) -> bool {
        self.should_run("provider-status", settings, now)
            || self.should_run(&format!("provider-status:{instance_id}"), settings, now)
    }

    /// Whether any client holds a live lease, whatever it asks for.
    pub fn any_client(&self) -> bool {
        let now = Timestamp::now();
        self.leases().values().any(|lease| lease.expires_at > now)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn report(visible: bool) -> Value {
        json!({
            "clientId": "tern-1", "clientKind": "desktop-renderer", "visible": visible,
            "focused": true, "recentlyInteracted": false, "appState": "active",
            "scopes": [{ "type": "provider-status" }], "ttlMs": 45000,
            "observedAt": "2026-12-10T00:00:00.000Z",
        })
    }

    #[test]
    fn a_foreground_lease_asks_for_every_providers_status() {
        let background = Background::default();
        let balanced = resolve(&json!({}));
        let now = Timestamp::now();
        let wanted = |at| background.wants_provider_status_at("codex", &balanced, at);
        assert!(!wanted(now));
        background.report_at("s", 1, &report(true), now).unwrap();
        assert!(wanted(now));
        background.remove_connection("s", 1);
        assert!(!wanted(now));
    }

    #[test]
    fn a_lease_not_renewed_ends_when_its_time_is_up() {
        let background = Background::default();
        let balanced = resolve(&json!({}));
        let now = Timestamp::now();
        background.report_at("s", 1, &report(true), now).unwrap();
        let over = now + Duration::from_secs(45);
        let wanted = |at| background.wants_provider_status_at("codex", &balanced, at);
        assert!(wanted(over - Duration::from_nanos(1)));
        assert!(!wanted(over));
    }

    #[test]
    fn a_hidden_client_asks_only_under_the_performance_profile() {
        let background = Background::default();
        let now = Timestamp::now();
        background.report_at("s", 1, &report(false), now).unwrap();
        let wanted =
            |settings: &Resolved| background.wants_provider_status_at("codex", settings, now);
        assert!(!wanted(&resolve(&json!({}))));
        let performance = resolve(&json!({ "backgroundActivity": { "profile": "performance" } }));
        assert!(wanted(&performance));
    }

    #[test]
    fn the_interval_follows_the_profile_its_overrides_and_the_legacy_fields() {
        assert_eq!(
            resolve(&json!({})).provider_health_interval,
            Duration::from_secs(300)
        );
        let saver =
            json!({ "backgroundActivity": { "profile": "battery-saver", "overrides": {} } });
        assert_eq!(
            resolve(&saver).provider_health_interval,
            Duration::from_secs(900)
        );
        let custom = json!({ "backgroundActivity": { "profile": "custom", "baseProfile": "performance",
            "overrides": { "providerHealthRefreshInterval": 120000 } } });
        let custom = resolve(&custom);
        assert_eq!(custom.provider_health_interval, Duration::from_secs(120));
        assert!(custom.performance);
        let legacy = json!({ "providerHealthRefreshInterval": 600000 });
        assert_eq!(
            resolve(&legacy).provider_health_interval,
            Duration::from_secs(600)
        );
    }
}
