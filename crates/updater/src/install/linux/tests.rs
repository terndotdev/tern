//! A disposable package database, launcher, server and authorization agent.
//! No test can invoke pkexec or either real package manager.

use std::os::unix::fs::PermissionsExt;

use super::*;
use crate::release::sha256_hex;

const OLD: &str = "1.20261219.1";
const NEW: &str = "1.20261226.0";
const BYTES: &[u8] = b"verified package";

fn fake(dir: &Path, name: &str, script: &str) {
    let path = dir.join(name);
    fs::write(&path, format!("#!/usr/bin/bash\nset -eu\n{script}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

fn fixture(format: &str, scenario: &str) -> (String, bool) {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let root = dir.to_str().unwrap();
    let archive = dir.join("an update; echo unexpected");
    fs::write(&archive, BYTES).unwrap();
    fs::write(dir.join("db"), OLD).unwrap();
    fake(dir, "tern", "touch relaunched");
    fake(dir, "tern-server", "exit 1");
    fake(dir, "pgrep", "exit 1");
    fake(
        dir,
        "pkexec",
        r#"
        [[ $1 == --disable-internal-agent ]]
        shift
        case $SCENARIO in
            cancelled) exit 126 ;;
            denied) exit 127 ;;
            timeout) exit 124 ;;
            swapped) printf 'modified package' | "$@"; exit $? ;;
            busy) printf '#!/usr/bin/bash\nexit 0\n' > pgrep ;;
        esac
        exec "$@"
    "#,
    );
    fake(
        dir,
        "dpkg-query",
        r#"
        case $1 in
            -W) echo "install ok installed $(cat db) amd64" ;;
            -S) echo "tern-desktop: $2" ;;
        esac
    "#,
    );
    fake(
        dir,
        "dpkg-deb",
        r#"
        case $3 in
            Package) echo tern-desktop ;;
            Version) echo "$METADATA" ;;
            Architecture) echo amd64 ;;
        esac
    "#,
    );
    let upgrade = r#"
        path=${!#}
        [[ $(cat "$path") == 'verified package' ]]
        [[ $path == "$PWD"/tern-update.*/update.* ]]
        touch attempted
        if [[ $SCENARIO == slow ]]; then
            until [[ $(cat linux-install-result) == timeout ]]; do sleep 0.01; done
            touch finished
        fi
        if [[ $SCENARIO == partial ]]; then echo broken > db; exit 8; fi
        [[ $SCENARIO != failed ]] || exit 8
        [[ $SCENARIO == unchanged ]] || echo "$METADATA" > db
    "#;
    if format == "deb" {
        fake(
            dir,
            "apt-get",
            &format!(
                r#"[[ $1 == -y && $2 == --no-remove && $3 == --reinstall && $4 == install ]]
{upgrade}"#
            ),
        );
    } else {
        fake(
            dir,
            "pacman",
            &format!(
                r#"
            case $1 in
                -Q) echo "tern-desktop $(cat db)-1" ;;
                -Qoq) echo tern-desktop ;;
                -Qp) echo "tern-desktop $METADATA-1" ;;
                -U) [[ $2 == --noconfirm ]]
                    {upgrade} ;;
                *) exit 1 ;;
            esac"#
            ),
        );
    }
    // Give all scripts only the fake tools, with an allowlist of ordinary
    // file utilities. Replacing the explicit paths protects the host even
    // when a fixture or a package manager is missing.
    for name in [
        "mktemp",
        "mv",
        "timeout",
        "sleep",
        "sha256sum",
        "head",
        "stat",
        "chmod",
        "rm",
        "cat",
        "touch",
    ] {
        std::os::unix::fs::symlink(format!("/usr/bin/{name}"), dir.join(name)).unwrap();
    }
    if scenario == "slow" {
        fake(
            dir,
            "tail",
            "until [[ -f attempted ]]; do sleep 0.01; done; exit 124",
        );
    } else {
        std::os::unix::fs::symlink("/usr/bin/tail", dir.join("tail")).unwrap();
    }
    let isolated = |source: &str| {
        source
            .replace("/usr/bin:/bin", root)
            .replace("/usr/lib/tern-desktop", root)
            .replace("/usr/bin/pkexec", &format!("{root}/pkexec"))
            .replace("/usr/bin/dpkg-query", &format!("{root}/dpkg-query"))
            .replace("/usr/bin/apt-get", &format!("{root}/apt-get"))
            .replace("/usr/bin/pacman", &format!("{root}/pacman"))
            .replace("/var/tmp/", &format!("{root}/"))
            .replace("(( EUID != 0 ))", "true")
    };
    let output = tool::run(
        shell(&isolated(HANDOFF))
            .env_clear()
            .current_dir(dir)
            .env("PATH", root)
            .env("SCENARIO", scenario)
            .env("METADATA", if scenario == "wrong" { OLD } else { NEW })
            .arg("999999999")
            .arg(&archive)
            .arg(dir.join(RESULT))
            .arg(format)
            .arg(OLD)
            .arg(NEW)
            .arg(sha256_hex(BYTES))
            .arg(BYTES.len().to_string())
            .arg(isolated(QUERY))
            .arg(isolated(UPGRADE)),
        Duration::from_secs(10),
    )
    .unwrap();
    let restart = !matches!(scenario, "slow" | "partial");
    assert_eq!(
        output.status.success(),
        restart,
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(dir.join("relaunched").exists(), restart);
    if scenario == "slow" {
        assert!(dir.join("finished").exists());
    }
    let result = fs::read_to_string(dir.join(RESULT)).unwrap();
    assert_eq!(
        fs::read_to_string(dir.join("db")).unwrap().trim(),
        match scenario {
            "success" | "slow" => NEW,
            "partial" => "broken",
            _ => OLD,
        }
    );
    (result.trim().to_owned(), dir.join("attempted").exists())
}

