//! A thread's questions, which a snapshot carries for a client that asks (`acceptQuestions`), so
//! it can show them before their pages load: each message that shows as a user's, in timeline
//! order, a fork's inherited ones first, with the start of its text and of its answer.
//!
//! These are the rows a client draws, so not what `is_user_turn` counts to split the pages: a
//! message that steered a turn, or that a schedule or another agent sent, is one too.
//! The list is for tern's own rail; upstream has none. Only the conversation's index is read
//! whole. SQLite cuts each text as it is read, so no long message is held (#1391).

use std::sync::LazyLock;

use rusqlite::{Transaction, params};
use tern_protocol::context_links::without_cut_link;
use tern_protocol::ids::{MessageId, RunId, ThreadId, TurnItemId};
use tern_protocol::thread::{QuestionAttachment, ThreadQuestion};

use super::projection::ReadError;
use super::timeline::{self, optional_text};
use tern_server_projection_model::history::index::IndexRow;

/// How much of a question comes, in characters. A client turns its context links into their
/// labels before it cuts the text for its card, so this is more than the card shows.
const QUESTION_CHARS: usize = 400;
const ANSWER_CHARS: usize = 200;
/// How much text the list holds in all, the newest questions' first.
const MAX_TEXT_BYTES: usize = 256 * 1024;

/// What `str::trim_start` takes from a text, for SQLite's `ltrim`.
static WHITESPACE: LazyLock<String> = LazyLock::new(|| {
    (char::MIN..='\u{3000}')
        .filter(|c| c.is_whitespace())
        .collect()
});

