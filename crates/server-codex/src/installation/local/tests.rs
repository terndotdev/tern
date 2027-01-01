use super::*;
use tern_server_paths::links;

/// Puts `codex` in `bin` as a version manager does, by a link to its own program `real`, which
/// answers by `script`. Returns the name `codex` has there.
#[cfg(unix)]
fn launcher(bin: &Path, script: &str) -> PathBuf {
    let real = tern_server_stand_ins::write(bin, "real", script).unwrap();
    let invocation = bin.join("codex");
    links::make(&real, &invocation).unwrap();
    invocation
}

/// Puts `codex` in `bin` as npm does, by a batch file that starts the program `real`, which answers
/// by `script`. Returns the name `codex` has there.
#[cfg(windows)]
fn launcher(bin: &Path, script: &str) -> PathBuf {
    tern_server_stand_ins::write(bin, "real", script).unwrap();
    let invocation = bin.join("codex.cmd");
    fs::write(&invocation, "@\"%~dp0real.exe\" %*\r\n").unwrap();
    invocation
}

fn local(base: &Path, bin: &Path) -> LocalCodex {
    LocalCodex::new(
        base,
        &HashMap::from([("PATH".into(), bin.display().to_string())]),
        crate::PATIENCE,
    )
}

#[tokio::test]
async fn resolves_a_compatible_launcher_by_its_invoked_name() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    // A batch file starts the program under the program's own name.
    let started_as = if cfg!(windows) { "real.exe" } else { "codex" };
    let script = format!(
        "#!/bin/sh\n[ \"${{0##*/}}\" = {started_as} ] && [ \"$(cd \"$HOME\" && pwd)\" = \"$(cd \"$CODEX_HOME\" && pwd)\" ] || exit 1\ncase \"$*\" in\n--version) printf 'codex-cli 1.2.3\\n';;\n'app-server --help') exit 0;;\n*) exit 1;;\nesac\n",
    );
    let invocation = launcher(&bin, &script);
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
    launcher(&managed, "#!/bin/sh\nprintf 'codex-cli 1.2.3\\n'\n");
    links::make(&managed, &bin).unwrap();
    let local = local(dir.path(), &bin);
    assert!(local.resolve(|_| true).await.is_none());

    links::remove(&bin).unwrap();
    fs::create_dir(&bin).unwrap();
    launcher(
        &bin,
        "#!/bin/sh\n[ \"$1\" = --version ] || exit 1\nprintf 'codex-cli 1.2.3\\n'\n",
    );
    assert!(local.resolve(|_| true).await.is_none());
}
