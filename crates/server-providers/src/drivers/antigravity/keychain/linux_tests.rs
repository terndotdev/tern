//! A private bus with no service activation. The test never opens the desktop bus.
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::time::timeout;
use zbus::fdo;
use zbus::zvariant::{ObjectPath, OwnedValue};

use super::*;
use crate::drivers::antigravity::{KeychainReader, lock, probe::read_local_auth};

const ROOT: &str = "/org/freedesktop/secrets";
const LOGIN: &str = "/org/freedesktop/secrets/collection/login";
const ITEM: &str = "/org/freedesktop/secrets/collection/login/1";
const SESSION: &str = "/org/freedesktop/secrets/session/1";
const TOKEN: &str =
    r#"{"token":{"refresh_token":"fake-secret"},"id_token_email":"agy@example.invalid"}"#;

#[derive(Default, Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    #[default]
    Unified,
    Legacy,
    Both,
    DuplicateLegacy,
    SearchError,
    Alias,
    LockedCollection,
    LockedItem,
    Missing,
    Duplicate,
    Invalid,
    InvalidIv,
    Unsupported,
    Stall,
}

#[derive(Default)]
struct State {
    mode: Mode,
    key: Option<Key>,
    calls: Vec<&'static str>,
}

type Shared = Arc<Mutex<State>>;
struct FakeService(Shared);
struct Collection(Shared, Arc<tokio::sync::Notify>);
struct Item(Shared);

fn failure(_: impl std::fmt::Debug) -> fdo::Error {
    fdo::Error::Failed("fake service error".into())
}

#[zbus::interface(name = "org.freedesktop.Secret.Service")]
impl FakeService {
    #[zbus(property)]
    fn collections(&self) -> Vec<ObjectPath<'static>> {
        if lock(&self.0).mode == Mode::Alias {
            vec![]
        } else {
            vec![ObjectPath::from_static_str_unchecked(LOGIN)]
        }
    }

    fn read_alias(&self, name: &str) -> fdo::Result<OwnedObjectPath> {
        lock(&self.0).calls.push("alias");
        assert_eq!(name, "default");
        LOGIN.try_into().map_err(failure)
    }

    fn unlock(&self, _items: Vec<OwnedObjectPath>) -> fdo::Result<()> {
        lock(&self.0).calls.push("unlock");
        Err(failure(()))
    }

    fn open_session(
        &self,
        algorithm: &str,
        input: OwnedValue,
    ) -> fdo::Result<(OwnedValue, OwnedObjectPath)> {
        assert_eq!(algorithm, "dh-ietf1024-sha256-aes128-cbc-pkcs7");
        if lock(&self.0).mode == Mode::Unsupported {
            lock(&self.0).calls.push("unsupported");
            return Err(fdo::Error::NotSupported("fake service".into()));
        }
        let private = Key::generate_private_key().map_err(failure)?;
        let public = Key::generate_public_key(&private).map_err(failure)?;
        let client = Key::try_from(input).map_err(failure)?;
        let mut state = lock(&self.0);
        state.calls.push("session");
        state.key = Some(Key::generate_aes_key(&private, &client).map_err(failure)?);
        Ok((public.into(), SESSION.try_into().map_err(failure)?))
    }
}

#[zbus::interface(name = "org.freedesktop.Secret.Collection")]
impl Collection {
    #[zbus(property)]
    fn locked(&self) -> bool {
        lock(&self.0).mode == Mode::LockedCollection
    }

    async fn search_items(
        &self,
        attrs: HashMap<String, String>,
    ) -> fdo::Result<Vec<OwnedObjectPath>> {
        assert_eq!(attrs.len(), 2);
        assert_eq!(attrs["service"], "gemini");
        let search = match attrs["username"].as_str() {
            "antigravity-unified" => "unified",
            "antigravity" => "legacy",
            _ => return Err(failure(())),
        };
        let mode = {
            let mut state = lock(&self.0);
            state.calls.push(search);
            state.mode
        };
        let count = match (search, mode) {
            (_, Mode::Missing)
            | ("legacy", Mode::Unified)
            | ("unified", Mode::Legacy | Mode::DuplicateLegacy) => 0,
            ("legacy", Mode::DuplicateLegacy) | ("unified", Mode::Duplicate) => 2,
            ("unified", Mode::SearchError) => return Err(failure(())),
            ("unified", Mode::Stall) => {
                self.1.notified().await;
                0
            }
            _ => 1,
        };
        Ok(vec![ITEM.try_into().map_err(failure)?; count])
    }
}

#[derive(serde::Serialize, zbus::zvariant::Type)]
struct SecretReply(OwnedObjectPath, Vec<u8>, Vec<u8>, String);

#[zbus::interface(name = "org.freedesktop.Secret.Item")]
impl Item {
    #[zbus(property)]
    fn locked(&self) -> bool {
        lock(&self.0).mode == Mode::LockedItem
    }

