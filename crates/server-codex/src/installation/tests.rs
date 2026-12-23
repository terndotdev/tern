use super::*;
use flate2::{Compression, write::GzEncoder};
use serde_json::json;

fn target() -> Target {
    Target::current().expect("supported test host")
}

fn add(builder: &mut tar::Builder<GzEncoder<Vec<u8>>>, name: &str, body: &[u8]) {
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o700);
    header.set_size(body.len() as u64);
    builder.append_data(&mut header, name, body).unwrap();
}

fn package(base: &Path, version: &str, probe_version: &str) -> (Release, PathBuf) {
    let target = target();
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    let codex = target.executable("codex");
    let program = tern_server_stand_ins::contents(&format!(
        "#!/bin/sh\n[ \"$(cd \"$HOME\" && pwd)\" = \"$(cd \"$CODEX_HOME\" && pwd)\" ] || exit 1\nprintf 'codex-cli {probe_version}\\n'\n"
    ))
    .unwrap();
    add(&mut tar, &format!("bin/{codex}"), &program);
    add(
        &mut tar,
        &format!("bin/{}", target.executable("codex-code-mode-host")),
        b"host",
    );
    add(
        &mut tar,
        &format!("codex-path/{}", target.executable("rg")),
        b"rg",
    );
    add(
        &mut tar,
        "codex-package.json",
        json!({
            "layoutVersion": 1, "version": version, "target": target.as_str(),
            "entrypoint": format!("bin/{codex}"),
        })
        .to_string()
        .as_bytes(),
    );
    let bytes = tar.into_inner().unwrap().finish().unwrap();
    write_archive(base, version, &bytes)
}

fn write_archive(base: &Path, version: &str, bytes: &[u8]) -> (Release, PathBuf) {
    let digest: String = ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let release = Release::new(
        target(),
        version.to_owned(),
        digest,
        Some(bytes.len() as u64),
    )
    .unwrap();
    let path = base.join(format!("{version}.tar.gz"));
    fs::write(&path, bytes).unwrap();
    (release, path)
}

#[tokio::test]
async fn absent_and_invalid_active_records_are_distinct() {
    let temp = tempfile::tempdir().unwrap();
    let install = Installation::new(temp.path(), target());
    assert_eq!(install.active().await.unwrap(), None);
    fs::create_dir_all(&install.directory).unwrap();
    fs::write(
        install.directory.join("active.json"),
        br#"{"version":"unrecognized"}"#,
    )
    .unwrap();
    assert!(matches!(install.active().await, Err(Error::Record)));
}

#[tokio::test]
async fn activates_a_verified_release_and_keeps_it_on_a_failed_update() {
    let temp = tempfile::tempdir().unwrap();
    let install = Installation::new(temp.path(), target());
    let (first, archive) = package(temp.path(), "1.2.3", "1.2.3");
    let original = install
        .install_archive(&first, archive.clone())
        .await
        .unwrap();
    assert_eq!(install.active().await.unwrap(), Some(original.clone()));
    assert_eq!(
        install.install_archive(&first, archive).await.unwrap(),
        original
    );
    let (second, archive) = package(temp.path(), "1.2.4", "1.2.0");
    assert!(matches!(
        install.install_archive(&second, archive).await,
        Err(Error::Probe)
    ));
    assert_eq!(install.active().await.unwrap(), Some(original));
    assert!(!install.directory.join("1.2.4").exists());
    assert_eq!(fs::read_dir(&install.directory).unwrap().count(), 2);
}

#[tokio::test]
async fn archive_with_a_mismatched_digest_leaves_nothing_active() {
    let temp = tempfile::tempdir().unwrap();
    let install = Installation::new(temp.path(), target());
    let (release, archive) = package(temp.path(), "1.2.3", "1.2.3");
    let incorrect = Release::new(
        target(),
        release.version().to_owned(),
        "0".repeat(64),
        release.archive_bytes(),
    )
    .unwrap();
    assert!(matches!(
        install.install_archive(&incorrect, archive).await,
        Err(Error::Integrity)
    ));
    assert_eq!(install.active().await.unwrap(), None);
}

#[tokio::test]
async fn archive_with_a_link_is_refused_even_after_verification() {
    let temp = tempfile::tempdir().unwrap();
    let install = Installation::new(temp.path(), target());
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Symlink);
    header.set_mode(0o700);
    header.set_size(0);
    tar.append_link(&mut header, "bin", "somewhere").unwrap();
    let bytes = tar.into_inner().unwrap().finish().unwrap();
    let (release, archive) = write_archive(temp.path(), "1.2.3", &bytes);
    assert!(matches!(
        install.install_archive(&release, archive).await,
        Err(Error::Archive)
    ));
    assert_eq!(install.active().await.unwrap(), None);
}

