//! What the user types to the thread on screen, and how it and the answers to approvals go to the
//! server. The page has the text field, and says what is in it each time that changes, so the
//! state can keep a draft for each thread and give back what did not go.

use std::collections::VecDeque;

use tern_composer::drafts::Draft;
use tern_composer::{dispatch, side_chat};
use tern_core::command::{Attempt, NotSent};
use tern_protocol::command::Command;
use tern_protocol::ids::{MessageId, RuntimeRequestId};
use tern_protocol::thread::ApprovalDecision;
use tern_state::{AnswerAsk, DraftPlace, Reply, SendAsk, TalkAsk, TalkChange, TalkFailure, ToSend};

use super::*;
use crate::wire::{Blocked, Composer, Decision, Failure};

/// The text field of the page, as it said last.
pub(super) struct Typed {
    text: String,
    /// Whether an input method still composes some of it, so that nothing may be changed in it.
    composing: bool,
    /// Where what it holds belongs.
    place: Option<DraftPlace>,
    /// Whether the state has something to put back into it.
    comes_back: bool,
}

/// A message on its way, after the commands that go before it.
pub(super) struct Going {
    message: MessageId,
    thread: ThreadId,
    /// What is still to go. The first is the one that the server was asked for.
    commands: VecDeque<Command>,
}

/// A command that the server may have taken or not, as the connection went before it said so.
/// It goes again by the next one. The server knows it by its id, and takes it once.
pub(super) struct Lost {
    asked: Asked,
    command: Command,
}

impl Typed {
    pub(super) fn nothing() -> Self {
        Self {
            text: String::new(),
            composing: false,
            place: None,
            comes_back: false,
        }
    }
}

impl Desk {
    pub(super) fn typed(&mut self, text: String, composing: bool, clock: Clock) -> Turn {
        self.typed.text = text;
        self.typed.composing = composing;
        self.take([], clock)
    }

    /// Sends what is typed to the thread on screen, if that can take it.
    pub(super) fn reply(&mut self, clock: Clock) -> Turn {
        let open = self.state.talk(Pane::Main);
        let Some(place) = open.place.filter(|_| self.blocked().is_none()) else {
            return self.turn(Turn::empty(), clock);
        };
        let ask = SendAsk {
            place,
            question: None,
            editing: None,
            held: Draft {
                text: self.typed.text.clone(),
                attachments: Vec::new(),
            },
            composed: None,
            // The desktop's own, until the page has settings for it.
            follow_up: dispatch::FollowUp::default(),
            alternate: false,
            time: clock.time,
        };
        let send = TalkChange::Send {
            pane: Pane::Main,
            ask: Box::new(ask),
        };
        self.take([Input::Talk(send)], clock)
    }

    /// Answers the approval `request`.
    pub(super) fn respond(&mut self, request: String, decision: Decision, clock: Clock) -> Turn {
        if !self.operates {
            return self.turn(Turn::empty(), clock);
        }
        let respond = AnswerAsk::Respond {
            request: RuntimeRequestId(request),
            decision: match decision {
                Decision::Accept => ApprovalDecision::Accept,
                Decision::AcceptForSession => ApprovalDecision::AcceptForSession,
                Decision::AcceptAlways => ApprovalDecision::AcceptAlways,
                Decision::Decline => ApprovalDecision::Decline,
                Decision::Cancel => ApprovalDecision::Cancel,
            },
        };
        let asked = TalkChange::Asked {
            stream: self.state.talk(Pane::Main).stream,
            ask: TalkAsk::Answer(respond),
        };
        self.take([Input::Talk(asked)], clock)
    }

    /// Why nothing typed can go, as of what the server and the thread say now.
    fn blocked(&self) -> Option<Blocked> {
        let status = self.state.servers().active().map(|server| server.status());
        if !self.operates {
            Some(Blocked::ReadOnly)
        } else if status != Some(ServerStatus::Connected) || !self.talk.is_there() {
            Some(Blocked::NotConnected)
        } else if self.talk.is_put_away() {
            Some(Blocked::PutAway)
        } else if self.talk.asks() {
            // Its answer would go in this field, which the page cannot do yet.
            Some(Blocked::Question)
        } else {
            // It would start a conversation that the page has no place for.
            side_chat::parse(&self.typed.text).map(|_| Blocked::SideChat)
        }
    }

    pub(super) fn composer_now(&self) -> Composer {
        let t = tern_composer::text::text(self.talk.locale());
        let shown = self.talk.shown();
        let failed = match &shown.failure {
            Some(TalkFailure::Of(attempt, reason)) => Some(t.failed(*attempt, reason)),
            // Those are of files, settings and side chats, which the page does not have.
            Some(TalkFailure::Cannot(_) | TalkFailure::NoFolder(_)) | None => None,
        };
        Composer {
            blocked: self.blocked(),
            declines: (shown.composer.declines).then(|| t.decline_and_redirect.to_owned()),
            send: t.send.to_owned(),
            failed,
        }
    }

    /// Keeps the draft of each thread as the user goes from one to another, and puts back what
    /// did not go.
    pub(super) fn go_on_with_draft(&mut self, now: Instant, turn: &mut Turn) {
        let place = self.state.talk(Pane::Main).place;
        if self.typed.place != place {
            let from = std::mem::replace(&mut self.typed.place, place);
            let held = Draft {
                text: std::mem::take(&mut self.typed.text),
                attachments: Vec::new(),
            };
            let turned = TalkChange::Turned {
                pane: Pane::Main,
                from,
                held,
            };
            self.hear(Input::Talk(turned), now, turn);
        }
        if self.typed.comes_back && !self.typed.composing {
            self.typed.comes_back = false;
            let back = TalkChange::BringBack {
                pane: Pane::Main,
                text: self.typed.text.clone(),
                files: Vec::new(),
            };
            self.hear(Input::Talk(back), now, turn);
        }
    }

