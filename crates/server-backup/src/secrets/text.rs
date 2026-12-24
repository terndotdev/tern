//! Credentials in running text: a script, a page of instructions, a command or a URL. Each is
//! known by its own form or by what it is written next to.

use std::ops::Range;
use std::sync::LazyLock;

use regex::{Regex, bytes};

use super::{is_literal, names_credential};

/// Keys and tokens services hand out, by the forms they document.
const TOKENS: &str = concat!(
    r"sk-[A-Za-z0-9_-]{20,}",
    r"|gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,}|glpat-[A-Za-z0-9_-]{16,}",
    r"|xox[abeprs]-[A-Za-z0-9-]{10,}|(?:AKIA|ASIA)[0-9A-Z]{16}|AIza[0-9A-Za-z_-]{30,}",
    r"|ya29\.[A-Za-z0-9_-]{20,}|1//0[A-Za-z0-9_-]{20,}|npm_[A-Za-z0-9]{30,}|hf_[A-Za-z0-9]{30,}",
    r"|eyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}",
    r"|-----BEGIN [A-Z ]*PRIVATE KEY-----",
);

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
    (Sure::Yes, r"://(?P<out>[^/\s:@Q]*:(?P<value>[^/\s@Q]+)@)"),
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
    // `apiKey: "…"`, `const token: string = '…'`, `"secret" => "…"`
    (
        Sure::Yes,
        r"(?P<name>NAME)[Q\])\\]{0,3}(?:\s*:\s*\w+)?\s*(?::=|=>|[:=])\s*\\?[Q](?P<out>[^\sQ\\]+)",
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
        Sure::Coded,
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

const NAMES: &str = concat!(
    "(?:api[_-]?key|access[_-]?key|auth[_-]?key|private[_-]?key|authorization|cookie|credential",
    "|passphrase|passw(?:or)?d|secret|token)",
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

/// `text` without the credentials in it, `None` when it holds none.
pub fn scrubbed(text: &str) -> Option<String> {
    let found = credentials(text, 1);
    if found.is_empty() {
        return None;
    }
    let mut clean = String::with_capacity(text.len());
    let mut at = 0;
    for out in found {
        clean.push_str(text.get(at..out.start).unwrap_or_default());
        at = at.max(out.end);
    }
    clean.push_str(text.get(at..).unwrap_or_default());
    Some(clean)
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
            // `token=get_token()`, `secret=prefix-${NAME}`.
            let after = &text[value.end()..];
            let goes_on = after.starts_with(['(', '[', '{', '<']) && !after.starts_with("</");
            let named = (written.name("name")).is_none_or(|name| names_credential(name.as_str()));
            let value = value.as_str();
            let enough = match sure {
                Sure::Yes => true,
                Sure::Coded => value.contains(|c: char| c.is_ascii_digit() || c == '-'),
                Sure::Opaque => {
                    value.len() >= 8
                        && value.contains(|c: char| c.is_ascii_digit())
                        && value.contains(|c: char| c.is_ascii_alphabetic())
                }
            };
            if named
                && enough
                && !goes_on
                && value.len() >= least
                // The next option, or the rest of a path: `secrets::read`.
                && !value.starts_with(['-', ':'])
                && is_literal(value)
                && !stands_in(value)
            {
                found.push(out.range());
            }
        }
    }
    found.sort_by_key(|range| range.start);
    found
}

/// Whether instructions or code write `value` where a credential goes: `YOUR_API_KEY`,
/// `self.token`, `string`.
fn stands_in(value: &str) -> bool {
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
    const WORDS: [&str; 14] = [
        "argument",
        "authentication",
        "authorization",
        "basic",
        "bearer",
        "header",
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
    PARTS.iter().any(|part| lower.contains(part))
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
            "docker run --user 1000:1000 -e API_KEY image",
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
                Some("curl -u al: -H 'Authorization: Bearer ' https://x?token=&b=1"),
            ),
            ("Bearer abc", Some("Bearer ")),
            ("한국어 --token 비밀값 끝", Some("한국어 --token  끝")),
        ] {
            assert_eq!(scrubbed(text).as_deref(), clean, "{text}");
        }
        assert_eq!(scrubbed(&format!("use {KEY}")).as_deref(), Some("use "));
    }
}
