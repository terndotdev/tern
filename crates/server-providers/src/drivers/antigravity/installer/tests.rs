use std::io::{BufRead, BufReader, Write as _};
use std::net::TcpListener;

use sha2::{Digest, Sha512};

use super::*;
use crate::testing::PATIENCE;
use release::parse_release;

/// A release host on 127.0.0.1 that serves `files` by path, and counts what it served.
struct ReleaseHost {
    base: String,
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    downloads: Arc<Mutex<usize>>,
}

impl ReleaseHost {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let files: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::default();
        let served = files.clone();
        let downloads = Arc::new(Mutex::new(0));
        let requests = downloads.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream);
                let mut request = String::new();
                let _ = reader.read_line(&mut request);
                let path = request.split_whitespace().nth(1).unwrap_or("/").to_owned();
                if path.starts_with("/antigravity-cli/") {
                    *requests.lock().unwrap() += 1;
                }
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|read| read > 2) {
                    line.clear();
                }
                let body = served.lock().unwrap().get(&path).cloned();
                let mut stream = reader.into_inner();
                let response = match body {
                    Some(body) => {
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        [head.into_bytes(), body].concat()
                    }
                    None => {
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_vec()
                    }
                };
                let _ = stream.write_all(&response);
            }
        });
        Self {
            base,
            files,
            downloads,
        }
    }

    fn releases(&self) -> Releases {
        Releases {
            manifest_base: format!("{}/manifests", self.base),
            download_base: format!("{}/antigravity-cli/", self.base),
            https_only: false,
        }
    }

    /// Offers release `version` of an archive holding `entries`, its checksum `sha512` or the
    /// archive's own.
    fn offer(&self, platform: Platform, version: &str, archive: Vec<u8>, sha512: Option<String>) {
        let path = format!(
            "/antigravity-cli/{version}-42/{}",
            release::download_path(platform)
        );
        let digest = sha512.unwrap_or_else(|| hex(&Sha512::digest(&archive)));
        let manifest = json!({
            "version": version, "url": format!("{}{path}", self.base), "sha512": digest,
        });
        let mut files = self.files.lock().unwrap();
        files.insert(path, archive);
        files.insert(
            format!("/manifests/{}.json", platform.target().unwrap()),
            manifest.to_string().into_bytes(),
        );
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A gzipped tar of `entries`, each a regular file with its contents.
fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    for (name, contents) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_size(contents.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        builder.append_data(&mut header, name, *contents).unwrap();
    }
    builder.into_inner().unwrap().finish().unwrap()
}

/// An installer on a scratch base folder whose check passes for any release that starts with
/// `#!`, and the versions it checked.
fn installer(dir: &Path, releases: Releases) -> (Arc<ManagedInstaller>, Arc<Mutex<Vec<String>>>) {
    let host = crate::testing::host(dir, &json!({})).unwrap();
    let installation = Installation::new(dir, host.manifest.clone());
    let checked: Arc<Mutex<Vec<String>>> = Arc::default();
    let seen = checked.clone();
    let validate: Validate = Arc::new(move |executable: PathBuf, version: String| {
        seen.lock().unwrap().push(version);
        let started = std::fs::read(&executable).is_ok_and(|bytes| bytes.starts_with(b"#!"));
        Box::pin(async move {
            if started {
                Ok(())
            } else {
                Err(InstallError::new(
                    "verify",
                    "The downloaded Antigravity runtime could not start in this environment.",
                ))
            }
        })
    });
    (
        ManagedInstaller::new(installation, host, releases, validate),
        checked,
    )
}

