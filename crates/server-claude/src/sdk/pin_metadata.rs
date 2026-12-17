use base64::Engine as _;
use serde_json::Value;

pub const PACKAGE: &str = "@anthropic-ai/claude-agent-sdk";

pub fn parse(lockfile: &str) -> Result<(String, Vec<u8>), String> {
    let lock: Value =
        serde_json::from_str(lockfile).map_err(|error| format!("unreadable lockfile: {error}"))?;
    let entry = &lock["packages"][format!("node_modules/{PACKAGE}")];
    let version = entry["version"]
        .as_str()
        .filter(|version| !version.is_empty())
        .ok_or_else(|| format!("the lockfile pins no version of {PACKAGE}"))?;
    let sha512 = entry["integrity"]
        .as_str()
        .and_then(|integrity| integrity.strip_prefix("sha512-"))
        .and_then(|digest| {
            base64::engine::general_purpose::STANDARD
                .decode(digest)
                .ok()
        })
        .filter(|digest| digest.len() == 64)
        .ok_or_else(|| format!("the lockfile has no sha512 integrity for {PACKAGE}"))?;
    Ok((version.to_owned(), sha512))
}