/// The thread's questions, the oldest first. Once one does not fit in what is left for texts, it
/// and those before it come without any.
pub fn read(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> Result<Vec<ThreadQuestion>, ReadError> {
    let rows = timeline::conversation(transaction, thread_id)?;
    let mut questions = Vec::new();
    let mut left = Some(MAX_TEXT_BYTES);
    let mut turn_end = rows.len();
    for (at, row) in rows.iter().enumerate().rev() {
        if row.item.kind != "user_message" {
            continue;
        }
        let turn = &rows[at + 1..turn_end];
        turn_end = at;
        let mut question = without_texts(row);
        if let Some(bytes) = left {
            let told = with_texts(transaction, question.clone(), turn)?;
            left = bytes.checked_sub(text_bytes(&told));
            if left.is_some() {
                question = told;
            }
        }
        questions.push(question);
    }
    questions.reverse();
    Ok(questions)
}

fn without_texts(row: &IndexRow) -> ThreadQuestion {
    ThreadQuestion {
        source_thread_id: ThreadId(row.thread_id.to_string()),
        source_item_id: TurnItemId(row.item.id.clone()),
        run_id: row.item.run_id.clone().map(RunId),
        text: None,
        message_id: None,
        created_by: None,
        scheduled: false,
        attachments: Vec::new(),
        answer: None,
    }
}

fn text_bytes(question: &ThreadQuestion) -> usize {
    let names = question.attachments.iter().map(|sent| sent.name.len());
    [&question.text, &question.answer]
        .into_iter()
        .flatten()
        .map(String::len)
        .chain(names)
        .sum()
}

/// `question` with what it says and what answered it in `turn`, the rows after it up to the next
/// question.
fn with_texts(
    transaction: &Transaction<'_>,
    question: ThreadQuestion,
    turn: &[IndexRow],
) -> Result<ThreadQuestion, ReadError> {
    let id = question.source_item_id.as_str();
    let (text, message_id, created_by, scheduled) = transaction
        .prepare_cached(
            "SELECT substr(ltrim(json_extract(payload_json, '$.text'), ?2), 1, ?3),
              json_extract(payload_json, '$.messageId'),
              json_extract(payload_json, '$.createdBy'),
              json_extract(payload_json, '$.scheduledTaskId') IS NOT NULL
            FROM orchestration_v2_projection_turn_items WHERE turn_item_id = ?1",
        )?
        .query_row(params![id, *WHITESPACE, QUESTION_CHARS as i64], |row| {
            Ok((
                cut(optional_text(row.get_ref(0)?), QUESTION_CHARS),
                optional_text(row.get_ref(1)?).map(MessageId),
                optional_text(row.get_ref(2)?),
                row.get(3)?,
            ))
        })?;
    Ok(ThreadQuestion {
        attachments: if text.is_empty() {
            attachments(transaction, id)?
        } else {
            Vec::new()
        },
        answer: answer(transaction, turn)?,
        text: Some(text),
        message_id,
        created_by,
        scheduled,
        ..question
    })
}

/// What the message carries. One without a name shows nowhere.
fn attachments(
    transaction: &Transaction<'_>,
    item_id: &str,
) -> rusqlite::Result<Vec<QuestionAttachment>> {
    let mut statement = transaction.prepare_cached(
        "SELECT json_extract(sent.value, '$.type'), substr(json_extract(sent.value, '$.name'), 1, ?2)
        FROM orchestration_v2_projection_turn_items AS item,
          json_each(item.payload_json, '$.attachments') AS sent
        WHERE item.turn_item_id = ?1 AND sent.type = 'object'
        ORDER BY sent.key",
    )?;
    let mut rows = statement.query(params![item_id, QUESTION_CHARS as i64])?;
    let mut attachments = Vec::new();
    while let Some(row) = rows.next()? {
        if let Some(name) = optional_text(row.get_ref(1)?) {
            let kind = optional_text(row.get_ref(0)?).unwrap_or_default();
            attachments.push(QuestionAttachment { kind, name });
        }
    }
    Ok(attachments)
}

/// What the agent last wrote in `turn`. A finished turn folds its plan away with its work
/// (`work_log::fold` in `tern-conversation`), so a plan counts only where nothing was written.
fn answer(transaction: &Transaction<'_>, turn: &[IndexRow]) -> Result<Option<String>, ReadError> {
    let mut statement = transaction.prepare_cached(
        "SELECT substr(ltrim(json_extract(payload_json, ?2), ?3), 1, ?4)
        FROM orchestration_v2_projection_turn_items WHERE turn_item_id = ?1",
    )?;
    for (kind, body) in [
        ("assistant_message", "$.text"),
        ("proposed_plan", "$.markdown"),
    ] {
        for row in turn.iter().rev().filter(|row| row.item.kind == kind) {
            let text = statement.query_row(
                params![row.item.id, body, *WHITESPACE, ANSWER_CHARS as i64],
                |row| Ok(cut(optional_text(row.get_ref(0)?), ANSWER_CHARS)),
            )?;
            if !text.is_empty() {
                return Ok(Some(text));
            }
        }
    }
    Ok(None)
}

/// `text`, of which SQLite read the first `chars` characters, less the context link it cut.
fn cut(text: Option<String>, chars: usize) -> String {
    let mut text = text.unwrap_or_default();
    if text.chars().nth(chars - 1).is_some() {
        text.truncate(without_cut_link(&text).len());
    }
    text
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use tern_server_store::db::Database;

    use super::super::projection;
    use super::*;

    const AT: &str = "2026-12-28T00:00:00.000Z";

    /// Runs `check` in a transaction of a new database.
    fn with_database(check: impl FnOnce(&Transaction<'_>)) {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path()).unwrap();
        db.write::<_, rusqlite::Error>(|tx| {
            check(tx);
            Ok(())
        })
        .unwrap();
    }

    fn thread(tx: &Transaction<'_>, id: &str, forked_from: Value) {
        let payload = json!({
            "id": id, "forkedFrom": forked_from, "createdAt": AT, "historyOrigin": "v1_import",
        });
        tx.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, title, \
             default_provider, runtime_mode, interaction_mode, created_at, updated_at, \
             payload_json) VALUES (?1, 'p', ?1, 'codex', 'auto', 'default', ?2, ?2, ?3)",
            [id, AT, &payload.to_string()],
        )
        .unwrap();
    }

    /// Adds the thread's run `<thread>-r<ordinal>`.
    fn run(tx: &Transaction<'_>, thread: &str, ordinal: i64, status: &str, started: bool) {
        let id = format!("{thread}-r{ordinal}");
        let payload = json!({
            "id": id, "ordinal": ordinal, "status": status, "startedAt": started.then_some(AT),
        });
        tx.execute(
            "INSERT INTO orchestration_v2_projection_runs (run_id, thread_id, ordinal, provider, \
             status, requested_at, payload_json) VALUES (?1, ?2, ?3, 'codex', ?4, ?5, ?6)",
            params![id, thread, ordinal, status, AT, payload.to_string()],
        )
        .unwrap();
    }

    /// Adds `id` to the end of the thread, with what `with` says beside a completed item's
    /// usual fields.
    fn item(
        tx: &Transaction<'_>,
        thread: &str,
        run: Option<i64>,
        id: &str,
        kind: &str,
        with: Value,
    ) {
        let run = run.map(|ordinal| format!("{thread}-r{ordinal}"));
        let mut payload = json!({
            "id": id, "threadId": thread, "runId": run, "type": kind, "status": "completed",
            "messageId": format!("message-{id}"), "inputIntent": "turn_start",
            "createdBy": "user", "text": id, "attachments": [],
        });
        for (key, value) in with.as_object().unwrap() {
            payload[key] = value.clone();
        }
        tx.execute(
            "INSERT INTO orchestration_v2_projection_turn_items (turn_item_id, thread_id, run_id, \
             ordinal, type, status, updated_at, payload_json) \
             SELECT ?1, ?2, ?3, COUNT(*), ?4, ?5, '', ?6 \
             FROM orchestration_v2_projection_turn_items",
            params![
                id,
                thread,
                run,
                kind,
                payload["status"].as_str(),
                payload.to_string()
            ],
        )
        .unwrap();
    }

    fn ids(questions: &[ThreadQuestion]) -> Vec<&str> {
        questions
            .iter()
            .map(|q| q.source_item_id.as_str())
            .collect()
    }

    /// The rows of the whole conversation a client draws as the user's messages, by their thread
    /// and item: all but a queued one that is not delivered.
    fn drawn(tx: &Transaction<'_>, thread: &str) -> Vec<(String, String)> {
        let whole = projection::snapshot(tx, thread).unwrap().projection;
        whole
            .visible_turn_items
            .into_iter()
            .filter(|row| row.item["type"] == "user_message")
            .filter(|row| {
                row.item["inputIntent"] != "queued_turn" || row.item["status"] != "pending"
            })
            .map(|row| (row.source_thread_id, row.source_item_id))
            .collect()
    }

    fn assert_drawn(tx: &Transaction<'_>, thread: &str) {
        let listed: Vec<_> = read(tx, thread)
            .unwrap()
            .into_iter()
            .map(|q| (q.source_thread_id.0, q.source_item_id.0))
            .collect();
        assert_eq!(listed, drawn(tx, thread));
    }

    #[test]
    fn the_questions_are_the_messages_the_conversation_shows_as_the_users() {
        with_database(|tx| {
            let from = |thread: &str| json!({ "type": "run", "threadId": thread, "runId": format!("{thread}-r2") });
            let message = |thread, run, id, with| item(tx, thread, run, id, "user_message", with);
            thread(tx, "root", Value::Null);
            message("root", None, "imported", json!({}));
            run(tx, "root", 1, "completed", true);
            message("root", Some(1), "asked", json!({}));
            message(
                "root",
                Some(1),
                "steered",
                json!({ "inputIntent": "steer", "status": "pending" }),
            );
            run(tx, "root", 2, "completed", true);
            message(
                "root",
                Some(2),
                "scheduled",
                json!({ "scheduledTaskId": "task" }),
            );
            run(tx, "root", 3, "completed", true);
            message(
                "root",
                Some(3),
                "from-an-agent",
                json!({ "createdBy": "agent" }),
            );
            run(tx, "root", 4, "rolled_back", true);
            message("root", Some(4), "rewound", json!({}));
            run(tx, "root", 5, "completed", true);
            message(
                "root",
                Some(5),
                "was-queued",
                json!({ "inputIntent": "queued_turn" }),
            );
            // Its run started, but the message is not delivered yet.
            run(tx, "root", 6, "starting", true);
            let undelivered = json!({ "inputIntent": "queued_turn", "status": "pending" });
            message("root", Some(6), "undelivered", undelivered.clone());
            run(tx, "root", 7, "queued", false);
            message("root", Some(7), "queued", undelivered.clone());
            run(tx, "root", 8, "cancelled", false);
            message("root", Some(8), "cancelled-in-the-queue", undelivered);
            assert_eq!(
                ids(&read(tx, "root").unwrap()),
                [
                    "imported",
                    "asked",
                    "steered",
                    "scheduled",
                    "from-an-agent",
                    "was-queued"
                ]
            );
            assert_drawn(tx, "root");

            thread(tx, "fork", from("root"));
            run(tx, "fork", 1, "completed", true);
            message("fork", Some(1), "fork-asked", json!({}));
            run(tx, "fork", 2, "completed", true);
            message("fork", Some(2), "fork-again", json!({}));
            run(tx, "fork", 3, "completed", true);
            message("fork", Some(3), "after-the-second-fork", json!({}));
            thread(tx, "fork-of-fork", from("fork"));
            run(tx, "fork-of-fork", 1, "completed", true);
            message("fork-of-fork", Some(1), "own", json!({}));
            // A rewind of the source after the fork leaves what the fork inherited.
            tx.execute(
                "UPDATE orchestration_v2_projection_runs SET status = 'rolled_back', \
                 completed_at = '2026-12-29T00:00:00.000Z', \
                 payload_json = json_set(payload_json, '$.status', 'rolled_back') \
                 WHERE run_id = 'fork-r2'",
                [],
            )
            .unwrap();
            assert_eq!(
                ids(&read(tx, "fork-of-fork").unwrap()),
                [
                    "imported",
                    "asked",
                    "steered",
                    "scheduled",
                    "fork-asked",
                    "fork-again",
                    "own"
                ]
            );
            assert_eq!(
                ids(&read(tx, "fork").unwrap())[4..],
                ["fork-asked", "after-the-second-fork"]
            );
            assert_drawn(tx, "fork-of-fork");
            assert_drawn(tx, "fork");
        });
    }

    #[test]
    fn a_question_tells_what_was_asked_and_what_answered_it() {
        with_database(|tx| {
            thread(tx, "t", Value::Null);
            let add = |run, id, kind, with| item(tx, "t", Some(run), id, kind, with);
            for (ordinal, status) in (1_i64..).zip(["completed", "completed", "rolled_back"]) {
                run(tx, "t", ordinal, status, true);
            }
            let long = "가👍".repeat(300);
            add(
                1,
                "long",
                "user_message",
                json!({ "text": format!("\n\u{a0} {long}") }),
            );
            add(
                1,
                "note",
                "assistant_message",
                json!({ "text": "Looking." }),
            );
            add(1, "output", "command_execution", json!({}));
            add(
                1,
                "answer",
                "assistant_message",
                json!({ "text": format!("\n{long}") }),
            );
            add(1, "blank", "assistant_message", json!({ "text": " \n" }));
            add(1, "plan", "proposed_plan", json!({ "markdown": "# Plan" }));
            let sent = json!([
                { "type": "file", "id": "a", "name": "report.pdf", "mimeType": "application/pdf" },
                { "type": "image", "id": "b", "name": "shot.png" },
            ]);
            let wordless = json!({
                "text": " \n", "attachments": sent, "scheduledTaskId": "task", "createdBy": "agent",
            });
            add(1, "wordless", "user_message", wordless);
            add(
                1,
                "only-plan",
                "proposed_plan",
                json!({ "markdown": "# Plan" }),
            );
            let link = "![shot.png](tern-context://v1/image/image_1)";
            // The cut falls in the second one's address.
            let between = "x".repeat(QUESTION_CHARS - link.len() - 20);
            let linked = format!("{link}{between}{link}");
            add(
                2,
                "linked",
                "user_message",
                json!({ "text": linked, "attachments": sent }),
            );
            add(3, "rewound", "user_message", json!({}));
            add(
                3,
                "rewound-answer",
                "assistant_message",
                json!({ "text": "Gone." }),
            );

            let questions = read(tx, "t").unwrap();
            assert_eq!(ids(&questions), ["long", "wordless", "linked"]);
            let [long_one, wordless, linked] = &questions[..] else {
                unreachable!();
            };
            let start = |chars| Some(long.chars().take(chars).collect::<String>());
            assert_eq!(long_one.text, start(QUESTION_CHARS));
            assert_eq!(long_one.answer, start(ANSWER_CHARS));
            assert_eq!(long_one.run_id, Some(RunId("t-r1".into())));
            assert_eq!(long_one.message_id, Some(MessageId("message-long".into())));
            assert_eq!(
                (long_one.created_by.as_deref(), long_one.scheduled),
                (Some("user"), false)
            );

            assert_eq!(wordless.text.as_deref(), Some(""));
            let names: Vec<_> = wordless
                .attachments
                .iter()
                .map(|sent| (sent.kind.as_str(), sent.name.as_str()))
                .collect();
            assert_eq!(names, [("file", "report.pdf"), ("image", "shot.png")]);
            assert_eq!(
                (wordless.created_by.as_deref(), wordless.scheduled),
                (Some("agent"), true)
            );
            assert_eq!(wordless.answer.as_deref(), Some("# Plan"));

            assert_eq!(linked.text, Some(format!("{link}{between}")));
            // The only answer after it is the rewound run's.
            assert_eq!((&linked.answer, linked.attachments.len()), (&None, 0));
        });
    }

    #[test]
    fn the_newest_questions_have_their_texts_and_the_rest_are_still_listed() {
        with_database(|tx| {
            thread(tx, "t", Value::Null);
            run(tx, "t", 1, "completed", true);
            let count = 300;
            for index in 0..count {
                let text = json!({ "text": "질".repeat(1_000) });
                item(
                    tx,
                    "t",
                    Some(1),
                    &format!("q{index}"),
                    "user_message",
                    text.clone(),
                );
                item(
                    tx,
                    "t",
                    Some(1),
                    &format!("a{index}"),
                    "assistant_message",
                    text,
                );
            }
            let questions = read(tx, "t").unwrap();
            assert_eq!(questions.len(), count);
            let each = (QUESTION_CHARS + ANSWER_CHARS) * "질".len();
            let told = MAX_TEXT_BYTES / each;
            assert!((1..count).contains(&told));
            for (index, question) in questions.iter().enumerate() {
                let has_text = index >= count - told;
                assert_eq!(question.source_item_id.0, format!("q{index}"));
                assert_eq!(question.text.is_some(), has_text, "{index}");
                assert_eq!(question.answer.is_some(), has_text, "{index}");
            }
        });
    }
}
