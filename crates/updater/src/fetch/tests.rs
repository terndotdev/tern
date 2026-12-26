//! The check and the download against a fake GitHub that serves the release
//! fixtures signed with the disposable test key.

use std::collections::HashMap;
use std::sync::Mutex;

use super::*;
use crate::openpgp::parse_armored_key;
use crate::release::ARCHIVE;

const KEY: &str = include_str!("../openpgp/fixtures/key.asc");
const SIGNED_AT: u64 = 1_797_867_985;
const ARCHIVE_BYTES: &[u8] = include_bytes!("../release/fixtures/archive.bin");
const TAG: &str = "https://github.com/terndotdev/tern/releases/download/v1.20261226.0";

#[derive(Default)]
struct Fake {
    files: HashMap<String, Vec<u8>>,
    asked: Mutex<Vec<String>>,
}

impl Fake {
    fn release() -> Self {
        let manifest = include_bytes!("../release/fixtures/good/latest-macos.json").to_vec();
        let mut files = HashMap::new();
        files.insert(latest_url(MANIFEST), manifest.clone());
        files.insert(format!("{TAG}/{MANIFEST}"), manifest);
        files.insert(
            format!("{TAG}/{CHECKSUMS}"),
            include_bytes!("../release/fixtures/good/SHA256SUMS-macos").to_vec(),
        );
        files.insert(
            format!("{TAG}/{SIGNATURE}"),
            include_bytes!("../release/fixtures/good/SHA256SUMS-macos.sig").to_vec(),
        );
        files.insert(format!("{TAG}/{ARCHIVE}"), ARCHIVE_BYTES.to_vec());
        Self {
            files,
            asked: Mutex::default(),
        }
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }

    fn file(&self, url: &str) -> Result<&Vec<u8>, FetchError> {
        self.asked.lock().unwrap().push(url.to_owned());
        self.files.get(url).ok_or(FetchError::Status {
            status: 404,
            url: url.to_owned(),
        })
    }
}

impl Http for Fake {
    fn get(&self, url: &str, limit: u64) -> Result<Vec<u8>, FetchError> {
        let body = self.file(url)?;
        if body.len() as u64 > limit {
            return Err(FetchError::TooLarge(url.to_owned()));
        }
        Ok(body.clone())
    }

    fn download(
        &self,
        url: &str,
        limit: u64,
        sink: &mut dyn Write,
        progress: &mut dyn FnMut(u64),
    ) -> Result<(), FetchError> {
        let body = self.file(url)?;
        if body.len() as u64 > limit {
            return Err(FetchError::TooLarge(url.to_owned()));
        }
        sink.write_all(body).unwrap();
        progress(body.len() as u64);
        Ok(())
    }
}

fn version(text: &str) -> Version {
    Version::parse(text).unwrap()
}

fn key() -> PublicKey {
    parse_armored_key(KEY).unwrap()
}

fn available(fake: &Fake) -> Release {
    match check(fake, &key(), version("1.20261219.1"), SIGNED_AT).unwrap() {
        Check::Available(release) => release,
        other => panic!("expected a release, got {other:?}"),
    }
}

#[test]
fn a_newer_release_is_read_from_its_own_tag() {
    let fake = Fake::release();
    let release = available(&fake);
    assert_eq!(release.version, version("1.20261226.0"));
    assert_eq!(
        fake.asked(),
        [
            latest_url(MANIFEST),
            format!("{TAG}/{CHECKSUMS}"),
            format!("{TAG}/{SIGNATURE}"),
            format!("{TAG}/{MANIFEST}"),
        ]
    );
}

#[test]
fn the_same_or_an_older_release_needs_nothing_more() {
    for current in ["1.20261226.0", "1.20261226.1", "1.20270101.0"] {
        let fake = Fake::release();
        assert_eq!(
            check(&fake, &key(), version(current), SIGNED_AT),
            Ok(Check::UpToDate {
                latest: version("1.20261226.0")
            })
        );
        assert_eq!(fake.asked(), [latest_url(MANIFEST)]);
    }
}

#[test]
fn a_release_without_its_signature_is_not_offered() {
    let mut fake = Fake::release();
    fake.files.remove(&format!("{TAG}/{SIGNATURE}"));
    assert!(matches!(
        check(&fake, &key(), version("1.20261219.1"), SIGNED_AT),
        Err(CheckError::Fetch(FetchError::Status { status: 404, .. }))
    ));
}

