//! What an ACP agent writes to stderr, kept for error reports: its last few thousand characters,
//! with home paths, sign-in links and credentials taken out. Ported from
//! `packages/provider-acp/src/server/stderr.ts`.

use std::sync::LazyLock;

use regex::{NoExpand, Regex};
use tern_server_wire::schema::{js_trim, utf16_len};

/// How much of stderr is kept, in UTF-16 code units.
const ACP_STDERR_TAIL_MAX_CHARS: usize = 4_096;

/// JavaScript's `\s`.
const SPACE: &str =
    r"[\t-\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]";
/// JavaScript's `\S`.
const NON_SPACE: &str =
    r"[^\t-\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}]";

/// A pattern with `{s}` and `{S}` for JavaScript's `\s` and `\S`. Upstream's patterns are not
/// Unicode-aware: `\b` is ASCII, and `/i` folds ASCII letters only, so the case-insensitive parts
/// are written `(?i-u:...)`.
#[expect(
    clippy::expect_used,
    reason = "all callers pass fixed short literals and substitute only the two fixed whitespace classes"
)]
fn js_regex(pattern: &str) -> Regex {
    Regex::new(&pattern.replace("{s}", SPACE).replace("{S}", NON_SPACE)).expect("a valid pattern")
}

/// Each pattern, in the order upstream applies them, and what replaces its matches.
static REDACTIONS: LazyLock<[(Regex, &str); 6]> = LazyLock::new(|| {
    [
        (
            js_regex(r"(?i-u:https?://){S}*(?i-u:/pair#){S}*"),
            "[pairing-url]",
        ),
        (
            js_regex(r"(?i-u:https?://accounts\.google\.com){S}*"),
            "[sign-in-url]",
        ),
        (
            js_regex(r"(?-u:\b)(?i-u:bearer){s}+(?i-u:[a-z0-9._\-+=/])+"),
            "Bearer [redacted]",
        ),
        (
            js_regex(r"(?-u:\b)(?i-u:authorization:){s}*(?i-u:basic){s}+{S}+"),
            "Authorization: Basic [redacted]",
        ),
        (
            js_regex(r"(?-u:\b)(?i-u:x-api-key:){s}*{S}+"),
            "x-api-key: [redacted]",
        ),
        (
            js_regex(
                r"(?-u:\b)(?:sk-[A-Za-z0-9][A-Za-z0-9_-]{7,}|ghp_[A-Za-z0-9]+|xox[a-zA-Z]-[A-Za-z0-9-]+)(?-u:\b)",
            ),
            "[redacted]",
        ),
    ]
});

/// `appendAcpStderrTail`: `current` and `chunk`, cut to their last 4096 UTF-16 code units. A
/// surrogate pair the cut would split is left out, where JavaScript would keep its second half.
pub fn append_acp_stderr_tail(current: &str, chunk: &str) -> String {
    let next = format!("{current}{chunk}");
    let length = utf16_len(&next);
    if length <= ACP_STDERR_TAIL_MAX_CHARS {
        return next;
    }
    let mut skipped = 0;
    for (at, c) in next.char_indices() {
        if skipped >= length - ACP_STDERR_TAIL_MAX_CHARS {
            return next[at..].to_owned();
        }
        skipped += c.len_utf16();
    }
    String::new()
}

/// `sanitizeAcpStderrExcerpt`, with the home directories read from this process's environment.
pub fn sanitize_acp_stderr_excerpt(text: &str, home_directory: &str) -> String {
    let home = std::env::var("HOME").ok();
    let user_profile = std::env::var("USERPROFILE").ok();
    sanitize_acp_stderr_excerpt_with(
        text,
        home_directory,
        home.as_deref(),
        user_profile.as_deref(),
    )
}

