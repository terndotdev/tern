//! The servers tern paired with, kept between launches.
//!
//! Their origins live in `server.json` in tern's folder
//! (`tern_core::dirs::config`), in the order they were added, with the one the
//! window showed last. Each session token is keyed by the server's origin in
//! the platform store.
//!
//! Older versions kept one server, as `{"origin": …}`, and before that its
//! token in the file too. Loading turns that into a list of one and moves the
//! token into the platform store, so nobody has to pair again.

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

use crate::servers::{ServerKey, Servers};
use serde_json::{Value, json};
use tern_core::{Endpoint, dirs};

#[cfg(windows)]
mod credential_manager;
#[cfg(target_os = "linux")]
mod secret_service;

/// Why the store would not read, keep or delete a token, as it explains it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreError(pub String);

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<StoreError> for std::io::Error {
    fn from(error: StoreError) -> Self {
        std::io::Error::other(error.0)
    }
}

/// Where session tokens are kept, by the origin of their server.
pub trait TokenStore {
    /// The token kept for `origin`, or `None` when there is none.
    fn get(&self, origin: &str) -> Result<Option<String>, StoreError>;
    /// Keeps `token` for `origin`, in place of any other.
    fn set(&self, origin: &str, token: &str) -> Result<(), StoreError>;
    /// Forgets the token for `origin`. Nothing kept is as good as forgotten.
    fn delete(&self, origin: &str) -> Result<(), StoreError>;
}

#[cfg(target_os = "macos")]
mod keychain {
    use security_framework::passwords;

    use super::{StoreError, TokenStore};

    /// `errSecItemNotFound`.
    const NOT_FOUND: i32 = -25300;

    /// The login Keychain.
    pub struct Keychain {
        service: String,
    }

    impl Keychain {
        /// The items of `kind`, a suffix of tern's service: none for session
        /// tokens.
        pub fn new(kind: &str) -> Self {
            // Debug builds can keep their items apart from the installed app's.
            #[cfg(debug_assertions)]
            if let Ok(service) = std::env::var("TERN_KEYCHAIN_SERVICE") {
                return Self {
                    service: format!("{service}{kind}"),
                };
            }
            Self {
                service: format!("tern{kind}"),
            }
        }
    }

    fn refused(error: security_framework::base::Error) -> StoreError {
        StoreError(error.to_string())
    }

    impl TokenStore for Keychain {
        fn get(&self, origin: &str) -> Result<Option<String>, StoreError> {
            match passwords::get_generic_password(&self.service, origin) {
                Ok(bytes) => String::from_utf8(bytes)
                    .map(Some)
                    .map_err(|error| StoreError(error.to_string())),
                Err(error) if error.code() == NOT_FOUND => Ok(None),
                Err(error) => Err(refused(error)),
            }
        }

        fn set(&self, origin: &str, token: &str) -> Result<(), StoreError> {
            passwords::set_generic_password(&self.service, origin, token.as_bytes())
                .map_err(refused)
        }

        fn delete(&self, origin: &str) -> Result<(), StoreError> {
            match passwords::delete_generic_password(&self.service, origin) {
                Err(error) if error.code() != NOT_FOUND => Err(refused(error)),
                _ => Ok(()),
            }
        }
    }
}

/// A private JSON token file, keyed by origin.
mod token_file {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    use serde_json::{Map, Value};

    use tern_core::dirs;

    use super::{StoreError, TokenStore, write_private};

    /// The file, by its name in tern's folder.
    pub struct TokenFile(pub &'static str);

    fn refused(error: impl ToString) -> StoreError {
        StoreError(error.to_string())
    }

    /// Every change to a token file, of any name, waits for the one before
    /// it. A change reads the whole file and writes it back, so two at once,
    /// for two accounts say, would each drop the other's token, and a
    /// refreshed token cannot be had again.
    static CHANGES: Mutex<()> = Mutex::new(());

    fn path(name: &str) -> Option<PathBuf> {
        Some(dirs::data()?.join(name))
    }

    fn read_at(path: &Path) -> Result<Map<String, Value>, StoreError> {
        match fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|_| StoreError("The credential file contains invalid JSON".into())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
            Err(error) => Err(refused(error)),
        }
    }