#[test]
fn a_release_signed_by_another_key_is_not_offered() {
    let fake = Fake::release();
    let release_key = crate::openpgp::release_key().unwrap();
    assert!(matches!(
        check(&fake, &release_key, version("1.20261219.1"), SIGNED_AT),
        Err(CheckError::Release(ReleaseError::Signature(_)))
    ));
}

#[test]
fn downloads_and_checks_the_archive() {
    let fake = Fake::release();
    let release = available(&fake);
    let folder = tempfile::tempdir().unwrap();
    let mut seen = Vec::new();
    let archive = download(&fake, &release, folder.path(), &mut |bytes| {
        seen.push(bytes)
    })
    .unwrap();
    assert_eq!(fs::read(&archive).unwrap(), ARCHIVE_BYTES);
    assert_eq!(seen, [ARCHIVE_BYTES.len() as u64]);
    assert_eq!(
        archive.file_name().unwrap().to_str(),
        Some("tern-1.20261226.0.zip")
    );
    // A second download reuses the checked file.
    let asked = fake.asked().len();
    assert_eq!(
        download(&fake, &release, folder.path(), &mut |_| {}).unwrap(),
        archive
    );
    assert_eq!(fake.asked().len(), asked);
}

#[test]
fn an_earlier_releases_download_makes_room() {
    let fake = Fake::release();
    let release = available(&fake);
    let folder = tempfile::tempdir().unwrap();
    let older = folder.path().join("tern-1.20261219.0.zip");
    fs::write(&older, "older release").unwrap();
    download(&fake, &release, folder.path(), &mut |_| {}).unwrap();
    assert!(!older.exists());
}

#[test]
fn a_tampered_archive_is_thrown_away() {
    let mut fake = Fake::release();
    let release = available(&fake);
    let mut tampered = ARCHIVE_BYTES.to_vec();
    tampered[0] ^= 1;
    fake.files.insert(format!("{TAG}/{ARCHIVE}"), tampered);
    let folder = tempfile::tempdir().unwrap();
    assert_eq!(
        download(&fake, &release, folder.path(), &mut |_| {}),
        Err(DownloadError::Digest)
    );
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);
}

#[test]
fn an_archive_longer_than_signed_is_cut_off() {
    let mut fake = Fake::release();
    let release = available(&fake);
    let mut longer = ARCHIVE_BYTES.to_vec();
    longer.push(b'!');
    fake.files.insert(format!("{TAG}/{ARCHIVE}"), longer);
    let folder = tempfile::tempdir().unwrap();
    assert!(matches!(
        download(&fake, &release, folder.path(), &mut |_| {}),
        Err(DownloadError::Fetch(FetchError::TooLarge(_)))
    ));
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 0);
}

fn package(asset: Asset) -> Fake {
    let mut fake = Fake::default();
    let name = asset.name(version("1.20261226.0"));
    let latest = serde_json::json!({
        "tag_name": "v1.20261226.0", "draft": false, "prerelease": false,
        "assets": [{"name": name, "size": ARCHIVE_BYTES.len()}]
    });
    fake.files
        .insert(LATEST.into(), latest.to_string().into_bytes());
    let (list, sig): (&[u8], &[u8]) = if asset == Asset::Windows {
        (
            include_bytes!("fixtures/SHA256SUMS-windows"),
            include_bytes!("fixtures/SHA256SUMS-windows.sig"),
        )
    } else {
        (
            include_bytes!("fixtures/SHA256SUMS-linux"),
            include_bytes!("fixtures/SHA256SUMS-linux.sig"),
        )
    };
    fake.files
        .insert(format!("{TAG}/{}", asset.checksums()), list.to_vec());
    fake.files
        .insert(format!("{TAG}/{}.sig", asset.checksums()), sig.to_vec());
    fake.files
        .insert(format!("{TAG}/{name}"), ARCHIVE_BYTES.to_vec());
    fake
}

fn check_package(fake: &Fake, asset: Asset, current: &str) -> Result<Check, CheckError> {
    let key = parse_armored_key(include_str!("fixtures/fixture.asc")).unwrap();
    check_for(fake, &key, version(current), SIGNED_AT, asset)
}

