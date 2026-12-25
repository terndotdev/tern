//! A release's files signed with the disposable test key
//! (`crates/updater/make-fixtures.sh`).

use super::*;
use crate::openpgp::parse_armored_key;

const KEY: &str = include_str!("../openpgp/fixtures/key.asc");
const SIGNED_AT: u64 = 1_797_867_985;
const ARCHIVE_BYTES: &[u8] = include_bytes!("fixtures/archive.bin");

struct Files {
    checksums: Vec<u8>,
    signature: Vec<u8>,
    manifest: Vec<u8>,
}

fn good() -> Files {
    Files {
        checksums: include_bytes!("fixtures/good/SHA256SUMS-macos").to_vec(),
        signature: include_bytes!("fixtures/good/SHA256SUMS-macos.sig").to_vec(),
        manifest: include_bytes!("fixtures/good/latest-macos.json").to_vec(),
    }
}

fn version(text: &str) -> Version {
    Version::parse(text).unwrap()
}

fn trust_files(files: &Files, expected: &str) -> Result<Release, ReleaseError> {
    trust(
        &parse_armored_key(KEY).unwrap(),
        Signed {
            checksums: &files.checksums,
            signature: &files.signature,
            manifest: &files.manifest,
        },
        version(expected),
        SIGNED_AT,
    )
}

#[test]
fn versions_compare_by_date_then_count() {
    assert!(version("1.20261226.0") > version("1.20261219.1"));
    assert!(version("1.20261219.1") > version("1.20261219.0"));
    assert!(version("1.20261219.10") > version("1.20261219.9"));
    assert!(version("2.20200101.0") > version("1.20261226.0"));
    assert_eq!(version("1.20261226.0").to_string(), "1.20261226.0");
}

#[test]
fn only_a_canonical_three_part_version_reads() {
    for text in [
        "", "1", "1.2", "1.2.3.4", "v1.2.3", "1.2.x", "1..3", "01.2.3", "1.2.03", "1.2.-3",
        " 1.2.3",
    ] {
        assert_eq!(Version::parse(text), None, "{text:?}");
    }
    assert!(Version::parse("0.0.0").is_some());
}

#[test]
fn a_signed_release_names_its_archive() {
    let release = trust_files(&good(), "1.20261226.0").unwrap();
    assert_eq!(release.version, version("1.20261226.0"));
    assert_eq!(release.sha256, sha256_hex(ARCHIVE_BYTES));
    assert_eq!(release.size, ARCHIVE_BYTES.len() as u64);
    assert_eq!(release.tag(), "v1.20261226.0");
}

#[test]
fn a_changed_list_fails_its_signature() {
    let mut files = good();
    files.checksums[0] = b'f';
    assert!(matches!(
        trust_files(&files, "1.20261226.0"),
        Err(ReleaseError::Signature(_))
    ));
}

#[test]
fn a_manifest_the_list_does_not_vouch_for_is_refused() {
    let mut files = good();
    files.manifest.push(b'\n');
    assert_eq!(
        trust_files(&files, "1.20261226.0"),
        Err(ReleaseError::Digest(MANIFEST))
    );
}

#[test]
fn a_manifest_that_disagrees_with_the_list_is_refused() {
    let files = Files {
        checksums: include_bytes!("fixtures/disagree/SHA256SUMS-macos").to_vec(),
        signature: include_bytes!("fixtures/disagree/SHA256SUMS-macos.sig").to_vec(),
        manifest: include_bytes!("fixtures/disagree/latest-macos.json").to_vec(),
    };
    assert_eq!(
        trust_files(&files, "1.20261226.0"),
        Err(ReleaseError::Digest(ARCHIVE))
    );
}

#[test]
fn a_release_other_than_the_latest_named_is_refused() {
    assert_eq!(
        trust_files(&good(), "1.20261227.0"),
        Err(ReleaseError::Changed {
            expected: version("1.20261227.0"),
            found: version("1.20261226.0"),
        })
    );
}

#[test]
fn the_manifest_version_reads_before_anything_is_trusted() {
    assert_eq!(
        manifest_version(&good().manifest),
        Ok(version("1.20261226.0"))
    );
    assert!(matches!(
        manifest_version(
            br#"{"schema":2,"version":"1.20261226.0","archive":"a","sha256":"b","size":1}"#
        ),
        Err(ReleaseError::Manifest(_))
    ));
    assert!(matches!(
        manifest_version(br#"{"schema":1,"version":"latest","archive":"a","sha256":"b","size":1}"#),
        Err(ReleaseError::Manifest(_))
    ));
    assert!(matches!(
        manifest_version(b"not json"),
        Err(ReleaseError::Manifest(_))
    ));
}

#[test]
fn a_checksum_list_names_each_file_once() {
    let digest = "a".repeat(64);
    let list = format!("{digest}  latest-macos.json\n{digest} *tern-macos-arm64.zip\n");
    assert_eq!(listed_digest(&list, ARCHIVE), Ok(digest.clone()));
    assert_eq!(
        listed_digest(&format!("{list}{digest}  tern-macos-arm64.zip\n"), ARCHIVE),
        Err(ReleaseError::NotListed(ARCHIVE.into()))
    );
    assert_eq!(
        listed_digest(&format!("{digest}  other\n"), ARCHIVE),
        Err(ReleaseError::NotListed(ARCHIVE.into()))
    );
    assert_eq!(
        listed_digest(
            &format!("{}  latest-macos.json\n", "A".repeat(64)),
            MANIFEST
        ),
        Err(ReleaseError::Checksums)
    );
    assert_eq!(
        listed_digest("short  latest-macos.json\n", MANIFEST),
        Err(ReleaseError::Checksums)
    );
}
