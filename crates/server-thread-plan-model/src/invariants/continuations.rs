//! Invariants for `threads::continuations`: only a live thread takes a provider's offer, a
//! delegated completion's offer is never dispatched, and the message an offer becomes carries the
//! adapter's notice, from the provider unless it delivers its text.

use serde_json::{Value, json};
use tern_server_projection_model::thread::Thread;

use super::{CASES, Draw};
use crate::threads::continuations::{
    Fate, MESSAGE_TEXT, command_id, fate, offer_message, stored_notification,
};

const STORED: &str = r#"{"createdBy":"user","creationSource":"web","id":"t1","projectId":"p1","title":"One","providerInstanceId":"codex","modelSelection":{"instanceId":"codex","model":"gpt-5.5"},"runtimeMode":"full-access","interactionMode":"default","branch":null,"worktreePath":null,"pullRequests":[],"activeProviderThreadId":null,"lineage":{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"t1"},"forkedFrom":null,"createdAt":"2026-12-02T07:56:46.080Z","updatedAt":"2026-12-02T07:56:46.080Z","archivedAt":null,"settledOverride":null,"settledAt":null,"snoozedUntil":null,"snoozedAt":null,"lastVisitedAt":null,"deletedAt":null}"#;

#[test]
fn invariant_an_offer_dispatches_only_to_a_live_thread_and_never_as_a_delegated_completion() {
    for (archived, deleted, delegated) in
        (0..8).map(|bits| (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0))
    {
        let mut thread = Thread::decode(STORED).unwrap();
        if archived {
            thread.set("archivedAt", json!("2026-12-02T08:00:00.000Z"));
        }
        if deleted {
            thread.set("deletedAt", json!("2026-12-02T08:00:00.000Z"));
        }
        let expected = if archived || deleted {
            Fate::Clear
        } else if delegated {
            Fate::Drop
        } else {
            Fate::Dispatch
        };
        assert_eq!(
            fate(&thread, delegated),
            expected,
            "{archived} {deleted} {delegated}"
        );
    }
}

#[test]
fn invariant_an_offers_message_carries_the_adapters_notice_from_the_provider_unless_it_delivers_text()
 {
    let mut draw = Draw::new(0xC047_0001);
    let sources = [
        json!({ "kind": "command" }),
        json!({ "kind": "subagent" }),
        json!({ "kind": "subagent", "childThreadId": "c1" }),
        json!({ "kind": "monitor", "watchId": "w" }),
        Value::Null,
    ];
    for case in 0..CASES {
        let detail = (draw.below(2) == 0).then(|| *draw.pick(&["The command exited.", ""]));
        let delivery =
            (draw.below(2) == 0).then(|| *draw.pick(&["message_text", "adapter_buffered"]));
        let notification = (draw.below(2) == 0).then(|| {
            stored_notification(&json!({
                "summary": "Done",
                "outcome": "completed",
                "source": draw.pick(&sources).clone(),
            }))
        });
        let message = offer_message(detail, delivery, notification.as_ref());
        assert_eq!(message.text, detail.unwrap_or(MESSAGE_TEXT), "case {case}");
        assert_eq!(
            message.creation_source,
            if delivery == Some("message_text") {
                "server"
            } else {
                "provider"
            },
            "case {case}"
        );
        match &notification {
            Some(notification) => assert_eq!(&message.notification, notification, "case {case}"),
            None => assert_eq!(
                message.notification["source"],
                json!({ "kind": "background_task" })
            ),
        }
        // Older clients read a command's and a subagent's source in their legacy shapes.
        let source = &message.notification["source"];
        assert!(
            !matches!(source["kind"].as_str(), Some("command" | "subagent")),
            "case {case}: {source}"
        );
        if source["work"] == "subagent" {
            assert_eq!(source["kind"], "background_task", "case {case}");
        }
    }
    assert_eq!(command_id("m1"), "provider-continuation:m1");
}
