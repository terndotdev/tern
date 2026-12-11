//! The servers tern paired with, kept between launches.
//!
//! Their origins live in `~/Library/Application Support/tern/server.json`, in
//! the order they were added, with the one the window showed last. Each
//! session token lives in the login Keychain, as a generic password for
//! service `tern` whose account is the server's origin.
//!
//! Older versions kept one server, as `{"origin": …}`, and before that its
//! token in the file too. Loading turns that into a list of one and moves the
//! token into the Keychain, so nobody has to pair again.

use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

use crate::servers::{ServerKey, Servers};
use serde_json::{Value, json};
use tern_core::Endpoint;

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

/// The tokens in a file of their own beside `server.json`, by origin,
/// readable only by the user: off macOS, where tern only builds for CI, and on
/// macOS when `TERN_KEYCHAIN=off` keeps a test run out of the Keychain.
mod token_file {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    use serde_json::{Map, Value};

    use super::{StoreError, TokenStore, dir, write_private};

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
        Some(dir()?.join(name))
    }

    fn read_at(path: &Path) -> Result<Map<String, Value>, StoreError> {
        match fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).map_err(refused),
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
            let path = path(self.0).ok_or_else(|| StoreError("HOME is not set".to_owned()))?;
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

/// Where tokens are kept: the login Keychain, or with `TERN_KEYCHAIN=off` the
/// token file, so a test run with a scratch `HOME` neither reads the user's
/// tokens nor makes macOS ask for the Keychain.
fn store() -> Box<dyn TokenStore> {
    secrets("", "tokens.json")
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

/// tern's folder in Application Support.
pub fn dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support/tern"))
}

fn path() -> Option<PathBuf> {
    Some(dir()?.join("server.json"))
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
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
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

fn read_file() -> Option<(SavedFile, bool)> {
    parse(&fs::read_to_string(path()?).ok()?)
}

fn write_file(file: &SavedFile) -> std::io::Result<()> {
    let path = path().ok_or_else(|| std::io::Error::other("HOME is not set"))?;
    write_private(&path, &format(file))
}

/// The saved servers tern can connect to.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Saved {
    /// In the order they were added.
    pub endpoints: Vec<Endpoint>,
    /// The origin of the server the window showed last.
    pub active: Option<String>,
    /// Why the store would not give a token. Those servers have to be paired
    /// again.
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
fn load_from(file: SavedFile, old_format: bool, store: &dyn TokenStore) -> Loaded {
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
            Some(token) => {
                let taken = store.set(&origin, token).is_ok();
                moved |= taken;
                saved.endpoints.push(Endpoint {
                    origin,
                    bearer_token: token.clone(),
                });
                (!taken).then(|| token.clone())
            }
            None => {
                match store.get(&origin) {
                    Ok(Some(bearer_token)) => saved.endpoints.push(Endpoint {
                        origin,
                        bearer_token,
                    }),
                    // Without a token the server has to be paired again. It
                    // stays in the file, which pairing it again reuses.
                    Ok(None) => {}
                    Err(error) => saved.error = Some(error),
                }
                None
            }
        }
    });
    Loaded {
        saved,
        rewrite: (old_format || moved).then_some(kept),
    }
}

/// The saved servers. A server whose token is missing is left out, so it has
/// to be paired again.
pub fn load() -> Saved {
    let Some((file, old_format)) = read_file() else {
        return Saved::default();
    };
    let loaded = load_from(file, old_format, &*store());
    if let Some(file) = &loaded.rewrite {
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
    store().set(&endpoint.origin, &endpoint.bearer_token)?;
    let file = read_file().map(|(file, _)| file).unwrap_or_default();
    write_file(&with_server(file, &endpoint.origin))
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
    store().set(&endpoint.origin, &endpoint.bearer_token)?;
    let file = read_file().map(|(file, _)| file).unwrap_or_default();
    write_file(&beside(file, &endpoint.origin))
}

/// Remembers which server the window shows.
pub fn set_active(origin: &str) {
    if let Some((mut file, _)) = read_file()
        && file.activate(&ServerKey(origin.to_owned()))
    {
        let _ = write_file(&file);
    }
}

/// Forgets the server at `origin` and its token.
pub fn remove(origin: &str) {
    // A token the store would not delete is useless without the file.
    let _ = store().delete(origin);
    if let Some((mut file, _)) = read_file()
        && file.remove(&ServerKey(origin.to_owned())).is_some()
    {
        let _ = write_file(&file);
    }
}

/// Forgets the server at `origin` if it is saved with `token`, so a refused
/// token from `TERN_TOKEN` leaves a saved one alone.
pub fn remove_if_token(origin: &str, token: &str) {
    let saved = load();
    if saved
        .endpoints
        .iter()
        .any(|endpoint| endpoint.origin == origin && endpoint.bearer_token == token)
    {
        remove(origin);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use super::*;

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
            self.tokens
                .borrow_mut()
                .insert(origin.to_owned(), token.to_owned());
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
        load_from(file, old_format, store)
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
