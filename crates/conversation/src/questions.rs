//! What the user has chosen or typed for each question, and the answers that
//! makes.
//!
//! Ported from `upstream/packages/client-runtime/src/state/pendingUserInput.ts`.

use std::collections::{BTreeMap, HashMap};

use tern_protocol::command::UserInputAnswer;
use tern_protocol::thread::UserInputQuestion;

mod answering;

pub use answering::{ActiveQuestion, Answering};
pub use tern_conversation_interface::QuestionKey;

/// The user's answer to one question so far.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Draft {
    /// The values of the chosen options, in the order they were chosen.
    pub selected: Vec<String>,
    /// What the user typed, if anything.
    pub custom: Option<String>,
    /// Whether the user attached files to the answer, which answer it on
    /// their own, as upstream sends an empty answer with them.
    pub attached: bool,
}

/// The question that shows, as its banner and the composer draw it.
#[derive(Debug, Clone, PartialEq)]
pub struct ShownQuestion {
    pub active: ActiveQuestion,
    pub folded: bool,
    /// What was given for it so far.
    pub draft: Option<Draft>,
    /// Whether the answers are on their way.
    pub responding: bool,
}

/// What an option sends. Without a value, its label.
pub fn option_value(option: &tern_protocol::thread::UserInputOption) -> &str {
    option.value.as_deref().unwrap_or(option.label.trim())
}

/// The offered option that `value` names, if any. Option values match
/// exactly, whitespace and all. Only an option without a value matches by
/// its label.
fn resolve(question: &UserInputQuestion, value: &str) -> Option<String> {
    if question
        .options
        .iter()
        .any(|option| option.value.as_deref() == Some(value))
    {
        return Some(value.to_owned());
    }
    let label = value.trim();
    (!label.is_empty()
        && question
            .options
            .iter()
            .any(|option| option.value.is_none() && option.label.trim() == label))
    .then(|| label.to_owned())
}

/// The draft's choices that name an offered option, without repeats, in the
/// order they were chosen.
fn selected(question: &UserInputQuestion, draft: Option<&Draft>) -> Vec<String> {
    let mut values: Vec<String> = Vec::new();
    for value in draft.into_iter().flat_map(|draft| &draft.selected) {
        if let Some(value) = resolve(question, value)
            && !values.contains(&value)
        {
            values.push(value);
        }
    }
    values
}

fn trimmed(text: Option<&String>) -> Option<String> {
    text.map(|text| text.trim())
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn allows_custom(question: &UserInputQuestion) -> bool {
    question.allow_custom_answer != Some(false)
}

/// The answer to send for one question, or `None` while it has none.
pub fn answer(question: &UserInputQuestion, draft: Option<&Draft>) -> Option<UserInputAnswer> {
    given(question, draft).or_else(|| {
        (allows_custom(question) && draft.is_some_and(|draft| draft.attached))
            .then(|| UserInputAnswer::One(String::new()))
    })
}

/// The answer the user chose or typed, if any.
fn given(question: &UserInputQuestion, draft: Option<&Draft>) -> Option<UserInputAnswer> {
    let custom = if !allows_custom(question) {
        None
    } else if question.initial_answer.is_some() {
        // A suggested answer goes as the user left it, even emptied.
        draft.and_then(|draft| draft.custom.clone())
    } else {
        trimmed(draft.and_then(|draft| draft.custom.as_ref()))
    };
    if let Some(custom) = &custom
        && !custom.is_empty()
    {
        return Some(UserInputAnswer::One(custom.clone()));
    }
    if question.required == Some(false) && question.options.is_empty() {
        return Some(UserInputAnswer::One(String::new()));
    }

    let mut selected = selected(question, draft);
    if question.multi_select == Some(true) {
        // Checking nothing answers "none of these", unless a choice is required.
        return if !selected.is_empty() {
            Some(UserInputAnswer::Many(selected))
        } else if let Some(custom) = custom {
            Some(UserInputAnswer::One(custom))
        } else if question.required == Some(true) {
            None
        } else {
            Some(UserInputAnswer::Many(Vec::new()))
        };
    }
    if selected.is_empty() {
        custom.map(UserInputAnswer::One)
    } else {
        Some(UserInputAnswer::One(selected.swap_remove(0)))
    }
}

/// Whether the option shows as chosen. Typing an answer of one's own clears
/// the choice.
pub fn is_selected(question: &UserInputQuestion, draft: Option<&Draft>, value: &str) -> bool {
    if allows_custom(question) && trimmed(draft.and_then(|draft| draft.custom.as_ref())).is_some() {
        return false;
    }
    resolve(question, value).is_some_and(|value| selected(question, draft).contains(&value))
}

/// Chooses or unchooses an option. An option the question does not offer
/// changes nothing.
pub fn toggle(question: &UserInputQuestion, draft: Option<&Draft>, value: &str) -> Draft {
    let Some(value) = resolve(question, value) else {
        return draft.cloned().unwrap_or_default();
    };
    let selected = if question.multi_select == Some(true) {
        let mut selected = selected(question, draft);
        match selected.iter().position(|chosen| *chosen == value) {
            Some(index) => {
                selected.remove(index);
            }
            None => selected.push(value),
        }
        selected
    } else {
        vec![value]
    };
    Draft {
        selected,
        custom: Some(String::new()),
        attached: draft.is_some_and(|draft| draft.attached),
    }
}

/// Sets the answer the user typed. A non-empty one replaces the choices.
pub fn set_custom(question: &UserInputQuestion, draft: Option<&Draft>, custom: &str) -> Draft {
    if !allows_custom(question) {
        return draft.cloned().unwrap_or_default();
    }
    let keeps_choices = question.initial_answer.is_none() && custom.trim().is_empty();
    Draft {
        selected: if keeps_choices {
            selected(question, draft)
        } else {
            Vec::new()
        },
        custom: Some(custom.to_owned()),
        attached: draft.is_some_and(|draft| draft.attached),
    }
}

/// The draft a question starts with: its suggested answer, where it has one
/// and allows typing.
///
/// Ported from `seedUserInputDraftAnswers` in
/// `upstream/packages/client-runtime/src/state/threadRequests.ts`.
pub fn initial_draft(question: &UserInputQuestion) -> Draft {
    Draft {
        selected: Vec::new(),
        custom: question
            .initial_answer
            .clone()
            .filter(|_| allows_custom(question)),
        attached: false,
    }
}

/// The answers to send, keyed by question id, or `None` while a question
/// still needs one. An optional question left unanswered gets no entry.
pub fn answers(
    questions: &[UserInputQuestion],
    drafts: &HashMap<String, Draft>,
) -> Option<BTreeMap<String, UserInputAnswer>> {
    let mut answers = BTreeMap::new();
    for question in questions {
        match answer(question, drafts.get(&question.id)) {
            Some(answer) => {
                answers.insert(question.id.clone(), answer);
            }
            None if question.required == Some(false) => {}
            None => return None,
        }
    }
    Some(answers)
}

/// What moving on from the question shown does, as upstream's
/// `onAdvanceActivePendingUserInput`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Advance {
    /// Show the question at this index.
    Next(usize),
    /// The last question has its answer: send them all.
    Submit,
    /// The question shown still needs an answer.
    Stay,
}

