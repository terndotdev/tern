//! Shadow support is a read of the pinned installation. Only an explicit,
//! separately authorized creation can reserve a provider instance.
use super::{Answer, Caller, SetupError, invalid, setup_failure};
use crate::auth::{Sessions, scopes};
use crate::own::Own;
use aws_lc_rs::digest::{Context, SHA256};
use serde::Deserialize;
use serde_json::{json, value::RawValue};
use tern_protocol::provider_setup::{CODEX_CREATE_SHADOW, CODEX_SHADOW_SUPPORT};
use tern_server_codex::installation::ShadowRuntime;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Create {
    display_name: String,
    idempotency_key: String,
}

impl Create {
    fn decode(raw: &str) -> Option<Self> {
        if !raw.trim_start().starts_with('{') {
            return None;
        }
        let request: Self = serde_json::from_str(raw).ok()?;
        let name = &request.display_name;
        let key = Uuid::parse_str(&request.idempotency_key).ok()?;
        (key.get_version_num() == 4
            && key.get_variant() == uuid::Variant::RFC4122
            && key.to_string() == request.idempotency_key
            && !name.is_empty()
            && name.len() <= 256
            && name.trim() == name
            && !name.chars().any(char::is_control))
        .then_some(request)
    }

    // The ledger takes a UUID. Scope the retry to the authenticated session,
    // which survives socket replacement and renewal. A new login is a new intent.
    fn intent(&self, session: &str) -> String {
        let mut hash = Context::new(&SHA256);
        hash.update(b"tern.codex.shadow\0");
        hash.update(session.as_bytes());
        hash.update(self.idempotency_key.as_bytes());
        let mut bytes = [0; 16];
        bytes.copy_from_slice(&hash.finish().as_ref()[..16]);
        uuid::Builder::from_random_bytes(bytes)
            .into_uuid()
            .to_string()
    }
}

pub(in crate::own) async fn call(
    own: &Own,
    caller: &Caller,
    method: &str,
    payload: Option<&RawValue>,
) -> Answer {
    let verify = async {
        // Hashing the installation can outlive a disconnected caller. Keep
        // the permit with the task and never cache a prior positive answer.
        let permit = own.providers.shadow_check.clone().lock_owned().await;
        let base = own.base_dir().to_owned();
        tokio::spawn(async move {
            let _permit = permit;
            ShadowRuntime::acquire(&base).await.ok()
        })
        .await
        .ok()
        .flatten()
    };
    handle(
        own,
        &caller.auth_session_id,
        method,
        payload.map(RawValue::get),
        verify,
    )
    .await
}

async fn handle<T>(
    own: &Own,
    session: &str,
    method: &str,
    raw: Option<&str>,
    verify: impl Future<Output = Option<T>>,
) -> Answer {
    let now_ms = || jiff::Timestamp::now().as_millisecond();
    handle_on(own, session, method, raw, verify, now_ms).await
}

