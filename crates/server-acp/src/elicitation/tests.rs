use super::*;

fn map(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap()
}

fn parse(schema: Value, message: &str) -> ElicitationForm {
    parse_elicitation_form(Some(&schema), message, false).unwrap()
}

fn required_flags(questions: &[UserInputQuestion]) -> Vec<(&str, Option<bool>)> {
    questions
        .iter()
        .map(|question| (question.id.as_str(), question.required))
        .collect()
}

#[test]
fn preserves_enum_values_with_distinct_readable_labels() {
    let cases: [(&[&str], &[&str]); 3] = [
        (&[" padded ", "", "plain"], &["padded", r#""""#, "plain"]),
        (&[" a", "a", "b"], &[r#"" a""#, r#""a""#, "b"]),
        (&[" a", "a", r#""a""#], &[r#"" a""#, r#""a""#, r#""\"a\"""#]),
    ];
    for kind in ["string", "array"] {
        for (values, labels) in cases {
            let answer = if kind == "array" {
                json!({ "type": kind, "items": { "type": "string", "enum": values } })
            } else {
                json!({ "type": kind, "enum": values })
            };
            let form = parse(
                json!({ "type": "object", "properties": { "answer": answer }, "required": ["answer"] }),
                "Choose",
            );
            let question = &form.questions[0];
            let shown: Vec<&str> = question.options.iter().map(|o| o.label.as_str()).collect();
            assert_eq!(shown, labels);
            let kept: Vec<&str> = question
                .options
                .iter()
                .map(|o| o.value.as_deref().unwrap())
                .collect();
            assert_eq!(kept, values);
            assert_eq!(question.allow_custom_answer, Some(false));
            assert_eq!(question.multi_select, (kind == "array").then_some(true));
            for value in values {
                let answer = if kind == "array" {
                    json!([value])
                } else {
                    json!(value)
                };
                let answers = map(json!({ "answer": answer }));
                assert_eq!(form.content(&answers), Some(answers.clone()));
            }
        }
    }
}

#[test]
fn asks_each_question_once_when_a_choice_has_a_free_text_companion_field() {
    // OMP's ask dialog follows each choice `q<n>` with a free-text `q<n>__other` field.
    let ask = |question: &str, header: &str| {
        json!({ "type": "string", "title": question, "description": header,
            "oneOf": [{ "const": "Yes", "title": "Yes" }, { "const": "No", "title": "No" }] })
    };
    let other = json!({ "type": "string", "title": "Other (type your own)" });
    let form = parse(
        json!({ "type": "object", "properties": {
            "q0": ask("Use Postgres for the new service?", "Database"), "q0__other": other,
            "q1": ask("Deploy to staging first?", "Deploy"), "q1__other": other } }),
        "Answer 2 questions",
    );
    let ids: Vec<&str> = form.questions.iter().map(|q| q.id.as_str()).collect();
    assert_eq!(ids, ["q0", "q1"]);
    assert_eq!(
        form.questions[0].header,
        "Use Postgres for the new service?"
    );
    assert_eq!(form.questions[0].allow_custom_answer, None);
    assert_eq!(
        form.content(&map(json!({ "q0": "Yes", "q1": "Only on Fridays" }))),
        Some(map(json!({ "q0": "Yes", "q1__other": "Only on Fridays" }))),
    );

    // A single-underscore `<id>_other` companion folds the same way.
    let single = parse(
        json!({ "type": "object", "properties": {
            "q0": ask("Use Postgres for the new service?", "Database"),
            "q0_other": { "type": "string", "title": "Other" } } }),
        "Answer 1 question",
    );
    assert_eq!(single.questions.len(), 1);
    assert_eq!(
        single.content(&map(json!({ "q0": "Only on Fridays" }))),
        Some(map(json!({ "q0_other": "Only on Fridays" }))),
    );

    // A multi-select answer can carry options and free text together, so both fields stay.
    let multi = parse(
        json!({ "type": "object", "properties": {
            "q0": { "type": "array", "title": "Databases?", "items": { "anyOf": [{ "const": "Postgres" }] } },
            "q0__other": other } }),
        "Databases?",
    );
    assert_eq!(
        required_flags(&multi.questions),
        [("q0", None), ("q0__other", Some(false))]
    );
    assert_eq!(
        multi.content(&map(json!({ "q0": ["Postgres"], "q0__other": "SQLite" }))),
        Some(map(json!({ "q0": ["Postgres"], "q0__other": "SQLite" }))),
    );
}

#[test]
fn requires_a_multi_select_only_for_a_required_minimum_and_accepts_none_otherwise() {
    let items = json!({ "type": "string", "enum": ["web", "mobile"] });
    let form = parse(
        json!({ "type": "object", "properties": {
            "targets": { "type": "array", "minItems": 1, "items": items },
            "extras": { "type": "array", "items": items },
            "platforms": { "type": "array", "minItems": 1, "items": items } },
            "required": ["targets"] }),
        "Choose",
    );
    assert_eq!(
        required_flags(&form.questions),
        [
            ("targets", Some(true)),
            ("extras", None),
            ("platforms", None)
        ],
    );
    assert_eq!(
        form.content(&map(
            json!({ "targets": ["web"], "extras": [], "platforms": [] })
        )),
        Some(map(json!({ "targets": ["web"], "extras": [] }))),
    );
}

#[test]
fn marks_optional_number_and_integer_fields_as_not_required_and_omits_blank_answers() {
    let form = parse(
        json!({ "type": "object", "properties": {
            "limit": { "type": "integer" }, "ratio": { "type": "number" },
            "retries": { "type": "integer" }, "threshold": { "type": "number" } },
            "required": ["retries", "threshold"] }),
        "Configure limits",
    );
    assert_eq!(
        required_flags(&form.questions),
        [
            ("limit", Some(false)),
            ("ratio", Some(false)),
            ("retries", None),
            ("threshold", None)
        ],
    );
    let content = form.content(&map(
        json!({ "limit": "", "ratio": "", "retries": "3", "threshold": "0.5" }),
    ));
    assert_eq!(
        serde_json::to_string(&content).unwrap(),
        r#"{"retries":3,"threshold":0.5}"#
    );
    assert_eq!(
        form.content(&map(
            json!({ "limit": "", "ratio": "", "retries": "", "threshold": "0.5" })
        )),
        None
    );
    let content = form.content(&map(
        json!({ "limit": "0x10", "ratio": "1e2", "retries": 2.0, "threshold": "Infinity" }),
    ));
    assert_eq!(content, None);
    let content = form.content(&map(
        json!({ "limit": " 0x10 ", "ratio": "-.5", "retries": 2.0, "threshold": 1 }),
    ));
    assert_eq!(
        serde_json::to_string(&content).unwrap(),
        r#"{"limit":16,"ratio":-0.5,"retries":2,"threshold":1}"#
    );
}

#[test]
fn lets_optional_boolean_and_single_choice_fields_be_skipped() {
    let form = parse(
        json!({ "type": "object", "properties": {
            "extras": { "type": "boolean" }, "mode": { "type": "string", "enum": ["", "fast"] },
            "confirm": { "type": "boolean" }, "tier": { "type": "string", "enum": ["free", "pro"] } },
            "required": ["confirm", "tier"] }),
        "Configure run",
    );
    assert_eq!(
        required_flags(&form.questions),
        [
            ("extras", Some(false)),
            ("mode", Some(false)),
            ("confirm", None),
            ("tier", None)
        ],
    );
    assert_eq!(
        form.content(&map(json!({ "confirm": "true", "tier": "pro" }))),
        Some(map(json!({ "confirm": true, "tier": "pro" }))),
    );
    assert_eq!(
        form.content(&map(
            json!({ "extras": "false", "mode": "", "confirm": "true", "tier": "pro" })
        )),
        Some(map(
            json!({ "extras": false, "mode": "", "confirm": true, "tier": "pro" })
        )),
    );
    assert_eq!(
        form.content(&map(json!({ "extras": "true", "tier": "pro" }))),
        None
    );
}

#[test]
fn orders_question_keys_as_the_schema_and_property_ids_as_javascript_does() {
    let form = parse(
        json!({ "type": "object", "properties": {
            "b": { "type": "array", "items": { "type": "string", "enum": ["x"] } },
            "2": { "type": "string" }, "1": { "type": "boolean" } } }),
        "Pick",
    );
    let ids: Vec<&str> = form.questions.iter().map(|q| q.id.as_str()).collect();
    assert_eq!(ids, ["1", "2", "b"]);
    assert_eq!(
        serde_json::to_string(&form.questions[2]).unwrap(),
        r#"{"id":"b","header":"Question 3","question":"Pick","options":[{"label":"x","description":"x","value":"x"}],"multiSelect":true,"allowCustomAnswer":false}"#,
    );
    assert!(
        parse_elicitation_form(
            Some(&json!({ "properties": { " a": { "type": "string" } } })),
            "",
            false
        )
        .is_none()
    );
    assert!(
        parse_elicitation_form(
            Some(&json!({ "properties": { "a": { "type": "object" } } })),
            "",
            false
        )
        .is_none()
    );
}

fn choice(id: &str) -> UserInputQuestion {
    UserInputQuestion {
        id: id.to_owned(),
        header: id.to_owned(),
        question: id.to_owned(),
        options: vec![UserInputOption {
            label: "Fast".to_owned(),
            description: "Fast".to_owned(),
            value: Some("fast".to_owned()),
            preview: None,
        }],
        multi_select: None,
        allow_custom_answer: None,
        initial_answer: None,
        required: None,
    }
}

fn optional_choices_form() -> ElicitationQuestionForm {
    let mut tags = choice("tags");
    tags.multi_select = Some(true);
    let mut notes = choice("notes");
    notes.options.clear();
    with_optional_choices(
        ElicitationQuestionForm {
            questions: vec![choice("mode"), choice("tier"), tags, notes],
            respond: Box::new(
                |answers| json!({ "action": "accept", "content": { "answered": answers.keys().collect::<Vec<_>>() } }),
            ),
        },
        Some(&json!({ "type": "object", "properties": {
            "mode": { "type": "string" }, "tier": { "type": "string" },
            "tags": { "type": "array" }, "notes": { "type": "string" } },
            "required": ["tier"] })),
    )
}

#[test]
fn marks_only_the_single_choices_the_schema_leaves_optional() {
    let form = optional_choices_form();
    assert_eq!(
        required_flags(&form.questions),
        [
            ("mode", Some(false)),
            ("tier", None),
            ("tags", None),
            ("notes", None)
        ],
    );
}

#[test]
fn answers_without_a_skipped_choice_and_cancels_without_a_required_one() {
    let form = optional_choices_form();
    assert_eq!(
        (form.respond)(&map(json!({ "tier": "fast" }))),
        json!({ "action": "accept", "content": { "answered": ["tier"] } }),
    );
    assert_eq!(
        (form.respond)(&map(json!({ "mode": "fast" }))),
        json!({ "action": "cancel" })
    );
}
