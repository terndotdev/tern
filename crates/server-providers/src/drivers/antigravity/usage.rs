//! Antigravity's usage limits through `agy usage --json` (tern's `antigravityUsageLimits.ts`;
//! upstream reads none): the quota buckets agy reports, as usage windows.
//!
//! A managed profile's sign-in, or the user's from its token file, is copied into a temporary
//! home for the read, since `agy usage` reads the CLI's sign-in under `HOME` whatever
//! `GEMINI_HOME` says. Raw output never reaches the snapshot; a failure is only a reason.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt;

use super::probe::parse_stored_token;
use crate::usage_limits::{Unavailable, make_unavailable, make_usage_limits};

const SESSION_MINS: u64 = 5 * 60;
const WEEK_MINS: u64 = 7 * 24 * 60;
const MONTH_MINS: u64 = 30 * 24 * 60;
const USAGE_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_STDOUT: u64 = 512 * 1024;
const MAX_STDERR: u64 = 16 * 1024;

/// `STRIPPED_MANAGED_USAGE_ENV_KEYS`, compared in upper case.
const STRIPPED_MANAGED_KEYS: [&str; 9] = [
    "ELECTRON_RUN_AS_NODE",
    "CHROME_CRASHPAD_PIPE_NAME",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "GEMINI_HOME",
    "AGY_ACP_FORCE_FILE_STORAGE",
    "AGY_CLI_FORCE_FILE_TOKEN_STORAGE",
    "AGY_CLI_DISABLE_AUTO_UPDATE",
];

fn pattern(source: &'static str) -> Regex {
    #[expect(
        clippy::expect_used,
        reason = "the eight fixed period and group expressions use balanced literal alternatives, valid whitespace classes and scoped ASCII boundaries"
    )]
    let compiled = Regex::new(source).expect("the pattern compiles");
    compiled
}

/// JavaScript's `\b` is ASCII; Rust's is Unicode unless turned off.
static MONTHLY: LazyLock<[Regex; 2]> = LazyLock::new(|| {
    [
        pattern(r"(?i)(?-u:\b)(?:monthly|month|30\s*d(?:ay)?s?)(?-u:\b)"),
        pattern(r"(?i)(?:^|[_-])(?:monthly|30d)(?:$|[_-])"),
    ]
});
static WEEKLY: LazyLock<[Regex; 2]> = LazyLock::new(|| {
    [
        pattern(r"(?i)(?-u:\b)(?:weekly|week|7\s*d(?:ay)?s?|seven[\s_-]*day)(?-u:\b)"),
        pattern(r"(?i)(?:^|[_-])(?:weekly|7d|seven_day)(?:$|[_-])"),
    ]
});
static SESSION: LazyLock<[Regex; 2]> = LazyLock::new(|| {
    [
        pattern(r"(?i)(?-u:\b)(?:session|5[\s-]*h(?:our|r)?s?|five[\s_-]*hour)(?-u:\b)"),
        pattern(r"(?i)(?:^|[_-])(?:session|5h|five_hour|five_hours)(?:$|[_-])"),
    ]
});
static PERIOD_ONLY: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)^(?:(?:rolling|current)\s+)?(?:session|5[\s-]*h(?:our|r)?s?|five[\s_-]*hours?|weekly|week|7[\s-]*d(?:ay)?s?|seven[\s_-]*days?|monthly|month|30[\s-]*d(?:ay)?s?|daily|day|24[\s-]*h(?:our|r)?s?|1[\s-]*d(?:ay)?|hourly|1[\s-]*h(?:our|r)?)(?:\s+(?:limit|quota|window|usage))?$",
    )
});
static GENERIC_GROUP: LazyLock<Regex> = LazyLock::new(|| {
    pattern(
        r"(?i)^(?:models?|model\s+quotas?|quotas?|usage|limits?|overall|account|all\s+models?)$",
    )
});

