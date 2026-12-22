//! A usage-limit candidate is read from a row only when the thread's latest failure still is the
//! usage limit, and the next wake is the earliest of what is due.

use serde_json::{Value, json};

use super::{CASES, Draw};
use crate::limit_recovery::{Candidate, LimitRecovery, earliest_wake};

const RESET: &str = "2026-12-22T09:00:00.000Z";

#[test]
fn invariant_only_a_thread_stopped_on_its_usage_limit_is_a_candidate() {
    let mut draw = Draw::new(0x11_01);
    let mut candidates = 0;
    for _ in 0..CASES {
        let mut thread = json!({ "id": "t", "updatedAt": "u" });
        let mut valid = true;
        for key in ["id", "updatedAt"] {
            if draw.below(16) == 0 {
                thread[key] = Value::Null;
                valid = false;
            }
        }
        for key in ["archivedAt", "settledOverride", "snoozedUntil"] {
            match draw.below(3) {
                0 => thread[key] = json!(key),
                1 => thread[key] = Value::Null,
                _ => {}
            }
        }
        let armed = json!({ "runId": "r", "resetAt": RESET, "autoResume": true });
        match draw.below(6) {
            0 => {
                thread["limitRecovery"] = json!({ "runId": "r" });
                valid = false;
            }
            1 => thread["limitRecovery"] = Value::Null,
            2 | 3 => thread["limitRecovery"] = armed.clone(),
            _ => {}
        }
        let class = *draw.pick(&["usage_limit", "usage_limit", "provider_error"]);
        let failure = match draw.below(8) {
            0 => "{".to_owned(),
            1 => json!({ "type": "assistant_message" }).to_string(),
            _ => json!({
                "type": "error",
                "status": "failed",
                "failure": {
                    "class": class,
                    "message": "limit",
                    "code": null,
                    "resetAt": RESET,
                    "retryable": false,
                },
            })
            .to_string(),
        };
        // A later error of the session's replaces the failure it no longer names.
        let last_error = *draw.pick(&[None, Some("limit"), Some("other")]);
        valid &= failure.contains("usage_limit") && last_error != Some("other");
        let completed_at = draw.pick(&[None, Some("c".to_owned())]).clone();

        let candidate = Candidate::read(
            &thread.to_string(),
            "r1".to_owned(),
            completed_at.clone(),
            &failure,
            last_error,
        );
        let text = |key: &str| thread[key].as_str().map(str::to_owned);
        let expected = valid.then(|| Candidate {
            id: "t".to_owned(),
            last_error_class: "usage_limit".to_owned(),
            usage_limit_reset_at: Some(RESET.to_owned()),
            latest_run_id: "r1".to_owned(),
            latest_run_completed_at: completed_at,
            updated_at: "u".to_owned(),
            archived_at: text("archivedAt"),
            settled_override: text("settledOverride"),
            limit_recovery: thread
                .get("limitRecovery")
                .filter(|recovery| !recovery.is_null())
                .and_then(LimitRecovery::parse),
            snoozed_until: text("snoozedUntil"),
        });
        candidates += usize::from(expected.is_some());
        assert_eq!(candidate, expected, "{thread} {failure} {last_error:?}");
    }
    assert!(candidates > CASES / 10, "{candidates}");
    assert_eq!(
        Candidate::read("[]", "r".to_owned(), None, "{}", None),
        None
    );
}

#[test]
fn invariant_the_next_wake_is_the_earliest_that_is_due_in_whole_milliseconds() {
    let mut draw = Draw::new(0x11_02);
    for _ in 0..CASES {
        // SQLite's day fractions come back a part of a millisecond off.
        let mut due = || {
            let ms = 1_797_000_000_000 + draw.below(4) as i64;
            let off = *draw.pick(&[0.0, 0.25, -0.25]);
            (draw.below(3) > 0).then_some((ms, ms as f64 + off))
        };
        let (reset, snooze) = (due(), due());
        let expected = [reset, snooze].into_iter().flatten().map(|due| due.0).min();
        assert_eq!(
            earliest_wake(reset.map(|due| due.1), snooze.map(|due| due.1)),
            expected
        );
    }
}
