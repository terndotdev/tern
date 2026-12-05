//! A comment's snippet in a watch's wake (`snippet`, `withoutMarkup` and `withoutTags` in
//! `pullRequestWatch.ts`): the body without HTML comments and the tags GitHub renders, with
//! whitespace collapsed, cut to 200 UTF-16 code units.
//!
//! Upstream finds code spans and tags with one regular expression that uses lookbehind and a
//! backreference, which Rust's `regex` has neither of, so the scan below reads the text the way
//! that expression matches it, left to right.

const SNIPPET_LENGTH: usize = 200;

/// `TAG_NAMES`: the tags GitHub renders, lowercase only (`Promise<T>` is a type argument).
const TAG_NAMES: &[&str] = &[
    "a",
    "abbr",
    "b",
    "blockquote",
    "br",
    "caption",
    "cite",
    "code",
    "dd",
    "del",
    "details",
    "div",
    "dl",
    "dt",
    "em",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "i",
    "img",
    "ins",
    "kbd",
    "li",
    "mark",
    "ol",
    "p",
    "picture",
    "pre",
    "q",
    "s",
    "samp",
    "small",
    "source",
    "span",
    "strike",
    "strong",
    "sub",
    "summary",
    "sup",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "tt",
    "ul",
    "var",
];

/// JavaScript's `\s`.
fn js_space(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

/// JavaScript's `\w`.
fn js_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// What `PROSE_MARKUP` matched at a position.
enum Markup {
    /// A code span; its tags stay literal.
    Code { end: usize },
    Tag {
        end: usize,
        name: String,
        closing: bool,
    },
}

/// A code span opened at `at`: a run of backticks no backtick precedes, closed by the first run
/// of the same length, with no blank line between.
fn code_span(chars: &[char], at: usize) -> Option<usize> {
    if chars.get(at) != Some(&'`') || (at > 0 && chars[at - 1] == '`') {
        return None;
    }
    let mut open_end = at;
    while chars.get(open_end) == Some(&'`') {
        open_end += 1;
    }
    let ticks = open_end - at;
    let mut index = open_end;
    while index < chars.len() {
        if chars[index] == '`' && chars[index - 1] != '`' {
            let mut run_end = index;
            while chars.get(run_end) == Some(&'`') {
                run_end += 1;
            }
            if run_end - index == ticks {
                return Some(run_end);
            }
        }
        // The content cannot cross a blank line.
        if chars[index] == '\n' {
            let mut next = index + 1;
            while matches!(chars.get(next), Some(' ' | '\t' | '\r')) {
                next += 1;
            }
            if chars.get(next) == Some(&'\n') {
                return None;
            }
        }
        index += 1;
    }
    None
}

/// A tag at `at`: `<`, an optional `/`, a known name followed by whitespace, `/` or `>`, then
/// attributes with quoted values, up to `>`.
fn tag(chars: &[char], at: usize) -> Option<Markup> {
    if chars.get(at) != Some(&'<') {
        return None;
    }
    let mut index = at + 1;
    let closing = chars.get(index) == Some(&'/');
    if closing {
        index += 1;
    }
    let name_start = index;
    while chars
        .get(index)
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    {
        index += 1;
    }
    let name: String = chars[name_start..index].iter().collect();
    if !TAG_NAMES.contains(&name.as_str()) {
        return None;
    }
    let next = *chars.get(index)?;
    if !(js_space(next) || next == '/' || next == '>') {
        return None;
    }
    while index < chars.len() {
        match chars[index] {
            '>' => {
                return Some(Markup::Tag {
                    end: index + 1,
                    name,
                    closing,
                });
            }
            '<' => return None,
            quote @ ('"' | '\'') => {
                let close = chars[index + 1..].iter().position(|c| *c == quote)?;
                index += close + 2;
            }
            _ => index += 1,
        }
    }
    None
}

/// The next match of `PROSE_MARKUP` at or after `from`, with where it starts.
fn next_markup(chars: &[char], from: usize) -> Option<(usize, Markup)> {
    (from..chars.len()).find_map(|at| {
        if let Some(end) = code_span(chars, at) {
            return Some((at, Markup::Code { end }));
        }
        tag(chars, at).map(|markup| (at, markup))
    })
}

/// `withoutTags`: each tag becomes a space, but an opener glued to an identifier (`Vec<code>`)
/// and its closer stay.
fn without_tags(prose: &str) -> String {
    let chars: Vec<char> = prose.chars().collect();
    let mut kept: std::collections::HashMap<String, usize> = Default::default();
    let mut text = String::new();
    let mut from = 0;
    let mut at = 0;
    while let Some((start, markup)) = next_markup(&chars, at) {
        match markup {
            Markup::Code { end } => at = end,
            Markup::Tag { end, name, closing } => {
                at = end;
                let held = kept.get(&name).copied().unwrap_or(0);
                if closing {
                    if held > 0 {
                        kept.insert(name, held - 1);
                        continue;
                    }
                } else if start > 0 && js_word(chars[start - 1]) {
                    kept.insert(name, held + 1);
                    continue;
                }
                text.extend(&chars[from..start]);
                text.push(' ');
                from = end;
            }
        }
    }
    text.extend(&chars[from..]);
    text
}

/// A fence's run (three or more backticks or tildes) after up to three spaces, and the rest.
fn fence(line: &str) -> Option<(&str, &str)> {
    let indent = line.len() - line.trim_start_matches(' ').len();
    if indent > 3 {
        return None;
    }
    let rest = &line[indent..];
    let mark = rest.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let run = rest.len() - rest.trim_start_matches(mark).len();
    (run >= 3).then(|| (&rest[..run], &rest[run..]))
}

/// `^(?: {4}| {0,3}\t)\s*\S`: an indented code line.
fn indented_code(line: &str) -> bool {
    let spaces = line.len() - line.trim_start_matches(' ').len();
    let rest = if spaces >= 4 {
        &line[4..]
    } else if line[spaces..].starts_with('\t') {
        &line[spaces + 1..]
    } else {
        return false;
    };
    rest.chars().any(|c| !js_space(c))
}

/// `withoutMarkup`: tags dropped from Markdown prose; fenced and indented code passes through.
fn without_markup(body: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut prose: Vec<&str> = Vec::new();
    let mut open_fence: Option<String> = None;
    let mut after_text = false;
    let flush = |prose: &mut Vec<&str>, parts: &mut Vec<String>| {
        if !prose.is_empty() {
            parts.push(without_tags(&prose.join("\n")));
        }
        prose.clear();
    };
    for line in body.split('\n') {
        if let Some(opened) = &open_fence {
            let closer = fence(line).filter(|(_, rest)| {
                let rest = rest.strip_suffix('\r').unwrap_or(rest);
                rest.chars().all(|c| c == ' ' || c == '\t')
            });
            if let Some((run, _)) = closer
                && run.chars().next() == opened.chars().next()
                && run.len() >= opened.len()
            {
                open_fence = None;
            }
            flush(&mut prose, &mut parts);
            parts.push(line.to_owned());
            after_text = false;
            continue;
        }
        let opener =
            fence(line).filter(|(run, rest)| !(run.starts_with('`') && rest.contains('`')));
        if let Some((run, _)) = opener {
            open_fence = Some(run.to_owned());
            flush(&mut prose, &mut parts);
            parts.push(line.to_owned());
            after_text = false;
        } else if !after_text && indented_code(line) {
            // Indented code needs a blank line before it; after text the indent continues it.
            flush(&mut prose, &mut parts);
            parts.push(line.to_owned());
            after_text = false;
        } else {
            prose.push(line);
            after_text = !tern_server_wire::schema::js_trim(line).is_empty();
        }
    }
    flush(&mut prose, &mut parts);
    parts.join("\n")
}

/// `<!--[\s\S]*?-->` replaced by a space.
fn without_comments(body: &str) -> String {
    let mut out = String::new();
    let mut rest = body;
    while let Some(start) = rest.find("<!--") {
        let Some(end) = rest[start + 4..].find("-->") else {
            break;
        };
        out.push_str(&rest[..start]);
        out.push(' ');
        rest = &rest[start + 4 + end + 3..];
    }
    out.push_str(rest);
    out
}

/// `snippet`: what a wake quotes of a comment.
pub fn snippet(body: &str) -> String {
    let stripped = without_markup(&without_comments(body));
    let mut collapsed = String::new();
    let mut space = false;
    for c in stripped.chars() {
        if js_space(c) {
            space = true;
        } else {
            if space {
                collapsed.push(' ');
            }
            space = false;
            collapsed.push(c);
        }
    }
    if space {
        collapsed.push(' ');
    }
    let text = tern_server_wire::schema::js_trim(&collapsed).to_owned();
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= SNIPPET_LENGTH {
        return text;
    }
    // Half an emoji serializes to a lone surrogate escape, which provider JSON parsers reject.
    let last = units[SNIPPET_LENGTH - 4];
    let end = if (0xd800..=0xdbff).contains(&last) {
        SNIPPET_LENGTH - 4
    } else {
        SNIPPET_LENGTH - 3
    };
    format!("{}...", String::from_utf16_lossy(&units[..end]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_go_but_code_and_type_arguments_stay() {
        assert_eq!(
            snippet("<p>Fix <code>Vec<code>x</code></code> and `<b>` here</p>"),
            "Fix Vec<code>x</code> and `<b>` here"
        );
        assert_eq!(snippet("Use Promise<T> <br/>now"), "Use Promise<T> now");
    }

    #[test]
    fn fenced_code_keeps_its_tags() {
        assert_eq!(
            snippet("<details>\n```\n<b>bold</b>\n```\n</details>"),
            "``` <b>bold</b> ```"
        );
    }

    #[test]
    fn comments_go_and_long_text_is_cut() {
        assert_eq!(snippet("a <!-- hidden --> b"), "a b");
        let long = "x".repeat(300);
        let cut = snippet(&long);
        assert_eq!(cut.len(), 200);
        assert!(cut.ends_with("..."));
    }
}
