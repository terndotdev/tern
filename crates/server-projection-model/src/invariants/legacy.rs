//! The V1 transcript import's invariants: which messages are missing, what a message's two
//! events name, the times and attachments it takes, and the search text its row keeps.

use std::collections::HashSet;

use serde_json::{Value, json};
use tern_server_wire::schema::{js_trim, utf16_len};
use tern_server_wire::time::iso;

use super::{CASES, Draw};
use crate::legacy::{
    CITATION_LINK_START, Decoded, NotApplied, PREFIX, Row, attachment, attachments, build, context,
    missing, readable_search_text, time,
};

/// Times in `toISOString`'s form, in shorter ISO forms own mode also takes, and in others.
const TIMES: &[&str] = &[
    "2026-01-01T00:00:00.000Z",
    "2026-02-03T04:05:06.7Z",
    "2026-02-03T04:05:06Z",
    "2026-02-03T04:05:06.000+00:00",
    "2026-02-03 04:05:06Z",
    "yesterday",
];

const IDS: &[&str] = &["m1", "m2", " m3", "m4 ", "", "m-5"];

const TEXTS: &[&str] = &[
    "hello",
    "[label](https://x)",
    "see [Assistant quote](t3-citation://v1/abc)",
    "",
];

const CONTEXTS: &[Option<&str>] = &[
    None,
    Some(""),
    Some("not json"),
    Some("{}"),
    Some(r#"{"version":1,"records":[]}"#),
    Some(r#"{"version":1,"guest":{},"records":[]}"#),
];

const MIB: i64 = 1024 * 1024;

fn attachment_value(draw: &mut Draw) -> Value {
    let size = draw
        .pick(&[
            json!(0),
            json!(1),
            json!(10 * MIB),
            json!(10 * MIB + 1),
            json!(50 * MIB),
            json!(50 * MIB + 1),
            json!(1.5),
            json!(-1),
        ])
        .clone();
    let id = *draw.pick(&["a1", " a_2 ", "a.3", "", "b-4"]);
    let name = *draw.pick(&["n.png", "  ", " spaced ", "x"]);
    match draw.below(9) {
        0 => {
            json!({ "type": "image", "id": id, "name": name, "mimeType": draw.pick(&["image/png", "IMAGE/JPEG", "text/plain"]), "sizeBytes": size })
        }
        1 => {
            json!({ "type": "image", "id": id, "name": name, "mimeType": "image/png", "sizeBytes": size, "source": {} })
        }
        2 => {
            json!({ "type": "file", "id": id, "name": name, "mimeType": "text/plain", "sizeBytes": size })
        }
        3 => {
            json!({ "type": "file", "id": id, "name": name, "mimeType": "text/plain", "sizeBytes": size, "source": { "_tag": draw.pick(&["pasted-text", "other"]) } })
        }
        4 => {
            json!({ "type": draw.pick(&["audio", " audio ", ""]), "id": id, "name": name, "mimeType": "audio/mp3", "sizeBytes": size })
        }
        5 => json!([]),
        6 => json!(7),
        7 => json!({ "id": id }),
        _ => {
            json!({ "type": "file", "id": id, "name": "x".repeat(256), "mimeType": "text/plain", "sizeBytes": 1 })
        }
    }
}

fn row(draw: &mut Draw, index: usize) -> Row {
    let attachments = match draw.below(4) {
        0 => None,
        1 => Some("not json".to_owned()),
        2 => Some("{}".to_owned()),
        _ => Some(
            Value::Array((0..draw.below(4)).map(|_| attachment_value(draw)).collect()).to_string(),
        ),
    };
    Row {
        message_id: (*draw.pick(IDS)).to_owned(),
        role: (*draw.pick(&["user", "assistant"])).to_owned(),
        text: (*draw.pick(TEXTS)).to_owned(),
        attachments_json: attachments,
        context_json: draw.pick(CONTEXTS).map(str::to_owned),
        is_streaming: draw.below(3) as i64,
        created_at: (*draw.pick(TIMES)).to_owned(),
        updated_at: (*draw.pick(TIMES)).to_owned(),
        ordinal: index as i64 + 1,
    }
}

#[test]
fn invariant_an_import_misses_exactly_the_messages_without_their_event_in_order() {
    let mut draw = Draw::new(0x1e6a_0001);
    for _ in 0..CASES {
        let rows: Vec<Row> = (0..draw.below(8))
            .map(|index| row(&mut draw, index))
            .collect();
        let mut existing = HashSet::new();
        for row in &rows {
            if draw.below(2) == 0 {
                let kind = draw.pick(&["message", "message", "turn-item"]);
                existing.insert(format!("{PREFIX}:{kind}:{}", row.message_id));
            }
        }
        let expected: Vec<&str> = rows
            .iter()
            .filter(|row| !existing.contains(&format!("{PREFIX}:message:{}", row.message_id)))
            .map(|row| row.message_id.as_str())
            .collect();
        let got: Vec<&str> = missing(&rows, &existing)
            .iter()
            .map(|row| row.message_id.as_str())
            .collect();
        assert_eq!(got, expected, "{existing:?}");
    }
}

#[test]
fn invariant_a_built_message_names_its_thread_and_message_in_both_events() {
    let mut draw = Draw::new(0x1e6a_0002);
    for _ in 0..CASES {
        let index = draw.below(5);
        let row = row(&mut draw, index);
        let thread_id = *draw.pick(&["t", " t", "t "]);
        let built = build(thread_id, &row);
        let trimmed = |id: &str| !id.is_empty() && js_trim(id) == id;
        if !trimmed(&row.message_id) || !trimmed(thread_id) {
            assert!(built.is_err(), "{row:?}");
            continue;
        }
        if time(&row.created_at).is_none()
            || time(&row.updated_at).is_none()
            || row.text.contains(CITATION_LINK_START)
            || attachments(row.attachments_json.as_deref()).is_err()
            || context(row.context_json.as_deref()).is_err()
        {
            assert!(built.is_err(), "{row:?}");
            continue;
        }
        let built = built.unwrap();
        let (message, item) = (&built.message, &built.turn_item);
        let user = row.role == "user";
        assert_eq!(message["id"], row.message_id, "{row:?}");
        assert_eq!(item["messageId"], row.message_id, "{row:?}");
        assert_eq!(message["threadId"], thread_id, "{row:?}");
        assert_eq!(item["threadId"], thread_id, "{row:?}");
        assert_eq!(
            item["id"],
            format!("{PREFIX}:turn-item:{}", row.message_id),
            "{row:?}"
        );
        assert_eq!(built.turn_item_id, item["id"], "{row:?}");
        assert_eq!(message["createdBy"], if user { "user" } else { "agent" });
        assert_eq!(item["type"], built.item_type(), "{row:?}");
        assert_eq!(
            built.item_type(),
            if user {
                "user_message"
            } else {
                "assistant_message"
            }
        );
        assert_eq!(item["ordinal"], row.ordinal, "{row:?}");
        assert_eq!(
            item["status"],
            if row.is_streaming == 1 {
                "interrupted"
            } else {
                "completed"
            },
            "{row:?}"
        );
        assert_eq!(message["streaming"], false, "{row:?}");
        assert_eq!(message["text"], row.text, "{row:?}");
        assert_eq!(item["text"], row.text, "{row:?}");
        assert_eq!(message["createdAt"], json!(time(&row.created_at)));
        assert_eq!(message["updatedAt"], json!(time(&row.updated_at)));
        assert_eq!(item["startedAt"], message["createdAt"], "{row:?}");
        assert_eq!(item["completedAt"], message["updatedAt"], "{row:?}");
        assert_eq!(
            message["attachments"],
            json!(attachments(row.attachments_json.as_deref()).unwrap())
        );
        if user {
            assert_eq!(item["attachments"], message["attachments"], "{row:?}");
            assert_eq!(item["inputIntent"], "turn_start", "{row:?}");
            assert_eq!(item.get("context"), message.get("context"), "{row:?}");
        } else {
            assert!(item.get("attachments").is_none(), "{row:?}");
            assert!(item.get("context").is_none(), "{row:?}");
        }
    }
}

#[test]
fn invariant_a_time_is_taken_only_in_iso_form_and_written_as_to_iso_string() {
    let mut draw = Draw::new(0x1e6a_0003);
    for _ in 0..CASES {
        let millis = (draw.next() % 4_000_000_000_000) as i64;
        let written = iso(millis);
        assert_eq!(time(&written), Some(written.clone()));
        let seconds = written.replace(&written[19..23], "");
        assert_eq!(
            time(&seconds),
            Some(iso(millis - millis % 1000)),
            "{seconds}"
        );
        let tenths = format!("{}Z", &written[..21]);
        assert_eq!(time(&tenths), Some(iso(millis - millis % 100)), "{tenths}");
        for other in [
            written.replace('Z', "+00:00"),
            written.replace('T', " "),
            written.trim_end_matches('Z').to_owned(),
            format!(" {written}"),
        ] {
            assert_eq!(time(&other), None, "{other}");
        }
    }
}

#[test]
fn invariant_an_attachment_keeps_trimmed_fields_within_their_limits() {
    let mut draw = Draw::new(0x1e6a_0004);
    for _ in 0..CASES {
        let value = attachment_value(&mut draw);
        let image = value["type"] == "image";
        if image && value.get("source").is_some() {
            // A capture's window and accessibility tree, which own mode does not read.
            assert_eq!(attachment(&value), Decoded::Unported, "{value}");
            continue;
        }
        let Decoded::Value(decoded) = attachment(&value) else {
            continue;
        };
        let field = |key: &str| decoded[key].as_str().unwrap_or_default().to_owned();
        for key in ["id", "name", "mimeType"] {
            assert_eq!(
                field(key),
                js_trim(value[key].as_str().unwrap_or_default()),
                "{value}"
            );
        }
        let id = field("id");
        assert!(
            !id.is_empty()
                && id.len() <= 128
                && id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
            "{value}"
        );
        for (key, max) in [("name", 255), ("mimeType", 100), ("type", 50)] {
            let text = field(key);
            assert!(
                !text.is_empty() && js_trim(&text) == text && utf16_len(&text) <= max,
                "{value}"
            );
        }
        let size = decoded["sizeBytes"].as_i64().unwrap();
        match decoded["type"].as_str().unwrap() {
            "image" => {
                assert!((0..=10 * MIB).contains(&size), "{value}");
                assert!(field("mimeType").to_ascii_lowercase().starts_with("image/"));
                assert!(value.get("source").is_none(), "{value}");
            }
            "file" => {
                assert!((1..=50 * MIB).contains(&size), "{value}");
                assert!(
                    decoded
                        .get("source")
                        .is_none_or(|source| *source == json!({ "_tag": "pasted-text" })
                            && value["source"]["_tag"] == "pasted-text"),
                    "{value}"
                );
            }
            _ => assert!(size >= 0, "{value}"),
        }
    }
}

#[test]
fn invariant_one_refused_attachment_drops_them_all_and_an_unported_one_refuses_the_message() {
    let mut draw = Draw::new(0x1e6a_0005);
    for _ in 0..CASES {
        let values: Vec<Value> = (0..draw.below(5))
            .map(|_| attachment_value(&mut draw))
            .collect();
        let decoded: Vec<Decoded> = values.iter().map(attachment).collect();
        let expected = match decoded
            .iter()
            .find(|decoded| !matches!(decoded, Decoded::Value(_)))
        {
            Some(Decoded::Refused) => Ok(Vec::new()),
            Some(_) => Err(NotApplied("a message with these attachments".to_owned())),
            None => Ok(decoded
                .into_iter()
                .filter_map(|decoded| match decoded {
                    Decoded::Value(value) => Some(value),
                    _ => None,
                })
                .collect()),
        };
        let json = Value::Array(values).to_string();
        assert_eq!(attachments(Some(&json)), expected, "{json}");
    }
    assert_eq!(attachments(None), Ok(Vec::new()));
    assert_eq!(attachments(Some("{}")), Ok(Vec::new()));
    assert!(attachments(Some("not json")).is_err());
    assert_eq!(attachment(&json!([])), Decoded::Unported);
    for mime_type in ["image/png", "IMAGE/PNG", "Image/Gif"] {
        let image = json!({ "type": "image", "id": "a", "name": "n", "mimeType": mime_type, "sizeBytes": 1 });
        assert_eq!(attachment(&image), Decoded::Value(image.clone()), "{image}");
    }
    assert_eq!(attachment(&json!("x")), Decoded::Refused);
}

#[test]
fn invariant_a_context_is_dropped_unless_own_mode_cannot_tell_what_it_holds() {
    for json in CONTEXTS {
        let decoded = context(*json);
        match json {
            Some(json) if json.contains("guest") => assert!(decoded.is_err(), "{json}"),
            Some(json) if json.contains("records") => {
                assert!(decoded.unwrap().is_some(), "{json}")
            }
            _ => assert_eq!(decoded, Ok(None), "{json:?}"),
        }
    }
}

#[test]
fn invariant_a_search_text_is_kept_only_when_a_link_label_reads_otherwise() {
    const PIECES: &[&str] = &[
        "[", "]", "(", ")", "x", "\\*", "\\_", "&#91;", "&#93;", " ", "!", "u",
    ];
    let mut draw = Draw::new(0x1e6a_0006);
    for _ in 0..CASES {
        let text: String = (0..draw.below(12)).map(|_| *draw.pick(PIECES)).collect();
        let readable = readable_search_text(&text);
        assert_ne!(readable.as_deref(), Some(text.as_str()), "{text}");
        if !text.contains('[') || !text.contains("](") {
            assert_eq!(readable, None, "{text}");
        }
        let label: String = (0..draw.below(4))
            .map(|_| *draw.pick(&["x", "\\*", "\\_", "&#91;", "&#93;", "\\~", "\\&"]))
            .collect();
        let unescaped = label
            .replace("\\*", "*")
            .replace("\\_", "_")
            .replace("\\~", "~")
            .replace("\\&", "&")
            .replace("&#91;", "[")
            .replace("&#93;", "]");
        let link = format!("see [{label}](u)");
        let expected = (unescaped != label).then(|| format!("see {unescaped}"));
        assert_eq!(readable_search_text(&link), expected, "{link}");
    }
}
