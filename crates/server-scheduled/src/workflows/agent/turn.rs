//! Where the turn an agent step asked for stands, and what it answered, read from the records of
//! its thread.
//!
//! The step's turn goes on past its end while its agent waits for background work it started: the
//! provider starts a turn to report the end of that work (the wake run, `docs/server-orchestration.md`),
//! which is the step's too, and so on for as long as the agent waits. The last of these turns has
//! the step's answer.

use std::cmp::Ordering;
use std::collections::HashSet;

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Map, Value, json};
use tern_server_threads::threads::{control, waits_for_background_work};
use tern_server_threads::turns::{ids, restart_note};
use tern_server_wire::time::parse_millis;

use super::STEP_MESSAGE;
use crate::outcome::{Ended, Followed, Missing, Run, followed, text};
use crate::workflows::sentence;

/// Where a step's turn stands. A run is the one to stop to stop the turn.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Turn {
    /// Nothing asked for it: the thread, if there is one, has no run for the step's message.
    Absent,
    /// It waits in the queue of a thread that was stopped, until a person lets the queue go on.
    Held {
        run: String,
        /// Whether it is the turn the step asked for, not one its background work started.
        asked: bool,
    },
    /// It works, or is about to: its thread's folder is being made ready, or another turn works
    /// there first.
    Working {
        run: String,
    },
    /// The turn `run` ended, and the agent waits for background work, whose end starts another.
    Waiting {
        run: String,
        /// Whether another turn runs in the thread meanwhile, such as one a person asked for.
        beside: bool,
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
    /// A restart cut the turn while the agent worked, or the background work it waited for, and
    /// nothing continues it.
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
    /// Whether a subagent of the turn ended after it, so the turn that reports it may be about to
    /// start: the end of a subagent is recorded just before that.
    pub outlived: bool,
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

/// The runs after which the step was seen waiting for its background work, as it records them
/// ([`WorkflowStore::step_waited`](crate::workflows::store::WorkflowStore::step_waited)).
pub(super) type Waits = HashSet<String>;

/// Where the turn that the message `message_id` asked for in the thread stands, with the turns that
/// its background work started. A turn someone else asked for while the agent waited counts as one
/// of them, since the agent may read the end of the work there: `waits` says when it waited. Such a
/// turn ends the step only once the agent waits for nothing more.
pub(super) fn read(
    transaction: &Transaction<'_>,
    thread_id: &str,
    message_id: &str,
    waits: &Waits,
) -> rusqlite::Result<Turn> {
    let mut message_id = message_id.to_owned();
    let mut whose = Whose::Asked;
    loop {
        let (run, how) = match followed(transaction, thread_id, &message_id)? {
            Followed::Missing(missing) => {
                return absent(transaction, thread_id, missing);
            }
            Followed::Pending {
                continuing: true, ..
            } => return Ok(Turn::Continuing),
            Followed::Pending { run, .. } => {
                let held = run.get("queueHeld") == Some(&json!(true));
                let id = id(&run);
                return Ok(if held && text(&run, "status") == Some("queued") {
                    Turn::Held {
                        run: id,
                        asked: whose == Whose::Asked,
                    }
                } else {
                    Turn::Working { run: id }
                });
            }
            Followed::Ended { run, how } => (run, how),
        };
        if how != Ended::Completed && whose != Whose::Others {
            return Ok(Turn::Ended(end(transaction, thread_id, &run, how)?));
        }
        let after = After::read(transaction, thread_id, &run, waits)?;
        if let Some((next, of)) = after.next {
            (message_id, whose) = (next, of);
            continue;
        }
        if !after.left && waits_for_background_work(transaction, thread_id)? {
            return Ok(Turn::Waiting {
                run: id(&run),
                beside: after.beside,
            });
        }
        return Ok(Turn::Ended(if after.stopped {
            End::Failed(STOPPED.to_owned())
        } else if after.cut {
            End::Cut
        } else if after.dropped {
            End::Failed(
                "the agent waited for background work, and the turn that work started was \
                 cancelled."
                    .to_owned(),
            )
        } else {
            end(transaction, thread_id, &run, how)?
        }));
    }
}

/// Who had a turn of the step start.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Whose {
    /// The step, which asked for it.
    Asked,
    /// Its agent's background work, by its end.
    Work,
    /// Someone else, such as a person who wrote in the thread.
    Others,
}

