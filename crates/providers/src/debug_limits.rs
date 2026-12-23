//! Made-up usage limits for a debug build, so the bar and the Usage page's
//! pools can be seen without reading a real account.

use jiff::Timestamp;
use tern_protocol::server::ServerProvider;

/// For a debug build run with `TERN_DEBUG_USAGE_LIMITS` set: providers with
/// made-up limits, so the bar can be seen without reading a real account.
/// Each takes the place of the server's provider of its driver, if there is
/// one, so no provider shows twice. Their instance ids name nothing on the
/// server, so a refresh or a reset of them changes nothing there. Set to
/// `several`, Claude and Codex each have a second account, with emails and
/// plans, for the Usage page's pools, and Antigravity waits for the user to
/// allow usage access instead of showing its model groups. With
/// `TERN_DEBUG_USAGE_RESET_IN` set to a number of seconds, Codex's session
/// resets that long after tern started, to see the bar refresh at a reset.
pub fn add(providers: &mut Vec<ServerProvider>) {
    let Some(mode) = std::env::var_os("TERN_DEBUG_USAGE_LIMITS") else {
        return;
    };
    let several = mode == "several";
    let now = Timestamp::now();
    let at = |minutes: i64| {
        now.checked_add(jiff::SignedDuration::from_mins(minutes))
            .unwrap_or(now)
            .to_string()
    };
    let checked = at(-3);
    let base = |id: &str, name: &str, driver: &str| {
        serde_json::json!({
            "instanceId": id, "driver": driver, "displayName": name,
            "enabled": true, "installed": true, "status": "ready",
            "auth": { "status": "authenticated" }, "models": [],
        })
    };
    let mut claude = base("debug-claude", "Claude", "claudeAgent");
    claude["usageLimits"] = serde_json::json!({
        "checkedAt": checked,
        "windows": [
            { "id": "seven_day_fable", "kind": "weekly", "label": "Weekly · Fable",
              "usedPercent": 12, "resetsAt": at(3 * 24 * 60 + 200), "windowDurationMins": 10080 },
            { "id": "seven_day", "kind": "weekly", "label": "Weekly", "usedPercent": 41,
              "resetsAt": at(3 * 24 * 60 + 200), "windowDurationMins": 10080 },
            { "id": "five_hour", "kind": "session", "label": "Session", "usedPercent": 28.4,
              "resetsAt": at(130), "windowDurationMins": 300 },
        ],
    });
    let mut codex = base("debug-codex", "Codex", "codex");
    codex["usageLimits"] = serde_json::json!({
        "checkedAt": checked,
        "windows": [
            { "id": "primary", "kind": "session", "label": "Session", "usedPercent": 95,
              "resetsAt": reset().unwrap_or_else(|| at(42)), "windowDurationMins": 300 },
            { "id": "secondary", "kind": "weekly", "label": "Weekly", "usedPercent": 63,
              "resetsAt": at(9 * 24 * 60), "windowDurationMins": 10080 },
        ],
        "resetCredits": { "availableCount": 1, "nextExpiresAt": at(4 * 24 * 60 + 90) },
        "externalUsage": { "label": "Usage dashboard", "url": "https://example.com/usage" },
    });
    let mut antigravity = base("debug-antigravity", "Antigravity", "antigravity");
    antigravity["usageLimits"] = serde_json::json!({
        "checkedAt": checked,
        "windows": [
            { "id": "gemini_pro_5h", "kind": "session", "label": "Session · Gemini Pro",
              "usedPercent": 48, "resetsAt": at(165), "windowDurationMins": 300 },
            { "id": "gemini_pro_weekly", "kind": "weekly", "label": "Weekly · Gemini Pro",
              "usedPercent": 82, "resetsAt": at(4 * 24 * 60 + 180), "windowDurationMins": 10080 },
            { "id": "gemini_flash_5h", "kind": "session", "label": "Session · Gemini Flash",
              "usedPercent": 15, "resetsAt": at(250), "windowDurationMins": 300 },
        ],
    });
    let mut grok = base("debug-grok", "Grok", "grok");
    grok["auth"] = serde_json::json!({ "status": "unauthenticated" });
    let mut more = Vec::new();
    if several {
        claude["auth"] = serde_json::json!({ "status": "authenticated",
            "label": "Claude Max Subscription", "email": "opal@example.com" });
        codex["auth"] = serde_json::json!({ "status": "authenticated",
            "label": "ChatGPT Pro 200 Subscription", "email": "river@example.com" });
        codex["usageLimits"]["externalUsage"] = serde_json::json!({
            "label": "ChatGPT", "url": "https://chatgpt.com/#settings/Usage" });
        let mut side = base("debug-claude-side", "Claude (side)", "claudeAgent");
        side["auth"] = serde_json::json!({ "status": "authenticated",
            "label": "Claude Pro Subscription", "email": "side@example.org" });
        side["usageLimits"] = serde_json::json!({
            "checkedAt": checked,
            "windows": [
                { "id": "seven_day", "kind": "weekly", "label": "Weekly", "usedPercent": 100,
                  "resetsAt": at(26 * 60), "windowDurationMins": 10080 },
                { "id": "five_hour", "kind": "session", "label": "Session", "usedPercent": 10,
                  "resetsAt": at(40), "windowDurationMins": 300 },
            ],
        });
        let mut team = base("debug-codex-team", "Codex (team)", "codex");
        team["auth"] = serde_json::json!({ "status": "authenticated",
            "label": "ChatGPT Plus Subscription", "email": "team@example.org" });
        team["usageLimits"] = serde_json::json!({
            "checkedAt": checked,
            "windows": [
                { "id": "primary", "kind": "session", "label": "Session", "usedPercent": 22,
                  "resetsAt": at(180), "windowDurationMins": 300 },
                { "id": "secondary", "kind": "weekly", "label": "Weekly", "usedPercent": 35,
                  "resetsAt": at(2 * 24 * 60), "windowDurationMins": 10080 },
            ],
            "resetCredits": { "availableCount": 2, "nextExpiresAt": at(6 * 24 * 60),
                "options": [
                    { "creditId": "session", "label": "Session", "availableCount": 1,
                      "description": "Empties the session window." },
                    { "creditId": "weekly", "label": "Weekly", "availableCount": 1,
                      "description": "Empties the weekly window.", "expiresAt": at(6 * 24 * 60) },
                ] },
            "externalUsage": { "label": "ChatGPT", "url": "https://chatgpt.com/#settings/Usage" },
        });
        antigravity["usageLimits"] = serde_json::json!({
            "checkedAt": checked, "windows": [], "needsUsageAccess": true,
        });
        more = vec![side, team];
    }
    providers.retain(|provider| !provider.instance_id.starts_with("debug-"));
    for made_up in [claude, codex, antigravity, grok]
        .into_iter()
        .filter_map(|provider| serde_json::from_value::<ServerProvider>(provider).ok())
    {
        match providers
            .iter()
            .position(|provider| provider.driver == made_up.driver)
        {
            Some(index) => providers[index] = made_up,
            None => providers.push(made_up),
        }
    }
    providers.extend(
        more.into_iter()
            .filter_map(|provider| serde_json::from_value::<ServerProvider>(provider).ok()),
    );
}

/// For `TERN_DEBUG_USAGE_RESET_IN`: when the made-up Codex session resets,
/// that many seconds after tern started.
fn reset() -> Option<String> {
    static AT: std::sync::LazyLock<Option<String>> = std::sync::LazyLock::new(|| {
        let seconds: i64 = std::env::var("TERN_DEBUG_USAGE_RESET_IN")
            .ok()?
            .parse()
            .ok()?;
        let at = Timestamp::now().checked_add(jiff::SignedDuration::from_secs(seconds));
        at.ok().map(|at| at.to_string())
    });
    AT.clone()
}
