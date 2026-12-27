//! Long conversations for the benchmark, made from the rows of the recorded one:
//! each turn is a copy of the recorded turn with ids, places and texts of its
//! own, so nothing here writes what a server sends by hand.

use tern_conversation::Thread;
use tern_protocol::ids::{MessageId, NodeId, RunAttemptId, RunId, TurnItemId};
use tern_protocol::thread::{
    ConversationMessage, Run, RunAttempt, RunStatus, ThreadChange, ThreadEvent, ThreadProjection,
    ThreadStreamItem, TurnItem, TurnItemContent, TurnItemStatus,
};

use crate::text;

/// The events of [`Template::live_turn`]: those before the answer, two for each
/// part of it, and two after it.
pub const LIVE_EVENTS: usize = 6 + 2 * ANSWER_PARTS + 2;
/// How many parts the answer of a live turn streams in.
const ANSWER_PARTS: usize = 40;
/// The rows a turn shows: the question, a command and the answer.
pub const ROWS_PER_TURN: usize = 3;

/// The rows of the recorded turn that every turn is copied from.
pub struct Template {
    /// The recorded thread without the turn's own rows.
    thread: ThreadProjection,
    run: Run,
    attempt: RunAttempt,
    asked: ConversationMessage,
    answered: ConversationMessage,
    question: TurnItem,
    command: TurnItem,
    answer: TurnItem,
}

/// One turn, finished.
struct Turn {
    run: Run,
    attempt: RunAttempt,
    messages: [ConversationMessage; 2],
    items: [TurnItem; ROWS_PER_TURN],
}

impl Template {
    /// Takes the rows from the recording's last snapshot.
    pub fn new(recorded: &ThreadProjection) -> Result<Self, String> {
        let item = |what: &str, wanted: fn(&TurnItemContent) -> bool| {
            let found = recorded.turn_items.iter().rfind(|row| wanted(&row.content));
            found.cloned().ok_or_else(|| missing(what))
        };
        Ok(Self {
            run: recorded.runs.first().cloned().ok_or(missing("run"))?,
            attempt: recorded
                .attempts
                .first()
                .cloned()
                .ok_or(missing("attempt"))?,
            asked: recorded
                .messages
                .first()
                .cloned()
                .ok_or(missing("message"))?,
            answered: recorded
                .messages
                .last()
                .cloned()
                .ok_or(missing("message"))?,
            question: item("question", |content| {
                matches!(content, TurnItemContent::UserMessage { .. })
            })?,
            command: item("command", |content| {
                matches!(content, TurnItemContent::CommandExecution { .. })
            })?,
            answer: item("answer", |content| {
                matches!(content, TurnItemContent::AssistantMessage { .. })
            })?,
            thread: ThreadProjection {
                runs: Vec::new(),
                attempts: Vec::new(),
                runtime_requests: Vec::new(),
                messages: Vec::new(),
                turn_items: Vec::new(),
                visible_turn_items: Vec::new(),
                checkpoints: Vec::new(),
                ..recorded.clone()
            },
        })
    }

    /// The turn at `index`, whose ids and places no other turn has.
    fn turn(&self, index: usize) -> Turn {
        let run_id = RunId(format!("run-{index:08}"));
        let attempt_id = RunAttemptId(format!("attempt-{index:08}"));
        let node_id = NodeId(format!("node-{index:08}"));
        let message = |of: &ConversationMessage, name: &str, text: String| ConversationMessage {
            id: MessageId(format!("{name}-{index:08}")),
            run_id: Some(run_id.clone()),
            text,
            ..of.clone()
        };
        let messages = [
            message(&self.asked, "question", text::question(index)),
            message(&self.answered, "answer", text::answer(index)),
        ];
        let item = |of: &TurnItem, place: usize| {
            let ordinal = index * ROWS_PER_TURN + place;
            TurnItem {
                id: TurnItemId(format!("item-{ordinal:08}")),
                run_id: Some(run_id.clone()),
                node_id: Some(node_id.clone()),
                ordinal: ordinal as u64,
                ..of.clone()
            }
        };
        let mut items = [
            item(&self.question, 1),
            item(&self.command, 2),
            item(&self.answer, 3),
        ];
        say(&mut items[0], &messages[0]);
        say(&mut items[2], &messages[1]);
        Turn {
            run: Run {
                id: run_id.clone(),
                ordinal: index as u64 + 1,
                user_message_id: messages[0].id.clone(),
                active_attempt_id: Some(attempt_id.clone()),
                ..self.run.clone()
            },
            attempt: RunAttempt {
                id: attempt_id,
                run_id,
                root_node_id: node_id,
                ..self.attempt.clone()
            },
            messages,
            items,
        }
    }

