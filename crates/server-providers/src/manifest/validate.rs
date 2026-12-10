//! What a manifest must be for tern to use it (`ModelManifestSchema`): its shape, unique slugs
//! and existing references in each catalog, valid compatibility policies, and Claude adapter
//! metadata that reads.

use std::cmp::Ordering;
use std::collections::HashSet;

use serde_json::Value;
use tern_server_provider::semver;

/// `TrimmedNonEmptyString`.
fn trimmed(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|text| !text.is_empty() && text.trim() == text)
}

fn optional(value: &Value, key: &str, check: impl Fn(&Value) -> bool) -> bool {
    value.get(key).is_none_or(check)
}

/// `X.Y.Z` exactly.
fn stable_version(text: &str) -> bool {
    let parts: Vec<&str> = text.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

/// `VersionRange`: groups of comparators, each `[op]vX[.Y[.Z]]`.
fn version_range(value: &Value) -> bool {
    trimmed(value)
        && value.as_str().unwrap_or_default().split("||").all(|group| {
            group.split_whitespace().all(|token| {
                let token = ["^", ">=", ">", "<=", "<", "="]
                    .into_iter()
                    .find_map(|operator| token.strip_prefix(operator))
                    .unwrap_or(token);
                let token = token.strip_prefix('v').unwrap_or(token);
                let parts: Vec<&str> = token.split('.').collect();
                (1..=3).contains(&parts.len())
                    && parts.iter().all(|part| {
                        !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit())
                    })
            }) && !group.trim().is_empty()
        })
}

/// `ProviderCompatibilityPolicy`.
pub fn policy(policy: &Value) -> bool {
    let shape = trimmed(&policy["driver"])
        && version_range(&policy["t3CodeRange"])
        && optional(policy, "versionPattern", |pattern| {
            trimmed(pattern) && regex::Regex::new(pattern.as_str().unwrap_or_default()).is_ok()
        })
        && optional(policy, "recommendedRange", version_range)
        && optional(policy, "recommendedVersion", |version| {
            trimmed(version) && stable_version(version.as_str().unwrap_or_default())
        })
        && policy["ranges"].as_array().is_some_and(|ranges| {
            ranges.iter().all(|entry| {
                version_range(&entry["range"])
                    && matches!(
                        entry["status"].as_str(),
                        Some("supported" | "graceful" | "unsupported" | "broken" | "unknown")
                    )
            })
        });
    if !shape {
        return false;
    }
    let Some(version) = policy["recommendedVersion"].as_str() else {
        return true;
    };
    let in_range = policy["recommendedRange"]
        .as_str()
        .is_none_or(|range| semver::satisfies(version, range));
    let supported = policy["ranges"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|entry| semver::satisfies(version, entry["range"].as_str().unwrap_or_default()))
        .is_some_and(|entry| entry["status"] == "supported");
    in_range && supported
}

fn model(model: &Value) -> bool {
    trimmed(&model["slug"])
        && trimmed(&model["name"])
        && optional(model, "shortName", trimmed)
        && optional(model, "subProvider", trimmed)
        && optional(model, "aliases", |aliases| {
            aliases
                .as_array()
                .is_some_and(|aliases| aliases.iter().all(trimmed))
        })
        && matches!(model["status"].as_str(), Some("current" | "legacy"))
        && optional(model, "releasedAt", Value::is_string)
        && optional(model, "profile", trimmed)
}

/// One driver's catalog: its shape, unique slugs, and existing profile and default references.
fn catalog(catalog: &Value) -> bool {
    let (Some(profiles), Some(models)) = (
        catalog["profiles"].as_object(),
        catalog["models"].as_array(),
    ) else {
        return false;
    };
    let default = &catalog["defaults"]["chat"];
    if !optional(catalog, "defaults", Value::is_object)
        || !(default.is_null() || trimmed(default))
        || !profiles.values().all(|profile| {
            profile.is_object()
                && optional(profile, "capabilities", |capabilities| {
                    capabilities.is_object() || capabilities.is_null()
                })
        })
        || !models.iter().all(self::model)
    {
        return false;
    }
    let mut slugs = HashSet::new();
    let references = models.iter().all(|model| {
        slugs.insert(model["slug"].as_str().unwrap_or_default())
            && model["profile"]
                .as_str()
                .is_none_or(|profile| profiles.contains_key(profile))
    });
    references
        && default
            .as_str()
            .is_none_or(|default| slugs.contains(default))
}

/// A semantic version `parseSemver` reads.
fn claude_version(value: &Value) -> bool {
    trimmed(value) && semver::is_version(value.as_str().unwrap_or_default())
}

/// `hasValidClaudeManifestAdapters`: Claude's profiles and models carry adapter metadata the
/// adapter reads.
fn claude_adapters(manifest: &Value) -> bool {
    let catalog = &manifest["providers"]["claudeAgent"];
    if catalog.is_null() {
        return true;
    }
    let text_map = |value: &Value, inner: &dyn Fn(&Value) -> bool| {
        value.as_object().is_some_and(|map| {
            map.iter()
                .all(|(key, value)| !key.is_empty() && key.trim() == key && inner(value))
        })
    };
    let profile = |profile: &Value| {
        let code = &profile["adapter"]["claudeCode"];
        code.is_null()
            || (code.is_object()
                && optional(code, "effortMap", |map| {
                    text_map(map, &|value| value.is_null() || trimmed(value))
                })
                && optional(code, "modelSuffixes", |map| {
                    text_map(map, &|inner| text_map(inner, &trimmed))
                })
                && optional(code, "contextWindowTokens", |map| {
                    text_map(map, &Value::is_number)
                })
                && optional(code, "fixedContextWindowTokens", Value::is_number))
    };
    let model = |model: &Value| {
        let code = &model["adapter"]["claudeCode"];
        if code.is_null() {
            return true;
        }
        let (min, max) = (&code["minVersion"], &code["maxVersionExclusive"]);
        code.is_object()
            && (min.is_null() || claude_version(min))
            && (max.is_null() || claude_version(max))
            && match (min.as_str(), max.as_str()) {
                (Some(min), Some(max)) => semver::compare(min, max) == Ordering::Less,
                _ => true,
            }
    };
    catalog["profiles"]
        .as_object()
        .is_some_and(|profiles| profiles.values().all(profile))
        && catalog["models"]
            .as_array()
            .is_some_and(|models| models.iter().all(model))
}

/// `ModelManifestSchema`.
pub fn manifest(manifest: &Value) -> bool {
    manifest["version"] == 1
        && optional(manifest, "updatedAt", Value::is_string)
        && optional(manifest, "compatibility", |policies| {
            policies
                .as_array()
                .is_some_and(|policies| policies.iter().all(policy))
        })
        && manifest["currentModels"]
            .as_object()
            .is_some_and(|current| {
                current.values().all(|slugs| {
                    slugs
                        .as_array()
                        .is_some_and(|slugs| slugs.iter().all(Value::is_string))
                })
            })
        && optional(manifest, "providers", |providers| {
            providers
                .as_object()
                .is_some_and(|providers| providers.values().all(catalog))
        })
        && claude_adapters(manifest)
}
