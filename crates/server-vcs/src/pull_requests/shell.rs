//! The shell commands an agent runs that open, push to or merge a pull request
//! (`changeRequestsCreatedBy`, `isPushCommand` and their helpers in `PullRequestSyncReactor.ts`,
//! `isChangeRequestCloseCommand` and `changeRequestsClosedBy` in `sourceControlDefinitions.ts`),
//! for GitHub's `gh`, the one forge own mode ports.
//!
//! Upstream's expressions use lookbehind, lookahead and backreferences, which Rust's `regex` has
//! none of; the checks they make are written out around plainer expressions.

#![warn(clippy::expect_used)]

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;

use super::{Key, normalize_key};

/// Where a shell starts a command, past `NAME=value` assignments and wrappers like `timeout 60`
/// (`COMMAND_START`).
const COMMAND_START: &str = r"(?:^|[;&|({`\n]|(?-u:\b)(?:do|then|else)\s)\s*(?:(?:[0-9A-Za-z_]+=\S*|env|time|nohup|timeout\s+\S+)\s+)*";

/// GitHub's `changeRequestCreateCommand` (`new` is gh's alias for `create`).
const CREATE: &str = r"(?-u:\b)gh\s+pr\s+(?:create|new)(?-u:\b)";
/// GitHub's `changeRequestCloseCommand`.
const CLOSE: &str = r"(?-u:\b)gh\s+(?:pr\s+(?:merge|close)|stack\s+merge)(?-u:\b)";

