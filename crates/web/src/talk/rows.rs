//! The rows of the conversation in the shape that crosses to the page.

use std::collections::HashSet;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use tern_conversation::markdown::composed_link_labels;
use tern_conversation::message_context::{answer_text, display_text};
use tern_conversation::reading::{Placed, Reading};
use tern_conversation::text::{Text, text};
use tern_conversation::{Author, Message, PendingApproval, work_log};
use tern_core::label_text::composed;
use tern_core::timestamps::day_aware_at;
use tern_protocol::ids::TurnItemId;
use tern_protocol::thread::{ApprovalDecision, ApprovalOption, RuntimeRequestKind};
use tern_state::ShownTalk;

use crate::wire::{Choice, Decision, Icon, Picture, Queued, StepLine, TalkRow};

use super::{OffsetAt, steps};

/// What the rows are made of.
pub struct Source<'a> {
    pub reading: &'a Reading,
    pub shown: &'a ShownTalk,
    /// The answers that close their response, which say when they were written.
    pub closing: &'a HashSet<&'a TurnItemId>,
    pub time: Timestamp,
    pub offset: OffsetAt,
}

impl Source<'_> {
    fn words(&self) -> &'static Text {
        text(self.reading.locale)
    }

    /// `None` for what the page does not show.
    pub fn row(&self, row: Placed<'_>) -> Option<TalkRow> {
        match row {
            Placed::Row(row) => Some(self.logged(row)),
            Placed::Changes(_) => None,
            Placed::Approval(approval) => Some(self.approval(approval)),
            Placed::Queue => Some(self.queue()),
        }
    }

    fn logged(&self, row: work_log::Row<'_>) -> TalkRow {
        match row {
            work_log::Row::Message(message) => self.message(message),
            work_log::Row::Plan { id, markdown } => TalkRow::Plan {
                id: id.0.clone(),
                markdown: composed_link_labels(markdown).into_owned(),
            },
            work_log::Row::Page { id, page } => TalkRow::Page {
                id: id.0.clone(),
                attachment: page.attachment.to_owned(),
                title: composed(page.title).into_owned(),
            },
            work_log::Row::Turn(turn) => TalkRow::Turn {
                turn: turn.key,
                words: turn.label,
                open: turn.open,
            },
            work_log::Row::Working { since } => TalkRow::Working {
                words: self.working(since),
            },
            work_log::Row::Work(group) => self.steps(group),
        }
    }

    fn message(&self, message: Message<'_>) -> TalkRow {
        let asks = message.author == Author::User;
        let sent = message.attachments.iter();
        let files = sent.clone().filter(|sent| !sent.image);
        let files: Vec<&str> = files.map(|sent| sent.name).collect();
        let time = message
            .updated_at
            .filter(|_| !message.streaming && (asks || self.closing.contains(message.id)));
        TalkRow::Message {
            id: message.id.0.clone(),
            asks,
            text: match message.author {
                Author::User => display_text(message.text).into_owned(),
                Author::Assistant => answer_text(message.text),
            },
            streaming: message.streaming,
            images: sent
                .filter(|sent| sent.image)
                .map(|sent| Picture {
                    id: sent.id.to_owned(),
                    name: sent.name.to_owned(),
                })
                .collect(),
            files: (!files.is_empty())
                .then(|| (self.words().attached)(&composed(&files.join(", ")))),
            unfinished: message.unfinished.map(str::to_owned),
            time: time.and_then(|at| self.written(at)),
        }
    }

    /// When something was written at the ISO 8601 time `at`.
    fn written(&self, at: &str) -> Option<String> {
        let here = |time: Timestamp| time.to_zoned_datetime(TimeZone::fixed((self.offset)(time)));
        let (at, now) = (here(at.parse().ok()?), here(self.time));
        Some(day_aware_at(&at, &now, self.reading.locale))
    }

    /// How long the turn under way has worked since `since`, or what holds it up.
    fn working(&self, since: Option<&str>) -> String {
        let (t, locale) = (self.words(), self.reading.locale);
        if self.shown.composer.stopping {
            return t.stopping.to_owned();
        }
        if let Some(silence) = &self.shown.silence {
            let duration = work_log::silent_for(&silence.since, self.time, locale);
            let [before, after] = (t.no_response)(&duration);
            return [&before, &silence.agent, &after]
                .map(String::as_str)
                .concat();
        }
        match since {
            Some(since) => (t.working_for)(&work_log::working_for(since, self.time, locale)),
            None => t.working.to_owned(),
        }
    }

    fn steps(&self, group: work_log::Group<'_>) -> TalkRow {
        let id = group.id().0.clone();
        let line = match group.shape {
            work_log::Shape::Single => None,
            work_log::Shape::Summary(summary) => Some(StepLine {
                words: summary.text,
                icon: summary.action.map_or(Icon::Tool, steps::icon),
                open: group.open,
                failed: summary.failed,
                running: false,
            }),
            work_log::Shape::Live {
                label,
                action,
                running,
            } => Some(StepLine {
                words: label,
                icon: steps::icon(action),
                open: group.open,
                failed: 0,
                running,
            }),
        };
        let show = line.is_none() || group.open;
        let shown = group.steps.iter().filter(|_| show);
        TalkRow::Steps {
            id,
            line,
            steps: shown.map(|step| steps::step(step, self.reading)).collect(),
        }
    }

    fn approval(&self, approval: PendingApproval<'_>) -> TalkRow {
        let t = self.words();
        let (label, _) = t.approval(approval.kind);
        // Declining and approving are in sight, and the rest waits in the menu.
        let (choices, more): (Vec<_>, Vec<_>) = approval.options.iter().partition(|option| {
            matches!(
                option.decision,
                ApprovalDecision::Decline | ApprovalDecision::Accept
            )
        });
        let choices_of = |options: Vec<&ApprovalOption>| {
            let options = options.into_iter().filter_map(choice);
            options.collect()
        };
        TalkRow::Approval {
            request: approval.request_id.0.clone(),
            icon: match approval.kind {
                RuntimeRequestKind::Command => Icon::Command,
                RuntimeRequestKind::FileChange => Icon::Edit,
                RuntimeRequestKind::FileRead => Icon::Read,
                RuntimeRequestKind::McpElicitation => Icon::Mcp,
                _ => Icon::Tool,
            },
            label: label.to_owned(),
            prompt: approval.prompt.unwrap_or(label).to_owned(),
            server: approval.server.map(str::to_owned),
            reason: approval.reason.map(str::to_owned),
            choices: choices_of(choices),
            more: choices_of(more),
            words: match approval.can_respond {
                true => t.waiting_for_approval.to_owned(),
                false => t.provider_gone.to_owned(),
            },
            open: approval.can_respond && !self.shown.responding.contains(approval.request_id),
        }
    }

    fn queue(&self) -> TalkRow {
        let waiting = self.reading.thread.queued_messages().into_iter();
        let waiting = waiting.map(|message| Queued {
            id: message.run.0.clone(),
            text: display_text(message.text).into_owned(),
        });
        let sending = self.shown.sending.queued().map(|sent| Queued {
            id: sent.message.0.clone(),
            text: display_text(&sent.text).into_owned(),
        });
        TalkRow::Queue {
            messages: waiting.chain(sending).collect(),
        }
    }
}

/// `None` for a decision that only a newer server knows, which could not be sent.
fn choice(option: &ApprovalOption) -> Option<Choice> {
    Some(Choice {
        decision: match option.decision {
            ApprovalDecision::Accept => Decision::Accept,
            ApprovalDecision::AcceptForSession => Decision::AcceptForSession,
            ApprovalDecision::AcceptAlways => Decision::AcceptAlways,
            ApprovalDecision::Decline => Decision::Decline,
            ApprovalDecision::Cancel => Decision::Cancel,
            ApprovalDecision::Unknown => return None,
        },
        label: option.label.clone(),
        warning: option.warning.clone(),
    })
}