/// [`handle`] with the time read from `now_ms`, once `verify` is done.
async fn handle_on<T>(
    own: &Own,
    session: &str,
    method: &str,
    raw: Option<&str>,
    verify: impl Future<Output = Option<T>>,
    now_ms: impl Fn() -> i64 + Send + 'static,
) -> Answer {
    let create = match method {
        CODEX_SHADOW_SUPPORT
            if raw.is_none_or(|text| {
                serde_json::from_str::<serde_json::Value>(text).is_ok_and(|v| v == json!({}))
            }) =>
        {
            None
        }
        CODEX_CREATE_SHADOW => match raw.and_then(Create::decode) {
            Some(request) => Some(request),
            None => return invalid(method),
        },
        _ => return invalid(method),
    };
    let runtime = verify.await;
    // The socket checked the scope at dispatch. Re-read the session after
    // installation verification, before handing the mutation to Settings.
    let access = own.access.clone();
    let owner = session.to_owned();
    let tag = method.to_owned();
    let allowed = tokio::task::spawn_blocking(move || {
        access.row(&owner).ok().flatten().is_some_and(|row| {
            !row.revoked
                && row.expires_at_ms > now_ms()
                && scopes::missing(&tag, None, &row.scopes).is_none()
        })
    })
    .await
    .unwrap_or(false);
    if !allowed {
        return Answer::Exit(Err(scopes::refusal("providers:manage")));
    }
    let Some(request) = create else {
        return Answer::Exit(Ok(json!({"supported":runtime.is_some()})));
    };
    let Some(_lease) = runtime else {
        return setup_failure(SetupError::new(
            "codex",
            "createShadow",
            "A verified Codex installation is required.",
        ));
    };
    Answer::Exit(
        own.settings
            .create_codex_shadow(&request.display_name, &request.intent(session))
            .await
            .map(|id| json!({"instanceId":id})),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::access::{Client, Issue};
    use serde_json::Value;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicI64, Ordering};

    const INPUT: &str =
        r#"{"displayName":"Work","idempotencyKey":"00000000-0000-4000-8000-000000000001"}"#;

    fn now() -> i64 {
        jiff::Timestamp::now().as_millisecond()
    }

    async fn create(own: &Own, session: &str) -> Result<Value, Value> {
        let Answer::Exit(result) = handle(own, session, CODEX_CREATE_SHADOW, Some(INPUT), async {
            Some(())
        })
        .await
        else {
            panic!("valid creation failed to decode")
        };
        result
    }

    #[test]
    fn shadow_creation_rejects_duplicate_fields_paths_commands_and_invalid_keys() {
        for raw in [
            INPUT.replace("Work", " "),
            INPUT.replace("4000", "1000"),
            INPUT.replace("Work", " Work"),
            INPUT.replace("displayName", "command"),
            INPUT.replace("{", r#"{"path":"/tmp/other","#),
            INPUT.replace("{", r#"{"displayName":"Other","#),
            r#"["Work","00000000-0000-4000-8000-000000000001"]"#.into(),
        ] {
            assert!(Create::decode(&raw).is_none());
        }
    }

    #[tokio::test]
    async fn shadow_retry_survives_reconnect_and_database_reopen_but_not_removal() {
        let dir = tempfile::tempdir().unwrap();
        let own = Own::open(dir.path(), dir.path()).unwrap();
        let issued = own.access.issue_cli_session("fixture", now()).unwrap();
        let sid = &issued.session_id;
        let Answer::Exit(Ok(support)) =
            handle(&own, sid, CODEX_SHADOW_SUPPORT, Some("{}"), async {
                Some(())
            })
            .await
        else {
            panic!()
        };
        assert_eq!(support, json!({"supported":true}));
        assert!(!dir.path().join("userdata/codex-shadows").exists());
        // The response never reaches the caller.
        create(&own, sid).await.unwrap();
        let rows = own.settings.current()["providerInstances"].clone();
        let id = rows
            .as_object()
            .unwrap()
            .keys()
            .find(|k| k.starts_with("codex_shadow_"))
            .unwrap();
        let expected = json!({"instanceId":id});
        drop(own);
        let own = Own::open(dir.path(), dir.path()).unwrap();
        let (verified, _) =
            crate::auth::verify_session_token(&issued.token, own.access.as_ref(), now()).unwrap();
        assert_eq!(&verified.session_id, sid);
        assert_eq!(create(&own, &verified.session_id).await.unwrap(), expected);
        assert_eq!(own.settings.current()["providerInstances"], rows);
        let changed = INPUT.replace("Work", "Other");
        assert!(matches!(
            handle(&own, sid, CODEX_CREATE_SHADOW, Some(&changed), async {
                Some(())
            })
            .await,
            Answer::Exit(Err(_))
        ));
        let second = own.access.issue_cli_session("fixture", now()).unwrap();
        assert_ne!(create(&own, &second.session_id).await.unwrap(), expected);
        own.settings
            .update(&json!({"providerInstanceMutation":{"operation":"remove","instanceId":id}}))
            .await
            .unwrap();
        assert!(create(&own, sid).await.is_err());
        assert!(
            own.settings.current()["providerInstances"]
                .get(id)
                .is_none()
        );
    }

    #[tokio::test]
    async fn shadow_checks_expiry_and_revocation_after_verification_even_for_retries() {
        let dir = tempfile::tempdir().unwrap();
        let own = Own::open(dir.path(), dir.path()).unwrap();
        for retry in [false, true] {
            for revoke in [false, true] {
                let issued = own
                    .access
                    .issue(
                        &Issue {
                            subject: "fixture",
                            scopes: &["providers:manage".into()],
                            method: "bearer-access-token",
                            ttl_ms: 60_000,
                            renewal_window_ms: None,
                            proof_key: None,
                            client: &Client::default(),
                        },
                        now(),
                    )
                    .unwrap();
                let sid = &issued.session_id;
                if retry {
                    create(&own, sid).await.unwrap();
                }
                let before = own.settings.current();
                let mut changes = own.settings.subscribe();
                // The session is good until the verification is done.
                let time = Arc::new(AtomicI64::new(issued.expires_at_ms - 1));
                let clock = time.clone();
                let verify = async {
                    if revoke {
                        assert!(own.access.revoke(sid, now()).unwrap());
                    } else {
                        time.store(issued.expires_at_ms, Ordering::SeqCst);
                    }
                    Some(())
                };
                let now_ms = move || clock.load(Ordering::SeqCst);
                let result =
                    handle_on(&own, sid, CODEX_CREATE_SHADOW, Some(INPUT), verify, now_ms).await;
                assert!(
                    matches!(result,Answer::Exit(Err(error)) if error==scopes::refusal("providers:manage"))
                );
                assert_eq!(own.settings.current(), before);
                assert!(changes.try_recv().is_err());
            }
        }
    }
}