#[test]
fn both_managers_receive_only_the_staged_package_and_confirm_the_upgrade() {
    for format in ["deb", "arch"] {
        assert_eq!(
            fixture(format, "success"),
            (format!("installed {NEW}"), true)
        );
        assert_eq!(fixture(format, "failed"), ("failed".into(), true));
        assert_eq!(fixture(format, "unchanged"), ("failed".into(), true));
    }
}

#[test]
fn an_expired_wait_does_not_kill_the_transaction_or_launch_a_partial_install() {
    for format in ["deb", "arch"] {
        assert_eq!(fixture(format, "slow"), ("timeout".into(), true));
        assert_eq!(fixture(format, "partial"), ("failed".into(), true));
    }
}

#[test]
fn refusal_or_substitution_keeps_the_old_package_and_relaunches_it() {
    for format in ["deb", "arch"] {
        for (scenario, result) in [
            ("cancelled", "cancelled"),
            ("denied", "authorization"),
            ("timeout", "timeout"),
            ("busy", "busy"),
            ("wrong", "changed"),
            ("swapped", "changed"),
        ] {
            assert_eq!(
                fixture(format, scenario),
                (result.into(), false),
                "{format} {scenario}"
            );
        }
    }
}

#[test]
fn only_the_expected_running_version_confirms_success_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(RESULT);
    let running = Version::parse(NEW).unwrap();
    for (message, result) in [
        ("pending", Err(InstallError::Unconfirmed)),
        ("installed 1.0.0", Err(InstallError::Unconfirmed)),
        ("installed 1.20261226.0", Ok(running)),
        ("cancelled", Err(InstallError::Cancelled)),
        ("authorization", Err(InstallError::Authorization)),
        ("failed", Err(InstallError::Package)),
        ("changed", Err(InstallError::Changed)),
    ] {
        fs::write(&path, message).unwrap();
        assert_eq!(read_result(&path, running), Some(result));
        assert_eq!(read_result(&path, running), None);
    }
}

#[test]
fn refuse_unmanaged_copies_and_non_upgrades() {
    assert_eq!(
        availability(Path::new("/tmp/tern")),
        Err(Unavailable::Platform)
    );
    assert_eq!(
        check_installation(Path::new(APP), false),
        Err(Unavailable::Authorization)
    );
    let current = Version::parse(NEW).unwrap();
    let mut release = Release {
        version: current,
        asset: Asset::Arch,
        sha256: sha256_hex(BYTES),
        size: BYTES.len() as u64,
    };
    assert_eq!(manager(&release, current), Err(InstallError::Changed));
    release.version = Version::parse(OLD).unwrap();
    assert_eq!(manager(&release, current), Err(InstallError::Changed));
    release.asset = Asset::Windows;
    assert_eq!(
        manager(&release, Version::parse("1.0.0").unwrap()),
        Err(InstallError::Unavailable)
    );
}
