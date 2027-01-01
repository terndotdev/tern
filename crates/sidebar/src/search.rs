//! Finding threads by their messages, beside the sidebar's title search.
//!
//! Ported from `useThreadSearch` in `upstream/apps/web/src/state/queries.ts`
//! and `messageSearchTokens` in `upstream/packages/shared/src/paletteSearch.ts`.

use tern_protocol::search::{QUERY_MAX_LENGTH, ThreadSearchMatch};

use crate::spot::{Spot, Spots};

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

/// The threads to list for their messages under `query`: those that the server matched, in
/// its order, which the sidebar knows and the title search does not list already.
/// `searched` is the last search that the server answered with what it found, which counts
/// once it is the one for `query`.
pub fn found<'a>(
    spots: &'a Spots,
    query: &str,
    searched: Option<&(String, Vec<ThreadSearchMatch>)>,
) -> Vec<&'a Spot> {
    let (Some((searched, matches)), Some(current)) = (searched, server_query(query)) else {
        return Vec::new();
    };
    if *searched != current {
        return Vec::new();
    }
    let mut listed: Vec<&Spot> = Vec::new();
    for found in matches {
        let mut threads = spots.threads.iter();
        let spot = threads.find(|spot| spot.id == found.thread_id && !spot.found);
        listed.extend(spot.filter(|spot| !listed.iter().any(|seen| seen.id == spot.id)));
    }
    listed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SidebarSettings;
    use crate::spot::Around;
    use tern_core::Shell;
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

    fn matched(thread: &ThreadId, snippet: &str) -> ThreadSearchMatch {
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
        let matches = vec![
            matched(&unknown, "a thread the sidebar does not have"),
            matched(&second, "best"),
            matched(&first, "in a title match"),
            matched(&second, "worse"),
        ];
        let spots = Spots::of(
            &shell,
            &Around {
                origin: "one",
                settings: &SidebarSettings::default(),
                query: "first",
                now: "2026-12-01T00:00:00Z".parse().unwrap(),
                has_branch: &|_| false,
            },
        );
        let searched = ("first".to_owned(), matches);
        let listed = |query| {
            let found = found(&spots, query, Some(&searched)).into_iter();
            found.map(|spot| spot.id.clone()).collect::<Vec<_>>()
        };
        // "First" matches the first thread's title, so it is listed already.
        assert_eq!(listed(" first "), [second]);
        // What was found for other words does not count.
        assert!(listed("firs").is_empty());
        assert!(found(&spots, "first", None).is_empty());
    }
}