const STOPPED: &str = "the agent was stopped before it finished.";

fn id(run: &Run) -> String {
    text(run, "id").unwrap_or_default().to_owned()
}

/// Where a turn without a run of its own stands.
fn absent(
    transaction: &Transaction<'_>,
    thread_id: &str,
    missing: Missing,
) -> rusqlite::Result<Turn> {
    Ok(match missing {
        Missing::Run => Turn::Absent,
        Missing::Thread => {
            // A thread that was deleted left its record; one that was never made has none.
            let made = transaction
                .prepare_cached(
                    "SELECT 1 FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
                )?
                .exists([thread_id])?;
            if made {
                failed("its thread was deleted before the agent finished.")
            } else {
                Turn::Absent
            }
        }
        Missing::Joined => failed(
            "its prompt was sent into another turn of the thread, whose answer is not the step's.",
        ),
    })
}

/// What the thread has past a turn of the step that ended.
#[derive(Debug, Default)]
struct After {
    /// The message of the turn the step goes on with.
    next: Option<(String, Whose)>,
    /// Whether a turn its background work started was cancelled before it began.
    dropped: bool,
    /// Whether another turn runs in the thread, or is about to.
    beside: bool,
    /// Whether the thread is asked for another attempt or step since, whose work this turn no
    /// longer waits for.
    left: bool,
    /// Whether someone stopped the thread since.
    stopped: bool,
    /// Whether a restart cut background work the agent waited for.
    cut: bool,
}

