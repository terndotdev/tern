//! Credentials in running text: a script, a page of instructions, a command or a URL. Each is
//! known by its own form or by what it is written next to.

use std::ops::Range;
use std::sync::LazyLock;

use regex::{Regex, bytes};

use super::{is_credential, is_literal, names_credential};

/// Keys and tokens services hand out, by the forms they document.
const TOKENS: &str = concat!(
    r"sk-[A-Za-z0-9_-]{20,}",
    r"|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|glpat-[A-Za-z0-9_-]{16,}",
    r"|xox[abeprs]-[A-Za-z0-9-]{10,}|(?:AKIA|ASIA)[0-9A-Z]{16}|AIza[0-9A-Za-z_-]{30,}",
    r"|ya29\.[A-Za-z0-9_-]{20,}|1//0[A-Za-z0-9_-]{20,}|npm_[A-Za-z0-9]{30,}|hf_[A-Za-z0-9]{30,}",
    r"|eyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}",
    r"|AGE-SECRET-KEY-1[0-9A-Z]{20,}|\b[0-9]{8,10}:[A-Za-z0-9_-]{35}\b",
    r"|hooks\.slack\.com/[a-z]+/[A-Za-z0-9/]{20,}|discord(?:app)?\.com/api/webhooks/[\w/-]{20,}",
    // A key goes with all of its lines, also when its end is missing.
    r"|-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----(?s:.*?)",
    r"(?:-----END [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----|\z)",
    r"|PuTTY-User-Key-File-[0-9]:(?s:.*)",
);

/// What is written where a credential was.
const REMOVED: &str = "<removed>";

/// How much a value next to a name has to look like a credential.
#[derive(Clone, Copy, PartialEq)]
enum Sure {
    /// Nothing else is written there.
    Yes,
    /// Code has a variable there as often, which holds no digit or hyphen in most cases.
    Coded,
    /// Prose has a word there as often.
    Opaque,
}

/// What a credential is written next to. `name` has to name one, `out` is what to take out, and
/// `value` in it is the credential when there is more to take out. In a pattern, `NAME` is a
/// field's name, `UPPER` a variable's, `WORD` a value and `Q` a quotation mark.
const RULES: [(Sure, &str); 16] = [
    // `https://user:password@host`
    (Sure::Yes, r"://(?P<out>[^/\s:@Q]*:(?P<value>[^/\s?#Q]+)@)"),
    // `https://host/?token=…`
    (Sure::Yes, r"[?&](?P<name>NAME)=(?P<out>WORD)"),
    // `Authorization: Bearer …`, `headers["Authorization"] = "Bearer …"`
    (
        Sure::Yes,
        r"authorization[Q\])\\]{0,3}\s*[:=,]\s*\\?[Q]?(?:bearer|basic|token)\s+(?P<out>WORD)",
    ),
    (Sure::Yes, r"(?m)(?:^|[:=,Q]\s*)bearer\s+(?P<out>WORD)"),
    (Sure::Opaque, r"\b(?:bearer|basic)\s+(?P<out>WORD)"),
    // `-H 'X-Api-Key: …'`, `"Cookie: a=…; b=…"`
    (Sure::Yes, r"[Q](?P<name>NAME):\s*(?P<out>WORD)"),
    (Sure::Yes, r"[Q](?:set-)?cookie:\s*(?P<out>[^Q\n]+)"),
    // `apiKey: "…"`, `const token: string = '…'`, `"secret" => "…"`, but not a word in
    // backticks after a colon.
    (
        Sure::Yes,
        r"(?P<name>NAME)[Q\])\\]{0,3}(?:\s*:\s*\w+)?\s*(?::=|=>|[:=])\s*\\?[\x22'](?P<out>[^\sQ\\]+)",
    ),
    // `export API_KEY=…`, `PASSPHRASE="… … …"`
    (Sure::Yes, r"(?P<name>UPPER)=(?P<out>WORD)"),
    (Sure::Yes, r"(?P<name>UPPER)=\\?[Q](?P<out>[^Q\n\\]+)"),
    // `set -gx API_KEY …`, `setx API_KEY …`
    (
        Sure::Yes,
        r"\bsetx?\s+(?:-\w+\s+)*(?P<name>UPPER)\s+[Q]?(?P<out>WORD)",
    ),
    // `connect(password=…)`, `//registry.npmjs.org/:_authToken=…`
    (
        Sure::Coded,
        r"(?m)(?:^|[\s;:(Q])(?P<name>NAME)=(?P<out>WORD)",
    ),
    // `password: …` on a line of its own, as YAML and INI files have it.
    (
        Sure::Yes,
        r"(?m)^\s*(?:-\s+)?(?P<name>NAME)\s*[:=]\s*(?P<out>WORD)\s*$",
    ),
    // `--api-key …`, `--password=…`
    (
        Sure::Yes,
        r"(?m)(?:^|[\sQ])--?(?P<name>NAME)(?:=|\s+)[Q]?(?P<out>WORD)",
    ),
    // `curl -u user:…`, `curl -b session=…`
    (
        Sure::Yes,
        r"\bcurl\b[^\n]*?\s(?:(?:-\w*u|--user)[\s=]*[Q]?[^\s:Q]+:|-b\s*[Q]?[^\s=Q]+=)(?P<out>WORD)",
    ),
    // `<password>…</password>`
    (Sure::Yes, r"<(?P<name>NAME)>\s*(?P<out>WORD)\s*</"),
];

