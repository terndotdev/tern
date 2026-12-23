//! Takes out of a report's text what could name the user or sign in as them.
//!
//! A report is built from facts that hold none of it (docs/crash-reports.md,
//! "What a report holds"), so this is the second line of defense, for what a
//! file path or a dependency's words bring along. It would rather hide too
//! much than too little.

use std::path::Path;

/// What stands in for something taken out.
const HIDDEN: &str = "[redacted]";

/// The folders that hold a home folder for each user, as paths of any OS
/// write them, the last one escaped as `Debug` prints it.
const HOMES: [&str; 4] = ["/users/", "/home/", r"\users\", r"\\users\\"];

/// How the credentials people paste most begin.
const SECRET_STARTS: [&str; 17] = [
    "sk-",
    "sk_",
    "pk_",
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "xox",
    "akia",
    "aiza",
    "ya29.",
    "eyj",
    "npm_",
    "lin_api_",
];

/// Names whose value is a secret, without the `_` or `-` they may have.
const SECRET_NAMES: [&str; 12] = [
    "token",
    "secret",
    "passw",
    "passphrase",
    "passcode",
    "pwd",
    "authorization",
    "apikey",
    "accesskey",
    "privatekey",
    "cookie",
    "credential",
];

/// How the files a backtrace names end, such as `token.rs:12`.
const SOURCES: [&str; 8] = [".rs", ".c", ".cc", ".cpp", ".h", ".m", ".mm", ".s"];

/// A run of letters and digits at least this long is taken for a key, an id
/// or a digest. The hashes Rust ends a symbol with are shorter.
const LONG: usize = 32;

/// Hides the home folder, other people's too, and anything that reads as a
/// credential, an address or an id.
#[derive(Debug, Clone, Default)]
pub struct Redactor {
    home: Option<String>,
}

impl Redactor {
    /// `home` is the user's home folder, which can be anywhere. The usual
    /// places are known without it.
    pub fn new(home: Option<&Path>) -> Self {
        Self {
            home: home
                // The root alone would turn every path into `~`.
                .filter(|home| home.components().count() > 1)
                .map(|home| home.display().to_string())
                .map(|home| home.trim_end_matches(['/', '\\']).to_owned())
                .filter(|home| !home.is_empty()),
        }
    }

    pub fn text(&self, text: &str) -> String {
        without_secrets(&without_url_details(&self.name(text)))
    }

    /// The name of a function, a library or a source file, which can be as
    /// long as an id and holds nothing of the user's but where a home folder
    /// is.
    pub(crate) fn name(&self, name: &str) -> String {
        match &self.home {
            Some(home) => without_homes(&without_home(name, home)),
            None => without_homes(name),
        }
    }
}

/// `text` with `home` as `~`, where a path goes on from it or ends there.
fn without_home(text: &str, home: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(home) {
        let after = &rest[at + home.len()..];
        kept.push_str(&rest[..at]);
        let goes_on =
            after.starts_with(|next: char| next.is_alphanumeric() || "-_.".contains(next));
        kept.push_str(if goes_on { home } else { "~" });
        rest = after;
    }
    kept + rest
}

/// `text` with every user's home folder as `~`, wherever it was built or ran.
fn without_homes(text: &str) -> String {
    let mut text = text.to_owned();
    for homes in HOMES {
        // ASCII lowercase keeps every byte where it was.
        let lower = text.to_ascii_lowercase();
        let mut kept = String::with_capacity(text.len());
        let mut from = 0;
        while let Some(found) = lower[from..].find(homes) {
            let at = from + found;
            let name = at + homes.len();
            let end = name + user_name_len(&text[name..]);
            if end == name {
                kept.push_str(&text[from..name]);
            } else {
                kept.push_str(without_drive(&text[from..at]));
                kept.push('~');
            }
            from = end;
        }
        kept.push_str(&text[from..]);
        text = kept;
    }
    text
}

/// `before` without the drive letter it ends in, such as `C:`.
fn without_drive(before: &str) -> &str {
    let mut chars = before.char_indices().rev();
    match (chars.next(), chars.next(), chars.next()) {
        (Some((_, ':')), Some((at, letter)), earlier)
            if letter.is_ascii_alphabetic()
                && earlier.is_none_or(|(_, earlier)| !earlier.is_alphanumeric()) =>
        {
            &before[..at]
        }
        _ => before,
    }
}

/// How long the user's name is that `rest` starts with. It may hold spaces,
/// so it goes on to the next separator when the line has one.
fn user_name_len(rest: &str) -> usize {
    let stop = rest
        .char_indices()
        .find(|&(at, c)| match c {
            // A quote ends the path, but `O'Brien` is a name.
            '\'' => !rest[at + 1..].starts_with(char::is_alphanumeric),
            _ => "/\\\n\r\"`:<>|*?".contains(c),
        })
        .map_or(rest.len(), |(at, _)| at);
    if rest[stop..].starts_with(['/', '\\']) {
        stop
    } else {
        rest[..stop].find(char::is_whitespace).unwrap_or(stop)
    }
}

/// `text` with each URL down to its scheme and host: a user's name and
/// password go before the host, and keys and tokens in the path and the query.
fn without_url_details(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let (before, after) = rest.split_at(at + "://".len());
        kept.push_str(before);
        let end = after
            .find(|c: char| c.is_whitespace() || "\"'`<>()".contains(c))
            .unwrap_or(after.len());
        let (url, after) = after.split_at(end);
        let (server, details) = url.split_at(url.find(['/', '?', '#']).unwrap_or(url.len()));
        let host = server.rsplit('@').next().unwrap_or(server);
        // A password that was not encoded can hold a `/`, and then the host is
        // not where it seems.
        if is_host(host) && !details.contains('@') {
            kept.push_str(host);
            if details.len() > 1 {
                kept.push('/');
                kept.push_str(HIDDEN);
            } else {
                kept.push_str(details);
            }
        } else {
            kept.push_str(HIDDEN);
        }
        rest = after;
    }
    kept + rest
}