#[expect(
    clippy::expect_used,
    reason = "CREATE uses balanced subcommand alternatives and supported ASCII word boundaries"
)]
static CREATE_COMMAND: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(CREATE).expect("a valid regex"));
#[expect(
    clippy::expect_used,
    reason = "COMMAND_START ends in a closed repetition and CREATE starts with a complete ASCII word boundary, so concatenation cannot join partial regex tokens"
)]
static CREATE_RUN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!("{COMMAND_START}{CREATE}")).expect("a valid regex"));
#[expect(
    clippy::expect_used,
    reason = "CLOSE uses balanced command alternatives and supported ASCII word boundaries"
)]
static CLOSE_COMMAND: LazyLock<Regex> = LazyLock::new(|| Regex::new(CLOSE).expect("a valid regex"));
#[expect(
    clippy::expect_used,
    reason = "COMMAND_START ends in a closed repetition and the fixed suffix starts its own balanced group of four push alternatives"
)]
static PUSH_RUN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&format!(
        r"{COMMAND_START}(?:git(?:\s+-[cC]\s+\S+)*\s+push|gh\s+stack\s+(?:push|submit)|cafe\s+stack\s+submit|jj\s+git\s+push)"
    ))
    .expect("a valid regex")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed anchors enclose balanced optional path and shell groups and a capture of whitespace or non-whitespace"
)]
static SHELL_WRAPPER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:\S*/)?(?:ba|z|da|k)?sh\s+-l?c\s+([\s\S]*)$").expect("a valid regex")
});
#[expect(
    clippy::expect_used,
    reason = "each of the four fixed alternatives has a balanced capture and the literal backslashes are escaped"
)]
static SHELL_WORD_PIECE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#""((?:\\[\s\S]|[^"\\])*)"|'([^']*)'|\\([\s\S])|(\S)"#).expect("a valid regex")
});
#[expect(
    clippy::expect_used,
    reason = "the fixed alternatives use literal ampersands, escaped pipes and a balanced separator class"
)]
static COMMAND_SEPARATOR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"&&|\|\||[;|\n]").expect("a valid regex"));
/// Commands that print other change requests' URLs (`LISTS_CHANGE_REQUESTS`).
#[expect(
    clippy::expect_used,
    reason = "the fixed gh and glab alternatives are balanced noncapturing groups with supported ASCII word boundaries"
)]
static LISTS_CHANGE_REQUESTS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?-u:\b)(?:gh\s+(?:pr\s+(?:list|status)|search\s+prs|api)|glab\s+(?:mr\s+list|api))(?-u:\b)",
    )
    .expect("a valid regex")
});
#[expect(
    clippy::expect_used,
    reason = "the supported multiline flag applies to fixed line anchors around horizontal whitespace and a balanced URL capture"
)]
static URL_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^[ \t]*(https?://\S+)[ \t]*$").expect("a valid regex"));

/// The ends of `regex`'s matches in `text` that the end of the text or one of `follow` comes
/// after, as `(?=$|[...])` after the expression keeps them. A match the check refuses is tried
/// again one character on, as a JavaScript global search does.
fn matches_followed_by(regex: &Regex, text: &str, follow: &[char]) -> usize {
    let mut count = 0;
    let mut at = 0;
    while at <= text.len() {
        let Some(found) = regex.find_at(text, at) else {
            break;
        };
        let next = text[found.end()..].chars().next();
        if next.is_none_or(|c| c.is_whitespace() || follow.contains(&c)) {
            count += 1;
            at = if found.end() > found.start() {
                found.end()
            } else {
                found.end() + 1
            };
        } else {
            at = found.start()
                + text[found.start()..]
                    .chars()
                    .next()
                    .map_or(1, char::len_utf8);
        }
    }
    count
}

const COMMAND_END: &[char] = &[';', '&', '|', ')'];

fn create_count(code: &str) -> usize {
    matches_followed_by(&CREATE_RUN, code, COMMAND_END)
}

/// `shellScript`: the script a shell input runs, unwrapped from Codex's `sh -lc`.
fn shell_script(input: &str) -> String {
    let Some(wrapped) = SHELL_WRAPPER
        .captures(input)
        .and_then(|captures| captures.get(1))
        .map(|found| found.as_str())
        .filter(|wrapped| wrapped.starts_with('"') || wrapped.starts_with('\''))
    else {
        return input.to_owned();
    };
    #[expect(
        clippy::expect_used,
        reason = "an escaped literal backslash precedes a capture with a fixed class of four shell characters"
    )]
    static UNESCAPE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\\(["\\$`])"#).expect("a valid regex"));
    SHELL_WORD_PIECE
        .captures_iter(wrapped)
        .map(|piece| {
            if let Some(double) = piece.get(1) {
                UNESCAPE.replace_all(double.as_str(), "$1").into_owned()
            } else {
                piece
                    .get(2)
                    .or(piece.get(3))
                    .or(piece.get(4))
                    .map_or_else(String::new, |found| found.as_str().to_owned())
            }
        })
        .collect()
}

/// `heredocEnd`: where a heredoc opened at `at` ends, after its terminator line or at the end.
fn heredoc_end(script: &[char], at: usize) -> Option<usize> {
    // `<<-?[ \t]*(['"]?)(\w+)\1`, anchored at `at`.
    let mut index = at;
    if script.get(index) != Some(&'<') || script.get(index + 1) != Some(&'<') {
        return None;
    }
    index += 2;
    if script.get(index) == Some(&'-') {
        index += 1;
    }
    while matches!(script.get(index), Some(' ' | '\t')) {
        index += 1;
    }
    let quote = script
        .get(index)
        .copied()
        .filter(|c| *c == '\'' || *c == '"');
    if quote.is_some() {
        index += 1;
    }
    let tag_start = index;
    while script
        .get(index)
        .is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_')
    {
        index += 1;
    }
    if index == tag_start {
        return None;
    }
    let tag: String = script[tag_start..index].iter().collect();
    if let Some(quote) = quote {
        if script.get(index) != Some(&quote) {
            return None;
        }
        index += 1;
    }
    let find_newline = |from: usize| (from..script.len()).find(|i| script[*i] == '\n');
    let mut line_start = find_newline(index)?;
    loop {
        let line_end = find_newline(line_start + 1);
        let end = line_end.unwrap_or(script.len());
        let line: String = script[line_start + 1..end].iter().collect();
        if tern_server_wire::schema::js_trim(&line) == tag {
            return Some(end);
        }
        match line_end {
            Some(next) => line_start = next,
            None => return Some(script.len()),
        }
    }
}

/// `doubleQuoteEnd`: where a double-quoted string opened at `at` ends; a heredoc that `$(` opens
/// inside it is read first.
fn double_quote_end(script: &[char], at: usize) -> usize {
    let mut index = at + 1;
    while index < script.len() {
        match script[index] {
            '"' => return index + 1,
            '\\' => {
                index += 2;
                continue;
            }
            '$' if script.get(index + 1) == Some(&'(') => {
                let mut opener = index + 2;
                while opener < script.len() && !matches!(script[opener], '"' | '(' | ')') {
                    if script[opener] == '<' && script.get(opener + 1) == Some(&'<') {
                        break;
                    }
                    opener += 1;
                }
                index = heredoc_end(script, opener).unwrap_or(index + 2);
                continue;
            }
            _ => index += 1,
        }
    }
    script.len()
}

#[derive(Clone, Copy, PartialEq)]
enum Carried {
    Escape,
    Text,
    Heredoc,
}

/// `carriedText`: the text a script carries rather than runs (escapes, quoted strings, comments
/// and heredoc bodies), as `(start, end, kind)`, read left to right as the shell does.
fn carried_text(script: &[char]) -> Vec<(usize, usize, Carried)> {
    let mut pieces = Vec::new();
    let mut word_start = true;
    let mut index = 0;
    while index < script.len() {
        let c = script[index];
        let carry = |end: usize, kind: Carried, pieces: &mut Vec<_>| {
            pieces.push((index, end.min(script.len()), kind));
            end
        };
        if c == '\\' {
            index = carry(index + 2, Carried::Escape, &mut pieces);
            word_start = false;
        } else if c == '$' && script.get(index + 1) == Some(&'\'') {
            let mut end = index + 2;
            while end < script.len() && script[end] != '\'' {
                end += if script[end] == '\\' { 2 } else { 1 };
            }
            index = carry(end + 1, Carried::Text, &mut pieces);
            word_start = false;
        } else if c == '\'' {
            let close = (index + 1..script.len()).find(|i| script[*i] == '\'');
            index = carry(
                close.map_or(script.len(), |close| close + 1),
                Carried::Text,
                &mut pieces,
            );
            word_start = false;
        } else if c == '"' {
            index = carry(double_quote_end(script, index), Carried::Text, &mut pieces);
            word_start = false;
        } else if c == '#' && word_start {
            let line_end = (index..script.len()).find(|i| script[*i] == '\n');
            index = carry(line_end.unwrap_or(script.len()), Carried::Text, &mut pieces);
            word_start = false;
        } else {
            let end = if c == '<' {
                heredoc_end(script, index)
            } else {
                None
            };
            if let Some(end) = end {
                index = carry(end, Carried::Heredoc, &mut pieces);
                word_start = false;
            } else {
                word_start = c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(');
                index += 1;
            }
        }
    }
    pieces
}

/// `replaceCarriedText`.
fn replace_carried(
    script: &str,
    replace: impl Fn(&[char], usize, usize, Carried) -> String,
) -> String {
    let chars: Vec<char> = script.chars().collect();
    let mut result = String::new();
    let mut index = 0;
    for (start, end, kind) in carried_text(&chars) {
        result.extend(&chars[index.min(start)..start]);
        result.push_str(&replace(&chars, start, end, kind));
        index = end;
    }
    if index < chars.len() {
        result.extend(&chars[index..]);
    }
    result
}

/// `shellCode`: the commands a script runs, without the text it carries.
fn shell_code(script: &str) -> String {
    replace_carried(script, |chars, start, end, kind| match kind {
        Carried::Escape => chars[start..end].iter().collect(),
        Carried::Heredoc => "<<".to_owned(),
        Carried::Text => "''".to_owned(),
    })
}

/// `shellSegments`: a script split at the separators in its code, carried text intact.
fn shell_segments(script: &str) -> Vec<String> {
    let masked = replace_carried(script, |_, start, end, _| "_".repeat(end - start));
    let chars: Vec<char> = script.chars().collect();
    // The mask keeps every character's place, so its byte offsets map to character offsets.
    let masked_chars: Vec<char> = masked.chars().collect();
    let masked_text: String = masked_chars.iter().collect();
    let char_at = |byte: usize| masked_text[..byte].chars().count();
    let mut segments = Vec::new();
    let mut start = 0;
    for separator in COMMAND_SEPARATOR.find_iter(&masked_text) {
        let (from, to) = (char_at(separator.start()), char_at(separator.end()));
        segments.push(chars[start..from.min(chars.len())].iter().collect());
        start = to;
    }
    segments.push(chars[start.min(chars.len())..].iter().collect());
    segments
}

/// `isPushCommand`: a push, directly or through a stack tool, that can start checks.
pub fn is_push_command(input: &str) -> bool {
    matches_followed_by(&PUSH_RUN, &shell_code(&shell_script(input)), COMMAND_END) > 0
}

/// `isChangeRequestCloseCommand`.
pub fn is_close_command(input: &str) -> bool {
    CLOSE_COMMAND.is_match(input)
}

/// GitHub's `parseChangeRequestUrl`: `https://<host>/<owner>/<repo>/pull/<n>`, with the
/// repository's web URL.
pub fn parse_pull_request_url(text: &str) -> Option<(Key, String)> {
    let url = url::Url::parse(text).ok()?;
    if url.scheme() != "https" && url.scheme() != "http" {
        return None;
    }
    let mut segments = url.path().strip_prefix('/')?.split('/');
    let (owner, name, pull, number) = (
        segments.next()?,
        segments.next()?,
        segments.next()?,
        segments.next()?,
    );
    if owner.is_empty() || name.is_empty() || pull != "pull" {
        return None;
    }
    let number: u64 = number
        .parse()
        .ok()
        .filter(|n| *n > 0 && *n <= 9_007_199_254_740_991)?;
    if !number.to_string().chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let host = url.host_str()?.to_lowercase();
    let origin = url.origin().ascii_serialization();
    Some((
        normalize_key(&host, &format!("{owner}/{name}"), number),
        format!("{origin}/{owner}/{name}"),
    ))
}

/// `siblingChangeRequestUrl`: another layer of the stack `url` belongs to.
pub fn sibling_url(url: &str, number: u64) -> Option<String> {
    if number < 1 {
        return None;
    }
    let (_, web_url) = parse_pull_request_url(url)?;
    Some(format!("{}/pull/{number}", web_url.trim_end_matches('/')))
}

/// `changeRequestsCreatedBy`: the pull requests a shell command opened, with their URLs: URLs on
/// lines of their own in the output of a command that runs `gh pr create`. One the command also
/// names existed before it ran; more URLs than create commands means something else printed
/// some, so none are taken.
pub fn created_by(input: &str, output: &str) -> Vec<(Key, String)> {
    if !CREATE_COMMAND.is_match(input) {
        return Vec::new();
    }
    let script = shell_script(input);
    let code = shell_code(&script);
    let creates = create_count(&code);
    if creates == 0 {
        return Vec::new();
    }
    let other_commands: Vec<&str> = COMMAND_SEPARATOR
        .split(&code)
        .filter(|part| create_count(part) == 0)
        .collect();
    if LISTS_CHANGE_REQUESTS.is_match(&other_commands.join("\n")) {
        return Vec::new();
    }
    let other_script = shell_segments(&script)
        .into_iter()
        .filter(|segment| create_count(&shell_code(segment)) == 0)
        .collect::<Vec<_>>()
        .join("\n");
    let mut created: BTreeMap<String, (Key, String)> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for line in URL_LINE.captures_iter(output) {
        let url = line.get(1).map_or("", |found| found.as_str());
        let Some((key, _)) = parse_pull_request_url(url) else {
            continue;
        };
        // Quoted text in the other commands counts, as in `printf '.../pull/12'`.
        if names_number(&other_script, key.number) {
            continue;
        }
        let text = key.text();
        if !created.contains_key(&text) {
            order.push(text.clone());
        }
        created.insert(text, (key, url.to_owned()));
    }
    if created.len() > creates {
        return Vec::new();
    }
    order
        .into_iter()
        .filter_map(|text| created.remove(&text))
        .collect()
}

/// `(?:^|(?<=[\s#/=("']))<number>(?=$|[\s);&|/"'])`.
fn names_number(text: &str, number: u64) -> bool {
    let needle = number.to_string();
    let before_ok = |c: char| c.is_whitespace() || matches!(c, '#' | '/' | '=' | '(' | '"' | '\'');
    let after_ok =
        |c: char| c.is_whitespace() || matches!(c, ')' | ';' | '&' | '|' | '/' | '"' | '\'');
    text.match_indices(&needle).any(|(at, _)| {
        text[..at].chars().next_back().is_none_or(before_ok)
            && text[at + needle.len()..]
                .chars()
                .next()
                .is_none_or(after_ok)
    })
}

/// The pull requests a merge or close command names, or `None` when one names none, as a bare
/// `gh pr merge` on the checked-out branch does (`changeRequestsClosedBy`'s "any").
pub fn closed_by(command: &str) -> Option<Vec<u64>> {
    let mut named = Vec::new();
    for found in CLOSE_COMMAND.find_iter(command) {
        let rest = &command[found.start()..];
        let args = rest.split([';', '&', '|', '\n']).next().unwrap_or_default();
        let mut target = None;
        for word in shell_words(args) {
            if let Word::Bare(bare) = &word
                && bare.starts_with('#')
                && !(bare.len() > 1 && bare[1..].chars().all(|c| c.is_ascii_digit()))
            {
                break;
            }
            let text = match word {
                Word::Quoted(text) => text,
                Word::Bare(bare) => unquote_bare(&bare),
            };
            if let Some(number) = named_change_request(&text) {
                target = Some(number);
                break;
            }
        }
        named.push(target?);
    }
    (!named.is_empty()).then_some(named)
}

enum Word {
    Quoted(String),
    Bare(String),
}

/// `SHELL_WORD`'s matches: a double- or single-quoted word (an unclosed one runs to the end), or
/// a bare word, which keeps a closed quote right after `=`.
fn shell_words(args: &str) -> Vec<Word> {
    let chars: Vec<char> = args.chars().collect();
    let mut words = Vec::new();
    let mut index = 0;
    let closed_quote = |from: usize| -> Option<usize> {
        let quote = chars[from];
        let mut at = from + 1;
        while at < chars.len() {
            if chars[at] == quote {
                return Some(at + 1);
            }
            at += if quote == '"' && chars[at] == '\\' {
                2
            } else {
                1
            };
        }
        None
    };
    while index < chars.len() {
        let c = chars[index];
        if c == '"' {
            let mut at = index + 1;
            let mut text = String::new();
            while at < chars.len() && chars[at] != '"' {
                if chars[at] == '\\' && at + 1 < chars.len() {
                    text.push(chars[at]);
                    text.push(chars[at + 1]);
                    at += 2;
                } else if chars[at] == '\\' {
                    break;
                } else {
                    text.push(chars[at]);
                    at += 1;
                }
            }
            if chars.get(at) == Some(&'"') {
                at += 1;
            }
            words.push(Word::Quoted(text));
            index = at;
        } else if c == '\'' {
            let close = (index + 1..chars.len()).find(|i| chars[*i] == '\'');
            let end = close.unwrap_or(chars.len());
            words.push(Word::Quoted(chars[index + 1..end].iter().collect()));
            index = close.map_or(chars.len(), |close| close + 1);
        } else if c.is_whitespace() {
            index += 1;
        } else {
            let start = index;
            loop {
                match chars.get(index) {
                    Some('\\') if index + 1 < chars.len() => index += 2,
                    Some(c) if !c.is_whitespace() && !matches!(c, '"' | '\'' | '\\') => index += 1,
                    _ => break,
                }
            }
            if index == start {
                // A lone backslash at the end matches nothing.
                index += 1;
                continue;
            }
            if chars[index - 1] == '='
                && matches!(chars.get(index), Some('"' | '\''))
                && let Some(end) = closed_quote(index)
            {
                index = end;
            }
            words.push(Word::Bare(chars[start..index].iter().collect()));
        }
    }
    words
}

/// `bare.replace(/\\([\s\S])|["']/g, "$1")`.
fn unquote_bare(bare: &str) -> String {
    let mut out = String::new();
    let mut chars = bare.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            }
            '"' | '\'' => {}
            c => out.push(c),
        }
    }
    out
}

