use std::os::unix::fs::{PermissionsExt, symlink};

use super::*;

fn script(path: &Path, contents: &str) -> std::io::Result<()> {
    fs::write(path, contents)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

fn local(base: &Path, bin: &Path) -> LocalCodex {
    LocalCodex::new(
        base,
        &HashMap::from([("PATH".into(), bin.display().to_string())]),
    )
}

#[tokio::test]
async fn resolves_a_compatible_launcher_by_its_invoked_name() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let launcher = bin.join("real-launcher");
    let invocation = bin.join("codex");
    script(
        &launcher,
        "#!/bin/sh\n[ \"${0##*/}\" = codex ] && [ \"$HOME\" = \"$CODEX_HOME\" ] || exit 1\ncase \"$*\" in\n--version) printf 'codex-cli 1.2.3\\n';;\n'app-server --help') exit 0;;\n*) exit 1;;\nesac\n",
    )
    .unwrap();
    symlink(&launcher, &invocation).unwrap();
    let local = local(dir.path(), &bin);
    let executable = local.resolve(|version| version == "1.2.3").await.unwrap();
    assert_eq!(executable.path, invocation);
    assert_eq!(executable.version, "1.2.3");
    assert!(local.resolve(|_| false).await.is_none());
}

#[tokio::test]
async fn rejects_a_managed_alias_and_a_launcher_without_app_server() {
    let dir = tempfile::tempdir().unwrap();
    let managed = dir.path().join("tools/codex");
    fs::create_dir_all(&managed).unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let invocation = bin.join("codex");
    let payload = managed.join("codex");
    script(&payload, "#!/bin/sh\nprintf 'codex-cli 1.2.3\\n'\n").unwrap();
    symlink(&payload, &invocation).unwrap();
    let local = local(dir.path(), &bin);
    assert!(local.resolve(|_| true).await.is_none());

    fs::remove_file(&invocation).unwrap();
    script(
        &invocation,
        "#!/bin/sh\n[ \"$1\" = --version ] || exit 1\nprintf 'codex-cli 1.2.3\\n'\n",
    )
    .unwrap();
    assert!(local.resolve(|_| true).await.is_none());
}
