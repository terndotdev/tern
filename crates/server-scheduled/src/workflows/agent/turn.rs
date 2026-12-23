//! Where the turn an agent step asked for stands, and what it answered, read from the records of
//! its thread.

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Map, Value, json};
use tern_server_threads::turns::ids;

use crate::outcome::{Ended, Followed, Missing, Run, followed, text};

/// Where a step's turn stands. A run is the one to stop to stop the turn.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Turn {
    /// Nothing asked for it: the thread, if there is one, has no run for the step's message.
    Absent,
    /// It waits in the queue of a thread that was stopped, until a person lets the queue go on.
    Held {
        run: String,
    },
    /// It works, or is about to: its thread's folder is being made ready, or another turn works
    /// there first.
    Working {
        run: String,
    },
    /// A restart cut it, and the server is about to continue it.
    Continuing,
    Ended(End),
}

/// How a step's turn ended.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum End {
    Answered(Answer),
    /// The agent never got the prompt, and why, so it can be asked again.
    Unsent(&'static str),
    /// It ended without an answer, and why.
    Failed(String),
    /// A restart cut the turn while the agent worked, and nothing continues it.
    Cut,
}

/// What a completed turn answered.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Answer {
    /// The agent's last message.
    pub text: String,
    pub run_id: String,
    pub instance_id: String,
    /// The model the provider reported running, or the one it was asked for.
    pub model: String,
    /// Why the provider ended the turn early, such as a limit on how much it writes, so whoever
    /// reads the answer knows it may stop short.
    pub notice: Option<String>,
}

impl Answer {
    /// The step's output, which the steps after it read.
    pub fn output(&self, thread_id: &str) -> Value {
        let mut output = json!({
            "answer": self.text,
            "threadId": thread_id,
            "runId": self.run_id,
            "instanceId": self.instance_id,
            "model": self.model,
        });
        if let Some(notice) = &self.notice {
            output["notice"] = json!(notice);
        }
        output
    }
}

/// Where the turn that the message `message_id` asked for in the thread stands.
pub(super) fn read(
    transaction: &Transaction<'_>,
    thread_id: &str,
    message_id: &str,
) -> rusqlite::Result<Turn> {
    let id = |run: &Run| text(run, "id").unwrap_or_default().to_owned();
    let (run, how) = match followed(transaction, thread_id, message_id)? {
        Followed::Missing(Missing::Run) => return Ok(Turn::Absent),
        Followed::Missing(Missing::Thread) => {
            // A thread that was deleted left its record; one that was never made has none.
            let made = transaction
                .prepare_cached(
                    "SELECT 1 FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
                )?
                .exists([thread_id])?;
            return Ok(if made {
                failed("its thread was deleted before the agent finished.")
            } else {
                Turn::Absent
            });
        }
        Followed::Missing(Missing::Joined) => {
            return Ok(failed(
                "its prompt was sent into another turn of the thread, whose answer is not the \
                 step's.",
            ));
        }
        Followed::Pending {
            continuing: true, ..
        } => return Ok(Turn::Continuing),
        Followed::Pending { run, .. } => {
            let held = run.get("queueHeld") == Some(&json!(true));
            let id = id(&run);
            return Ok(if held && text(&run, "status") == Some("queued") {
                Turn::Held { run: id }
            } else {
                Turn::Working { run: id }
            });
        }
        Followed::Ended { run, how } => (run, how),
    };
    let run_id = id(&run);
    let end = match how {
        Ended::Completed => {
            let notice = stop_notice(transaction, &run_id)?;
            match answer(transaction, thread_id, &run)? {
                Some(answer) => End::Answered(Answer { notice, ..answer }),
                None => End::Failed(match notice {
                    Some(notice) => {
                        format!("the agent ended without an answer. {}", sentence(&notice))
                    }
                    None => "the agent ended without an answer.".to_owned(),
                }),
            }
        }
        Ended::Failed(failure) => End::Failed(failure_reason(&run, failure.as_ref())),
        Ended::Interrupted => End::Failed("the agent was stopped before it finished.".to_owned()),
        Ended::RolledBack => End::Failed(
            "its thread was rolled back to before the prompt, so the answer is gone.".to_owned(),
        ),
        Ended::Cancelled => {
            // What a restart cut carries a notice of it; a person takes a message out of the
            // queue without one.
            let cut = transaction
                .prepare_cached(
                    "SELECT 1 FROM orchestration_v2_projection_turn_items WHERE turn_item_id = ?1",
                )?
                .exists([ids::run_signal_item(&run_id, "server-recovery")])?;
            let started = run
                .get("startedAt")
                .is_some_and(|started| !started.is_null());
            match (cut, started) {
                (true, true) => End::Cut,
                (true, false) => End::Unsent("the server stopped before the agent got the prompt."),
                (false, _) => {
                    End::Failed("its prompt was cancelled before the agent got it.".to_owned())
                }
            }
        }
    };
    Ok(Turn::Ended(end))
}