/// Whether `text` is a host's name or address, with its port if it has one.
fn is_host(text: &str) -> bool {
    let (name, port) = text.split_once(':').unwrap_or((text, ""));
    port.bytes().all(|byte| byte.is_ascii_digit())
        && name
            .chars()
            // `~` stands for a home folder in a `file:` URL.
            .all(|c| c.is_alphanumeric() || "-_.~".contains(c))
}

/// `text` with each word that is a secret hidden, up to the first secret that
/// a name or a scheme leads to.
fn without_secrets(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let (word, after) = rest.split_at(rest.find(ends_word).unwrap_or(rest.len()));
        let lower = word.to_ascii_lowercase();
        kept.push_str(if is_secret(word, &lower) {
            HIDDEN
        } else {
            word
        });
        // It can hold spaces, quotes and line breaks, so where it ends cannot
        // be told and nothing after it is kept.
        if let Some(at) = secret_after(&lower, after) {
            return kept + &after[..at] + HIDDEN;
        }
        let mut next = after.chars();
        kept.extend(next.next());
        rest = next.as_str();
    }
    kept
}

/// Where in `after` the secret starts that `word`, in lowercase, leads to:
/// `token=`, `"token": `, `("token", `, `--token `, `Bearer ` and the first
/// line of a private key do.
fn secret_after(word: &str, after: &str) -> Option<usize> {
    let past = |from: usize, skipped: &str| {
        after[from..]
            .find(|c: char| !skipped.contains(c))
            .map(|at| from + at)
    };
    if word.starts_with("-----begin") {
        return past(0, "");
    }
    let bearer = word == "bearer";
    let name = word.replace(['_', '-'], "");
    // "api key: " ends in a word that says little by itself.
    let named = name == "key" || SECRET_NAMES.iter().any(|secret| name.contains(secret));
    if !bearer && !named {
        return None;
    }
    // The quote that closes the name, escaped in a string within another.
    let quoted = past(0, "\\\"'`")?;
    // `env["TOKEN"] = `
    let closed = past(quoted, "]")?;
    let spaced = past(closed, " \t")?;
    let leads = match after[spaced..].chars().next()? {
        '=' => true,
        // `token::` is a path in Rust, and `token.rs:12` a line of a file.
        ':' => !after[spaced..].starts_with("::") && !SOURCES.iter().any(|end| word.ends_with(end)),
        // Not `Box<[Token], Global>` in a backtrace.
        ',' => quoted > 0 && closed == quoted,
        _ => false,
    };
    if leads {
        past(spaced + 1, " \t")
    } else if (bearer || word.starts_with('-')) && spaced > closed {
        Some(spaced)
    } else {
        None
    }
}

fn ends_word(c: char) -> bool {
    c.is_whitespace() || "\"'`,;:()[]{}<>|/\\?&#=".contains(c)
}

fn is_secret(word: &str, lower: &str) -> bool {
    let starts_as_one =
        word.len() >= 12 && SECRET_STARTS.iter().any(|start| lower.starts_with(start));
    let address = word
        .split_once('@')
        .is_some_and(|(name, host)| !name.is_empty() && !host.is_empty());
    let long = word.split('.').any(|part| {
        part.len() >= LONG
            && part.contains(|c: char| c.is_ascii_digit())
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_+".contains(c))
    });
    starts_as_one || address || long
}

#[cfg(test)]
mod tests {
    use super::*;