    /// Changes the tokens in `path` with `change`, which says whether it
    /// changed anything, one change at a time.
    pub(super) fn update_at(
        path: &Path,
        change: impl FnOnce(&mut Map<String, Value>) -> bool,
    ) -> Result<(), StoreError> {
        let _change = CHANGES.lock().unwrap_or_else(|err| err.into_inner());
        let mut tokens = read_at(path)?;
        if change(&mut tokens) {
            let text = serde_json::to_string(&tokens).map_err(refused)?;
            write_private(path, &text).map_err(refused)?;
        }
        Ok(())
    }

    impl TokenStore for TokenFile {
        fn get(&self, origin: &str) -> Result<Option<String>, StoreError> {
            let Some(path) = path(self.0) else {
                return Ok(None);
            };
            Ok(read_at(&path)?
                .get(origin)
                .and_then(Value::as_str)
                .map(str::to_owned))
        }

        fn set(&self, origin: &str, token: &str) -> Result<(), StoreError> {
            let path = path(self.0).ok_or_else(|| StoreError(dirs::UNKNOWN.to_owned()))?;
            update_at(&path, |tokens| {
                tokens.insert(origin.to_owned(), Value::from(token));
                true
            })
        }

        fn delete(&self, origin: &str) -> Result<(), StoreError> {
            let Some(path) = path(self.0) else {
                return Ok(());
            };
            update_at(&path, |tokens| tokens.remove(origin).is_some())
        }
    }
}

const TOKEN_FILE: &str = "tokens.json";

/// The old token file is a migration source for Secret Service and
/// Credential Manager.
/// `TERN_KEYCHAIN=off` deliberately uses the file alone.
struct SavedTokens {
    store: Box<dyn TokenStore>,
    legacy: Option<token_file::TokenFile>,
}

impl SavedTokens {
    fn legacy(&self) -> Option<&dyn TokenStore> {
        self.legacy.as_ref().map(|file| file as &dyn TokenStore)
    }
}

fn store() -> SavedTokens {
    #[cfg(windows)]
    if std::env::var("TERN_KEYCHAIN").as_deref() != Ok("off") {
        return SavedTokens {
            store: Box::new(credential_manager::CredentialManager),
            legacy: Some(token_file::TokenFile(TOKEN_FILE)),
        };
    }
    #[cfg(target_os = "linux")]
    if std::env::var("TERN_KEYCHAIN").as_deref() != Ok("off") {
        return SavedTokens {
            store: Box::new(secret_service::SecretService::default()),
            legacy: Some(token_file::TokenFile(TOKEN_FILE)),
        };
    }
    SavedTokens {
        store: secrets("", TOKEN_FILE),
        legacy: None,
    }
}

/// Reads one saved token, migrating an inline token or an older plaintext
/// file entry. Once written, the platform store wins so a retry after a
/// failed cleanup cannot overwrite a newer secure token.
fn read_token(
    store: &dyn TokenStore,
    legacy: Option<&dyn TokenStore>,
    origin: &str,
    inline: Option<&str>,
) -> Result<Option<String>, StoreError> {
    let Some(legacy) = legacy else {
        return store.get(origin);
    };
    let token = match store.get(origin)? {
        Some(token) => token,
        None => {
            let old = match inline {
                Some(token) => Some(token.to_owned()),
                None => legacy.get(origin)?,
            };
            let Some(token) = old else {
                return Ok(None);
            };
            write_secure(store, origin, &token)?;
            token
        }
    };
    legacy.delete(origin)?;
    Ok(Some(token))
}

fn write_secure(store: &dyn TokenStore, origin: &str, token: &str) -> Result<(), StoreError> {
    store.set(origin, token)?;
    if store.get(origin)?.as_deref() != Some(token) {
        return Err(StoreError(
            "The desktop keyring did not keep the token".into(),
        ));
    }
    Ok(())
}

/// Where secrets of one kind are kept: the login Keychain under tern's
/// service with `kind` after it, or with `TERN_KEYCHAIN=off` the file named
/// `file` in tern's folder.
#[cfg(target_os = "macos")]
pub fn secrets(kind: &str, file: &'static str) -> Box<dyn TokenStore> {
    if std::env::var("TERN_KEYCHAIN").is_ok_and(|value| value == "off") {
        return Box::new(token_file::TokenFile(file));
    }
    Box::new(keychain::Keychain::new(kind))
}

