//! Signatures GnuPG made with a disposable test key
//! (`fixtures/`, made by `crates/updater/make-fixtures.sh`), and the real
//! release key tern pins.

use super::*;

const KEY: &str = include_str!("fixtures/key.asc");
const FINGERPRINT: &str = include_str!("fixtures/key.fingerprint");
const DATA: &[u8] = include_bytes!("fixtures/data.txt");
const SHA256: &[u8] = include_bytes!("fixtures/sha256.sig");
const SHA512: &[u8] = include_bytes!("fixtures/sha512.sig");
const OTHER: &[u8] = include_bytes!("fixtures/other.sig");
const EXPIRING: &[u8] = include_bytes!("fixtures/expiring.sig");
/// When the fixtures were signed, so the expiring one is still valid.
const SIGNED_AT: u64 = 1_797_867_985;
const DAY: u64 = 24 * 60 * 60;

fn key() -> PublicKey {
    parse_armored_key(KEY).unwrap()
}

#[test]
fn reads_the_fingerprint_gnupg_gives() {
    assert_eq!(key().fingerprint_hex(), FINGERPRINT.trim());
}

#[test]
fn the_pinned_release_key_is_the_one_the_platform_table_pins() {
    let table: serde_json::Value =
        serde_json::from_str(include_str!("../../../../.github/release-platforms.json")).unwrap();
    assert_eq!(table["release-key"]["fingerprint"], RELEASE_FINGERPRINT);
    assert_eq!(
        release_key().unwrap().fingerprint_hex(),
        RELEASE_FINGERPRINT
    );
}

#[test]
fn accepts_the_test_keys_signatures_over_sha256_and_sha512() {
    assert_eq!(verify(&key(), DATA, SHA256, SIGNED_AT), Ok(()));
    assert_eq!(verify(&key(), DATA, SHA512, SIGNED_AT), Ok(()));
}

#[test]
fn refuses_changed_data() {
    let mut changed = DATA.to_vec();
    changed[0] ^= 1;
    assert_eq!(
        verify(&key(), &changed, SHA256, SIGNED_AT),
        Err(SignatureError::Mismatch)
    );
}

#[test]
fn refuses_another_keys_signature() {
    assert_eq!(
        verify(&key(), DATA, OTHER, SIGNED_AT),
        Err(SignatureError::OtherKey)
    );
}

#[test]
fn refuses_a_signature_by_the_release_key_checked_against_another() {
    let release = release_key().unwrap();
    assert_eq!(
        verify(&release, DATA, SHA256, SIGNED_AT),
        Err(SignatureError::OtherKey)
    );
}

#[test]
fn refuses_a_signature_past_its_expiry() {
    assert_eq!(verify(&key(), DATA, EXPIRING, SIGNED_AT), Ok(()));
    assert_eq!(
        verify(&key(), DATA, EXPIRING, SIGNED_AT + 2 * DAY),
        Err(SignatureError::Expired)
    );
}

#[test]
fn refuses_a_changed_signature_value() {
    let mut changed = SHA256.to_vec();
    let last = changed.len() - 1;
    changed[last] ^= 1;
    assert_eq!(
        verify(&key(), DATA, &changed, SIGNED_AT),
        Err(SignatureError::Mismatch)
    );
}

#[test]
fn refuses_malformed_or_unexpected_packets() {
    let cut = &SHA256[..SHA256.len() - 1];
    assert!(matches!(
        verify(&key(), DATA, cut, SIGNED_AT),
        Err(SignatureError::Malformed(_))
    ));
    let mut twice = SHA256.to_vec();
    twice.extend_from_slice(SHA256);
    assert!(matches!(
        verify(&key(), DATA, &twice, SIGNED_AT),
        Err(SignatureError::Malformed(_))
    ));
    assert!(matches!(
        verify(&key(), DATA, b"", SIGNED_AT),
        Err(SignatureError::Malformed(_))
    ));
    // The armored form is not what the release ships.
    assert!(matches!(
        verify(&key(), DATA, b"-----BEGIN PGP SIGNATURE-----", SIGNED_AT),
        Err(SignatureError::Malformed(_))
    ));
}

#[test]
fn refuses_a_signature_of_another_type() {
    // Byte 3 of the packet (after its two header bytes) is the version, then
    // the signature type: 0x01 signs canonical text, not the file's bytes.
    let mut text = SHA256.to_vec();
    text[3] = 0x01;
    assert!(matches!(
        verify(&key(), DATA, &text, SIGNED_AT),
        Err(SignatureError::Unsupported(_))
    ));
}

#[test]
fn refuses_an_armored_key_with_a_bad_checksum() {
    let tampered = KEY.replacen("\n=", "\n=A", 1);
    assert!(matches!(
        parse_armored_key(&tampered),
        Err(SignatureError::Key(_))
    ));
}

/// Two checksum lists of v1.20261231.1, as its release has them.
#[test]
fn accepts_the_signatures_of_a_release_that_is_out_and_no_changed_one() {
    let released: [(&[u8], &[u8]); 2] = [
        (
            include_bytes!("fixtures/released/SHA256SUMS-macos"),
            include_bytes!("fixtures/released/SHA256SUMS-macos.sig"),
        ),
        (
            include_bytes!("fixtures/released/SHA256SUMS-windows"),
            include_bytes!("fixtures/released/SHA256SUMS-windows.sig"),
        ),
    ];
    let key = release_key().unwrap();
    for (list, signature) in released {
        assert_eq!(verify(&key, list, signature, SIGNED_AT), Ok(()));

        let mut changed = list.to_vec();
        changed[0] ^= 1;
        assert_eq!(
            verify(&key, &changed, signature, SIGNED_AT),
            Err(SignatureError::Mismatch)
        );
        let mut changed = signature.to_vec();
        *changed.last_mut().unwrap() ^= 1;
        assert_eq!(
            verify(&key, list, &changed, SIGNED_AT),
            Err(SignatureError::Mismatch)
        );
    }
}