/// What moving on from the question at `index` of `questions` does, with
/// `drafts` as answered so far. The last question sends the answers once
/// every one that needs an answer has one.
pub fn advance(
    questions: &[UserInputQuestion],
    drafts: &HashMap<String, Draft>,
    index: usize,
) -> Advance {
    let Some(last) = questions.len().checked_sub(1) else {
        return Advance::Stay;
    };
    let index = index.min(last);
    if index == last {
        return match answers(questions, drafts) {
            Some(_) => Advance::Submit,
            None => Advance::Stay,
        };
    }
    let question = &questions[index];
    match answer(question, drafts.get(&question.id)) {
        Some(_) => Advance::Next(index + 1),
        None if question.required == Some(false) => Advance::Next(index + 1),
        None => Advance::Stay,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocol::thread::UserInputOption;

    fn option(label: &str, value: Option<&str>) -> UserInputOption {
        UserInputOption {
            label: label.into(),
            description: String::new(),
            value: value.map(str::to_owned),
        }
    }

    #[test]
    fn questions_go_one_at_a_time_and_the_last_sends() {
        let mut first = question(vec![option("A", None), option("B", None)]);
        first.id = "first".into();
        let mut second = question(vec![option("C", None)]);
        second.id = "second".into();
        let questions = [first.clone(), second.clone()];
        let mut drafts = HashMap::new();
        // Nothing chosen yet: the first question stays.
        assert_eq!(advance(&questions, &drafts, 0), Advance::Stay);
        drafts.insert("first".to_owned(), toggle(&first, None, "A"));
        assert_eq!(advance(&questions, &drafts, 0), Advance::Next(1));
        // The last one sends only once it has its answer.
        assert_eq!(advance(&questions, &drafts, 1), Advance::Stay);
        drafts.insert("second".to_owned(), set_custom(&second, None, "my own"));
        assert_eq!(advance(&questions, &drafts, 1), Advance::Submit);
        assert_eq!(advance(&[], &drafts, 0), Advance::Stay);
    }

    fn question(options: Vec<UserInputOption>) -> UserInputQuestion {
        UserInputQuestion {
            id: "q".into(),
            header: "Header".into(),
            question: "Which?".into(),
            options,
            multi_select: None,
            allow_custom_answer: None,
            initial_answer: None,
            required: None,
        }
    }

    fn one(text: &str) -> Option<UserInputAnswer> {
        Some(UserInputAnswer::One(text.into()))
    }

    fn many(values: &[&str]) -> Option<UserInputAnswer> {
        Some(UserInputAnswer::Many(
            values.iter().map(|value| (*value).to_owned()).collect(),
        ))
    }

    #[test]
    fn attached_files_answer_a_question_on_their_own() {
        let mut question = question(vec![option("A", None)]);
        let mut draft = set_custom(&question, None, "  ");
        assert_eq!(answer(&question, Some(&draft)), None);
        draft.attached = true;
        // Typing or choosing keeps them.
        let draft = set_custom(&question, Some(&draft), "");
        assert_eq!(answer(&question, Some(&draft)), one(""));
        let chosen = toggle(&question, Some(&draft), "A");
        assert!(chosen.attached);
        assert_eq!(answer(&question, Some(&chosen)), one("A"));
        // A question that takes only its options takes no files.
        question.allow_custom_answer = Some(false);
        assert_eq!(answer(&question, Some(&draft)), None);
    }

    #[test]
    fn a_single_choice_answers_with_the_option_value() {
        let question = question(vec![option("Yes", Some(" yes ")), option("No", None)]);
        assert_eq!(answer(&question, None), None);

        let draft = toggle(&question, None, " yes ");
        assert_eq!(answer(&question, Some(&draft)), one(" yes "));
        // Choosing another replaces the first.
        let draft = toggle(&question, Some(&draft), "No");
        assert_eq!(answer(&question, Some(&draft)), one("No"));
        assert!(is_selected(&question, Some(&draft), "No"));
        assert!(!is_selected(&question, Some(&draft), " yes "));
    }

    #[test]
    fn an_option_that_is_not_offered_changes_nothing() {
        let question = question(vec![option("Yes", Some("y"))]);
        // The label of an option with a value is not its value.
        let draft = toggle(&question, None, "Yes");
        assert_eq!(draft, Draft::default());
        assert_eq!(answer(&question, Some(&draft)), None);
    }

    #[test]
    fn several_choices_keep_their_order_and_toggle_off() {
        let mut question = question(vec![option("A", None), option("B", None)]);
        question.multi_select = Some(true);

        let draft = toggle(&question, None, "B");
        let draft = toggle(&question, Some(&draft), "A");
        assert_eq!(answer(&question, Some(&draft)), many(&["B", "A"]));
        let draft = toggle(&question, Some(&draft), "B");
        assert_eq!(answer(&question, Some(&draft)), many(&["A"]));

        // Nothing checked means none of these, unless a choice is required.
        let draft = toggle(&question, Some(&draft), "A");
        assert_eq!(answer(&question, Some(&draft)), many(&[]));
        question.required = Some(true);
        assert_eq!(answer(&question, Some(&draft)), None);
    }

    #[test]
    fn a_typed_answer_replaces_the_choice() {
        let question = question(vec![option("A", None)]);
        let draft = toggle(&question, None, "A");
        let draft = set_custom(&question, Some(&draft), "  my own  ");
        assert_eq!(answer(&question, Some(&draft)), one("my own"));
        assert!(!is_selected(&question, Some(&draft), "A"));

        // Clearing the text leaves nothing chosen, since typing cleared it.
        let draft = set_custom(&question, Some(&draft), "   ");
        assert_eq!(answer(&question, Some(&draft)), None);
    }

    #[test]
    fn blank_text_keeps_the_choice() {
        let question = question(vec![option("A", None)]);
        let draft = toggle(&question, None, "A");
        let draft = set_custom(&question, Some(&draft), "  ");
        assert_eq!(answer(&question, Some(&draft)), one("A"));
    }

    #[test]
    fn typing_is_ignored_where_the_provider_forbids_it() {
        let mut question = question(vec![option("A", None)]);
        question.allow_custom_answer = Some(false);
        let draft = set_custom(&question, None, "mine");
        assert_eq!(draft, Draft::default());
        assert_eq!(answer(&question, Some(&draft)), None);
    }

    #[test]
    fn a_suggested_answer_goes_as_left() {
        let mut question = question(Vec::new());
        question.initial_answer = Some("suggested".into());
        let draft = set_custom(&question, None, " edited ");
        assert_eq!(answer(&question, Some(&draft)), one(" edited "));
    }

    #[test]
    fn a_suggested_answer_is_sent_unless_changed() {
        let mut question = question(vec![option("A", None)]);
        question.initial_answer = Some("suggested".into());
        let draft = initial_draft(&question);
        assert_eq!(answer(&question, Some(&draft)), one("suggested"));

        // Only where typing is allowed.
        question.allow_custom_answer = Some(false);
        assert_eq!(initial_draft(&question), Draft::default());
    }

    #[test]
    fn an_optional_free_text_question_may_stay_empty() {
        let mut question = question(Vec::new());
        question.required = Some(false);
        assert_eq!(answer(&question, None), one(""));
    }

    #[test]
    fn answers_wait_for_every_required_question() {
        let first = question(vec![option("A", None)]);
        let mut second = question(vec![option("B", None)]);
        second.id = "second".into();
        let questions = [first.clone(), second.clone()];
        let mut drafts = HashMap::new();
        drafts.insert(first.id.clone(), toggle(&first, None, "A"));
        assert_eq!(answers(&questions, &drafts), None);

        // An optional question left unanswered is skipped.
        let questions = [
            first,
            UserInputQuestion {
                required: Some(false),
                ..second
            },
        ];
        let answers = answers(&questions, &drafts).unwrap();
        assert_eq!(answers.len(), 1);
        assert_eq!(answers.get("q"), one("A").as_ref());
    }
}
