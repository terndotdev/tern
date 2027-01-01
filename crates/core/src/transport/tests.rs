use super::*;

#[test]
fn plain_text_goes_only_to_this_computer() {
    for address in [
        "ws://127.0.0.1:3773",
        "http://localhost:3773/oauth/token",
        "ws://[::1]:3773",
        "wss://127.0.0.1:3773",
        "wss://server.example",
        "https://192.168.0.2:3773/oauth/token",
        "wss://[fe80::1]:3773",
    ] {
        assert_eq!(check(address), Ok(()), "{address}");
    }
    for address in [
        "ws://192.168.0.2:3773",
        "http://192.168.0.2:3773",
        "ws://server.example",
        "http://[fe80::1]:3773",
        "ws://0.0.0.0:3773",
    ] {
        let refused = ReachError::Unencrypted(address.to_owned());
        assert_eq!(check(address), Err(refused), "{address}");
    }
}

#[test]
fn an_address_of_another_kind_is_refused() {
    for address in ["ftp://localhost", "file:///etc/hosts", "localhost:3773", ""] {
        let refused = check(address);
        assert!(
            matches!(refused, Err(ReachError::Invalid(_))),
            "{address}: {refused:?}"
        );
    }
}

#[test]
fn a_refusal_names_the_address_without_its_password_or_path() {
    let refused = check("ws://user:secret@192.168.0.2:3773/pair?token=CODE").unwrap_err();
    assert_eq!(
        refused,
        ReachError::Unencrypted("ws://192.168.0.2:3773".into())
    );
    assert!(refused.to_string().contains("wss://"));
}

#[test]
fn no_agent_is_made_for_plain_text_to_another_computer() {
    assert!(agent("http://127.0.0.1:3773/api").is_ok());
    let refused = agent("http://192.168.0.2:3773/api").err();
    assert_eq!(
        refused,
        Some(ReachError::Unencrypted("http://192.168.0.2:3773".into()))
    );
}

/// A failed handshake reaches tern inside the errors of the libraries that
/// dialed.
#[test]
fn a_failed_handshake_says_what_is_wrong_with_the_server() {
    let plain_http = || rustls::Error::InvalidMessage(rustls::InvalidMessage::InvalidContentType);
    let carried = |error| io::Error::new(io::ErrorKind::InvalidData, error);
    let socket = WsError::Io(carried(plain_http()));
    assert_eq!(tls_failure(&socket), Some(ReachError::NoTls));
    let request = ureq::Error::Io(carried(plain_http()));
    assert_eq!(request_failure(&request), Some(ReachError::NoTls));
    let request = ureq::Error::Rustls(plain_http());
    assert_eq!(request_failure(&request), Some(ReachError::NoTls));

    let expired = rustls::Error::InvalidCertificate(CertificateError::Expired);
    let failure = tls_failure(&WsError::Io(carried(expired)));
    assert!(matches!(failure, Some(ReachError::BadCertificate(_))));

    // Another failure keeps its own words.
    let refused = io::Error::from(io::ErrorKind::ConnectionRefused);
    assert_eq!(tls_failure(&WsError::Io(refused)), None);
    assert_eq!(request_failure(&ureq::Error::HostNotFound), None);
}
