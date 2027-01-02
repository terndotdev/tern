//! Where the rows stand that are not of the work log: what a turn changed, the approvals that
//! the provider waits on and the queue.

use tern_protocol::ids::TurnItemId;

use crate::user_message::{self, Attribution};
use crate::{Author, Message, PendingApproval, work_log};

/// A row of the conversation where it is drawn.
#[derive(Debug, Clone, PartialEq)]
pub enum Placed<'a> {
    /// A row of the work log. Of the user's messages that steer one after another, the first
    /// alone has its mark.
    Row(work_log::Row<'a>),
    /// What the turn changed that this item is the last of.
    Changes(&'a TurnItemId),
    Approval(PendingApproval<'a>),
    /// The messages that wait for the run under way.
    Queue,
}

/// `shown` with the other rows among and after them. `changed` says after which items a card of
/// what their turn changed shows.
pub(super) fn placed<'a>(
    shown: Vec<work_log::Row<'a>>,
    changed: &dyn Fn(&TurnItemId) -> bool,
    approvals: Vec<PendingApproval<'a>>,
    queue: bool,
) -> Vec<Placed<'a>> {
    let mut rows = Vec::with_capacity(shown.len());
    // What a folded turn changed shows after the rows of its turn that stay, as it would after
    // its last row.
    let mut folded: Option<&TurnItemId> = None;
    // The user's message before, for a run of steers that shows one mark.
    let mut previous_message: Option<(Option<Attribution>, bool)> = None;
    for mut row in shown {
        let this_message = match &row {
            work_log::Row::Message(message) if message.author == Author::User => {
                Some((message.attribution, message.steer.is_some()))
            }
            _ => None,
        };
        let continues = this_message
            .is_some_and(|this| user_message::continues_steer(previous_message.take(), this));
        previous_message = this_message;
        if continues && let work_log::Row::Message(message) = &mut row {
            message.steer = None;
        }
        if starts_turn(&row)
            && let Some(turn) = folded.take()
        {
            rows.push(Placed::Changes(turn));
        }
        let changes = item_ids(&row).into_iter().find(|id| changed(id));
        let folds = matches!(&row, work_log::Row::Turn(turn) if !turn.open);
        rows.push(Placed::Row(row));
        match changes {
            Some(turn) if folds => folded = Some(turn),
            Some(turn) => rows.push(Placed::Changes(turn)),
            None => {}
        }
    }
    rows.extend(folded.map(Placed::Changes));
    // The approvals the provider waits on end the conversation, as upstream's pending approval
    // rows; the work log leaves their steps out.
    rows.extend(approvals.into_iter().map(Placed::Approval));
    rows.extend(queue.then_some(Placed::Queue));
    rows
}

fn starts_turn(row: &work_log::Row<'_>) -> bool {
    matches!(
        row,
        work_log::Row::Turn(_)
            | work_log::Row::Working { .. }
            | work_log::Row::Message(Message {
                author: Author::User,
                ..
            })
    )
}

/// The turn items a row stands for: those it draws, or those a folded turn
/// hides.
fn item_ids<'a>(row: &work_log::Row<'a>) -> Vec<&'a TurnItemId> {
    match row {
        work_log::Row::Message(message) => vec![message.id],
        work_log::Row::Plan { id, .. } | work_log::Row::Page { id, .. } => vec![*id],
        work_log::Row::Work(group) => group.steps.iter().map(|step| step.id).collect(),
        work_log::Row::Turn(turn) if !turn.open => turn.hidden.clone(),
        work_log::Row::Turn(_) | work_log::Row::Working { .. } => Vec::new(),
    }
}