    /// A thread that holds the first `turns` turns, as a server's snapshot of
    /// it leaves the client.
    pub fn thread(&self, turns: usize) -> Thread {
        let mut thread = Thread::default();
        thread.apply(ThreadStreamItem::Snapshot {
            snapshot_sequence: 1,
            projection: Box::new(self.thread.clone()),
            history_cursor: None,
            has_more_history: false,
            questions: None,
        });
        for index in 0..turns {
            let turn = self.turn(index);
            let changes = [
                ThreadChange::Run(turn.run),
                ThreadChange::RunAttempt(turn.attempt),
            ];
            let messages = turn.messages.into_iter().map(ThreadChange::Message);
            let items = turn.items.into_iter().map(Box::new);
            for change in changes
                .into_iter()
                .chain(messages)
                .chain(items.map(ThreadChange::TurnItem))
            {
                let item = self.event(thread.sequence + 1, change);
                thread.apply(item);
            }
        }
        thread.apply(ThreadStreamItem::Synchronized);
        thread
    }

    /// The events of the turn at `index` as it runs, which follow `sequence`:
    /// the question, a command that starts and ends, and the answer, which
    /// arrives with all of its text so far each time.
    pub fn live_turn(&self, index: usize, sequence: u64) -> Vec<ThreadStreamItem> {
        let Turn {
            run,
            attempt,
            messages: [asked, answered],
            items: [question, command, answer],
        } = self.turn(index);
        let mut changes = vec![
            ThreadChange::Run(Run {
                status: RunStatus::Running,
                completed_at: None,
                ..run.clone()
            }),
            ThreadChange::RunAttempt(attempt.clone()),
            ThreadChange::Message(asked),
            ThreadChange::TurnItem(Box::new(question)),
            ThreadChange::TurnItem(Box::new(TurnItem {
                status: TurnItemStatus::Running,
                completed_at: None,
                ..command.clone()
            })),
            ThreadChange::TurnItem(Box::new(command)),
        ];
        let letters: Vec<char> = answered.text.chars().collect();
        for part in 1..=ANSWER_PARTS {
            let so_far = ConversationMessage {
                text: letters[..letters.len() * part / ANSWER_PARTS]
                    .iter()
                    .collect(),
                ..answered.clone()
            };
            let mut row = answer.clone();
            say(&mut row, &so_far);
            if part < ANSWER_PARTS {
                row.status = TurnItemStatus::Running;
                row.completed_at = None;
                if let TurnItemContent::AssistantMessage { streaming, .. } = &mut row.content {
                    *streaming = true;
                }
            }
            changes.push(ThreadChange::Message(so_far));
            changes.push(ThreadChange::TurnItem(Box::new(row)));
        }
        changes.push(ThreadChange::RunAttempt(attempt));
        changes.push(ThreadChange::Run(run));
        changes
            .into_iter()
            .zip(sequence + 1..)
            .map(|(change, sequence)| self.event(sequence, change))
            .collect()
    }

    fn event(&self, sequence: u64, change: ThreadChange) -> ThreadStreamItem {
        ThreadStreamItem::Event {
            sequence,
            event: Box::new(ThreadEvent {
                thread_id: self.thread.thread.id.clone(),
                change,
            }),
        }
    }
}

/// Gives the row of a message its text and its id.
fn say(item: &mut TurnItem, message: &ConversationMessage) {
    if let TurnItemContent::UserMessage {
        message_id, text, ..
    }
    | TurnItemContent::AssistantMessage {
        message_id, text, ..
    } = &mut item.content
    {
        message_id.clone_from(&message.id);
        text.clone_from(&message.text);
    }
}

fn missing(what: &str) -> String {
    format!("the recording's last snapshot has no {what} to copy")
}