async fn finished(installer: &ManagedInstaller) -> Value {
    tokio::time::timeout(PATIENCE, async {
        loop {
            let state = installer.state();
            if !running(&state) && state["operationId"].is_string() {
                return state;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the install ends")
}

/// A download that holds `contents` as the executable: Google packs it, except for Windows.
fn download(contents: &[u8]) -> Vec<u8> {
    if cfg!(windows) {
        contents.to_vec()
    } else {
        archive(&[("antigravity", contents)])
    }
}

/// Whether only the user may read or run a release's file, and no one change it, which is how
/// Unix keeps agy's updater from replacing it.
#[cfg(unix)]
fn is_locked(path: &Path, mode: u32) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777 == mode
}

/// Windows has no modes.
#[cfg(windows)]
fn is_locked(path: &Path, _mode: u32) -> bool {
    path.exists()
}

#[test]
fn a_release_must_come_from_googles_layout_for_this_platform() {
    let base = Releases::default().download_base;
    let mac = Platform {
        os: "darwin",
        arch: "arm64",
        musl: false,
    };
    let sha = "AB".repeat(64);
    let manifest =
        |version: &str, url: &str| json!({ "version": version, "url": url, "sha512": sha });
    let url = format!("{base}1.5.12-1234/darwin-arm/cli_mac_arm64.tar.gz");
    let asset = parse_release(&manifest("1.5.12", &url), mac, &base).unwrap();
    assert_eq!(asset.sha512, "ab".repeat(64));
    assert_eq!(
        (asset.executable_name, asset.format),
        ("antigravity", release::Format::TarGz)
    );
    let musl = Platform {
        os: "linux",
        arch: "x64",
        musl: true,
    };
    assert_eq!(musl.target().as_deref(), Some("linux_amd64_musl"));
    let linux = format!("{base}1.5.12-7/linux-x64-musl/cli_linux_x64_musl.tar.gz");
    assert!(parse_release(&manifest("1.5.12", &linux), musl, &base).is_some());
    for refused in [
        manifest("1.5.12", &url.replace("1.5.12-1234", "1.5.11-1234")),
        manifest("1.5.12", &url.replace("-1234", "-12a")),
        manifest("1.5.12", &url.replace("darwin-arm", "darwin-x64")),
        manifest("1.5.12", &url.replace(&base, "https://example.com/")),
        manifest("1.5", &url),
        json!({ "version": "1.5.12", "url": url, "sha512": "ab" }),
    ] {
        assert!(parse_release(&refused, mac, &base).is_none(), "{refused}");
    }
    let freebsd = Platform {
        os: "freebsd",
        arch: "x64",
        musl: false,
    };
    assert!(parse_release(&manifest("1.5.12", &url), freebsd, &base).is_none());
}

#[tokio::test]
async fn only_a_known_shortfall_on_the_install_volume_stops_the_download() {
    let required = files::MAX_DOWNLOAD_BYTES + files::MAX_EXECUTABLE_BYTES + FREE_SPACE_MARGIN;
    for (available, downloads) in [(Some(required - 1), 0), (Some(required), 1), (None, 1)] {
        let host = ReleaseHost::start();
        let scratch = tempfile::tempdir().unwrap();
        let volume = scratch.path().join("second-volume");
        let (installer, _) = installer(&volume, host.releases());
        host.offer(installer.platform, "1.5.12", download(b"#!/bin/sh\n"), None);
        installer.refresh_release(true).await;
        let asset = lock_mutex(&installer.inner).release.clone().unwrap();
        let versions = installer.installation.versions();
        let result = installer
            .install_steps(&asset, move |directory| {
                assert!(directory.is_dir() && directory.starts_with(&volume));
                assert_eq!(directory, versions);
                available
            })
            .await;
        assert_eq!(*host.downloads.lock().unwrap(), downloads);
        if downloads == 0 {
            let error = result.unwrap_err();
            assert_eq!(error.operation, "download");
            assert_eq!(
                error.detail,
                "Antigravity needs at least 1280 MiB of free space to install."
            );
            assert!(!installer.installation.active_path().exists());
        } else {
            result.unwrap();
            assert!(installer.installation.active_path().exists());
        }
    }
}

#[cfg(windows)]
#[test]
fn windows_checks_the_named_directory_or_reports_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let versions = dir.path().join("설치 폴더").join("versions");
    std::fs::create_dir_all(&versions).unwrap();
    assert!(files::free_bytes(&versions).is_some());
    assert_eq!(files::free_bytes(&versions.join("missing")), None);
    assert_eq!(files::free_bytes(Path::new("C:\\\0ignored")), None);
}

#[tokio::test]
async fn an_install_checks_the_download_publishes_it_read_only_and_drops_the_old_release() {
    let host = ReleaseHost::start();
    let dir = tempfile::tempdir().unwrap();
    let (installer, checked) = installer(dir.path(), host.releases());
    let platform = installer.platform;
    host.offer(platform, "1.5.12", download(b"#!/bin/sh\n# 1.5.12\n"), None);
    let started = installer.start_install().await.unwrap();
    assert_eq!(started["phase"], "downloading");
    assert_eq!(started["version"], "1.5.12");
    let done = finished(&installer).await;
    assert_eq!(done["phase"], "succeeded", "{done}");
    assert_eq!(done["installedVersion"], "1.5.12");
    assert_eq!(done["canRemove"], true);
    assert_eq!(*checked.lock().unwrap(), ["1.5.12"]);
    let installation = &installer.installation;
    let first = installation.resolve_unlocked("", &HashMap::new()).unwrap();
    assert_eq!(first.version.as_deref(), Some("1.5.12"));
    let directory = first.release_directory.clone().unwrap();
    assert!(is_locked(&first.path, 0o555));
    assert!(is_locked(&directory.join(RELEASE_RECORD), 0o400));
    assert!(is_locked(&directory, 0o500));
    // A newer release replaces it, and the old one goes once nothing holds it.
    host.offer(platform, "1.5.13", download(b"#!/bin/sh\n# 1.5.13\n"), None);
    installer.start_install().await.unwrap();
    assert_eq!(finished(&installer).await["installedVersion"], "1.5.13");
    let second = installation.resolve_unlocked("", &HashMap::new()).unwrap();
    assert_eq!(second.version.as_deref(), Some("1.5.13"));
    assert!(!directory.exists());
    let left: Vec<_> = std::fs::read_dir(installation.versions())
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name())
        .collect();
    assert_eq!(left.len(), 1, "no staging folder stays: {left:?}");
}

#[tokio::test]
async fn a_download_that_fails_its_checks_installs_nothing() {
    let host = ReleaseHost::start();
    let dir = tempfile::tempdir().unwrap();
    let (installer, _) = installer(dir.path(), host.releases());
    let platform = installer.platform;
    let payload = download(b"#!/bin/sh\n");
    host.offer(platform, "1.5.12", payload, Some("0".repeat(128)));
    installer.start_install().await.unwrap();
    let failed = finished(&installer).await;
    assert_eq!(failed["phase"], "failed");
    assert_eq!(
        failed["message"],
        "The Antigravity download failed its size or checksum check. Nothing was installed."
    );
    host.offer(platform, "1.5.12", download(b"MZ"), None);
    installer.start_install().await.unwrap();
    assert_eq!(
        finished(&installer).await["message"],
        "The downloaded Antigravity runtime could not start in this environment."
    );
    assert!(!installer.installation.active_path().exists());
    let staging: Vec<_> = std::fs::read_dir(installer.installation.versions())
        .unwrap()
        .flatten()
        .collect();
    assert!(staging.is_empty());
}

#[test]
fn an_archive_holds_one_regular_executable() {
    let dir = tempfile::tempdir().unwrap();
    let asset = release::Asset {
        version: "1.5.12".into(),
        url: String::new(),
        sha512: String::new(),
        executable_name: "antigravity",
        format: release::Format::TarGz,
    };
    let extracted = |entries: &[(&str, &[u8])]| {
        let (packed, folder) = (dir.path().join("download"), dir.path().join("runtime"));
        std::fs::write(&packed, archive(entries)).unwrap();
        std::fs::create_dir(&folder).unwrap();
        let extracted = files::extract(&asset, &packed, &folder)
            .map(|executable| std::fs::read(executable).unwrap())
            .map_err(|error| error.detail);
        std::fs::remove_dir_all(folder).unwrap();
        extracted
    };
    let executable = ("antigravity", b"#!/bin/sh\n".as_slice());
    assert_eq!(extracted(&[executable]).as_deref(), Ok(executable.1));
    for entries in [
        [executable, ("extra", b"x")].as_slice(),
        &[("agy", executable.1)],
    ] {
        assert_eq!(
            extracted(entries).unwrap_err(),
            "The Antigravity archive must contain one regular executable."
        );
    }
}

#[tokio::test]
async fn a_removal_waits_for_sessions_and_keeps_a_path_an_instance_names() {
    let host = ReleaseHost::start();
    let dir = tempfile::tempdir().unwrap();
    let (installer, _) = installer(dir.path(), host.releases());
    let platform = installer.platform;
    host.offer(platform, "1.5.12", download(b"#!/bin/sh\n"), None);
    installer.start_install().await.unwrap();
    finished(&installer).await;
    let installation = installer.installation.clone();
    let (executable, lease) = installation.acquire("", &HashMap::new()).await.unwrap();
    let busy = installer.remove_installation(Vec::new()).await.unwrap_err();
    assert_eq!(
        busy.detail,
        "Stop Antigravity sessions and sign-in flows before removing its managed runtime."
    );
    drop(lease);
    let named = installer
        .remove_installation(vec![executable.path.clone()])
        .await
        .unwrap_err();
    assert_eq!(
        named.detail,
        "A provider instance has a custom path inside this managed runtime. Clear that path before removing it."
    );
    installer.remove_installation(Vec::new()).await.unwrap();
    assert!(!installation.managed.exists());
    let state = installer.state();
    assert_eq!(state["phase"], "idle");
    assert_eq!(state["installedVersion"], Value::Null);
    assert_eq!(state["canRemove"], false);
}