    fn redact(text: &str) -> String {
        Redactor::new(Some(Path::new("/srv/people/jo"))).text(text)
    }

    #[test]
    fn a_home_folder_reads_as_a_tilde_on_every_os() {
        for (path, shown) in [
            ("/srv/people/jo/work/main.rs:3:1", "~/work/main.rs:3:1"),
            ("at /Users/jo.kim/.cargo/registry", "at ~/.cargo/registry"),
            ("(/home/jo/tern)", "(~/tern)"),
            (r"C:\Users\김 조\tern\main.rs", r"~\tern\main.rs"),
            (r"c:/users/Jo/tern", "~/tern"),
            (r#""C:\\Users\\Jo Kim\\tern""#, r#""~\\tern""#),
            ("no such folder: /Users/jo", "no such folder: ~"),
            ("file:///Users/jo/a.html", "file://~/[redacted]"),
            (r"D:\Users\Jo O'Brien\tern", r"~\tern"),
            ("in '/Users/jo'", "in '~'"),
        ] {
            assert_eq!(redact(path), shown, "{path}");
        }
    }

    #[test]
    fn a_folder_that_only_starts_like_the_home_is_not_cut_in_two() {
        assert_eq!(redact("/srv/people/john/a"), "/srv/people/john/a");
        // Each user's name goes, not only this user's.
        let home = Redactor::new(Some(Path::new("/Users/jo")));
        assert_eq!(home.text("/Users/john/a"), "~/a");
        // The root is nobody's home.
        assert_eq!(Redactor::new(Some(Path::new("/"))).text("/etc"), "/etc");
    }

    #[test]
    fn credentials_and_ids_are_hidden() {
        for (text, shown) in [
            ("key sk-ant-REDACTED!", "key [redacted]"),
            ("ghp_fakefakefakefake", "[redacted]"),
            ("jo@example.com", "[redacted]"),
            (
                "thread 0a1b2c3d-0000-4000-8000-0a1b2c3d4e5f gone",
                "thread [redacted] gone",
            ),
        ] {
            assert_eq!(redact(text), shown, "{text}");
        }
    }

    #[test]
    fn nothing_after_the_name_of_a_secret_is_kept() {
        for (text, shown) in [
            ("password=first/second third", "password=[redacted]"),
            ("API key: first second", "API key: [redacted]"),
            (
                r#"{"n": 1, "password": "first second", "m": 2}"#,
                r#"{"n": 1, "password": [redacted]"#,
            ),
            (
                r#""{\"access_token\": \"first\"}""#,
                r#""{\"access_token\": [redacted]"#,
            ),
            (
                "Login { secret: Some(\n    \"first\",\n) }",
                "Login { secret: [redacted]",
            ),
            (
                r#"[("x-api-key", "first")]"#,
                r#"[("x-api-key", [redacted]"#,
            ),
            (r#"env["TOKEN"] = "first""#, r#"env["TOKEN"] = [redacted]"#),
            ("tern --token first/second", "tern --token [redacted]"),
            ("Authorization: Basic am86/9=", "Authorization: [redacted]"),
            ("sent Bearer first/second", "sent Bearer [redacted]"),
            (
                "-----BEGIN PRIVATE KEY-----\nfirst/second",
                "-----BEGIN[redacted]",
            ),
        ] {
            assert_eq!(redact(text), shown, "{text}");
        }
        for text in ["no token", "the token:", "a token of 3 bytes"] {
            assert_eq!(redact(text), text);
        }
    }

    #[test]
    fn a_url_keeps_only_its_host() {
        for (text, shown) in [
            (
                "https://jo:pw@example.com/a?token=x&b=1 failed",
                "https://example.com/[redacted] failed",
            ),
            (
                "https://hooks.example.com/services/T0/first",
                "https://hooks.example.com/[redacted]",
            ),
            ("https://jo:first/second@example.com/", "https://[redacted]"),
            ("https://jo:first?second@example.com", "https://[redacted]"),
            ("ws://127.0.0.1:3773/", "ws://127.0.0.1:3773/"),
        ] {
            assert_eq!(redact(text), shown, "{text}");
        }
    }

    #[test]
    fn a_backtrace_keeps_its_symbols() {
        let frames = "   3: tern_core::token::Token::parse::h0123456789abcdef\n             \
                      at ./crates/server-thread-commands-model/src/token.rs:12:5\n             \
                      at ./vendor/cookie.c:33:1\n   \
                      5: drop<alloc::boxed::Box<[tern_core::Token], alloc::alloc::Global>>\n   \
                      4: <alloc::boxed::Box<F,A> as core::ops::function::FnOnce<Args>>::call_once\n";
        assert_eq!(redact(frames), frames);
    }
}
