use super::*;

#[test]
fn a_failed_sign_in_reads_as_its_cause_and_never_as_agys_own_text() {
    let request = |code: i64, message: &str, method: Option<&str>| {
        Failure::Acp(AcpError::Request {
            code,
            message: message.into(),
            data: None,
            method: method.map(str::to_owned),
        })
    };
    let read = |failure: Failure, browser: bool| failure_detail(&failure, browser);
    assert_eq!(
        read(Failure::Refused("Update Antigravity.".into()), true),
        "Update Antigravity."
    );
    let exited = |code, signal: Option<&str>| {
        Failure::Acp(AcpError::ProcessExited {
            code,
            signal: signal.map(str::to_owned),
            stderr: Some("token=secret".into()),
        })
    };
    assert_eq!(
        read(exited(Some(1), Some("SIGKILL")), true),
        "Antigravity exited unexpectedly after signal SIGKILL. Start sign-in again."
    );
    assert_eq!(
        read(exited(Some(3), None), true),
        "Antigravity exited unexpectedly with code 3. Start sign-in again."
    );
    assert_eq!(
        read(exited(None, None), true),
        "Antigravity exited unexpectedly. Start sign-in again."
    );
    assert_eq!(
        read(request(-32000, "SUBSCRIPTION_REQUIRED: x", None), true),
        "Google requires an eligible Antigravity subscription for this account."
    );
    assert_eq!(
        read(request(-32000, "The user Cancelled", None), true),
        "Google sign-in was not approved. Start sign-in again."
    );
    assert_eq!(
        read(request(-32603, "boom", Some("session/new")), true),
        "Antigravity authenticated, but could not initialize a session or load models."
    );
    // A rejected key is the configured credentials' fault only without a browser sign-in.
    assert_eq!(
        read(request(-32602, "bad key", None), false),
        "Antigravity rejected the configured credentials. Check the provider settings."
    );
    assert_eq!(
        read(request(-32602, "bad key", None), true),
        "Google sign-in failed. Start sign-in again."
    );
    assert_eq!(
        read(Failure::Acp(AcpError::transport("token=secret")), false),
        "Antigravity could not authenticate with the configured credentials."
    );
}