fn text(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// `inferWindowKind`: the window text, then the bucket's name, then its id; first match wins.
fn window_kind(candidates: [Option<&str>; 3]) -> (&'static str, Option<u64>) {
    for candidate in candidates.into_iter().flatten() {
        let matches = |patterns: &[Regex; 2]| patterns.iter().any(|p| p.is_match(candidate));
        if matches(&MONTHLY) {
            return ("monthly", Some(MONTH_MINS));
        }
        if matches(&WEEKLY) {
            return ("weekly", Some(WEEK_MINS));
        }
        if matches(&SESSION) {
            return ("session", Some(SESSION_MINS));
        }
    }
    ("other", None)
}

/// `isPeriodOnlyLabel`.
fn period_only(text: &str, window: Option<&str>) -> bool {
    let lowered = text.trim().to_lowercase();
    let normalized = lowered
        .strip_suffix(" remaining")
        .map(str::trim_end)
        .unwrap_or(&lowered);
    window.is_some_and(|window| normalized == window.trim().to_lowercase())
        || PERIOD_ONLY.is_match(normalized)
}

/// `resolveScopeName`.
fn scope_name(group: Option<&str>, bucket: Option<&str>, window: Option<&str>) -> Option<String> {
    match group.map(str::to_lowercase).as_deref() {
        Some("gemini models") => return Some("Gemini".into()),
        Some("claude and gpt models" | "claude models") => return Some("Claude".into()),
        _ => {}
    }
    if let Some(bucket) = bucket.filter(|bucket| !period_only(bucket, window)) {
        return Some(bucket.to_owned());
    }
    group
        .filter(|group| !GENERIC_GROUP.is_match(group.trim()))
        .map(str::to_owned)
}

/// `buildWindowLabel`. The middle dot is part of the label people read.
fn window_label(
    kind: &str,
    scope: Option<&str>,
    window: Option<&str>,
    bucket: Option<&str>,
    group: Option<&str>,
) -> String {
    let base = match kind {
        "session" => Some("Session"),
        "weekly" => Some("Weekly"),
        "monthly" => Some("Monthly"),
        _ => None,
    };
    if let Some(base) = base {
        return scope.map_or_else(|| base.to_owned(), |scope| format!("{base} \u{b7} {scope}"));
    }
    if let (Some(window), Some(scope)) = (window, scope)
        && !scope.to_lowercase().contains(&window.to_lowercase())
    {
        return format!("{window} \u{b7} {scope}");
    }
    scope
        .or(window)
        .or(bucket)
        .or(group)
        .unwrap_or("Quota")
        .to_owned()
}

/// `slugToken`.
fn slug(text: &str) -> String {
    let lowered = text.to_lowercase();
    let mut slug = String::new();
    for c in lowered.chars() {
        if c.is_ascii_lowercase() || c.is_ascii_digit() {
            slug.push(c);
        } else if !slug.ends_with('_') {
            slug.push('_');
        }
    }
    slug.trim_matches('_').to_owned()
}

/// `isoFromString`: a reset time, unless it is the Unix epoch an unused bucket carries.
fn reset_time(value: &Value) -> Option<String> {
    let raw = text(value)?;
    let millis = tern_server_wire::time::parse_millis(&raw)?;
    (millis > 0).then(|| tern_server_wire::time::iso(millis))
}

/// `extractQuotaData`: the quota data, in agy's headless envelope (`command.data`, maybe as a
/// JSON string) or bare.
fn quota_data(parsed: &Value) -> Option<Value> {
    let record = parsed.as_object()?;
    if record
        .get("status")
        .and_then(Value::as_str)
        .is_some_and(|status| status != "SUCCESS")
    {
        return None;
    }
    if let Some(command) = record.get("command").filter(|command| command.is_object()) {
        let data = match command["data"].as_str() {
            Some(encoded) => serde_json::from_str(encoded).ok()?,
            None => command["data"].clone(),
        };
        if data["groups"].is_array() {
            return Some(data);
        }
    }
    record
        .get("groups")
        .filter(|groups| groups.is_array())
        .map(|_| parsed.clone())
}

/// `parseAgyUsageOutput`.
pub(crate) fn parse_usage(stdout: &str, checked_at: &str) -> Value {
    let failed = || make_unavailable(checked_at, Unavailable::ProbeFailed, None);
    let trimmed = stdout.trim();
    let Ok(parsed) = serde_json::from_str::<Value>(trimmed) else {
        return failed();
    };
    let Some(data) = quota_data(&parsed) else {
        return failed();
    };
    let groups = data["groups"].as_array().cloned().unwrap_or_default();
    let mut windows = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    for group in groups.iter().filter(|group| group.is_object()) {
        let group_name = text(&group["name"]);
        for bucket in group["buckets"].as_array().into_iter().flatten() {
            if !bucket.is_object() || bucket["disabled"] == true {
                continue;
            }
            let Some(remaining) = bucket["remaining_fraction"]
                .as_f64()
                .filter(|r| r.is_finite())
            else {
                continue;
            };
            let remaining = remaining.clamp(0.0, 1.0);
            let used = if remaining == 0.0 {
                100.0
            } else {
                // `Math.round`: halves go up.
                (((1.0 - remaining) * 10_000.0 + 0.5).floor() / 100.0).min(99.99)
            };
            let (id, name, window) = (
                text(&bucket["id"]),
                text(&bucket["name"]),
                text(&bucket["window"]),
            );
            let (kind, minutes) = window_kind([window.as_deref(), name.as_deref(), id.as_deref()]);
            let scope = scope_name(group_name.as_deref(), name.as_deref(), window.as_deref());
            let label = window_label(
                kind,
                scope.as_deref(),
                window.as_deref(),
                name.as_deref(),
                group_name.as_deref(),
            );
            let base = id.clone().unwrap_or_else(|| {
                let joined = [&group_name, &name, &window]
                    .into_iter()
                    .flatten()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("_");
                Some(slug(&joined))
                    .filter(|slug| !slug.is_empty())
                    .unwrap_or_else(|| "quota".into())
            });
            let count = seen.entry(base.clone()).or_default();
            *count += 1;
            let id = if *count == 1 {
                base
            } else {
                format!("{base}_{count}")
            };
            let mut entry = json!({
                "id": id, "kind": kind, "label": label,
                "usedPercent": crate::usage_limits::clamp_percent(&json!(used)),
            });
            if let Some(resets) = reset_time(&bucket["reset_time"]) {
                entry["resetsAt"] = json!(resets);
            }
            if let Some(minutes) = minutes {
                entry["windowDurationMins"] = json!(minutes);
            }
            windows.push(entry);
        }
    }
    // An agy that answers `usage --json` supports it; a reading with no bucket to show is a
    // failed one, which keeps the last good limits instead of hiding them as unsupported.
    if windows.is_empty() {
        return failed();
    }
    make_usage_limits(checked_at, windows)
}

/// `classifyFailureOutput`: an agy without `usage` reads as unsupported.
fn classify_failure(stderr: &str, stdout: &str) -> Unavailable {
    let combined = format!("{stderr}\n{stdout}").to_lowercase();
    let unsupported = [
        "unknown command",
        "unknown subcommand",
        "unknown flag",
        "flag provided but not defined",
        "unexpected argument \"usage\"",
    ]
    .iter()
    .any(|marker| combined.contains(marker));
    if unsupported {
        Unavailable::Unsupported
    } else {
        Unavailable::ProbeFailed
    }
}

/// A sign-in copied into a temporary home for the read.
pub(crate) struct TokenProfile {
    pub token_path: PathBuf,
    /// Where the temporary home goes; the system's temp folder when none.
    pub directory: Option<PathBuf>,
    /// The account the token must still be.
    pub account: String,
}

/// `probeAgyUsageLimits`: `agy usage --json`, bounded, as usage limits.
pub(crate) async fn probe_usage(
    executable: &Path,
    environment: HashMap<String, String>,
    profile: Option<TokenProfile>,
) -> Value {
    let checked_at = tern_server_wire::time::format_iso(jiff::Timestamp::now());
    let failed = || make_unavailable(&checked_at, Unavailable::ProbeFailed, None);
    let mut env = environment;
    env.insert("AGY_CLI_DISABLE_AUTO_UPDATE".into(), "true".into());
    let mut _home = None;
    if let Some(profile) = profile {
        let Ok(token) = tokio::fs::read(&profile.token_path).await else {
            return failed();
        };
        let matches = parse_stored_token(&String::from_utf8_lossy(&token))
            .and_then(|auth| auth.account_key)
            .is_some_and(|account| account == profile.account);
        if !matches {
            return failed();
        }
        let Some(home) = temporary_home(profile.directory.as_deref(), &token) else {
            return failed();
        };
        let path = home.path().display().to_string();
        env.insert("HOME".into(), path.clone());
        env.insert("USERPROFILE".into(), path);
        env.insert(
            "GEMINI_HOME".into(),
            home.path().join(".gemini").display().to_string(),
        );
        env.insert("AGY_CLI_FORCE_FILE_TOKEN_STORAGE".into(), "true".into());
        _home = Some(home);
    }
    let run = async {
        let mut command = tokio::process::Command::new(executable);
        command
            .args(["usage", "--json"])
            .env_clear()
            .envs(&env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = tern_server_process::spawn(&mut command).ok()?;
        let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
        let (out, err) = (child.stdout.take(), child.stderr.take());
        let (status, _, _) = tokio::join!(
            child.wait(),
            async {
                if let Some(out) = out {
                    let _ = out.take(MAX_STDOUT + 1).read_to_end(&mut stdout).await;
                }
            },
            async {
                if let Some(err) = err {
                    let _ = err.take(MAX_STDERR).read_to_end(&mut stderr).await;
                }
            },
        );
        Some((status.ok()?, stdout, stderr))
    };
    let Ok(Some((status, stdout, stderr))) = tokio::time::timeout(USAGE_TIMEOUT, run).await else {
        return failed();
    };
    let stdout_text = String::from_utf8_lossy(&stdout);
    if !status.success() {
        let reason = classify_failure(&String::from_utf8_lossy(&stderr), &stdout_text);
        return make_unavailable(&checked_at, reason, None);
    }
    if stdout.len() as u64 > MAX_STDOUT {
        return failed();
    }
    parse_usage(&stdout_text, &checked_at)
}

/// `<home>/.gemini/antigravity-cli/antigravity-oauth-token`, private to this user.
fn temporary_home(directory: Option<&Path>, token: &[u8]) -> Option<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("usage-");
    let home = match directory {
        Some(directory) => builder.tempdir_in(directory),
        None => builder.tempdir(),
    }
    .ok()?;
    let cli = home.path().join(".gemini").join("antigravity-cli");
    std::fs::create_dir_all(&cli).ok()?;
    let file = cli.join("antigravity-oauth-token");
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).ok()?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true).mode(0o600);
        std::io::Write::write_all(&mut options.open(&file).ok()?, token).ok()?;
    }
    #[cfg(not(unix))]
    std::fs::write(&file, token).ok()?;
    Some(home)
}

