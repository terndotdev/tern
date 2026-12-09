use super::*;

fn bad_download(
    _: &Release,
    progress: &dyn Fn(u64) -> Result<(), Error>,
) -> Result<NamedTempFile, Error> {
    progress(3)?;
    let mut file = NamedTempFile::new()?;
    file.write_all(b"bad")?;
    Ok(file)
}

#[tokio::test]
async fn a_failed_download_leaves_no_active_record_and_can_retry() {
    let dir = tempfile::tempdir().unwrap();
    let installer = Installer::load_with(dir.path(), Target::LinuxX64, bad_download).await;
    let mut updates = installer.subscribe();
    for expected in ["codex-install-1", "codex-install-2"] {
        let started = installer.start().unwrap();
        assert_eq!(started.phase, Phase::Downloading);
        assert_eq!(started.operation_id.as_deref(), Some(expected));
        let ended = tokio::time::timeout(
            Duration::from_secs(5),
            updates.wait_for(|state| {
                state.operation_id.as_deref() == Some(expected) && state.phase == Phase::Failed
            }),
        )
        .await
        .unwrap()
        .unwrap()
        .clone();
        assert_eq!(ended.downloaded_bytes, 3);
        assert!(installer.active().is_none());
        assert!(installer.layout.active().await.unwrap().is_none());
    }
}

#[tokio::test]
async fn cancellation_only_applies_to_the_current_operation_before_activation() {
    let dir = tempfile::tempdir().unwrap();
    let installer = Installer::load_with(dir.path(), Target::LinuxX64, bad_download).await;
    {
        installer.control().running = true;
        installer.state.send_modify(|state| {
            state.operation_id = Some("current".to_owned());
            state.phase = Phase::Verifying;
        });
    }
    assert_eq!(installer.cancel("old").phase, Phase::Verifying);
    assert_eq!(installer.cancel("current").phase, Phase::Cancelled);
    assert!(matches!(
        installer.phase(Phase::Activating),
        Err(Error::Cancelled)
    ));

    installer
        .state
        .send_modify(|state| state.phase = Phase::Verifying);
    installer.phase(Phase::Activating).unwrap();
    assert_eq!(installer.cancel("current").phase, Phase::Activating);
}

#[test]
fn checksums_name_one_asset_and_reject_disagreement() {
    let sha = "A".repeat(64);
    let checksum_file = format!(
        "{sha} *codex-package-test.tar.gz\n{} codex-package-other.tar.gz",
        "0".repeat(64)
    );
    assert_eq!(
        checksum(&checksum_file, "codex-package-test.tar.gz"),
        Some(sha.to_lowercase())
    );
    let disagreement = format!(
        "{checksum_file}\n{} codex-package-test.tar.gz",
        "0".repeat(64)
    );
    assert_eq!(checksum(&disagreement, "codex-package-test.tar.gz"), None);
}