    /// Does what the state says of the text field.
    pub(super) fn field(&mut self, effect: &Effect) {
        match effect {
            Effect::Compose(Compose {
                pane: Pane::Main,
                text: Some(text),
                ..
            }) => self.put(text.clone()),
            Effect::DraftBack(Pane::Main) => self.typed.comes_back = true,
            _ => {}
        }
    }

    /// Takes in what the state answered about the text field.
    pub(super) fn field_reply(&mut self, reply: Reply) -> Option<&'static str> {
        match reply {
            Reply::Draft(draft) => self.put(draft.text),
            Reply::Returned(back) => {
                let mut text = self.typed.text.clone();
                for insertion in back {
                    text.replace_range(insertion.at, &insertion.text);
                }
                self.put(text);
            }
            _ => return Some("reply"),
        }
        None
    }

    /// Has the text field hold `text`. The turn says so where it holds something else.
    fn put(&mut self, text: String) {
        self.typed.text = text;
        self.puts = true;
    }

    /// Gives what the text field is to hold, if the state changed that.
    pub(super) fn put_now(&mut self) -> Option<String> {
        std::mem::take(&mut self.puts).then(|| self.typed.text.clone())
    }

    /// Sends a message and what goes before it, one after the other.
    pub(super) fn send(&mut self, send: ToSend, turn: &mut Turn) {
        match send {
            ToSend::Message {
                command, before, ..
            } => {
                let Command::MessageDispatch {
                    message_id,
                    thread_id,
                    ..
                } = &*command
                else {
                    // A subagent is started by another command, for which the page has no place.
                    return turn.leave(Some("subagent"));
                };
                let going = Going {
                    message: message_id.clone(),
                    thread: thread_id.clone(),
                    commands: before.into_iter().chain([*command]).collect(),
                };
                self.send_next(going, turn);
            }
            ToSend::Launch { .. } => turn.leave(Some("newThread")),
        }
    }

    fn send_next(&mut self, going: Going, turn: &mut Turn) {
        if let Some(command) = going.commands.front().cloned() {
            self.dispatch(Asked::Message(going), command, turn);
        }
    }

    pub(super) fn dispatch(&mut self, asked: Asked, command: Command, turn: &mut Turn) {
        let number = self.ask(asked);
        turn.calls.push(Call {
            number,
            method: DISPATCH_COMMAND.to_owned(),
            input: value(&command),
        });
        self.sent.insert(number, command);
    }

    /// The server took the first command of `going` as the change with this `sequence`.
    pub(super) fn went(&mut self, mut going: Going, sequence: u64, clock: Clock) -> Turn {
        let mut turn = Turn::empty();
        let Some(command) = going.commands.pop_front() else {
            return self.turn(turn, clock);
        };
        self.send_next(going, &mut turn);
        let taken = Event::CommandTaken(command.id().clone(), sequence);
        let (input, _) = route(self.server, taken, true, clock.time);
        self.take_into(turn, input, clock)
    }

    /// The server did not do `asked`, or nobody knows whether it did.
    pub(super) fn not_done(
        &mut self,
        asked: Asked,
        command: Command,
        failure: Failure,
        clock: Clock,
    ) -> Turn {
        let reason = match failure {
            Failure::Lost => {
                self.lost.push(Lost { asked, command });
                let mut turn = Turn::empty();
                self.send_again(&mut turn);
                return self.turn(turn, clock);
            }
            // The field says why, and how to pair for more.
            Failure::Forbidden => {
                self.operates = false;
                None
            }
            Failure::Refused { reason } => Some(reason),
        };
        match asked {
            Asked::Message(going) => self.take_back(going, reason.map(NotSent::from), clock),
            Asked::Command(refused) => {
                let of_talk = refused.thread.as_ref() == self.talk.thread();
                let attempt = refused.attempt;
                let failed = Event::CommandFailed(*refused, String::new());
                let (input, _) = route(self.server, failed, true, clock.time);
                let says = reason
                    .filter(|_| of_talk)
                    .map(|why| said_in_talk(attempt, why));
                self.take(input.into_iter().chain(says), clock)
            }
            _ => self.turn(Turn::empty(), clock),
        }
    }

    /// A message did not go, so what it said is back in the field.
    fn take_back(&mut self, going: Going, why: Option<NotSent>, clock: Clock) -> Turn {
        let shows = self.talk.thread() == Some(&going.thread);
        let says = why
            .filter(|_| shows)
            .map(|why| said_in_talk(Attempt::Message, why.reason));
        let refused = Input::MessageRefused(going.message);
        self.take([refused].into_iter().chain(says), clock)
    }

    /// Asks once more for what nobody knows the end of, once there is a connection.
    pub(super) fn send_again(&mut self, turn: &mut Turn) {
        if !self.connected {
            return;
        }
        for Lost { asked, command } in std::mem::take(&mut self.lost) {
            self.dispatch(asked, command, turn);
        }
    }
}

fn said_in_talk(attempt: Attempt, reason: String) -> Input {
    Input::Talk(TalkChange::Failed {
        pane: Pane::Main,
        failure: TalkFailure::Of(attempt, reason),
    })
}
