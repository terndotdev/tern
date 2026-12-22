//! Finding threads by their messages, beside the sidebar's title search.
//!
//! Ported from `useThreadSearch` in `upstream/apps/web/src/state/queries.ts`
//! and `messageSearchTokens` in `upstream/packages/shared/src/paletteSearch.ts`.

use tern_protocol::search::{QUERY_MAX_LENGTH, ThreadSearchMatch};
use tern_protocol::shell::ThreadShell;

use tern_core::Shell;
use tern_core::shell::matches_query;

/// How long typing must pause before the query goes to the server.
pub const DEBOUNCE_MS: u64 = 120;

/// What to ask the server for `query`, or `None` when it would find nothing:
/// messages need a word of three letters or more, or a two-letter Korean,
/// Chinese or Japanese word. A pasted wall of text searches by its start.
pub fn server_query(query: &str) -> Option<String> {
    let query: String = query.trim().chars().take(QUERY_MAX_LENGTH).collect();
    let query = query.trim();
    let searchable = query.split_whitespace().any(|word| {
        let word = word.trim_matches(|c| c == '"' || c == '“' || c == '”');
        let length = word.chars().count();
        length >= 3 || (length == 2 && word.chars().any(is_cjk))
    });
    searchable.then(|| query.to_owned())
}

fn is_cjk(c: char) -> bool {
    matches!(u32::from(c),
        0xac00..=0xd7af // Hangul syllables
        | 0x3040..=0x30ff // Hiragana and Katakana
        | 0x3400..=0x4dbf | 0x4e00..=0x9fff) // Han
}

/// The threads to list for their messages: those the server matched that the
/// sidebar knows and that the title search does not already list, in the
/// server's order, each with the snippet of its best match.
pub fn message_matches<'a>(
    shell: &'a Shell,
    query: &str,
    matches: &'a [ThreadSearchMatch],
) -> Vec<(&'a ThreadShell, &'a str)> {
    let mut listed: Vec<(&ThreadShell, &str)> = Vec::new();
    for found in matches {
        let Some(thread) = shell
            .threads
            .iter()
            .find(|thread| thread.id == found.thread_id && thread.lineage.is_listed())
        else {
            continue;
        };
        if matches_query(&thread.title, query)
            || listed.iter().any(|(seen, _)| seen.id == thread.id)
        {
            continue;
        }
        listed.push((thread, found.snippet.as_str()));
    }
    listed
}

/// The threads to list for their messages under `query`: those of
/// `searched`, the last search the server answered and what it found, once it
/// is the one for `query`.
pub fn found<'a>(
    shell: &'a Shell,
    query: &str,
    searched: Option<&'a (String, Vec<ThreadSearchMatch>)>,
) -> Vec<&'a ThreadShell> {
    match (searched, server_query(query)) {
        (Some((searched, matches)), Some(current)) if *searched == current => {
            message_matches(shell, query, matches)
                .into_iter()
                .map(|(thread, _)| thread)
                .collect()
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocol::ids::{ProjectId, ThreadId};
    use tern_protocol::rpc::{ServerMessage, decode_frame};

    fn shell() -> Shell {
        let mut shell = Shell::default();
        include_str!("../../protocol/tests/fixtures/shell-stream.jsonl")
            .lines()
            .flat_map(|frame| decode_frame(frame).unwrap())
            .flat_map(|message| match message {
                ServerMessage::Chunk { values, .. } => values,
                other => panic!("expected only chunks, got {other:?}"),
            })
            .take(1)
            .for_each(|value| {
                shell.apply(serde_json::from_value(value).unwrap());
            });
        shell
    }

    fn found(thread: &ThreadId, snippet: &str) -> ThreadSearchMatch {
        ThreadSearchMatch {
            thread_id: thread.clone(),
            project_id: ProjectId("project".into()),
            snippet: snippet.into(),
            message_id: None,
        }
    }

    #[test]
    fn messages_need_a_long_enough_word() {
        assert_eq!(server_query("  a b  "), None);
        assert_eq!(server_query("fix it"), Some("fix it".into()));
        assert_eq!(server_query("\"go\""), None);
        // A two-letter Korean word is a word.
        assert_eq!(server_query(" 빌드 "), Some("빌드".into()));
        let long = "x".repeat(300);
        assert_eq!(server_query(&long).map(|query| query.len()), Some(200));
    }

    #[test]
    fn lists_message_matches_the_title_search_misses_once_each() {
        let shell = shell();
        let (first, second) = (shell.threads[0].id.clone(), shell.threads[1].id.clone());
        let unknown = ThreadId("gone".into());
        let matches = [
            found(&unknown, "a thread the sidebar does not have"),
            found(&second, "best"),
            found(&first, "in a title match"),
            found(&second, "worse"),
        ];
        // "First" matches the first thread's title, so it is listed already.
        let listed: Vec<_> = message_matches(&shell, "first", &matches)
            .into_iter()
            .map(|(thread, snippet)| (thread.id.clone(), snippet))
            .collect();
        assert_eq!(listed, [(second, "best")]);
    }
}