/// `NAMED_CHANGE_REQUEST`: `#12`, `12`, `--id=12`, or a pull request's URL.
fn named_change_request(word: &str) -> Option<u64> {
    #[expect(
        clippy::expect_used,
        reason = "the fixed anchors enclose optional literal prefixes and a capture with an ordered ASCII digit range"
    )]
    static NUMBER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:--id=)?#?([0-9]+)$").expect("a valid regex"));
    #[expect(
        clippy::expect_used,
        reason = "the fixed anchors enclose balanced path alternatives followed by an ASCII digit capture and an optional literal slash"
    )]
    static URL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\S*/(?:pulls?|merge_requests)/([0-9]+)/?$").expect("a valid regex")
    });
    let found = NUMBER.captures(word).or_else(|| {
        (!word.starts_with('-'))
            .then(|| URL.captures(word))
            .flatten()
    })?;
    found.get(1)?.as_str().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_matching_requires_command_start_and_end() {
        assert!(CREATE_COMMAND.is_match("gh pr new"));
        assert!(!CREATE_COMMAND.is_match("agh pr create"));
        assert_eq!(
            create_count("if true; then env MODE=demo timeout 1 gh pr new; gh pr create)"),
            2
        );
        assert_eq!(create_count("echo gh pr create; gh pr create#suffix"), 0);
    }

    #[test]
    fn push_matching_accepts_git_flags_and_stack_tools() {
        for input in [
            "then time git -C demo -c demo.key=value push",
            "gh stack push",
            "gh stack submit",
            "cafe stack submit",
            "jj git push",
        ] {
            assert!(is_push_command(input), "{input}");
        }
        for input in ["echo git push", "git push#suffix", "gh stack submitted"] {
            assert!(!is_push_command(input), "{input}");
        }
    }

    #[test]
    fn a_shell_wrapper_joins_quoted_and_escaped_word_pieces() {
        assert_eq!(
            shell_script(r#" /bin/bash -lc "a\"b\\c\$d\`e\q"' kept'\!x"#),
            r#"a"b\c$d`e\q kept!x"#
        );
        assert_eq!(shell_script("sh -c 'a\nb'"), "a\nb");
        assert_eq!(shell_script("sh -c git push"), "sh -c git push");
    }

    #[test]
    fn shell_separators_skip_carried_text() {
        assert_eq!(
            shell_segments("a&&'b|c'||d;e|f\ng"),
            ["a", "'b|c'", "d", "e", "f", "g"]
        );
    }

    #[test]
    fn creation_links_only_standalone_urls_and_rejects_listing_output() {
        let url = "http://example.test/demo/project/pull/12";
        let output = format!("More at {url}\n\t{url} \t\n{url} more");
        let created = created_by("gh pr new", &output);
        assert_eq!(created.len(), 1);
        assert_eq!(created[0].1, url);
        assert!(created_by("gh pr new", &format!("More at {url}\n{url} more")).is_empty());

        for list in [
            "gh pr list",
            "gh pr status",
            "gh search prs",
            "gh api",
            "glab mr list",
            "glab api",
        ] {
            assert!(
                created_by(&format!("gh pr new && {list}"), url).is_empty(),
                "{list}"
            );
        }
    }

    #[test]
    fn close_matching_recognizes_whole_commands_and_target_words() {
        assert!(is_close_command("gh pr close 42"));
        assert!(is_close_command("gh stack merge"));
        assert!(!is_close_command("gh pr merger"));
        assert_eq!(
            closed_by(
                "gh pr close '--id=#0042'; gh stack merge /demo/project/pulls/7/; gh pr merge /demo/project/merge_requests/9"
            ),
            Some(vec![42, 7, 9])
        );
        assert_eq!(
            closed_by("gh pr close --body=https://example.test/demo/project/pull/12"),
            None
        );
    }

    #[test]
    fn a_create_command_links_the_url_it_printed() {
        let created = created_by(
            "gh pr create --fill",
            "Creating pull request\nhttps://github.com/acme/demo/pull/12\n",
        );
        assert_eq!(created.len(), 1);
        assert_eq!(created[0].0.text(), "github.com/acme/demo#12");
        assert!(
            created_by(
                "echo \"gh pr create\"",
                "https://github.com/acme/demo/pull/12"
            )
            .is_empty()
        );
        assert!(
            created_by(
                "gh pr view 12; gh pr create",
                "https://github.com/acme/demo/pull/12"
            )
            .is_empty()
        );
    }

    #[test]
    fn pushes_and_merges_are_told_apart_from_text() {
        assert!(is_push_command("git push -u origin feature"));
        assert!(is_push_command("/bin/zsh -lc 'cd x && git push'"));
        assert!(!is_push_command("echo 'git push'"));
        assert_eq!(closed_by("gh pr merge 19 --squash"), Some(vec![19]));
        assert_eq!(closed_by("gh pr merge --auto"), None);
        assert_eq!(
            closed_by("gh pr merge https://github.com/acme/demo/pull/7"),
            Some(vec![7])
        );
    }
}