impl After {
    fn read(
        transaction: &Transaction<'_>,
        thread_id: &str,
        run: &Run,
        waits: &Waits,
    ) -> rusqlite::Result<Self> {
        let runs = control::runs(transaction, thread_id)?;
        let mut later: Vec<&Run> = runs
            .iter()
            .filter(|later| {
                restart_note::ran_after(later, run)
                    && text(later, "status") != Some("rolled_back")
                    // It goes on with the turn it continues.
                    && !later.contains_key(CONTINUES)
            })
            .collect();
        later.sort_by(|one, other| {
            if restart_note::ran_after(other, one) {
                Ordering::Less
            } else if restart_note::ran_after(one, other) {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        });
        let cut = |run: &Run| {
            restart_note::work_of(run)
                .iter()
                .any(restart_note::is_awaited)
        };
        let mut after = Self {
            cut: cut(run),
            ..Self::default()
        };
        for later in later {
            let Some(message) = text(later, "userMessageId") else {
                continue;
            };
            if message.starts_with(STEP_MESSAGE) {
                after.left = true;
                break;
            }
            let status = text(later, "status").unwrap_or_default();
            if is_wake(transaction, thread_id, message)? {
                // The restart that `run` continues after left it nothing to report.
                if run.contains_key(CONTINUES) && ordinal(later) < ordinal(run) {
                    continue;
                }
                if status != "cancelled" || started(later) {
                    after.next = Some((message.to_owned(), Whose::Work));
                    return Ok(after);
                }
                after.dropped = true;
                continue;
            }
            // A restart notes the work it cut on the last turn of the thread, and goes on with it
            // from there.
            let carries_on = status == "completed" && cut(later);
            if started(later) && (waits.contains(&id(run)) || carries_on) {
                after.next = Some((message.to_owned(), Whose::Others));
                return Ok(after);
            }
            after.beside |= matches!(status, "preparing" | "starting" | "running" | "waiting")
                || (status == "queued" && later.get("queueHeld") != Some(&json!(true)));
            after.cut |= cut(later);
        }
        after.stopped = stopped_since(transaction, thread_id, run)?;
        Ok(after)
    }
}

/// The field of a run that continues one a restart cut.
const CONTINUES: &str = "restartContinuationOfRunId";

fn started(run: &Run) -> bool {
    run.get("startedAt")
        .is_some_and(|started| !started.is_null())
}

fn ordinal(run: &Run) -> Option<i64> {
    run.get("ordinal").and_then(Value::as_i64)
}

/// Whether the message is the one the server sends when a provider starts a turn by itself, as it
/// does once background work ends.
fn is_wake(
    transaction: &Transaction<'_>,
    thread_id: &str,
    message_id: &str,
) -> rusqlite::Result<bool> {
    transaction
        .prepare_cached(
            "SELECT 1 FROM orchestration_v2_projection_messages \
             WHERE thread_id = ?1 AND message_id = ?2 \
               AND json_extract(payload_json, '$.createdBy') = 'agent' \
               AND json_extract(payload_json, '$.creationSource') = 'provider'",
        )?
        .exists([thread_id, message_id])
}

/// Whether Stop reached the thread once `run` had ended, which ends the work its agent waited for.
fn stopped_since(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run: &Run,
) -> rusqlite::Result<bool> {
    let Some(ended) = text(run, "completedAt").and_then(parse_millis) else {
        return Ok(false);
    };
    let mut stops = transaction.prepare_cached(
        "SELECT json_extract(payload_json, '$.startedAt') \
         FROM orchestration_v2_projection_turn_items \
         WHERE thread_id = ?1 AND type = 'run_interrupt_request'",
    )?;
    let stops = stops
        .query_map([thread_id], |row| row.get::<_, Option<String>>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(stops
        .iter()
        .flatten()
        .filter_map(|at| parse_millis(at))
        .any(|at| at >= ended))
}

/// Whether a subagent the provider ran in the turn ended after it.
fn outlived(transaction: &Transaction<'_>, thread_id: &str, run: &Run) -> rusqlite::Result<bool> {
    let mut ends = transaction.prepare_cached(
        "SELECT json_extract(payload_json, '$.completedAt') \
         FROM orchestration_v2_projection_turn_items \
         WHERE thread_id = ?1 AND run_id = ?2 AND type = 'subagent' \
           AND json_extract(payload_json, '$.origin') IS NOT 'app_owned'",
    )?;
    let ends = ends
        .query_map([thread_id, &id(run)], |row| row.get::<_, Option<String>>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let ended = text(run, "completedAt").and_then(parse_millis);
    Ok(ends
        .iter()
        .flatten()
        .any(|at| parse_millis(at) > ended && ended.is_some()))
}

/// How the turn ended, and with which answer.
fn end(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run: &Run,
    how: Ended,
) -> rusqlite::Result<End> {
    let run_id = id(run);
    Ok(match how {
        Ended::Completed => {
            let notice = stop_notice(transaction, &run_id)?;
            match answer(transaction, thread_id, run)? {
                Some(answer) => End::Answered(Answer {
                    notice,
                    outlived: outlived(transaction, thread_id, run)?,
                    ..answer
                }),
                None => End::Failed(match notice {
                    Some(notice) => {
                        format!("the agent ended without an answer. {}", sentence(&notice))
                    }
                    None => "the agent ended without an answer.".to_owned(),
                }),
            }
        }
        Ended::Failed(failure) => End::Failed(failure_reason(run, failure.as_ref())),
        Ended::Interrupted => End::Failed(STOPPED.to_owned()),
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
            match (cut, started(run)) {
                (true, true) => End::Cut,
                (true, false) => End::Unsent("the server stopped before the agent got the prompt."),
                (false, _) => {
                    End::Failed("its prompt was cancelled before the agent got it.".to_owned())
                }
            }
        }
    })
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
                outlived: false,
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