/// What a name that [`names_credential`] holds of one has in it.
const NAMES: &str = concat!(
    "(?:(?:api|access|auth|private|signing|encryption)[_-]?key|authorization|bearer|cookie",
    "|credential|jwt|pass|pwd|secret|token)",
);

/// The rule as a regular expression.
fn spelled(rule: &str) -> String {
    let upper = NAMES.to_ascii_uppercase().replace("[_-]?", "_?");
    let rule = rule
        .replace("NAME", &format!(r"[\w-]*{NAMES}[\w-]*"))
        .replace("UPPER", &format!("(?-i:[A-Z0-9_]*{upper}[A-Z0-9_]*)"))
        .replace("WORD", r"[^\sQ;&|<>,()\[\]{}\\]+")
        .replace('Q', "\"'`");
    format!("(?i){rule}")
}

#[expect(
    clippy::expect_used,
    reason = "every pattern is a constant that the tests below compile"
)]
fn compiled(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a constant pattern")
}

static TOKEN: LazyLock<Regex> = LazyLock::new(|| compiled(TOKENS));
#[expect(clippy::expect_used, reason = "the same constant TOKEN compiles")]
static TOKEN_BYTES: LazyLock<bytes::Regex> =
    LazyLock::new(|| bytes::Regex::new(TOKENS).expect("a constant pattern"));
static WRITTEN: LazyLock<Vec<(Sure, Regex)>> = LazyLock::new(|| {
    (RULES.iter())
        .map(|(sure, rule)| (*sure, compiled(&spelled(rule))))
        .collect()
});

/// Whether bytes hold something with the form of a credential.
pub fn holds_token(content: &[u8]) -> bool {
    TOKEN_BYTES.is_match(content)
}

/// Whether a file holds a credential, by its form or by what it is written next to.
pub fn holds_credential(content: &[u8]) -> bool {
    // Short values are examples, or words in a sentence.
    const LEAST: usize = 6;
    if let [0xff, 0xfe, rest @ ..] = content {
        // As Windows PowerShell writes a file.
        let (units, _) = rest.as_chunks();
        let units: Vec<u16> = units.iter().map(|unit| u16::from_le_bytes(*unit)).collect();
        return !credentials(&String::from_utf16_lossy(&units), LEAST).is_empty();
    }
    // What is not text has nothing written next to anything.
    holds_token(content)
        || !content.contains(&0)
            && !credentials(&String::from_utf8_lossy(content), LEAST).is_empty()
}

/// `text` without the credentials in it, `None` when it holds none. [`REMOVED`] is where each
/// was, so nothing else ends up in its place.
pub fn scrubbed(text: &str) -> Option<String> {
    let found = credentials(text, 1);
    if found.is_empty() {
        return None;
    }
    let mut clean = String::with_capacity(text.len());
    let mut at = 0;
    for out in found {
        if out.start >= at {
            clean.push_str(&text[at..out.start]);
            // An address is whole without its user.
            if !text[..out.end].ends_with('@') {
                clean.push_str(REMOVED);
            }
        }
        at = at.max(whole(text, &out));
    }
    clean.push_str(&text[at..]);
    Some(clean)
}

/// Where the value that holds `out` ends: a password may go on after a character that ends a
/// word in most places.
fn whole(text: &str, out: &Range<usize>) -> usize {
    let (before, after) = (&text[..out.start], &text[out.end..]);
    let end = match before.chars().next_back() {
        // The next field of a URL is not part of it.
        Some('=') if before.rfind(['?', '&']) > before.rfind(char::is_whitespace) => {
            after.find(|c: char| c.is_whitespace() || "&\"'`".contains(c))
        }
        Some(quote @ ('"' | '\'' | '`')) => after.find(quote),
        _ if text[..out.end].ends_with('@') => Some(0),
        _ => after.find(|c: char| c.is_whitespace() || "\"'`".contains(c)),
    };
    out.end + end.unwrap_or(after.len())
}

