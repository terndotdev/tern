use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write as _};
use std::net::TcpListener;
use std::time::Duration;

use sha2::{Digest, Sha512};
use tern_server_claude::pipe::fake::FakeSdk;

use super::*;

const VERSION: &str = "1.2.3";

/// A registry on 127.0.0.1 that serves `files` by path, and holds every answer while `held`.
struct LocalRegistry {
    registry: Registry,
    files: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    held: Arc<(Mutex<bool>, std::sync::Condvar)>,
}

impl LocalRegistry {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let files: Arc<Mutex<HashMap<String, Vec<u8>>>> = Arc::default();
        let served = files.clone();
        let held: Arc<(Mutex<bool>, std::sync::Condvar)> = Arc::default();
        let hold = held.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (lock, released) = &*hold;
                drop(
                    released
                        .wait_while(lock.lock().unwrap(), |held| *held)
                        .unwrap(),
                );
                let mut reader = BufReader::new(stream);
                let mut request = String::new();
                let _ = reader.read_line(&mut request);
                let path = request.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|read| read > 2) {
                    line.clear();
                }
                let body = served.lock().unwrap().get(&path).cloned();
                let response = match body {
                    Some(body) => [
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .into_bytes(),
                        body,
                    ]
                    .concat(),
                    None => {
                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_vec()
                    }
                };
                let _ = reader.into_inner().write_all(&response);
            }
        });
        Self {
            registry: Registry {
                url,
                https_only: false,
            },
            files,
            held,
        }
    }

    fn hold(&self, held: bool) {
        *self.held.0.lock().unwrap() = held;
        self.held.1.notify_all();
    }

    /// Serves `tarball` as version `VERSION`, and answers the pin that matches it.
    fn publish(&self, tarball: Vec<u8>) -> Pin {
        let pin = Pin {
            version: VERSION.into(),
            sha512: Sha512::digest(&tarball).to_vec(),
        };
        let path = pin.tarball_url("");
        self.files.lock().unwrap().insert(path, tarball);
        pin
    }
}

/// A gzipped tarball of `entries`: a path, and the file's bytes or `None` for a folder.
fn tarball(entries: &[(&str, Option<&[u8]>)]) -> Vec<u8> {
    let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::fast(),
    ));
    for (path, contents) in entries {
        let mut header = tar::Header::new_gnu();
        // Set by hand, so a test can name paths `append_data` would refuse.
        let name = path.as_bytes();
        header.as_old_mut().name[..name.len()].copy_from_slice(name);
        match contents {
            Some(contents) => {
                header.set_entry_type(tar::EntryType::Regular);
                header.set_size(contents.len() as u64);
                header.set_mode(0o644);
                header.set_cksum();
                builder.append(&header, *contents).unwrap();
            }
            None => {
                header.set_entry_type(tar::EntryType::Directory);
                header.set_size(0);
                header.set_mode(0o755);
                header.set_cksum();
                builder.append(&header, std::io::empty()).unwrap();
            }
        }
    }
    builder.into_inner().unwrap().finish().unwrap()
}

fn manifest(version: &str) -> String {
    json!({ "name": sdk::PACKAGE, "version": version, "type": "module", "main": "sdk.mjs" })
        .to_string()
}

fn sdk_tarball() -> Vec<u8> {
    let manifest = manifest(VERSION);
    tarball(&[
        ("package/package.json", Some(manifest.as_bytes())),
        ("package/sdk.mjs", Some(b"export const query = () => {};\n")),
        ("package/lib", None),
        ("package/lib/core.mjs", Some(b"export {};\n")),
    ])
}

fn installer(base_dir: &Path, registry: &LocalRegistry, pin: Pin) -> Arc<SdkInstaller> {
    SdkInstaller::with_pin(
        base_dir,
        pin,
        registry.registry.clone(),
        Arc::new(FakeSdk::new()),
    )
}

/// Starts an install and waits for it to end, answering its last state.
async fn install(installer: &Arc<SdkInstaller>) -> Value {
    let started = installer.start().await.unwrap();
    ended(installer, &started["operationId"]).await
}

/// Waits for operation `operation` to end, answering its last state.
async fn ended(installer: &Arc<SdkInstaller>, operation: &Value) -> Value {
    let operation = operation.clone();
    let mut changes = installer.state.subscribe();
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            {
                let state = changes.borrow_and_update();
                if state["operationId"] == operation && !running(&state) {
                    return state.clone();
                }
            }
            changes.changed().await.unwrap();
        }
    })
    .await
    .expect("the install ended")
}