/// `localUsageEnvironment`: the user's agy reads its own sign-in; with tern's Keychain use off,
/// from its file.
pub(crate) fn local_environment(
    base: &HashMap<String, String>,
    home: &Path,
) -> HashMap<String, String> {
    let mut env = tern_server_acp_antigravity::local::local_agy_environment(base);
    if base.get("TERN_KEYCHAIN").map(String::as_str) == Some("off") {
        env.insert("AGY_CLI_FORCE_FILE_TOKEN_STORAGE".into(), "true".into());
    }
    env.insert("HOME".into(), home.display().to_string());
    env
}

/// `managedUsageEnvironment`: the managed profile's sign-in, read from its file.
pub(crate) fn managed_environment(base: &HashMap<String, String>) -> HashMap<String, String> {
    let mut env: HashMap<String, String> = base
        .iter()
        .filter(|(key, _)| !STRIPPED_MANAGED_KEYS.contains(&key.to_uppercase().as_str()))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let ssh = base
        .get("SSH_CONNECTION")
        .filter(|value| !value.is_empty())
        .cloned()
        .unwrap_or_else(|| "127.0.0.1 0 127.0.0.1 0".into());
    env.insert("SSH_CONNECTION".into(), ssh);
    env.insert("AGY_ACP_FORCE_FILE_STORAGE".into(), "1".into());
    env.insert("AGY_CLI_FORCE_FILE_TOKEN_STORAGE".into(), "true".into());
    env.insert("AGY_CLI_DISABLE_AUTO_UPDATE".into(), "true".into());
    env
}

#[cfg(test)]
mod tests;