/// `sanitizeAcpStderrExcerpt`: `text` without NULs, with each home directory written `~`, links
/// and credentials redacted, and trimmed. `home` and `user_profile` are the environment's `HOME`
/// and `USERPROFILE`.
pub fn sanitize_acp_stderr_excerpt_with(
    text: &str,
    home_directory: &str,
    home: Option<&str>,
    user_profile: Option<&str>,
) -> String {
    let mut result = text.replace('\0', "");
    let mut homes: Vec<&str> = Vec::new();
    for candidate in [home, user_profile, Some(home_directory)]
        .into_iter()
        .flatten()
    {
        if utf16_len(candidate) > 1 && !homes.contains(&candidate) {
            homes.push(candidate);
        }
    }
    for home in homes {
        result = result.replace(home, "~");
    }
    for (pattern, replacement) in REDACTIONS.iter() {
        result = pattern
            .replace_all(&result, NoExpand(replacement))
            .into_owned();
    }
    js_trim(&result).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_home_paths_pairing_urls_and_tokens_from_stderr_excerpts() {
        let excerpt = sanitize_acp_stderr_excerpt_with(
            &[
                "Invalid project config at /Users/ada/.cursor/cli.json",
                "Authorization: Bearer secret-token-value",
                "Sign in: https://accounts.google.com/o/oauth2/v2/auth?state=oauth-state-value",
                "Visit http://localhost:5733/pair#token=ABCDEF for pairing",
                "key=sk-abcdefghijklmnopqrstuv",
            ]
            .join("\n"),
            "/home/server",
            Some("/Users/ada"),
            None,
        );
        assert!(excerpt.contains("Invalid project config at ~/.cursor/cli.json"));
        assert!(excerpt.contains("Bearer [redacted]"));
        assert!(excerpt.contains("[pairing-url]"));
        assert!(excerpt.contains("[redacted]"));
        assert!(!excerpt.contains("secret-token-value"));
        assert!(!excerpt.contains("ABCDEF"));
        assert!(excerpt.contains("[sign-in-url]"));
        assert!(!excerpt.contains("oauth-state-value"));
        assert!(!excerpt.contains("sk-abcdefghijklmnopqrstuv"));
    }

    #[test]
    fn redacts_hyphenated_openai_project_keys_and_header_credentials() {
        let excerpt = sanitize_acp_stderr_excerpt_with(
            &[
                "openai=sk-proj-abcdefghijklmnopqrstuvwxyz012345",
                "svc=sk-svcacct-abcdefghijklmnopqrstuvwxyz012345",
                "anthropic=sk-ant-api03-abcdefghijklmnopqrstuvwxyz012345",
                "Authorization: Basic dXNlcjpwYXNz",
                "x-api-key: ant-api-key-value",
            ]
            .join("\n"),
            "/Users/ada",
            None,
            None,
        );
        assert!(excerpt.contains("[redacted]"));
        assert!(excerpt.contains("Authorization: Basic [redacted]"));
        assert!(excerpt.contains("x-api-key: [redacted]"));
        for secret in [
            "sk-proj-",
            "sk-svcacct-",
            "sk-ant-api03-",
            "abcdefghijklmnopqrstuvwxyz012345",
            "dXNlcjpwYXNz",
            "ant-api-key-value",
        ] {
            assert!(!excerpt.contains(secret), "{secret}");
        }
    }

    #[test]
    fn redacts_the_whole_key_when_its_body_contains_underscores() {
        let excerpt = sanitize_acp_stderr_excerpt_with(
            "anthropic=sk-ant-api03-AbCdEf_GhIjKlMnOpQr-StUvWx_yz0123456789-AA\nopenai=sk-proj-AbCdEfGhIj_KlMnOpQrStUv-WxYz_0123456789",
            "/Users/ada",
            None,
            None,
        );
        assert_eq!(excerpt, "anthropic=[redacted]\nopenai=[redacted]");
    }

    #[test]
    fn matches_as_javascript_does_around_unicode() {
        // `\b` is ASCII, so a key right after a non-ASCII letter still starts at a boundary.
        let excerpt =
            sanitize_acp_stderr_excerpt_with("\u{E9}sk-abcdefghij\u{FEFF}", "/x", None, None);
        assert_eq!(excerpt, "\u{E9}[redacted]");
        // The Kelvin sign is not an ASCII `k`.
        let excerpt = sanitize_acp_stderr_excerpt_with("x-api-\u{212A}ey: v", "/x", None, None);
        assert_eq!(excerpt, "x-api-\u{212A}ey: v");
    }

    #[test]
    fn keeps_the_last_4096_code_units() {
        let tail = append_acp_stderr_tail(&"a".repeat(4_000), &"b".repeat(100));
        assert_eq!(utf16_len(&tail), 4_096);
        assert!(tail.starts_with("aaa") && tail.ends_with('b'));
        assert_eq!(append_acp_stderr_tail("a", "b"), "ab");
        let tail = append_acp_stderr_tail(&format!("a\u{1F600}{}", "c".repeat(4_095)), "");
        assert_eq!(tail, "c".repeat(4_095));
    }
}
