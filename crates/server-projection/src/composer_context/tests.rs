use serde_json::{Value, json};

use super::*;

/// Upstream's answers, recorded by `tests/fixtures/record-composer-context.ts`.
fn recorded() -> Value {
    serde_json::from_str(include_str!("../../tests/fixtures/composer-context.json"))
        .expect("the recorded cases")
}

#[test]
fn keeps_and_drops_records_as_upstream_decodes_them() {
    let recorded = recorded();
    let cases = recorded["decode"].as_array().unwrap();
    for refused in [true, false] {
        assert!(
            cases
                .iter()
                .any(|case| case["decoded"].is_null() == refused),
            "no recorded input that upstream {}",
            if refused { "refuses" } else { "accepts" }
        );
    }
    for case in cases {
        let decoded = decode(&case["input"]);
        match &case["decoded"] {
            Value::Null => assert_eq!(decoded, Err(None), "{}", case["input"]),
            expected => assert_eq!(
                decoded.map(|value| value.to_string()),
                Ok(expected.to_string()),
                "{}",
                case["input"]
            ),
        }
    }
}

#[test]
fn gives_the_provider_the_text_upstream_gives_it() {
    let recorded = recorded();
    let cases = recorded["project"].as_array().unwrap();
    assert!(!cases.is_empty(), "no recorded provider text");
    for case in cases {
        let text = case["text"].as_str().unwrap();
        assert_eq!(
            for_provider(text, case["records"].as_array().unwrap()),
            case["provider"].as_str().unwrap(),
            "{text:?}"
        );
    }
}

#[test]
fn refuses_what_own_mode_does_not_apply() {
    let record = |kind: &str| json!({ "version": 1, "contextId": "c", "label": "c", "kind": kind });
    for refused in [
        json!({ "version": 1, "records": [record("element")] }),
        json!({ "version": 1, "records": [record("review-comment")] }),
        json!({ "version": 1, "records": [record("response")] }),
        json!({ "version": 1, "records": [record("pasted-board")] }),
        json!({
            "version": 1,
            "records": [{
                "version": 1, "contextId": "i", "label": "i", "kind": "image",
                "attachmentId": "a", "name": "a.png", "mimeType": "image/png", "sizeBytes": 1,
                "source": {},
            }],
        }),
        json!({ "version": 1, "guest": {}, "records": [] }),
    ] {
        assert!(matches!(decode(&refused), Err(Some(_))), "{refused}");
    }
}

#[test]
fn names_the_claimed_attachments() {
    let mut context = json!({
        "version": 1,
        "records": [
            { "kind": "image", "contextId": "i", "attachmentId": "pending-1" },
            { "kind": "file", "contextId": "f", "attachmentId": "stored" },
            { "kind": "thread", "contextId": "t", "attachmentId": "pending-1" },
        ],
    });
    remap_attachments(
        &mut context,
        &[json!({ "id": "pending-1" }), json!({ "id": "stored" })],
        &[json!({ "id": "thread-1-a" }), json!({ "id": "stored" })],
    );
    let ids: Vec<&str> = context["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|record| record["attachmentId"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["thread-1-a", "stored", "pending-1"]);
}

#[test]
fn puts_the_context_before_the_attachments() {
    let mut message = Map::new();
    for key in ["id", "text", "attachments", "streaming"] {
        message.insert(key.into(), json!(key));
    }
    insert(&mut message, Some(&json!({ "version": 1, "records": [] })));
    let keys: Vec<&str> = message.keys().map(String::as_str).collect();
    assert_eq!(keys, ["id", "text", "context", "attachments", "streaming"]);
    insert(&mut message, None);
    assert_eq!(message.len(), 5);
}
