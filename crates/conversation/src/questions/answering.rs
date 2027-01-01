//! Answering the questions the provider waits on, one at a time: which one
//! shows, what was picked, typed and attached for each, and moving between
//! them, as upstream's `ComposerPendingUserInputPanel` and the composer's
//! draft for each question do.

use std::collections::{BTreeMap, HashMap, HashSet};

use tern_protocol::command::UserInputAnswer;
use tern_protocol::ids::RuntimeRequestId;
use tern_protocol::thread::UserInputQuestion;

use super::{Advance, Draft, advance, answers, initial_draft, option_value, set_custom, toggle};
use crate::thread::PendingQuestions;

#[cfg(test)]
mod tests;

/// The question shown and where it is among its request's questions.
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveQuestion {
    pub request: RuntimeRequestId,
    pub index: usize,
    pub count: usize,
    pub question: UserInputQuestion,
    pub can_respond: bool,
}

/// The answers given so far to the thread's pending requests. `A` is a file
/// attached to an answer: the question shown has the composer's, and those
/// of the others are kept here.
///
/// The methods take `pending`, the thread's
/// [`pending_questions`](crate::Thread::pending_questions).
#[derive(Debug)]
pub struct Answering<A> {
    /// By request and question id.
    drafts: HashMap<RuntimeRequestId, HashMap<String, Draft>>,
    /// The question shown of each request, by index: they go one at a time,
    /// as upstream's.
    shown: HashMap<RuntimeRequestId, usize>,
    /// The question whose banner is folded to its header line.
    folded: Option<(RuntimeRequestId, usize)>,
    /// The files attached to the answers of questions not shown, by request
    /// and question id.
    attached: HashMap<(RuntimeRequestId, String), Vec<A>>,
}

impl<A> Default for Answering<A> {
    fn default() -> Self {
        Self {
            drafts: HashMap::new(),
            shown: HashMap::new(),
            folded: None,
            attached: HashMap::new(),
        }
    }
}

