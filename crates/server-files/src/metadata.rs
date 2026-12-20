//! `filesystem.getMetadata`: what each of up to 64 absolute paths is, for
//! the file chips in a message.

use std::collections::HashMap;
use std::io::Read;

use serde_json::{Map, Value, json};

use super::wire::Fields;
use super::{Outcome, Reads, ServerPaths, node};

const PATH_MAX_LENGTH: usize = 512;
const BATCH_LIMIT: usize = 64;

pub fn answer(reads: &Reads, payload: &Value) -> Outcome {
    let Some(paths) = decode(payload) else {
        return Outcome::Unanswered;
    };
    let (Some(home), Some(server)) = (reads.home(), reads.server_paths()) else {
        return Outcome::Unanswered;
    };
    let mut by_path: HashMap<&str, Value> = HashMap::new();
    for path in &paths {
        if !by_path.contains_key(path) {
            by_path.insert(path, metadata_for(path, home, server));
        }
    }
    let entries: Vec<Value> = paths.iter().map(|path| by_path[path].clone()).collect();
    Outcome::Value(json!({ "entries": entries }))
}

fn decode(payload: &Value) -> Option<Vec<&str>> {
    let fields = Fields::of(payload)?;
    let paths = fields.array("paths")?;
    if paths.is_empty() || paths.len() > BATCH_LIMIT {
        return None;
    }
    paths
        .iter()
        .map(|path| {
            let path = super::wire::js_trim(path.as_str()?);
            (!path.is_empty() && super::wire::js_length(path) <= PATH_MAX_LENGTH).then_some(path)
        })
        .collect()
}

fn metadata_for(requested: &str, home: &str, server: &ServerPaths) -> Value {
    // Drive paths only change on Windows and WSL, neither of which this is.
    let expanded = node::expand_home(requested, home);
    // Touching a network path makes Windows sign in to its host.
    if !node::is_absolute(&expanded) || node::is_network_path(&expanded) {
        return Value::Null;
    }
    let Ok(stat) = std::fs::metadata(&expanded) else {
        return Value::Null;
    };
    // Server state files answer like missing paths, as reads refuse them.
    if server.is_internal(&expanded) {
        return Value::Null;
    }
    if stat.is_dir() {
        return json!({ "kind": "directory" });
    }
    if !stat.is_file() {
        return json!({ "kind": "other" });
    }
    let mut entry = Map::new();
    entry.insert("kind".to_owned(), Value::from("file"));
    entry.insert("byteLength".to_owned(), Value::from(stat.len()));
    if node::extname(&expanded).is_empty()
        && stat.len() > 0
        && let Some(mime_type) = header_mime_type_of(&expanded)
    {
        entry.insert("mimeType".to_owned(), Value::from(mime_type));
    }
    Value::Object(entry)
}

/// Reads the first 512 bytes without blocking on a FIFO.
fn header_mime_type_of(path: &str) -> Option<&'static str> {
    let mut file = crate::platform::open_for_reading(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut buffer = [0u8; 512];
    let mut filled = 0;
    while filled < buffer.len() {
        match file.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(_) => return None,
        }
    }
    header_mime_type(&buffer[..filled])
}

/// Upstream's `fileHeaderMimeType`: images by their magic bytes, archives,
/// PDFs, SQLite databases, and scripts by their shebang.
pub fn header_mime_type(bytes: &[u8]) -> Option<&'static str> {
    let starts_with = |signature: &[u8], offset: usize| {
        bytes.get(offset..offset + signature.len()) == Some(signature)
    };
    if starts_with(b"\x89PNG\r\n\x1a\n", 0) {
        return Some("image/png");
    }
    if starts_with(b"\xff\xd8\xff", 0) {
        return Some("image/jpeg");
    }
    if starts_with(b"GIF87a", 0) || starts_with(b"GIF89a", 0) {
        return Some("image/gif");
    }
    if starts_with(b"RIFF", 0) && starts_with(b"WEBP", 8) {
        return Some("image/webp");
    }
    if starts_with(b"PK\x03\x04", 0) || starts_with(b"PK\x05\x06", 0) {
        return Some("application/zip");
    }
    let header = String::from_utf8_lossy(bytes);
    if header.starts_with("%PDF-") {
        return Some("application/pdf");
    }
    if header.starts_with("SQLite format 3\0") {
        return Some("application/vnd.sqlite3");
    }
    let interpreter = shebang_interpreter(&header)?;
    let has_word = |words: &[&str]| words.iter().any(|word| contains_word(&interpreter, word));
    if contains_python(&interpreter) {
        Some("text/x-python")
    } else if has_word(&["node", "nodejs"]) {
        Some("text/javascript")
    } else if has_word(&["ruby"]) {
        Some("text/x-ruby")
    } else if has_word(&["sh", "bash", "zsh", "fish"]) {
        Some("text/x-shellscript")
    } else {
        None
    }
}

