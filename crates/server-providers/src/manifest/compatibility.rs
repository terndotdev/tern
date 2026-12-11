//! How well a provider version works with this server (`provider/providerCompatibility.ts`):
//! the manifest's policy for the driver rates the version, and the row carries the rating as its
//! `compatibilityAdvisory`.

use serde_json::{Map, Value, json};
use tern_server_provider::semver;

/// The upstream release whose policies tern follows (`apps/server/package.json` at the baseline).
/// tern's own `1.YYYYMMDD.N` version would match the wrong policy.
pub const SERVER_VERSION: &str = "0.1.13";

fn stable(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

/// `resolveProviderCompatibility`: `driver` at `version` rated by the first of `policies` for
/// it and this server; none when no policy applies.
pub fn resolve(policies: &Value, driver: &str, version: Option<&str>) -> Option<Value> {
    let policy = policies.as_array()?.iter().find(|policy| {
        policy["driver"] == driver
            && semver::satisfies(
                SERVER_VERSION,
                policy["t3CodeRange"].as_str().unwrap_or_default(),
            )
    })?;
    let unprefixed = version.map(|version| version.strip_prefix('v').unwrap_or(version));
    // Without a pattern, build hashes, revisions and prereleases stay unknown.
    let matched = policy["versionPattern"]
        .as_str()
        .and_then(|pattern| regex::Regex::new(pattern).ok())
        .zip(unprefixed)
        .and_then(|(pattern, version)| {
            pattern
                .captures(version)
                .and_then(|captures| captures.get(1))
                .map(|group| group.as_str().to_owned())
        })
        .filter(|group| !group.is_empty());
    let rated = matched
        .or(unprefixed.map(str::to_owned))
        .filter(|rated| !rated.is_empty());
    let status = match rated.filter(|rated| stable(rated)) {
        Some(rated) => policy["ranges"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|entry| semver::satisfies(&rated, entry["range"].as_str().unwrap_or_default()))
            .and_then(|entry| entry["status"].as_str())
            .unwrap_or("unknown")
            .to_owned(),
        None => "unknown".to_owned(),
    };
    let message = match status.as_str() {
        "broken" => {
            Some("This provider version is known to be incompatible with this tern release.")
        }
        "unsupported" => {
            Some("This provider version is outside the supported range for this tern release.")
        }
        "graceful" => {
            Some("This provider version has limited compatibility with this tern release.")
        }
        _ => None,
    };
    let recommended_version = policy
        .get("recommendedVersion")
        .cloned()
        .unwrap_or(Value::Null);
    let recommended_range = policy
        .get("recommendedRange")
        .cloned()
        .unwrap_or(Value::Null);
    let recommendation = recommended_version.as_str().or(recommended_range.as_str());
    let message = match (message, recommendation) {
        (Some(message), Some(recommendation)) => json!(format!("{message} Use {recommendation}.")),
        (Some(message), None) => json!(message),
        (None, _) => Value::Null,
    };
    Some(json!({
        "status": status,
        "message": message,
        "recommendedVersion": recommended_version,
        "recommendedRange": recommended_range,
    }))
}

/// `brokenVersionDetail`: the one refusal of a version `advisory` rates broken; `action` says
/// how the runtime is updated.
pub fn broken_version_detail(
    name: &str,
    version: &str,
    advisory: Option<&Value>,
    action: Option<&str>,
) -> Option<String> {
    let advisory = advisory.filter(|advisory| advisory["status"] == "broken")?;
    let target = advisory["recommendedVersion"]
        .as_str()
        .or(advisory["recommendedRange"].as_str())
        .unwrap_or("a newer version");
    let action = action.map_or_else(|| format!("Update {name}"), str::to_owned);
    Some(format!(
        "{name} {version} does not work with this tern release. {action} to {target}, then retry."
    ))
}

/// `applyProviderCompatibility`: `snapshot` with the rating of its version, when it is enabled
/// and installed, by `policies` and else by `fallback`.
pub fn apply(snapshot: &Value, policies: &Value, fallback: &Value) -> Value {
    let mut base: Map<String, Value> = snapshot.as_object().cloned().unwrap_or_default();
    base.shift_remove("compatibilityAdvisory");
    if snapshot["enabled"] != true || snapshot["installed"] != true {
        return Value::Object(base);
    }
    let driver = snapshot["driver"].as_str().unwrap_or_default();
    let rate = |version: Option<&str>| {
        resolve(policies, driver, version).or_else(|| resolve(fallback, driver, version))
    };
    let Some(mut advisory) = rate(snapshot["version"].as_str()) else {
        return Value::Object(base);
    };
    let latest = snapshot["versionAdvisory"]["latestVersion"]
        .as_str()
        .filter(|latest| !latest.is_empty())
        .and_then(|latest| rate(Some(latest)));
    let behind = |advisory: Option<&Value>| {
        advisory.is_some_and(|advisory| {
            matches!(advisory["status"].as_str(), Some("unsupported" | "broken"))
        })
    };
    if let Some(command) = snapshot["versionAdvisory"]["updateCommand"]
        .as_str()
        .filter(|command| command.starts_with("brew upgrade "))
        && behind(Some(&advisory))
        && behind(latest.as_ref())
    {
        advisory["message"] = json!(format!(
            "{} Homebrew's local package metadata may be stale. Run brew update && {command} on this environment's host, then refresh provider status.",
            advisory["message"].as_str().unwrap_or("null")
        ));
    }
    if let Some(latest) = &latest {
        advisory["latestVersionStatus"] = latest["status"].clone();
    }
    base.insert("compatibilityAdvisory".into(), advisory);
    Value::Object(base)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_is_rated_by_the_policy_for_this_server() {
        let bundled: &Value = crate::manifest::bundled();
        let policies = &bundled["compatibility"];
        let codex = |version| resolve(policies, "codex", Some(version)).unwrap();
        assert_eq!(codex("0.160.1")["status"], "supported");
        assert_eq!(codex("v0.150.0")["status"], "unsupported");
        assert_eq!(
            codex("0.140.0")["message"],
            "This provider version is known to be incompatible with this tern release. Use >=0.159.0."
        );
        assert_eq!(codex("0.160.1-alpha.1")["status"], "unknown");
        let cursor = resolve(policies, "cursor", Some("2026.06.01-abc123")).unwrap();
        assert_eq!(cursor["status"], "supported");
        assert_eq!(resolve(policies, "nobody", Some("1.0.0")), None);
        assert_eq!(
            broken_version_detail("Codex", "0.140.0", Some(&codex("0.140.0")), None).unwrap(),
            "Codex 0.140.0 does not work with this tern release. Update Codex to >=0.159.0, then retry."
        );
    }

    #[test]
    fn a_row_carries_its_rating_only_while_it_is_installed() {
        let policies = &crate::manifest::bundled()["compatibility"];
        let row = json!({
            "driver": "codex", "enabled": true, "installed": true, "version": "0.150.0",
            "compatibilityAdvisory": { "status": "stale" },
            "versionAdvisory": { "latestVersion": "0.151.0", "updateCommand": "brew upgrade codex" },
        });
        let rated = apply(&row, &Value::Null, policies);
        assert_eq!(
            rated["compatibilityAdvisory"]["latestVersionStatus"],
            "unsupported"
        );
        assert!(
            rated["compatibilityAdvisory"]["message"]
                .as_str()
                .unwrap()
                .ends_with("Run brew update && brew upgrade codex on this environment's host, then refresh provider status.")
        );
        let mut missing = row.clone();
        missing["installed"] = json!(false);
        assert!(
            apply(&missing, policies, policies)
                .get("compatibilityAdvisory")
                .is_none()
        );
    }
}