impl<A> Answering<A> {
    /// The question shown: of the oldest request waiting on answers, the one
    /// the user is on, with its place among the request's questions.
    pub fn active(&self, pending: &[PendingQuestions<'_>]) -> Option<ActiveQuestion> {
        let pending = pending.first()?;
        let last = pending.questions.len().checked_sub(1)?;
        let index = self
            .shown
            .get(pending.request_id)
            .copied()
            .unwrap_or(0)
            .min(last);
        Some(ActiveQuestion {
            request: pending.request_id.clone(),
            index,
            count: pending.questions.len(),
            question: pending.questions[index].clone(),
            can_respond: pending.can_respond,
        })
    }

    /// What was given so far for the question shown.
    pub fn draft(&self, active: &ActiveQuestion) -> Option<&Draft> {
        self.drafts.get(&active.request)?.get(&active.question.id)
    }

    /// What was typed for the question shown.
    pub fn typed(&self, active: &ActiveQuestion) -> String {
        self.draft(active)
            .and_then(|draft| draft.custom.clone())
            .unwrap_or_default()
    }

    /// Gives each pending question its starting draft, and notes with
    /// [`set_attached`](Self::set_attached) whether the composer holds files.
    pub fn prepare(&mut self, pending: &[PendingQuestions<'_>], attached: bool) {
        for pending in pending {
            let drafts = self.drafts.entry(pending.request_id.clone()).or_default();
            for question in pending.questions {
                drafts
                    .entry(question.id.clone())
                    .or_insert_with(|| initial_draft(question));
            }
        }
        self.set_attached(pending, attached);
    }

    /// Notes on the question shown whether the composer holds files for its
    /// answer, which answer it on their own.
    pub fn set_attached(&mut self, pending: &[PendingQuestions<'_>], attached: bool) {
        if let Some(active) = self.active(pending) {
            self.drafts
                .entry(active.request)
                .or_default()
                .entry(active.question.id)
                .or_default()
                .attached = attached;
        }
    }

    /// Chooses or unchooses the option `value` of the question shown.
    pub fn pick(&mut self, active: &ActiveQuestion, value: &str) {
        let draft = toggle(&active.question, self.draft(active), value);
        self.set_draft(active, draft);
    }

    /// Takes `text` as the answer typed for the question shown. Returns
    /// whether that question takes typed answers.
    pub fn type_answer(&mut self, pending: &[PendingQuestions<'_>], text: &str) -> bool {
        let Some(active) = self
            .active(pending)
            .filter(|active| active.question.allow_custom_answer != Some(false))
        else {
            return false;
        };
        let draft = set_custom(&active.question, self.draft(&active), text);
        self.set_draft(&active, draft);
        true
    }

    fn set_draft(&mut self, active: &ActiveQuestion, draft: Draft) {
        self.drafts
            .entry(active.request.clone())
            .or_default()
            .insert(active.question.id.clone(), draft);
    }

    /// What moving on from the question shown does.
    pub fn advance(&self, pending: &[PendingQuestions<'_>]) -> Advance {
        let (Some(active), Some(first)) = (self.active(pending), pending.first()) else {
            return Advance::Stay;
        };
        let empty = HashMap::new();
        let drafts = self.drafts.get(&active.request).unwrap_or(&empty);
        advance(first.questions, drafts, active.index)
    }

    /// Whether the user can move on from the question shown, or send the answers after the
    /// last, with files `attached` to it or none.
    pub fn moves_on(&self, pending: &[PendingQuestions<'_>], attached: bool) -> bool {
        let (Some(active), Some(first)) = (self.active(pending), pending.first()) else {
            return false;
        };
        let mut drafts = self
            .drafts
            .get(&active.request)
            .cloned()
            .unwrap_or_default();
        drafts.entry(active.question.id).or_default().attached = attached;
        advance(first.questions, &drafts, active.index) != Advance::Stay
    }

    /// Shows the question at `index` of the request the user is on. `items`,
    /// the composer's files, stay with the question left and become those of
    /// the one shown. Returns what was typed for it, or `None` when nothing
    /// waits on an answer or the request has no such question.
    pub fn show(
        &mut self,
        pending: &[PendingQuestions<'_>],
        index: usize,
        items: &mut Vec<A>,
    ) -> Option<String> {
        let left = self.active(pending)?;
        if index >= left.count {
            return None;
        }
        self.put_away(&left, std::mem::take(items));
        self.shown.insert(left.request, index);
        let active = self.active(pending)?;
        *items = self.bring_back(&active);
        Some(self.typed(&active))
    }

    /// Keeps `items`, the composer's files, with the answer to `active`, as
    /// upstream keeps a draft for each question.
    pub fn put_away(&mut self, active: &ActiveQuestion, items: Vec<A>) {
        let key = (active.request.clone(), active.question.id.clone());
        if items.is_empty() {
            self.attached.remove(&key);
        } else {
            self.attached.insert(key, items);
        }
    }

    /// Takes the files kept with the answer to `active`, for the composer.
    pub fn bring_back(&mut self, active: &ActiveQuestion) -> Vec<A> {
        self.attached
            .remove(&(active.request.clone(), active.question.id.clone()))
            .unwrap_or_default()
    }

    /// The files kept with the answer to `question` of `request`.
    pub fn attached(&self, request: &RuntimeRequestId, question: &str) -> &[A] {
        self.attached
            .get(&(request.clone(), question.to_owned()))
            .map_or(&[], Vec::as_slice)
    }

    /// The files kept with the answers to `request`.
    pub fn attached_to<'a>(&'a self, request: &'a RuntimeRequestId) -> impl Iterator<Item = &'a A> {
        let kept = self.attached.iter();
        kept.filter(move |((of, _), _)| of == request)
            .flat_map(|(_, files)| files)
    }

    /// The files kept with every answer.
    pub fn attached_files(&self) -> impl Iterator<Item = &A> {
        self.attached.values().flatten()
    }

    /// The same, to finish one that was on its way in
    /// when its question was left.
    pub fn attached_mut(&mut self) -> impl Iterator<Item = &mut A> {
        self.attached.values_mut().flatten()
    }

    /// The answers to `request` to send, or `None` while a question still
    /// needs one.
    pub fn answers(
        &self,
        pending: &[PendingQuestions<'_>],
        request: &RuntimeRequestId,
    ) -> Option<BTreeMap<String, UserInputAnswer>> {
        let pending = pending
            .iter()
            .find(|pending| pending.request_id == request)?;
        let empty = HashMap::new();
        answers(
            pending.questions,
            self.drafts.get(request).unwrap_or(&empty),
        )
    }

    /// Whether the banner of the question shown is folded.
    pub fn is_folded(&self, active: &ActiveQuestion) -> bool {
        self.folded
            .as_ref()
            .is_some_and(|(request, index)| *request == active.request && *index == active.index)
    }

    /// Folds the banner of the question `key` names, its request and its
    /// place there, or opens it when folded.
    pub fn toggle_fold(&mut self, key: (RuntimeRequestId, usize)) {
        self.folded = (self.folded.as_ref() != Some(&key)).then_some(key);
    }

    /// Forgets what was given for requests that are not in `pending`, which
    /// no longer wait.
    pub fn retain(&mut self, pending: &HashSet<RuntimeRequestId>) {
        self.drafts.retain(|request, _| pending.contains(request));
        self.shown.retain(|request, _| pending.contains(request));
        self.attached
            .retain(|(request, _), _| pending.contains(request));
    }
}

impl ActiveQuestion {
    /// Its request and its place there.
    pub fn key(&self) -> (RuntimeRequestId, usize) {
        (self.request.clone(), self.index)
    }

    /// The value of the option the key `key` picks, the digits 1 to 9, as
    /// upstream's shortcuts.
    pub fn option_for_key(&self, key: &str) -> Option<&str> {
        let digit = key
            .parse::<usize>()
            .ok()
            .filter(|digit| (1..=9).contains(digit))?;
        self.question.options.get(digit - 1).map(option_value)
    }
}
