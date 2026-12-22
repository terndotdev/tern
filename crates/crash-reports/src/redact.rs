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

/// Names whose value is a secret.
const SECRET_NAMES: [&str; 10] = [
    "token",
    "secret",
    "passw",
    "authorization",
    "apikey",
    "api_key",
    "api-key",
    "cookie",
    "credential",
    "private_key",
];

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
        let text = match &self.home {
            Some(home) => without_home(text, home),
            None => text.to_owned(),
        };
        without_secrets(&without_url_details(&without_homes(&text)))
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
        .find([
            '/', '\\', '\n', '\r', '"', '\'', '`', ':', '<', '>', '|', '*', '?',
        ])
        .unwrap_or(rest.len());
    if rest[stop..].starts_with(['/', '\\']) {
        stop
    } else {
        rest[..stop].find(char::is_whitespace).unwrap_or(stop)
    }
}

/// `text` with each URL down to its scheme, host and path: a user's name and
/// password go before the host, and keys and tokens go in the query.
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
        let host = url.find(['/', '?', '#']).unwrap_or(url.len());
        let url = match url[..host].rfind('@') {
            Some(at) => &url[at + 1..],
            None => url,
        };
        match url.find(['?', '#']) {
            Some(details) => {
                kept.push_str(&url[..=details]);
                kept.push_str(HIDDEN);
            }
            None => kept.push_str(url),
        }
        rest = after;
    }
    kept + rest
}

/// `text` with each word that is a secret, or the value of a name that holds
/// one, hidden.
fn without_secrets(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    // The next word is a secret's value.
    let mut value = false;
    let mut rest = text;
    while !rest.is_empty() {
        let end = rest.find(ends_word).unwrap_or(rest.len());
        let (word, after) = rest.split_at(end);
        let lower = word.to_ascii_lowercase();
        let scheme = lower == "bearer" || (value && lower == "basic");
        if word.is_empty() || scheme {
            kept.push_str(word);
        } else if value || is_secret(word, &lower) {
            kept.push_str(HIDDEN);
            value = false;
        } else {
            kept.push_str(word);
        }
        let mut next = after.chars();
        let ended_by = next.next();
        kept.extend(ended_by);
        rest = next.as_str();
        // `token=` and `token: ` name a value. `token::` is a path in Rust, and
        // `token.rs:12` a line of a file.
        let names_value = match ended_by {
            Some('=') => true,
            Some(':') => !rest.starts_with(':') && !word.ends_with(".rs"),
            // `"token": `
            Some('"' | '\'') => rest.starts_with(':') || rest.starts_with('='),
            _ => false,
        };
        value |= scheme || (names_value && SECRET_NAMES.iter().any(|name| lower.contains(name)));
        if ended_by == Some('\n') {
            value = false;
        }
    }
    kept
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
            ("file:///Users/jo/a.html", "file://~/a.html"),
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
            (
                "Authorization: Bearer abc.def",
                "Authorization: Bearer [redacted]",
            ),
            ("authorization=Basic am86", "authorization=Basic [redacted]"),
            (
                r#"{"accessToken": "abc", "n": 1}"#,
                r#"{"accessToken": "[redacted]", "n": 1}"#,
            ),
            ("password=hunter2 next", "password=[redacted] next"),
            ("jo@example.com", "[redacted]"),
            (
                "thread 0a1b2c3d-0000-4000-8000-0a1b2c3d4e5f gone",
                "thread [redacted] gone",
            ),
            (
                "https://jo:pw@example.com/a?token=x&b=1 failed",
                "https://example.com/a?[redacted] failed",
            ),
        ] {
            assert_eq!(redact(text), shown, "{text}");
        }
    }

    #[test]
    fn a_backtrace_keeps_its_symbols() {
        let frames = "   3: tern_core::token::Token::parse::h0123456789abcdef\n             \
                      at ./crates/server-thread-commands-model/src/token.rs:12:5\n   \
                      4: <alloc::boxed::Box<F,A> as core::ops::function::FnOnce<Args>>::call_once\n";
        assert_eq!(redact(frames), frames);
    }
}