/// Where the credentials in `text` are, in order. One next to a name is at least `least` long.
fn credentials(text: &str, least: usize) -> Vec<Range<usize>> {
    let mut found: Vec<_> = TOKEN.find_iter(text).map(|token| token.range()).collect();
    for (sure, rule) in WRITTEN.iter() {
        for written in rule.captures_iter(text) {
            let Some(out) = written.name("out") else {
                continue;
            };
            let value = written.name("value").unwrap_or(out);
            // Instructions write `user:password@host`; an address in a setting is in use.
            let in_setting = least == 1;
            let in_use = in_setting && written.name("value").is_some();
            let before = text[..value.start()].chars().next_back();
            // `token=get_token()`, `secret=prefix-${NAME}`.
            let after = &text[value.end()..];
            let goes_on = after.starts_with(['(', '[', '{', '<']) && !after.starts_with("</");
            let value = value.as_str();
            // The next option, or the rest of a path: `secrets::read`.
            let is_next = value.starts_with('-') && before.is_some_and(char::is_whitespace)
                || value.starts_with(':') && before == Some(':');
            let secret = match written.name("name") {
                Some(name) => is_credential(name.as_str(), value),
                None => is_literal(value),
            };
            let enough = match sure {
                Sure::Yes => true,
                Sure::Coded => value.contains(|c: char| c.is_ascii_digit() || c == '-'),
                Sure::Opaque => {
                    value.len() >= 8
                        && value.contains(|c: char| c.is_ascii_digit())
                        && value.contains(|c: char| c.is_ascii_alphabetic())
                }
            };
            if secret
                && enough
                && !goes_on
                && value.len() >= least
                && !is_next
                && (in_use || !stands_in(value, in_setting))
            {
                found.push(out.range());
            }
        }
    }
    found.sort_by_key(|range| range.start);
    found
}