#[cfg(not(target_os = "macos"))]
pub fn secrets(_kind: &str, file: &'static str) -> Box<dyn TokenStore> {
    Box::new(token_file::TokenFile(file))
}

fn path() -> Option<PathBuf> {
    Some(dirs::config()?.join("server.json"))
}

/// Writes `text` to `path`, readable only by the user. It goes to a file
/// beside it first, which then takes the place of `path` at once, so a crash
/// or a full disk leaves the file as it was, never half written.
pub fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    fs::create_dir_all(dir)?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy())
        .unwrap_or_default();
    let temporary = dir.join(format!(
        ".{name}.tern-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file =
            private(fs::OpenOptions::new().write(true).create_new(true)).open(&temporary)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

/// A new file only the user can read: mode 0600.
#[cfg(unix)]
fn private(options: &mut fs::OpenOptions) -> &mut fs::OpenOptions {
    use std::os::unix::fs::OpenOptionsExt as _;
    options.mode(0o600)
}

/// Windows has no file modes: a new file takes its folder's access list,
/// which in the user's profile lets in only the user, SYSTEM and
/// administrators.
#[cfg(windows)]
fn private(options: &mut fs::OpenOptions) -> &mut fs::OpenOptions {
    options
}

/// What `server.json` holds: each server by its origin, with a token only
/// where older versions left one in the file and the store has not taken it
/// yet.
type SavedFile = Servers<Option<String>>;

/// Reads `server.json`, and whether it is in the format of a version that
/// kept one server.
fn parse(text: &str) -> Option<(SavedFile, bool)> {
    let value: Value = serde_json::from_str(text).ok()?;
    let token = |entry: &Value| {
        entry
            .get("token")
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let mut file = SavedFile::default();
    if let Some(origin) = value.get("origin").and_then(Value::as_str) {
        file.insert(ServerKey(origin.to_owned()), token(&value));
        return Some((file, true));
    }
    for entry in value.get("servers")?.as_array()? {
        if let Some(origin) = entry.get("origin").and_then(Value::as_str) {
            file.insert(ServerKey(origin.to_owned()), token(entry));
        }
    }
    if let Some(active) = value.get("active").and_then(Value::as_str) {
        file.activate(&ServerKey(active.to_owned()));
    }
    Some((file, false))
}

fn format(file: &SavedFile) -> String {
    let servers: Vec<Value> = file
        .iter()
        .map(|(key, token)| match token {
            Some(token) => json!({ "origin": key.origin(), "token": token }),
            None => json!({ "origin": key.origin() }),
        })
        .collect();
    json!({
        "servers": servers,
        "active": file.active_key().map(ServerKey::origin),
    })
    .to_string()
}

fn read_file() -> std::io::Result<Option<(SavedFile, bool)>> {
    let Some(path) = path() else {
        return Ok(None);
    };
    match fs::read_to_string(path) {
        Ok(text) => parse(&text).map(Some).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "The saved server file is invalid",
            )
        }),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn write_file(file: &SavedFile) -> std::io::Result<()> {
    let path = path().ok_or_else(|| std::io::Error::other(dirs::UNKNOWN))?;
    write_private(&path, &format(file))
}

/// The saved servers tern can connect to.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Saved {
    /// In the order they were added.
    pub endpoints: Vec<Endpoint>,
    /// The origin of the server the window showed last.
    pub active: Option<String>,
    /// Why the store would not give a token.
    pub error: Option<StoreError>,
}

/// What loading found, and what `server.json` should hold now, if that
/// changed.
#[derive(Debug, PartialEq, Eq)]
struct Loaded {
    saved: Saved,
    rewrite: Option<SavedFile>,
}

/// Reads the saved servers from what the file holds and what `store` keeps,
/// moving tokens the file still holds into `store`. `old_format` marks a file
/// from a version that kept one server, which is written again as a list.
fn load_from(
    file: SavedFile,
    old_format: bool,
    store: &dyn TokenStore,
    legacy: Option<&dyn TokenStore>,
) -> Loaded {
    let mut saved = Saved {
        active: file.active_key().map(|key| key.origin().to_owned()),
        ..Saved::default()
    };
    let mut moved = false;
    let kept = file.map(|key, token| {
        let origin = key.origin().to_owned();
        match token {
            // The file only holds a token tern wrote before it used the
            // store, so it is at least as new as the stored one. If the store
            // refuses it, the file keeps it and the next launch tries again.
            Some(token) if legacy.is_none() => {
                let taken = store.set(&origin, token).is_ok();
                moved |= taken;
                saved.endpoints.push(Endpoint {
                    origin,
                    bearer_token: token.clone(),
                });
                (!taken).then(|| token.clone())
            }
            inline => {
                match read_token(store, legacy, &origin, inline.as_deref()) {
                    Ok(Some(bearer_token)) => {
                        moved |= inline.is_some();
                        saved.endpoints.push(Endpoint {
                            origin,
                            bearer_token,
                        });
                        None
                    }
                    // Without a token the server has to be paired again. It
                    // stays in the file, which pairing it again reuses.
                    Ok(None) => inline.clone(),
                    Err(error) => {
                        saved.error = Some(error);
                        inline.clone()
                    }
                }
            }
        }
    });
    let rewrite = moved || old_format && (legacy.is_none() || saved.error.is_none());
    Loaded {
        saved,
        rewrite: rewrite.then_some(kept),
    }
}

/// The saved servers. A server whose token is missing is left out, so it has
/// to be paired again.
pub fn load() -> Saved {
    let _tokens = token_changes();
    let (file, old_format) = match read_file() {
        Ok(Some(file)) => file,
        Ok(None) => return Saved::default(),
        Err(error) => {
            return Saved {
                error: Some(StoreError(error.to_string())),
                ..Saved::default()
            };
        }
    };
    let tokens = store();
    let loaded = load_from(file, old_format, &*tokens.store, tokens.legacy());
    if let Some(file) = &loaded.rewrite {
        let _file = file_changes();
        // If this fails the file keeps its old form, and the next launch
        // moves it again.
        let _ = write_file(file);
    }
    loaded.saved
}

/// The file with `origin` added, or kept in its place if it is there, and
/// made the active server.
fn with_server(mut file: SavedFile, origin: &str) -> SavedFile {
    let key = ServerKey(origin.to_owned());
    // Its token is in the store now.
    file.insert(key.clone(), None);
    file.activate(&key);
    file
}

/// Saves a server just paired with, as the active one.
pub fn add(endpoint: &Endpoint) -> std::io::Result<()> {
    save(endpoint, with_server)
}

/// The file with `origin` added, or kept in its place if it is there,
/// leaving the active server as it was, or making it active if there was
/// none.
fn beside(mut file: SavedFile, origin: &str) -> SavedFile {
    file.insert(ServerKey(origin.to_owned()), None);
    file
}

/// Saves a server tern paired with on its own, beside the one the window
/// shows.
pub fn add_beside(endpoint: &Endpoint) -> std::io::Result<()> {
    save(endpoint, beside)
}

// Token operations can wait on the desktop keyring. Serialize them together
// (including compare-and-delete), while active-server changes only take the
// short lock that protects the metadata file.
static TOKEN_CHANGES: Mutex<()> = Mutex::new(());
static FILE_CHANGES: Mutex<()> = Mutex::new(());

fn token_changes() -> std::sync::MutexGuard<'static, ()> {
    TOKEN_CHANGES
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

fn file_changes() -> std::sync::MutexGuard<'static, ()> {
    FILE_CHANGES
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

fn save(endpoint: &Endpoint, insert: fn(SavedFile, &str) -> SavedFile) -> std::io::Result<()> {
    let _tokens = token_changes();
    // Verify the metadata can be read before changing the keyring.
    read_file()?;
    let tokens = store();
    if let Some(legacy) = tokens.legacy() {
        write_secure(&*tokens.store, &endpoint.origin, &endpoint.bearer_token)?;
        legacy.delete(&endpoint.origin)?;
    } else {
        tokens.store.set(&endpoint.origin, &endpoint.bearer_token)?;
    }
    let _file = file_changes();
    let file = read_file()?.map(|(file, _)| file).unwrap_or_default();
    write_file(&insert(file, &endpoint.origin))
}

/// Remembers which server the window shows.
pub fn set_active(origin: &str) {
    let _file = file_changes();
    let key = ServerKey(origin.to_owned());
    if let Ok(Some((mut file, _))) = read_file()
        && !file.is_active(&key)
        && file.activate(&key)
    {
        let _ = write_file(&file);
    }
}

/// Forgets the server at `origin` and its token.
pub fn remove(origin: &str) -> std::io::Result<()> {
    remove_matching(origin, None)
}

/// Forgets the server at `origin` if it is saved with `token`, so a refused
/// token from `TERN_TOKEN` leaves a saved one alone.
pub fn remove_if_token(origin: &str, token: &str) -> std::io::Result<()> {
    remove_matching(origin, Some(token))
}

fn remove_matching(origin: &str, expected: Option<&str>) -> std::io::Result<()> {
    let _tokens = token_changes();
    let key = ServerKey(origin.to_owned());
    let Some((file, _)) = read_file()? else {
        return Ok(());
    };
    let Some(inline) = file.get(&key) else {
        return Ok(());
    };
    let tokens = store();
    let legacy = tokens.legacy();
    // Migrate an older file entry first so a refused delete cannot discard
    // its only copy. Clearing it also prevents the next load reimporting it.
    let current = match (legacy, inline) {
        (None, Some(inline)) => Some(inline.clone()),
        _ => read_token(&*tokens.store, legacy, origin, inline.as_deref())?,
    };
    if expected.is_some() && current.as_deref() != expected {
        return Ok(());
    }
    tokens.store.delete(origin)?;
    if let Err(error) = forget_origin(&key) {
        if let Some(token) = current {
            // The saved origin still refers to this token if the metadata
            // write failed. Restore it while token operations are serialized.
            store().store.set(origin, &token)?;
        }
        return Err(error);
    }
    Ok(())
}

fn forget_origin(key: &ServerKey) -> std::io::Result<()> {
    let _file = file_changes();
    if let Some((mut file, _)) = read_file()? {
        file.remove(key);
        write_file(&file)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use super::*;

    /// A profile folder can have any name, and Windows refuses a path past
    /// 260 characters to a program that does not ask for it.
    #[test]
    fn a_file_is_kept_in_a_long_folder_with_spaces_and_any_script() {
        let scratch = std::env::temp_dir().join(format!("tern long {}", std::process::id()));
        let _ = fs::remove_dir_all(&scratch);
        let mut folder = scratch.clone();
        while folder.as_os_str().len() < 400 {
            folder.push("김 조의 폴더 with spaces");
        }
        let path = folder.join("server.json");
        write_private(&path, "one").unwrap();
        write_private(&path, "two").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "two");
        // The file is all that is left: none of the ones it was written to.
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        if cfg!(windows) {
            write_private(&folder.join("SERVER.JSON"), "three").unwrap();
            assert_eq!(fs::read_to_string(&path).unwrap(), "three");
            assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        }
        let _ = fs::remove_dir_all(&scratch);
    }

    #[test]
    fn token_file_changes_at_once_keep_every_token() {
        let folder = std::env::temp_dir().join(format!("tern-token-file-{}", std::process::id()));
        let path = folder.join("claude-credentials.json");
        let _ = fs::remove_dir_all(&folder);
        let writers: Vec<_> = (0..16)
            .map(|index| {
                let path = path.clone();
                std::thread::spawn(move || {
                    token_file::update_at(&path, |tokens| {
                        tokens.insert(format!("account-{index}"), Value::from("token"));
                        true
                    })
                    .unwrap();
                })
            })
            .collect();
        for writer in writers {
            writer.join().unwrap();
        }
        let kept: serde_json::Map<String, Value> =
            serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(kept.len(), 16);
        let _ = fs::remove_dir_all(&folder);
    }

    #[derive(Default)]
    struct MemoryStore {
        tokens: RefCell<HashMap<String, String>>,
        refuses: bool,
        loses_write: bool,
    }

    impl MemoryStore {
        fn holding(entries: &[(&str, &str)]) -> Self {
            let store = Self::default();
            for (origin, token) in entries {
                store
                    .tokens
                    .borrow_mut()
                    .insert((*origin).to_owned(), (*token).to_owned());
            }
            store
        }

        fn locked(mut self) -> Self {
            self.refuses = true;
            self
        }

        fn token(&self, origin: &str) -> Option<String> {
            self.tokens.borrow().get(origin).cloned()
        }
    }

    impl TokenStore for MemoryStore {
        fn get(&self, origin: &str) -> Result<Option<String>, StoreError> {
            if self.refuses {
                return Err(StoreError("locked".to_owned()));
            }
            Ok(self.token(origin))
        }

        fn set(&self, origin: &str, token: &str) -> Result<(), StoreError> {
            if self.refuses {
                return Err(StoreError("locked".to_owned()));
            }
            if !self.loses_write {
                self.tokens
                    .borrow_mut()
                    .insert(origin.to_owned(), token.to_owned());
            }
            Ok(())
        }

        fn delete(&self, origin: &str) -> Result<(), StoreError> {
            if self.refuses {
                return Err(StoreError("locked".to_owned()));
            }
            self.tokens.borrow_mut().remove(origin);
            Ok(())
        }
    }

    const A: &str = "ws://127.0.0.1:3773";
    const B: &str = "ws://127.0.0.1:4317";

    fn endpoint(origin: &str, token: &str) -> Endpoint {
        Endpoint {
            origin: origin.to_owned(),
            bearer_token: token.to_owned(),
        }
    }

    fn load(text: &str, store: &MemoryStore) -> Loaded {
        let (file, old_format) = parse(text).expect("a file tern can read");
        load_from(file, old_format, store, None)
    }

    fn origins(file: &SavedFile) -> Vec<(&str, Option<&str>)> {
        file.iter()
            .map(|(key, token)| (key.origin(), token.as_deref()))
            .collect()
    }

    #[test]
    fn one_saved_server_becomes_a_list_of_one_without_pairing_again() {
        let store = MemoryStore::holding(&[(A, "stored")]);
        let loaded = load(&format!(r#"{{"origin":"{A}"}}"#), &store);
        assert_eq!(loaded.saved.endpoints, [endpoint(A, "stored")]);
        assert_eq!(loaded.saved.active.as_deref(), Some(A));
        let rewrite = loaded.rewrite.expect("written again as a list");
        assert_eq!(origins(&rewrite), [(A, None)]);
        assert_eq!(rewrite.active_key().map(ServerKey::origin), Some(A));
        // The new form reads back as the same list.
        let again = load(&format(&rewrite), &store);
        assert_eq!(again.saved.endpoints, [endpoint(A, "stored")]);
        assert_eq!(again.rewrite, None);
    }

    #[test]
    fn a_token_in_an_old_file_moves_into_the_store() {
        let store = MemoryStore::default();
        let loaded = load(&format!(r#"{{"origin":"{A}","token":"old"}}"#), &store);
        assert_eq!(loaded.saved.endpoints, [endpoint(A, "old")]);
        assert_eq!(store.token(A).as_deref(), Some("old"));
        assert_eq!(origins(&loaded.rewrite.unwrap()), [(A, None)]);
    }

    #[test]
    fn a_token_in_the_file_replaces_the_stored_one() {
        let store = MemoryStore::holding(&[(A, "stored")]);
        let loaded = load(&format!(r#"{{"origin":"{A}","token":"file"}}"#), &store);
        assert_eq!(loaded.saved.endpoints, [endpoint(A, "file")]);
        assert_eq!(store.token(A).as_deref(), Some("file"));
    }

    #[test]
    fn a_locked_store_leaves_the_token_in_the_file_and_stays_connected() {
        let store = MemoryStore::default().locked();
        let loaded = load(&format!(r#"{{"origin":"{A}","token":"old"}}"#), &store);
        assert_eq!(loaded.saved.endpoints, [endpoint(A, "old")]);
        assert_eq!(loaded.saved.error, None);
        // Still a list now, with the token kept for the next launch to move.
        assert_eq!(origins(&loaded.rewrite.unwrap()), [(A, Some("old"))]);
    }

    #[test]
    fn each_server_reads_its_own_token() {
        let store = MemoryStore::holding(&[(A, "token a"), (B, "token b")]);
        let text =
            format!(r#"{{"servers":[{{"origin":"{A}"}},{{"origin":"{B}"}}],"active":"{B}"}}"#);
        let loaded = load(&text, &store);
        assert_eq!(
            loaded.saved.endpoints,
            [endpoint(A, "token a"), endpoint(B, "token b")]
        );
        assert_eq!(loaded.saved.active.as_deref(), Some(B));
        assert_eq!(loaded.rewrite, None);
    }

    #[test]
    fn a_server_missing_its_token_is_left_out_but_kept_in_the_file() {
        let store = MemoryStore::holding(&[(B, "token b")]);
        let text = format!(r#"{{"servers":[{{"origin":"{A}"}},{{"origin":"{B}"}}]}}"#);
        let loaded = load(&text, &store);
        assert_eq!(loaded.saved.endpoints, [endpoint(B, "token b")]);
        assert_eq!(loaded.saved.error, None);
        assert_eq!(loaded.rewrite, None);
    }

    #[test]
    fn a_locked_store_reports_why() {
        let store = MemoryStore::holding(&[(A, "stored")]).locked();
        let loaded = load(&format!(r#"{{"servers":[{{"origin":"{A}"}}]}}"#), &store);
        assert!(loaded.saved.endpoints.is_empty());
        assert_eq!(loaded.saved.error, Some(StoreError("locked".to_owned())));
    }

    #[test]
    fn token_migration_keeps_each_origin_and_uses_the_secure_copy_on_retry() {
        let store = MemoryStore::default();
        let legacy = MemoryStore::holding(&[(A, "fake-old-a"), (B, "fake-old-b")]);
        assert_eq!(
            read_token(&store, Some(&legacy), A, None)
                .unwrap()
                .as_deref(),
            Some("fake-old-a")
        );
        assert_eq!(store.token(A).as_deref(), Some("fake-old-a"));
        assert_eq!(legacy.token(A), None);
        assert_eq!(legacy.token(B).as_deref(), Some("fake-old-b"));

        store.set(A, "fake-new-a").unwrap();
        legacy.set(A, "fake-stale-a").unwrap();
        assert_eq!(
            read_token(&store, Some(&legacy), A, Some("fake-inline-a"))
                .unwrap()
                .as_deref(),
            Some("fake-new-a")
        );
        assert_eq!(legacy.token(A), None);
    }

    #[test]
    fn token_migration_keeps_plaintext_sources_when_the_store_is_locked() {
        let store = MemoryStore::holding(&[(B, "fake-secure-b")]).locked();
        let legacy = MemoryStore::holding(&[(A, "fake-old-a")]);
        let (file, old) = parse(&format!(r#"{{"origin":"{B}","token":"fake-inline-b"}}"#)).unwrap();
        let loaded = load_from(file, old, &store, Some(&legacy));
        assert!(loaded.saved.endpoints.is_empty());
        assert_eq!(loaded.saved.error, Some(StoreError("locked".into())));
        assert_eq!(loaded.rewrite, None);
        assert!(read_token(&store, Some(&legacy), A, None).is_err());
        assert_eq!(legacy.token(A).as_deref(), Some("fake-old-a"));
        assert_eq!(store.token(B).as_deref(), Some("fake-secure-b"));
    }

    #[test]
    fn token_migration_keeps_the_old_copy_until_the_write_reads_back() {
        let store = MemoryStore {
            loses_write: true,
            ..MemoryStore::default()
        };
        let legacy = MemoryStore::holding(&[(A, "fake-old-a")]);
        assert!(read_token(&store, Some(&legacy), A, None).is_err());
        assert_eq!(legacy.token(A).as_deref(), Some("fake-old-a"));
    }

    #[test]
    fn an_added_server_goes_last_and_becomes_active() {
        let (file, _) = parse(&format!(r#"{{"origin":"{A}"}}"#)).unwrap();
        let file = with_server(file, B);
        assert_eq!(origins(&file), [(A, None), (B, None)]);
        assert_eq!(file.active_key().map(ServerKey::origin), Some(B));
    }

    #[test]
    fn a_server_found_on_its_own_goes_last_and_leaves_the_active_one() {
        let (file, _) = parse(&format!(r#"{{"origin":"{A}"}}"#)).unwrap();
        let file = beside(file, B);
        assert_eq!(origins(&file), [(A, None), (B, None)]);
        assert_eq!(file.active_key().map(ServerKey::origin), Some(A));
        // With none saved, it is the one the window shows.
        let file = beside(SavedFile::default(), B);
        assert_eq!(file.active_key().map(ServerKey::origin), Some(B));
    }

    #[test]
    fn a_server_paired_again_keeps_its_place_and_drops_an_old_token() {
        let text = format!(
            r#"{{"servers":[{{"origin":"{A}","token":"old"}},{{"origin":"{B}"}}],"active":"{B}"}}"#
        );
        let (file, _) = parse(&text).unwrap();
        let file = with_server(file, A);
        assert_eq!(origins(&file), [(A, None), (B, None)]);
        assert_eq!(file.active_key().map(ServerKey::origin), Some(A));
    }
}