/// The program a `#!` line runs, looking through `env` and its options.
fn shebang_interpreter(header: &str) -> Option<String> {
    let rest = header.strip_prefix("#!")?;
    let rest = rest.trim_start_matches([' ', '\t']);
    let line = rest.split('\n').next().unwrap_or_default();
    let command_end = line.find([' ', '\t']).unwrap_or(line.len());
    let (command, args) = line.split_at(command_end);
    if command.is_empty() {
        return None;
    }
    let executable = command.rsplit('/').next().unwrap_or(command);
    if executable != "env" {
        return Some(executable.to_owned());
    }
    // env runs its first operand; options (some with a separate value) and
    // NAME=value come before it. `-S` values hold more words.
    let mut words: Vec<String> = shell_words(args);
    let mut index = 0;
    while index < words.len() {
        let word = words[index].clone();
        let split = word
            .strip_prefix("--split-string=")
            .or_else(|| word.strip_prefix("-S"))
            .filter(|value| !value.is_empty());
        if let Some(split) = split {
            words[index] = split.to_owned();
        } else if word.starts_with('-') || word.contains('=') {
            let takes_value = matches!(word.as_str(), "-u" | "-C" | "-P" | "--unset" | "--chdir");
            index += if takes_value { 2 } else { 1 };
        } else {
            break;
        }
    }
    Some(words.get(index).cloned().unwrap_or_default())
}

/// `/(?:[^\s"']+|"[^"]*"|'[^']*')+/g` with the quotes taken out.
fn shell_words(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut words = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        let mut word = String::new();
        let mut matched = false;
        loop {
            match chars.get(index) {
                Some(quote @ ('"' | '\'')) => {
                    let Some(close) = chars[index + 1..].iter().position(|c| c == quote) else {
                        break;
                    };
                    word.extend(&chars[index + 1..index + 1 + close]);
                    index += close + 2;
                    matched = true;
                }
                Some(c) if !c.is_whitespace() => {
                    word.push(*c);
                    index += 1;
                    matched = true;
                }
                _ => break,
            }
        }
        if matched {
            words.push(word);
        } else {
            index += 1;
        }
    }
    words
}

fn is_word_char(char: char) -> bool {
    char.is_ascii_alphanumeric() || char == '_'
}

/// `\bword\b` in a JavaScript regex without the `u` flag.
fn contains_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(start, matched)| {
        let before = text[..start].chars().next_back();
        let after = text[start + matched.len()..].chars().next();
        !before.is_some_and(is_word_char) && !after.is_some_and(is_word_char)
    })
}

/// `\bpython[\d.]*\b`.
fn contains_python(text: &str) -> bool {
    text.match_indices("python").any(|(start, _)| {
        if text[..start].chars().next_back().is_some_and(is_word_char) {
            return false;
        }
        let tail = &text[start + "python".len()..];
        let version = tail
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(tail.len());
        // Backtracking may end the match at any point of the version where
        // a word boundary falls.
        (0..=version).rev().any(|end| {
            let last = text[..start + "python".len() + end].chars().next_back();
            let next = tail[end..].chars().next();
            last.is_some_and(is_word_char) != next.is_some_and(is_word_char)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_name_their_type() {
        assert_eq!(
            header_mime_type(b"\x89PNG\r\n\x1a\nrest"),
            Some("image/png")
        );
        assert_eq!(header_mime_type(b"RIFF\0\0\0\0WEBPVP8"), Some("image/webp"));
        assert_eq!(header_mime_type(b"%PDF-1.7"), Some("application/pdf"));
        assert_eq!(header_mime_type(b"plain text"), None);
    }

    #[test]
    fn shebangs_name_their_interpreter() {
        assert_eq!(
            header_mime_type(b"#!/usr/bin/python3.11\n"),
            Some("text/x-python")
        );
        assert_eq!(
            header_mime_type(b"#! /bin/bash -e\n"),
            Some("text/x-shellscript")
        );
        assert_eq!(
            header_mime_type(b"#!/usr/bin/env -S node --no-warnings\n"),
            Some("text/javascript")
        );
        assert_eq!(
            header_mime_type(b"#!/usr/bin/env -u HOME FOO=1 ruby\n"),
            Some("text/x-ruby")
        );
        assert_eq!(header_mime_type(b"#!/usr/bin/pythonista\n"), None);
        assert_eq!(header_mime_type(b"#!/usr/bin/perl\n"), None);
    }
}