    fn get_secret(&self, session: OwnedObjectPath) -> fdo::Result<SecretReply> {
        assert_eq!(session.as_str(), SESSION);
        let mut state = lock(&self.0);
        state.calls.push("read");
        let key = state.key.take().ok_or_else(|| failure(()))?;
        let text = match state.mode {
            Mode::Invalid => "not json",
            Mode::Legacy => TOKEN,
            _ => {
                r#"{"unified":true,"token":{"access_token":"fake-secret"},"id_token_email":"unified@example.invalid"}"#
            }
        };
        let mut iv = crypto::generate_iv().map_err(failure)?;
        let data = crypto::encrypt(text, &key, &iv).map_err(failure)?;
        if state.mode == Mode::InvalidIv {
            iv.clear();
        }
        Ok(SecretReply(
            session,
            iv,
            data,
            "text/plain; charset=utf-8".into(),
        ))
    }
}

#[tokio::test]
async fn only_an_unlocked_unique_agy_item_can_replace_the_file()
-> Result<(), Box<dyn std::error::Error>> {
    let home = tempfile::tempdir()?;
    let config = home.path().join("bus.conf");
    std::fs::write(
        &config,
        r#"<busconfig>
        <type>session</type><listen>unix:tmpdir=/tmp</listen><auth>EXTERNAL</auth>
        <policy context="default">
            <allow send_destination="*"/><allow receive_sender="*"/>
            <allow own="org.freedesktop.secrets"/>
        </policy>
    </busconfig>"#,
    )?;
    let mut daemon = tern_server_process::spawn(
        tokio::process::Command::new("dbus-daemon")
            .env_clear()
            .env("HOME", home.path())
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address=1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped()),
    )?;
    let mut line = String::new();
    let mut stdout = BufReader::new(daemon.stdout.take().unwrap());
    timeout(Duration::from_secs(5), stdout.read_line(&mut line)).await??;
    let address: Address = line.trim().parse()?;
    let private = address.clone();
    let reader: KeychainReader = Arc::new(move || Box::pin(read_from(private.clone())));
    let cli = home.path().join("antigravity-cli");
    std::fs::create_dir(&cli)?;
    let file = cli.join("antigravity-oauth-token");
    std::fs::write(&file, TOKEN.replace("agy@", "file@"))?;
    let environment = HashMap::new();
    let probe = || read_local_auth(&environment, home.path(), Some(&reader));
    assert_eq!(probe().await.email.as_deref(), Some("file@example.invalid"));

    std::fs::remove_file(&file)?;
    let state = Shared::default();
    let resume = Arc::new(tokio::sync::Notify::new());
    let server = Builder::address(address)?
        .serve_at(ROOT, FakeService(state.clone()))?
        .serve_at(LOGIN, Collection(state.clone(), resume.clone()))?
        .serve_at(ITEM, Item(state.clone()))?
        .name("org.freedesktop.secrets")?
        .build();
    let _server = timeout(Duration::from_secs(5), server).await??;
    // agy 1.6.4 with a Unified item only and no file storage.
    let auth = probe().await;
    assert!(auth.authenticated);
    assert_eq!(auth.email.as_deref(), Some("unified@example.invalid"));
    assert_eq!(lock(&state).calls, ["unified", "session", "read"]);
    lock(&state).calls.clear();
    std::fs::write(file, TOKEN.replace("agy@", "file@"))?;
    for (key, value) in [
        ("TERN_KEYCHAIN", "off"),
        ("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "true"),
    ] {
        let env = HashMap::from([(key.into(), value.into())]);
        let auth = read_local_auth(&env, home.path(), Some(&reader)).await;
        assert_eq!(auth.email.as_deref(), Some("file@example.invalid"));
        assert!(lock(&state).calls.is_empty());
    }
    for (mode, expected, calls) in [
        (
            Mode::Both,
            "unified@example.invalid",
            vec!["unified", "session", "read"],
        ),
        (
            Mode::Alias,
            "unified@example.invalid",
            vec!["alias", "unified", "session", "read"],
        ),
        (Mode::LockedCollection, "file@example.invalid", vec![]),
        (Mode::LockedItem, "file@example.invalid", vec!["unified"]),
        (
            Mode::Missing,
            "file@example.invalid",
            vec!["unified", "legacy"],
        ),
        (
            Mode::Legacy,
            "agy@example.invalid",
            vec!["unified", "legacy", "session", "read"],
        ),
        (
            Mode::DuplicateLegacy,
            "file@example.invalid",
            vec!["unified", "legacy"],
        ),
        (Mode::SearchError, "file@example.invalid", vec!["unified"]),
        (Mode::Duplicate, "file@example.invalid", vec!["unified"]),
        (
            Mode::Invalid,
            "file@example.invalid",
            vec!["unified", "session", "read"],
        ),
        (
            Mode::InvalidIv,
            "file@example.invalid",
            vec!["unified", "session", "read"],
        ),
        (
            Mode::Unsupported,
            "file@example.invalid",
            vec!["unified", "unsupported"],
        ),
        (Mode::Stall, "file@example.invalid", vec!["unified"]),
    ] {
        *lock(&state) = State {
            mode,
            ..State::default()
        };
        let auth = timeout(Duration::from_secs(8), probe()).await?;
        assert_eq!(lock(&state).calls, calls, "{mode:?}");
        assert_eq!(auth.email.as_deref(), Some(expected), "{mode:?}");
        assert!(!format!("{auth:?}").contains("fake-secret"));
    }
    resume.notify_one();
    timeout(Duration::from_secs(5), daemon.kill()).await??;
    // A headless host with no session bus.
    assert_eq!(probe().await.email.as_deref(), Some("file@example.invalid"));
    Ok(())
}