fn failed(why: &str) -> Turn {
    Turn::Ended(End::Failed(why.to_owned()))
}

/// The run's last message that says something, with the model that said it.
fn answer(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run: &Run,
) -> rusqlite::Result<Option<Answer>> {
    let run_id = text(run, "id").unwrap_or_default();
    let mut said = transaction.prepare_cached(
        "SELECT item.payload_json, message.payload_json \
         FROM orchestration_v2_projection_turn_items AS item \
         LEFT JOIN orchestration_v2_projection_messages AS message \
           ON message.thread_id = item.thread_id \
          AND message.message_id = json_extract(item.payload_json, '$.messageId') \
         WHERE item.thread_id = ?1 AND item.run_id = ?2 AND item.type = 'assistant_message' \
         ORDER BY item.ordinal DESC",
    )?;
    let mut rows = said.query([thread_id, run_id])?;
    while let Some(row) = rows.next()? {
        let words = |payload: Option<String>| {
            let payload: Map<String, Value> = serde_json::from_str(&payload?).ok()?;
            let words = payload.get("text")?.as_str()?;
            (!words.trim().is_empty()).then(|| words.to_owned())
        };
        // The message holds the whole text; an item without one is its own record of it.
        if let Some(words) = words(row.get(1)?).or(words(row.get(0)?)) {
            let selection = run.get("modelSelection").unwrap_or(&Value::Null);
            let asked = |key: &str| selection[key].as_str().unwrap_or_default().to_owned();
            return Ok(Some(Answer {
                text: words,
                run_id: run_id.to_owned(),
                instance_id: asked("instanceId"),
                model: reported_model(transaction, thread_id, run)?
                    .unwrap_or_else(|| asked("model")),
                notice: None,
            }));
        }
    }
    Ok(None)
}

/// The model the provider said it ran the run on, when it said so.
fn reported_model(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run: &Run,
) -> rusqlite::Result<Option<String>> {
    Ok(transaction
        .prepare_cached(
            "SELECT json_extract(payload_json, '$.model') \
             FROM orchestration_v2_projection_provider_turns \
             WHERE thread_id = ?1 AND run_attempt_id = ?2 ORDER BY ordinal DESC LIMIT 1",
        )?
        .query_row(
            params![thread_id, text(run, "activeAttemptId").unwrap_or_default()],
            |row| row.get(0),
        )
        .optional()?
        .flatten())
}

/// Why the provider ended the run early, when it said so.
fn stop_notice(transaction: &Transaction<'_>, run_id: &str) -> rusqlite::Result<Option<String>> {
    Ok(transaction
        .prepare_cached(
            "SELECT json_extract(payload_json, '$.message') \
             FROM orchestration_v2_projection_turn_items \
             WHERE turn_item_id = ?1 AND type = 'system_notice'",
        )?
        .query_row(
            [ids::run_signal_item(run_id, "provider-stop-reason")],
            |row| row.get(0),
        )
        .optional()?
        .flatten())
}

/// Why a turn failed. At a usage limit, tern stays with the step's provider and account, and says
/// so: whether to wait or to pick another is the person's choice.
fn failure_reason(run: &Run, failure: Option<&Value>) -> String {
    let field = |key: &str| failure.and_then(|failure| failure[key].as_str());
    let said = field("message")
        .map(str::trim)
        .filter(|said| !said.is_empty());
    if field("class") != Some("usage_limit") {
        return said.map_or_else(
            || "the agent's turn failed, and its provider did not say why.".to_owned(),
            sentence,
        );
    }
    let instance = run
        .get("modelSelection")
        .and_then(|selection| selection["instanceId"].as_str())
        .unwrap_or("its provider");
    let said = said.map(|said| format!(" {}", sentence(said)));
    let reset = field("resetAt")
        .and_then(|at| at.parse::<Timestamp>().ok())
        .map(|at| {
            format!(
                " The limit resets at {}.",
                at.strftime("%Y-%m-%d %H:%M UTC")
            )
        });
    format!(
        "{instance} reached its usage limit.{}{} tern does not move the step to another provider \
         or account by itself.",
        said.unwrap_or_default(),
        reset.unwrap_or_default()
    )
}

/// `text` ending as a sentence, so another can follow it.
pub(super) fn sentence(text: &str) -> String {
    let text = text.trim();
    if text.ends_with(['.', '!', '?', ')', ':']) {
        text.to_owned()
    } else {
        format!("{text}.")
    }
}