#[test]
fn package_assets_come_from_one_tag_and_use_its_signed_digest() {
    for asset in [Asset::Deb, Asset::Arch, Asset::Windows] {
        let mut fake = package(asset);
        for current in ["1.20261226.0", "1.20261227.0"] {
            assert!(matches!(
                check_package(&fake, asset, current),
                Ok(Check::UpToDate { .. })
            ));
        }
        let Check::Available(release) = check_package(&fake, asset, "1.20261219.0").unwrap() else {
            panic!("expected a newer package");
        };
        assert_eq!(release.asset, asset);
        let folder = tempfile::tempdir().unwrap();
        let path = download(&fake, &release, folder.path(), &mut |_| {}).unwrap();
        assert_eq!(fs::read(&path).unwrap(), ARCHIVE_BYTES);
        assert_eq!(
            fake.asked().last(),
            Some(&format!("{TAG}/{}", asset.name(release.version)))
        );
        fs::remove_file(path).unwrap();
        fake.files
            .get_mut(&format!("{TAG}/{}", asset.name(release.version)))
            .unwrap()[0] ^= 1;
        assert_eq!(
            download(&fake, &release, folder.path(), &mut |_| {}),
            Err(DownloadError::Digest)
        );
        fake.files
            .get_mut(&format!("{TAG}/{}", asset.checksums()))
            .unwrap()[0] ^= 1;
        assert!(matches!(
            check_package(&fake, asset, "1.20261219.0"),
            Err(CheckError::Release(ReleaseError::Signature(_)))
        ));
    }
}

/// A Linux release also ships each package under a name without the version,
/// which the README links to. tern keeps taking the versioned one, whose name
/// ties the signed digest to the version.
#[test]
fn copies_without_a_version_do_not_change_the_linux_package_taken() {
    let copies = ["tern-linux-amd64.deb", "tern-linux-x86_64.pkg.tar.zst"];
    for asset in [Asset::Deb, Asset::Arch] {
        let mut fake = package(asset);
        let sums = String::from_utf8(fake.files[&format!("{TAG}/SHA256SUMS-linux")].clone());
        let sums = sums.unwrap();
        let mut latest: serde_json::Value = serde_json::from_slice(&fake.files[LATEST]).unwrap();
        let assets = latest["assets"].as_array_mut().unwrap();
        for name in copies {
            assert_eq!(
                release::listed_digest(&sums, name),
                Ok(release::sha256_hex(ARCHIVE_BYTES))
            );
            // A size of its own shows which entry tern read.
            assets.insert(0, serde_json::json!({"name": name, "size": 1}));
        }
        fake.files
            .insert(LATEST.into(), latest.to_string().into_bytes());
        let Check::Available(release) = check_package(&fake, asset, "1.20261219.0").unwrap() else {
            panic!("expected a newer package");
        };
        assert_eq!(release.size, ARCHIVE_BYTES.len() as u64);
        let folder = tempfile::tempdir().unwrap();
        let path = download(&fake, &release, folder.path(), &mut |_| {}).unwrap();
        let name = asset.name(release.version);
        assert_eq!(path, folder.path().join(&name));
        assert_eq!(
            fake.asked(),
            [
                LATEST.to_owned(),
                format!("{TAG}/SHA256SUMS-linux"),
                format!("{TAG}/SHA256SUMS-linux.sig"),
                format!("{TAG}/{name}"),
            ]
        );

        // The copies do not stand in for a versioned package that is missing.
        latest["assets"].as_array_mut().unwrap().pop();
        fake.files
            .insert(LATEST.into(), latest.to_string().into_bytes());
        assert!(matches!(
            check_package(&fake, asset, "1.20261219.0"),
            Err(CheckError::Fetch(FetchError::Status { status: 404, .. }))
        ));
    }
}

#[test]
fn missing_or_replayed_packages_are_not_offered() {
    let mut fake = package(Asset::Deb);
    assert!(matches!(
        check_package(&fake, Asset::Arch, "1.20261219.0"),
        Err(CheckError::Fetch(FetchError::Status { status: 404, .. }))
    ));
    let mut latest: serde_json::Value = serde_json::from_slice(&fake.files[LATEST]).unwrap();
    latest["tag_name"] = "v1.20261227.0".into();
    latest["assets"][0]["name"] = "tern-desktop_1.20261227.0_amd64.deb".into();
    fake.files
        .insert(LATEST.into(), latest.to_string().into_bytes());
    for name in ["SHA256SUMS-linux", "SHA256SUMS-linux.sig"] {
        fake.files.insert(
            tag_url(version("1.20261227.0"), name),
            fake.files[&format!("{TAG}/{name}")].clone(),
        );
    }
    assert!(matches!(
        check_package(&fake, Asset::Deb, "1.20261219.0"),
        Err(CheckError::Release(ReleaseError::NotListed(_)))
    ));
}