/// Whether instructions or code write `value` where a credential goes: `YOUR_API_KEY`,
/// `self.token`, `string`. An `example` in a setting may be the one in use.
fn stands_in(value: &str, in_setting: bool) -> bool {
    const PARTS: [&str; 9] = [
        "...",
        "…",
        "***",
        "changeme",
        "example",
        "placeholder",
        "redacted",
        "xxx",
        "your",
    ];
    const WORDS: [&str; 18] = [
        "argument",
        "authentication",
        "authorization",
        "basic",
        "bearer",
        "boolean",
        "buffer",
        "header",
        "number",
        "object",
        "option",
        "optional",
        "parameter",
        "required",
        "string",
        "undefined",
        "value",
        "variable",
    ];
    let lower = value.to_lowercase();
    !in_setting && PARTS.iter().any(|part| lower.contains(part))
        || WORDS.contains(&lower.trim_end_matches(['.', ':', '!', '?']))
        || names_credential(value)
            && value
                .chars()
                .all(|c| c.is_ascii_alphabetic() || "_.:$".contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "sk-ant-fake00000000000000000000";

    #[test]
    fn a_token_is_known_by_its_form() {
        assert!(holds_token(KEY.as_bytes()));
        assert!(holds_token(b"\xff ghp_aaaaaaaaaaaaaaaaaaaaaaaa"));
        assert!(holds_token(b"-----BEGIN OPENSSH PRIVATE KEY-----"));
        assert!(holds_token(
            b"curl https://hooks.slack.com/services/T00000000/B00000000/fakefakefakefake"
        ));
        assert!(!holds_token(b"set sk-ant-... or ghp_xxx in your shell"));
    }

    #[test]
    fn a_credential_is_known_by_what_it_is_written_next_to() {
        for text in [
            "curl -H 'Authorization: Bearer opaque-hook-secret' https://x",
            r#"headers["Authorization"] = "Basic dXNlcjpwYXNz""#,
            r#"xhr.setRequestHeader("Authorization", "token opaquevalue")"#,
            r#"{ "command": "curl -H \"Authorization: Bearer opaquevalue\"" }"#,
            "Send it with bearer a1b2c3d4e5.",
            "auth = f\"Bearer opaquevalue\"",
            "curl -H \"X-Api-Key: opaquevalue\"",
            "curl --cookie-jar x -H 'Cookie: a=1; session=opaque'",
            "curl -su al:opaquevalue https://x",
            "curl https://x -b sid=opaquevalue",
            "export SLACK_TOKEN=opaquevalue",
            "PASSPHRASE='correct horse battery'",
            "set -gx OPENAI_API_KEY opaquevalue",
            "$env:API_KEY = \"opaquevalue\"",
            "const apiKey: string = 'opaquevalue';",
            r#""clientSecret": "opaquevalue""#,
            "connect(host=h, password=hunter22)",
            "db:\n  user: al\n  password: hunter22\n",
            "tool --api-key opaquevalue",
            "tool --password=opaquevalue",
            "open 'https://x/hook?a=1&token=opaquevalue'",
            "psql postgres://al:opaquevalue@db/app",
            "<password>opaquevalue</password>",
            "DB_PASS=opaquevalue",
            "password: opaquevalue",
            "password: 12345678",
            "export DB_PASSWORD=12345678",
            "curl -u al:12345678 https://x",
        ] {
            assert!(holds_credential(text.as_bytes()), "{text}");
        }
        let powershell: Vec<u8> = "\u{feff}$token = 'opaquevalue'"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert!(holds_credential(&powershell));
    }

    #[test]
    fn instructions_and_code_about_credentials_hold_none() {
        for text in [
            "Basic checks reduce token usage. Never print a secret or the password.",
            "Bearer tokens go in the Authorization header. Bearer authentication is required.",
            "curl -H 'Authorization: Bearer $TOKEN' -H \"X-Api-Key: ${KEY}\" -u \"$USER:$PASS\"",
            "Authorization: Bearer <token>, or Authorization: Bearer YOUR_API_KEY",
            "export API_KEY=your-api-key; TOKEN=$(cat file); SECRET=\"$1\"",
            "token = os.environ[\"TOKEN\"]\nclient = Client(api_key=api_key, token=self.token)",
            "password = getpass()\nsecret = read_secret(name)\ntoken: str\nmax_tokens: 4096",
            "function login(password: string, token?: string) { return token; }",
            r#"{ "token": "string", "tokenType": "bearer", "password": "The password to use" }"#,
            "Pass --token <token> or --password PASSWORD. The --secret option is required.",
            "psql postgres://user:password@localhost/app",
            "Once the checks pass: `watch_pull_request` waits for the merge.",
            "docker run --user 1000:1000 -e API_KEY image",
            "max_tokens: 128000\nTOKEN_BUDGET=128000\ncd $PWD && git diff --bypass=everything",
            "https://host/callback?token={token}&secret=..., as `secrets::persist_all` does",
        ] {
            assert_eq!(
                credentials(text, 6)
                    .into_iter()
                    .map(|found| &text[found])
                    .collect::<Vec<_>>(),
                [""; 0],
                "{text}"
            );
        }
        assert!(!holds_credential(b"\x89PNG\0token='opaquevalue'"));
    }

    #[test]
    fn a_text_loses_its_credentials_and_keeps_its_words() {
        for (text, clean) in [
            ("Basic checks. Reduce token usage.", None),
            (
                "curl -u al:pw -H 'Authorization: Bearer abc' https://me:pw@x?token=a&b=1",
                Some(
                    "curl -u al:<removed> -H 'Authorization: Bearer <removed>' \
                     https://x?token=<removed>&b=1",
                ),
            ),
            ("Bearer abc", Some("Bearer <removed>")),
            (
                "한국어 --token 비밀값 끝",
                Some("한국어 --token <removed> 끝"),
            ),
            // All of a value goes, whatever is in it.
            (
                "db --password 'a1;b(c) d' --password a1&b,c -q",
                Some("db --password '<removed>' --password <removed> -q"),
            ),
            (
                "db --password changeme --token=-a1",
                Some("db --password <removed> --token=<removed>"),
            ),
            ("https://me:p@ss@x/a", Some("https://x/a")),
            ("https://me:password@x/a", Some("https://x/a")),
            (
                "-----BEGIN RSA PRIVATE KEY-----\nMIIfake\n-----END RSA PRIVATE KEY-----\nhost x",
                Some("<removed>\nhost x"),
            ),
            (
                "-----BEGIN PRIVATE KEY-----\nMIIfake\nfake",
                Some("<removed>"),
            ),
        ] {
            assert_eq!(scrubbed(text).as_deref(), clean, "{text}");
            // A second look, as an import takes, finds nothing more.
            assert_eq!(scrubbed(clean.unwrap_or(text)), None, "{text}");
        }
        let used = scrubbed(&format!("use {KEY}"));
        assert_eq!(used.as_deref(), Some("use <removed>"));
    }
}
