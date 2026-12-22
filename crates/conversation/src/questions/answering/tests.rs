use std::collections::HashSet;

use serde_json::json;
use tern_protocol::command::UserInputAnswer;
use tern_protocol::ids::RuntimeRequestId;
use tern_protocol::thread::UserInputQuestion;

use super::super::Advance;
use super::Answering;
use crate::thread::PendingQuestions;

/// A choice of two, a question with a suggested answer, and one that takes
/// only its options.
fn questions() -> Vec<UserInputQuestion> {
    let options = json!([
        { "label": "Strict", "description": "" },
        { "label": "Flexible", "description": "", "value": "flex" },
    ]);
    [
        json!({ "id": "schema", "header": "", "question": "", "options": options }),
        json!({ "id": "name", "header": "", "question": "", "options": [],
            "initialAnswer": "Report" }),
        json!({ "id": "only", "header": "", "question": "", "options": options,
            "allowCustomAnswer": false }),
    ]
    .into_iter()
    .map(|question| serde_json::from_value(question).unwrap())
    .collect()
}

fn pending<'a>(
    request: &'a RuntimeRequestId,
    questions: &'a [UserInputQuestion],
) -> [PendingQuestions<'a>; 1] {
    [PendingQuestions {
        request_id: request,
        questions,
        can_respond: true,
    }]
}

#[test]
fn each_question_keeps_what_was_typed_and_attached_for_it() {
    let (request, questions) = (RuntimeRequestId("r".into()), questions());
    let pending = pending(&request, &questions);
    let mut answering = Answering::default();
    answering.prepare(&pending, false);
    assert!(answering.type_answer(&pending, "my own"));
    let mut composer = vec!["notes.md"];

    // The next question starts with its suggested answer and no files.
    assert_eq!(answering.advance(&pending), Advance::Next(1));
    let typed = answering.show(&pending, 1, &mut composer);
    assert_eq!(typed.as_deref(), Some("Report"));
    assert!(composer.is_empty());
    assert_eq!(answering.attached(&request, "schema"), ["notes.md"]);

    // Going back brings back what the first one held.
    composer.push("data.csv");
    let typed = answering.show(&pending, 0, &mut composer);
    assert_eq!(typed.as_deref(), Some("my own"));
    assert_eq!(composer, ["notes.md"]);
    assert_eq!(answering.attached(&request, "name"), ["data.csv"]);

    // There is no question past the last, and the composer keeps its files.
    assert_eq!(answering.show(&pending, 3, &mut composer), None);
    assert_eq!(composer, ["notes.md"]);
    assert_eq!(answering.active(&pending).unwrap().index, 0);
}

#[test]
fn files_answer_the_question_shown_until_they_go() {
    let (request, questions) = (RuntimeRequestId("r".into()), questions());
    let pending = pending(&request, &questions);
    let mut answering = Answering::<()>::default();
    answering.prepare(&pending, true);
    assert_eq!(answering.advance(&pending), Advance::Next(1));
    answering.set_attached(&pending, false);
    assert_eq!(answering.advance(&pending), Advance::Stay);
}

#[test]
fn a_question_of_options_takes_no_typed_answer_and_the_last_sends() {
    let (request, questions) = (RuntimeRequestId("r".into()), questions());
    let pending = pending(&request, &questions);
    let mut answering = Answering::<()>::default();
    answering.prepare(&pending, false);
    let first = answering.active(&pending).unwrap();
    answering.pick(&first, "Strict");
    let mut composer = Vec::new();
    answering.show(&pending, 2, &mut composer);

    assert!(!answering.type_answer(&pending, "my own"));
    assert_eq!(answering.advance(&pending), Advance::Stay);
    assert_eq!(answering.answers(&pending, &request), None);

    let last = answering.active(&pending).unwrap();
    let value = last.option_for_key("2").unwrap();
    assert_eq!(value, "flex");
    for key in ["0", "3", "a"] {
        assert_eq!(last.option_for_key(key), None);
    }
    answering.pick(&last, value);
    assert_eq!(answering.advance(&pending), Advance::Submit);
    let answers = answering.answers(&pending, &request).unwrap();
    let one = |text: &str| UserInputAnswer::One(text.into());
    assert_eq!(
        answers.into_iter().collect::<Vec<_>>(),
        [
            ("name".into(), one("Report")),
            ("only".into(), one("flex")),
            ("schema".into(), one("Strict")),
        ]
    );
}

#[test]
fn a_request_that_no_longer_waits_is_forgotten() {
    let (request, questions) = (RuntimeRequestId("r".into()), questions());
    let pending = pending(&request, &questions);
    let mut answering = Answering::default();
    let mut composer = vec!["notes.md"];
    answering.type_answer(&pending, "my own");
    answering.show(&pending, 1, &mut composer);

    answering.retain(&HashSet::from([request.clone()]));
    assert_eq!(answering.active(&pending).unwrap().index, 1);

    answering.retain(&HashSet::new());
    let active = answering.active(&pending).unwrap();
    assert_eq!(active.index, 0);
    assert_eq!(answering.draft(&active), None);
    assert!(answering.attached(&request, "schema").is_empty());
}
