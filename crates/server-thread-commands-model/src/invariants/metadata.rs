//! Invariants for `threads::metadata`: an agent changes only a readable, present thread within
//! the modes it asked with and those it has now, and of its own linked environment, and only
//! while its provider owns it.

use serde_json::{Value, json};
use tern_server_projection_model::thread::Unreadable;

use super::{CASES, Draw, limit, within, writable};
use crate::threads::metadata::{Caller, caller, may_change};

#[test]
fn invariant_an_agent_changes_only_a_thread_within_its_modes_and_linked_environment() {
    let mut draw = Draw::new(0x5EED_4601);
    let mut changed = 0;
    for _ in 0..CASES {
        let mut target = writable(&mut draw);
        if draw.below(6) == 0 {
            target.set("deletedAt", json!("2026-12-02T08:00:00.000Z"));
        }
        let session = *draw.pick(&[None, Some("s1"), Some("s2")]);
        if let Some(session) = session {
            target.set("linkOrigin", json!({ "sessionId": session }));
        }
        let asked = limit(&mut draw);
        let calling = (draw.below(3) != 0).then(|| Caller {
            limit: limit(&mut draw),
            link_session: draw.pick(&[None, Some("s1".to_owned())]).clone(),
        });
        let (runtime, interaction) = (target.text("runtimeMode"), target.text("interactionMode"));
        let allowed = !target.deleted()
            && within(&asked, runtime, interaction)
            && calling.as_ref().is_none_or(|calling| {
                within(&calling.limit, runtime, interaction)
                    && (calling.link_session.is_none()
                        || calling.link_session.as_deref() == session)
            });
        let label = format!("{target:?} {asked:?} {calling:?}");
        let decided = may_change("t1", Some(Ok(target)), &asked, calling.as_ref());
        assert_eq!(decided.is_ok(), allowed, "{label} {decided:?}");
        changed += usize::from(allowed);
        for unread in [None, Some(Err(Unreadable))] {
            assert!(may_change("t1", unread, &asked, calling.as_ref()).is_err());
        }
    }
    assert!(changed > 0, "no thread could be changed");
}

#[test]
fn invariant_a_calling_thread_acts_only_while_owned_and_is_held_to_its_session_without_full_access()
{
    let mut draw = Draw::new(0x5EED_4602);
    for _ in 0..CASES {
        let origin = match draw.below(4) {
            0 => Value::Null,
            1 => json!({ "sessionId": "s1", "access": "full-access" }),
            2 => json!({ "sessionId": "s1", "access": "limited" }),
            _ => json!({ "sessionId": "s1" }),
        };
        let modes = limit(&mut draw);
        let shell = json!({
            "id": "t1", "linkOrigin": origin,
            "runtimeMode": modes.runtime_mode, "interactionMode": modes.interaction_mode,
        });
        let owned = draw.below(2) == 0;
        let calling = caller(Some(&shell), |_| owned);
        assert_eq!(calling.is_ok(), owned);
        if let Ok(calling) = calling {
            assert_eq!(calling.limit, modes);
            let held = !origin.is_null() && origin["access"] != "full-access";
            assert_eq!(calling.link_session.is_some(), held, "{origin}");
        }
    }
    let missing = caller(None, |_| panic!("no thread is there to own"));
    assert_eq!(missing.unwrap_err().code, "thread_not_found");
}
