//! Long conversations for the benchmark, made from the rows of the recorded one:
//! each turn is a copy of the recorded turn with ids, places and texts of its
//! own, so nothing here writes what a server sends by hand. What a conversation
//! has to end as is put together here too, without [`Thread::apply`].

use tern_conversation::Thread;
use tern_protocol::ids::{MessageId, NodeId, RunAttemptId, RunId, TurnItemId};
use tern_protocol::thread::{
    ConversationMessage, ProjectedTurnItem, Run, RunAttempt, RunAttemptStatus, RunStatus,
    ThreadChange, ThreadEvent, ThreadProjection, ThreadStreamItem, TurnItem, TurnItemContent,
    TurnItemStatus, TurnItemVisibility,
};

use crate::text;

/// The events of [`LiveTurn::until_steered`].
pub const EVENTS_UNTIL_STEERED: usize = 9;
/// The events of [`LiveTurn::answered`]: the attempt that goes on, two for each
/// part of its answer, and two at its end.
pub const EVENTS_ANSWERED: usize = 1 + 2 * ANSWER_PARTS + 2;
/// How many parts the answer of a live turn streams in.
const ANSWER_PARTS: usize = 40;
/// The rows a turn shows: the question, a command and the answer.
const ROWS_PER_TURN: usize = 3;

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

/// One more turn as it happens, after the user took the last one back.
pub struct LiveTurn {
    /// The last turn is rolled back, which hides its rows. The new one starts,
    /// is steered and runs a command. The steer leaves the result of an
    /// interrupt, which shows above the command until the attempt it was in is
    /// superseded, the last event. So it leaves a gap among the rows.
    pub until_steered: Vec<ThreadStreamItem>,
    /// Another attempt goes on, and its answer streams in.
    pub answered: Vec<ThreadStreamItem>,
    /// The thread it has to leave. Its last row is the answer, and those before
    /// it are the ones to show once the turn was steered.
    pub after: ThreadProjection,
}

impl Turn {
    /// Adds the turn at the end of `thread`, with every item shown.
    fn add_to(self, thread: &mut ThreadProjection) {
        thread.runs.push(self.run);
        thread.attempts.push(self.attempt);
        thread.messages.extend(self.messages);
        for item in self.items {
            thread.turn_items.push(item.clone());
            thread.visible_turn_items.push(ProjectedTurnItem {
                position: thread.visible_turn_items.len() as u32,
                visibility: TurnItemVisibility::Local,
                source_thread_id: item.thread_id.clone(),
                source_item_id: item.id.clone(),
                item,
            });
        }
    }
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
            // Every other place is free, for a row between two of the turn's.
            let ordinal = 2 * (index * ROWS_PER_TURN + place);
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
            projection: Box::new(self.projection(turns)),
            history_cursor: None,
            has_more_history: false,
            questions: None,
        });
        thread.apply(ThreadStreamItem::Synchronized);
        thread
    }

    fn projection(&self, turns: usize) -> ThreadProjection {
        let mut thread = self.thread.clone();
        for index in 0..turns {
            self.turn(index).add_to(&mut thread);
        }
        thread
    }

    /// The turn that comes after the first `turns`, at least one, whose events
    /// follow `sequence`. Its answer arrives with all of its text so far each
    /// time.
    pub fn live_turn(&self, turns: usize, sequence: u64) -> LiveTurn {
        let turn = self.turn(turns);
        let Turn {
            run,
            attempt,
            messages: [asked, answered],
            items: [question, command, answer],
        } = self.turn(turns);
        let rolled_back = Run {
            status: RunStatus::RolledBack,
            ..self.turn(turns - 1).run
        };
        let replaced = RunAttempt {
            id: RunAttemptId(format!("replaced-{turns:08}")),
            root_node_id: NodeId(format!("replaced-node-{turns:08}")),
            ..attempt.clone()
        };
        let superseded = RunAttempt {
            status: RunAttemptStatus::Superseded,
            ..replaced.clone()
        };
        let interrupted = TurnItem {
            id: TurnItemId(format!("interrupted-{turns:08}")),
            node_id: Some(replaced.root_node_id.clone()),
            ordinal: command.ordinal - 1,
            content: TurnItemContent::RunInterruptResult,
            ..command.clone()
        };

        let mut after = self.projection(turns);
        after.runs.pop();
        after.runs.push(rolled_back.clone());
        let kept = after.visible_turn_items.len() - ROWS_PER_TURN;
        after.visible_turn_items.truncate(kept);
        after.attempts.push(superseded.clone());
        turn.add_to(&mut after);
        // The result of the interrupt stays an item, before the command and the
        // answer.
        let place = after.turn_items.len() - 2;
        after.turn_items.insert(place, interrupted.clone());

        let until_steered = vec![
            ThreadChange::Run(rolled_back),
            ThreadChange::Run(Run {
                status: RunStatus::Running,
                active_attempt_id: Some(replaced.id.clone()),
                completed_at: None,
                ..run.clone()
            }),
            ThreadChange::RunAttempt(replaced),
            ThreadChange::Message(asked),
            ThreadChange::TurnItem(Box::new(question)),
            ThreadChange::TurnItem(Box::new(interrupted)),
            ThreadChange::TurnItem(Box::new(TurnItem {
                status: TurnItemStatus::Running,
                completed_at: None,
                ..command.clone()
            })),
            ThreadChange::TurnItem(Box::new(command)),
            ThreadChange::RunAttempt(superseded),
        ];
        let mut streamed = vec![ThreadChange::RunAttempt(attempt.clone())];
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
            streamed.push(ThreadChange::Message(so_far));
            streamed.push(ThreadChange::TurnItem(Box::new(row)));
        }
        streamed.push(ThreadChange::RunAttempt(attempt));
        streamed.push(ThreadChange::Run(run));

        let events = |changes: Vec<ThreadChange>, sequence: u64| {
            changes
                .into_iter()
                .zip(sequence + 1..)
                .map(|(change, sequence)| self.event(sequence, change))
                .collect()
        };
        LiveTurn {
            answered: events(streamed, sequence + until_steered.len() as u64),
            until_steered: events(until_steered, sequence),
            after,
        }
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