#[tokio::test]
async fn active_lease_and_custom_executable_prevent_removal() {
    let temp = tempfile::tempdir().unwrap();
    let layout = Installation::new(temp.path(), target());
    let (release, archive) = package(temp.path(), "1.2.3", "1.2.3");
    let executable = layout.install_archive(&release, archive).await.unwrap();
    let installer = Installer::load(temp.path(), target()).await;
    let lease = installer.acquire().await.unwrap();
    assert_eq!(lease.executable, executable);
    assert!(matches!(installer.remove(vec![]).await, Err(Error::InUse)));
    drop(lease);

    let custom = temp.path().join("custom");
    let bin = executable.path.parent().unwrap();
    tern_server_paths::links::make(bin, &custom).unwrap();
    let custom = custom.join(executable.path.file_name().unwrap());
    assert!(matches!(
        installer.remove(vec![custom]).await,
        Err(Error::ProtectedPath)
    ));
    assert_eq!(installer.active(), Some(executable));

    let removed = installer.remove(vec![]).await.unwrap();
    assert_eq!(removed.phase, Phase::Idle);
    assert!(installer.active().is_none());
    assert!(matches!(
        installer.acquire().await,
        Err(Error::NotInstalled)
    ));
    assert!(!layout.directory.exists());
}

#[tokio::test]
async fn shadow_checks_file_bytes_and_holds_the_release_across_processes() {
    let temp = tempfile::tempdir().unwrap();
    let install = Installation::new(temp.path(), target());
    let (release, archive) = package(temp.path(), "0.166.0", "0.166.0");
    let exe = install
        .install_archive(&release, archive.clone())
        .await
        .unwrap();
    let dir = install.directory.join(release.version());
    let files = ["bin/codex", "bin/codex-code-mode-host", "codex-path/rg"];
    let hashes = files.map(|name| {
        let bytes = fs::read(dir.join(name)).unwrap();
        (
            bytes.len() as u64,
            tern_server_wire::encoding::sha256_hex(&bytes),
        )
    });
    let expected = hashes
        .each_ref()
        .map(|(size, digest)| (*size, digest.as_str()));
    let verify = || ShadowRuntime::verify(&install.directory, &release, &expected);
    assert!(ShadowRuntime::acquire(temp.path()).await.is_err());
    let lease = verify().unwrap();
    let installer = Installer::load(temp.path(), target()).await;
    assert!(matches!(installer.remove(vec![]).await, Err(Error::InUse)));
    assert_eq!(lease.command().unwrap(), exe.path);
    let mut child = Command::new(std::env::current_exe().unwrap());
    child
        .args([
            "--exact",
            "installation::tests::independent_installation_lock",
        ])
        .current_dir(temp.path())
        .env("TEST_SHADOW_RELEASE", "1")
        .kill_on_drop(true);
    let out = tokio::time::timeout(Duration::from_secs(10), child.output())
        .await
        .unwrap()
        .unwrap();
    assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("1 passed"));
    assert!(matches!(
        install.install_archive(&release, archive).await,
        Err(Error::InUse)
    ));
    drop(lease);
    assert!(shadow::maintenance(&install.directory).is_ok());
    for name in files {
        let path = dir.join(name);
        let bytes = fs::read(&path).unwrap();
        let held = verify().unwrap();
        fs::write(&path, vec![0; bytes.len()]).unwrap();
        assert!(verify_existing(&install.directory, &release).is_ok());
        assert!(verify().is_err());
        assert!(held.command().is_err());
        fs::write(path, bytes).unwrap();
    }
}

#[test]
fn independent_installation_lock() {
    if std::env::var_os("TEST_SHADOW_RELEASE").is_some() {
        assert!(matches!(
            shadow::maintenance(Path::new("tools/codex")),
            Err(Error::InUse)
        ));
    }
}

/// Use a local test executable with the production layout and file checks.
pub(crate) async fn shadow_fixture(base: &Path, script: &str) -> ShadowRuntime {
    let install = Installation::new(base, target());
    let (release, archive) = package(base, "0.166.0", "0.166.0");
    let exe = install.install_archive(&release, archive).await.unwrap();
    fs::write(exe.path, script).unwrap();
    let dir = install.directory.join(release.version());
    let files = ["bin/codex", "bin/codex-code-mode-host", "codex-path/rg"];
    let hashes = files.map(|name| {
        let bytes = fs::read(dir.join(name)).unwrap();
        (
            bytes.len() as u64,
            tern_server_wire::encoding::sha256_hex(&bytes),
        )
    });
    let expected = hashes
        .each_ref()
        .map(|(size, digest)| (*size, digest.as_str()));
    ShadowRuntime::verify(&install.directory, &release, &expected).unwrap()
}