fn entries(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

#[tokio::test]
async fn installs_the_pinned_sdk_in_place_of_every_other() {
    let base = tempfile::tempdir().unwrap();
    let registry = LocalRegistry::start();
    let pin = registry.publish(sdk_tarball());
    let root = sdk::root(base.path());
    std::fs::create_dir_all(root.join("0.0.1")).unwrap();
    std::fs::create_dir_all(root.join(".staging-left-behind")).unwrap();
    let installer = installer(base.path(), &registry, pin);
    assert_eq!(installer.state()["installedVersion"], Value::Null);

    let state = install(&installer).await;
    assert_eq!(state["phase"], "succeeded", "{state}");
    assert_eq!(state["installedVersion"], VERSION);
    assert_eq!(state["canRemove"], true);
    let folder = root.join(VERSION);
    assert_eq!(sdk::version_in(&folder).as_deref(), Some(VERSION));
    assert!(folder.join("lib/core.mjs").is_file());
    assert_eq!(entries(&root), [VERSION]);

    installer.remove(Vec::new()).await.unwrap();
    assert!(!root.exists());
    assert_eq!(installer.state()["installedVersion"], Value::Null);
}

#[tokio::test]
async fn refuses_a_download_that_fails_its_checksum() {
    let base = tempfile::tempdir().unwrap();
    let registry = LocalRegistry::start();
    let mut pin = registry.publish(sdk_tarball());
    pin.sha512[0] ^= 1;
    let installer = installer(base.path(), &registry, pin);

    let state = install(&installer).await;
    assert_eq!(state["phase"], "failed");
    assert!(
        state["message"].as_str().unwrap().contains("checksum"),
        "{state}"
    );
    assert_eq!(state["installedVersion"], Value::Null);
    assert!(
        entries(&sdk::root(base.path())).is_empty(),
        "nothing is left behind"
    );
}

#[tokio::test]
async fn refuses_an_archive_with_anything_but_files_under_package() {
    let manifest = manifest(VERSION);
    let link = {
        let mut builder = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_size(0);
        header.set_mode(0o777);
        builder
            .append_link(&mut header, "package/sdk.mjs", "/etc/passwd")
            .unwrap();
        builder.into_inner().unwrap().finish().unwrap()
    };
    let archives = [
        tarball(&[
            ("package/package.json", Some(manifest.as_bytes())),
            ("package/../escaped.mjs", Some(b"")),
        ]),
        tarball(&[("elsewhere/sdk.mjs", Some(b""))]),
        tarball(&[("/abs/sdk.mjs", Some(b""))]),
        tarball(&[
            ("package/sdk.mjs", Some(b"one")),
            ("package/sdk.mjs", Some(b"two")),
        ]),
        link,
    ];
    for archive in archives {
        let base = tempfile::tempdir().unwrap();
        let registry = LocalRegistry::start();
        let pin = registry.publish(archive);
        let installer = installer(base.path(), &registry, pin);
        let state = install(&installer).await;
        assert_eq!(state["phase"], "failed", "{state}");
        assert!(
            state["message"]
                .as_str()
                .unwrap()
                .contains("does not install"),
            "{state}"
        );
        assert!(entries(&sdk::root(base.path())).is_empty());
        assert!(!base.path().join("escaped.mjs").exists());
    }
}

#[tokio::test]
async fn refuses_a_package_of_another_version() {
    let base = tempfile::tempdir().unwrap();
    let registry = LocalRegistry::start();
    let manifest = manifest("9.9.9");
    let pin = registry.publish(tarball(&[
        ("package/package.json", Some(manifest.as_bytes())),
        ("package/sdk.mjs", Some(b"")),
    ]));
    let installer = installer(base.path(), &registry, pin);
    let state = install(&installer).await;
    assert_eq!(state["phase"], "failed");
    assert!(
        state["message"].as_str().unwrap().contains(VERSION),
        "{state}"
    );
    assert!(entries(&sdk::root(base.path())).is_empty());
}

#[tokio::test]
async fn says_what_the_registry_answered() {
    let base = tempfile::tempdir().unwrap();
    let registry = LocalRegistry::start();
    let pin = Pin {
        version: VERSION.into(),
        sha512: vec![0; 64],
    };
    let installer = installer(base.path(), &registry, pin);
    let state = install(&installer).await;
    assert_eq!(state["phase"], "failed");
    assert!(
        state["message"].as_str().unwrap().contains("HTTP 404"),
        "{state}"
    );
}

#[tokio::test]
async fn a_second_start_joins_the_running_install() {
    let base = tempfile::tempdir().unwrap();
    let registry = LocalRegistry::start();
    let pin = registry.publish(sdk_tarball());
    let installer = installer(base.path(), &registry, pin);
    registry.hold(true);
    let first = installer.start().await.unwrap();
    let second = installer.start().await.unwrap();
    assert_eq!(first["operationId"], second["operationId"]);
    registry.hold(false);
    let state = ended(&installer, &first["operationId"]).await;
    assert_eq!(state["phase"], "succeeded", "{state}");
}

#[test]
fn only_a_local_registry_replaces_npm_and_only_in_a_debug_build() {
    let named =
        |url: &str| HashMap::from([("TERN_CLAUDE_SDK_REGISTRY".to_owned(), url.to_owned())]);
    assert_eq!(registry(&HashMap::new()), Registry::npm());
    assert_eq!(registry(&named("https://example.com")), Registry::npm());
    let local = registry(&named("http://127.0.0.1:4873"));
    if cfg!(debug_assertions) {
        assert_eq!(local.url, "http://127.0.0.1:4873");
        assert!(!local.https_only);
    } else {
        assert_eq!(local, Registry::npm());
    }
}
