//! The Claude accounts tern keeps, and the Claude Code CLI's sign-in on this
//! Mac, as files and Keychain items. What to do with them is decided in
//! `tern_providers::claude_accounts`; the design is in `docs/accounts.md`.
//!
//! The list lives in `claude-accounts.json` in tern's folder. Each account's
//! part of the CLI's credential lives in tern's Keychain items, service
//! `tern-claude-accounts`, or with `TERN_KEYCHAIN=off` in
//! `claude-credentials.json` beside the list. The CLI's own item is read and
//! written with `/usr/bin/security`, as the CLI does, so its item keeps
//! trusting only that tool and nobody is asked for the Keychain.
//!
//! Everything here blocks, so it runs off the UI thread.

use std::fs;
use std::io::Write as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, MutexGuard};

use jiff::Timestamp;
use serde_json::{Map, Value};
use tern_protocol::usage_limits::UsageLimits;
pub use tern_providers::claude_accounts::AccountError;
use tern_providers::claude_accounts::{
    self as logic, Account, Accounts, CredentialError, Identity,
};
use tern_providers::claude_sign_in;
use tern_providers::claude_usage::{self as usage, CheckFailure};

use tern_connections::saved::{self, TokenStore};

/// The Keychain's refusal, as an account error.
fn store_failed(error: saved::StoreError) -> AccountError {
    AccountError::Failed(error.0)
}

/// The longest line `security -i` reads, as the CLI keeps under it.
const SECURITY_LINE: usize = 4032;
/// What `security` exits with when the item is not there.
const NOT_FOUND: i32 = 44;
const SECURITY: &str = "/usr/bin/security";

/// Where the CLI on this Mac keeps its sign-in, as tern's own environment
/// names it, which is the environment a server tern starts inherits.
#[derive(Debug, Clone)]
pub struct Cli {
    /// `.claude.json`.
    config: PathBuf,
    service: String,
    account: String,
    /// A keychain file to use in place of the login Keychain, for tests.
    keychain: Option<PathBuf>,
    #[cfg(test)]
    credential_file: Option<PathBuf>,
}

impl Cli {
    pub fn here() -> Option<Self> {
        let home = std::env::var_os("HOME")?;
        let config_dir = std::env::var_os("CLAUDE_CONFIG_DIR");
        let secure = std::env::var_os("CLAUDE_SECURESTORAGE_CONFIG_DIR");
        Some(Self {
            config: claude_sign_in::config_path(Path::new(&home), config_dir.as_deref()),
            service: logic::keychain_service(config_dir.as_deref(), secure.as_deref()),
            account: logic::keychain_account(std::env::var("USER").ok().as_deref()),
            keychain: scratch_keychain(),
            #[cfg(test)]
            credential_file: config_dir.as_deref().and_then(|dir| {
                (std::env::var("TERN_KEYCHAIN").as_deref() == Ok("off")
                    && std::env::var_os("TERN_TEST_CLAUDE_FILES").is_some())
                .then(|| Path::new(dir).join("fake-credential.json"))
            }),
        })
    }

    /// Refuses a test run, one with `TERN_KEYCHAIN=off`, that would reach the
    /// real sign-in: the CLI's plain service in the login Keychain.
    fn guard(&self) -> Result<(), AccountError> {
        let testing = std::env::var("TERN_KEYCHAIN").is_ok_and(|value| value == "off");
        let real = self.keychain.is_none() && self.service == logic::keychain_service(None, None);
        if testing && real {
            return Err(AccountError::NotInTests);
        }
        Ok(())
    }

    /// The account the CLI is signed in to.
    pub fn identity(&self) -> Result<Option<Identity>, AccountError> {
        match fs::read_to_string(&self.config) {
            Ok(text) => Ok(logic::identity(&text)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// The CLI's credential, as it stored it.
    fn credential(&self) -> Result<Option<String>, AccountError> {
        self.guard()?;
        #[cfg(test)]
        if let Some(path) = &self.credential_file {
            return Ok(Some(fs::read_to_string(path)?));
        }
        let mut command = Command::new(SECURITY);
        command.args([
            "find-generic-password",
            "-a",
            &self.account,
            "-s",
            &self.service,
            "-w",
        ]);
        if let Some(keychain) = &self.keychain {
            command.arg(keychain);
        }
        let output = command.stdin(Stdio::null()).output()?;
        match output.status.code() {
            Some(0) => {
                let text = String::from_utf8(output.stdout)
                    .map_err(|_| AccountError::Broken)?
                    .trim_end_matches('\n')
                    .to_owned();
                Ok(Some(text))
            }
            Some(NOT_FOUND) => Ok(None),
            _ => Err(AccountError::Failed(
                String::from_utf8_lossy(&output.stderr).trim().to_owned(),
            )),
        }
    }

    /// Replaces the CLI's credential with `blob`, as the CLI writes it.
    fn write_credential(&self, blob: &str) -> Result<(), AccountError> {
        self.guard()?;
        #[cfg(test)]
        if let Some(path) = &self.credential_file {
            return Ok(fs::write(path, blob)?);
        }
        let hex: String = blob.bytes().map(|byte| format!("{byte:02x}")).collect();
        let keychain = self
            .keychain
            .as_ref()
            .map(|path| format!(" \"{}\"", path.display()))
            .unwrap_or_default();
        let line = format!(
            "add-generic-password -U -a \"{}\" -s \"{}\" -X \"{hex}\"{keychain}\n",
            self.account, self.service
        );
        let output = if line.len() <= SECURITY_LINE {
            // On standard input, so the credential is not in the process list.
            let mut child = Command::new(SECURITY)
                .arg("-i")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()?;
            if let Some(mut input) = child.stdin.take() {
                input.write_all(line.as_bytes())?;
            }
            child.wait_with_output()?
        } else {
            // Too long for `security -i`: the CLI falls back to the
            // arguments too.
            let mut command = Command::new(SECURITY);
            command.args([
                "add-generic-password",
                "-U",
                "-a",
                &self.account,
                "-s",
                &self.service,
                "-X",
                &hex,
            ]);
            if let Some(keychain) = &self.keychain {
                command.arg(keychain);
            }
            command.stdin(Stdio::null()).output()?
        };
        // `security -i` exits 0 even when a command in it fails, and says so.
        let said = String::from_utf8_lossy(&output.stderr);
        if output.status.success() && said.trim().is_empty() {
            Ok(())
        } else {
            Err(AccountError::Failed(said.trim().to_owned()))
        }
    }

    /// Names `oauth_account` as the CLI's account in `.claude.json`, the rest
    /// of the file as it was. The file is replaced at once, so the CLI never
    /// reads half of it.
    fn write_identity(&self, oauth_account: &Value) -> Result<(), AccountError> {
        self.guard()?;
        let (text, mode) = match fs::read_to_string(&self.config) {
            Ok(text) => {
                let mode = fs::metadata(&self.config)?.permissions().mode();
                (text, mode)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (String::new(), 0o600),
            Err(error) => return Err(error.into()),
        };
        let written = logic::with_identity(&text, oauth_account)?;
        let dir = self
            .config
            .parent()
            .ok_or_else(|| AccountError::Failed("no folder".to_owned()))?;
        let temporary = dir.join(format!(".claude.json.tern-{}", std::process::id()));
        let result = (|| {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .open(&temporary)?;
            file.set_permissions(fs::Permissions::from_mode(mode & 0o777))?;
            file.write_all(written.as_bytes())?;
            file.sync_all()?;
            fs::rename(&temporary, &self.config)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        Ok(result?)
    }
}

/// For a debug build: a keychain file the CLI's item is read from and
/// written to in place of the login Keychain, from `TERN_CLAUDE_KEYCHAIN`.
fn scratch_keychain() -> Option<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("TERN_CLAUDE_KEYCHAIN").filter(|path| !path.is_empty()) {
        return Some(PathBuf::from(path));
    }
    None
}

/// Where each account's part of the credential is kept.
fn secrets() -> Box<dyn TokenStore> {
    saved::secrets("-claude-accounts", "claude-credentials.json")
}

fn list_path() -> Option<PathBuf> {
    Some(saved::dir()?.join("claude-accounts.json"))
}

static ACCOUNT_WRITES: Mutex<()> = Mutex::new(());

fn read_accounts(path: &Path) -> Option<Accounts> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

/// The accounts tern keeps. A list it cannot read is an empty one.
pub fn load() -> Accounts {
    list_path()
        .and_then(|path| read_accounts(&path))
        .unwrap_or_default()
}

pub fn save(accounts: &Accounts) -> Result<(), AccountError> {
    let path = list_path().ok_or_else(|| AccountError::Failed("HOME is not set".to_owned()))?;
    let _write = ACCOUNT_WRITES.lock().unwrap_or_else(|err| err.into_inner());
    let mut accounts = accounts.clone();
    if let Some(saved) = read_accounts(&path) {
        for account in &mut accounts.accounts {
            if let Some(previous) = saved.get(&account.id) {
                // A reading saved while this list was out is kept.
                account.merge_limits(previous);
                account.merge_comparison(previous);
            }
        }
    }
    write_accounts(&path, &accounts)
}

/// Merges a background reading into the saved account as it is now.
pub fn save_usage(reading: &Account) -> Result<(), AccountError> {
    let path = list_path().ok_or_else(|| AccountError::Failed("HOME is not set".to_owned()))?;
    let _write = ACCOUNT_WRITES.lock().unwrap_or_else(|err| err.into_inner());
    let Some(mut accounts) = read_accounts(&path) else {
        return Ok(());
    };
    let Some(account) = accounts
        .accounts
        .iter_mut()
        .find(|account| account.id == reading.id)
    else {
        return Ok(());
    };
    let at = |account: &Account| {
        account
            .limits
            .as_ref()?
            .checked_at
            .parse::<Timestamp>()
            .ok()
    };
    if at(reading) >= at(account) {
        account.limits.clone_from(&reading.limits);
    }
    account.merge_comparison(reading);
    write_accounts(&path, &accounts)
}

fn write_accounts(path: &Path, accounts: &Accounts) -> Result<(), AccountError> {
    let text =
        serde_json::to_string_pretty(accounts).map_err(|e| AccountError::Failed(e.to_string()))?;
    let dir = path.parent().expect("the accounts file has a parent");
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(text.as_bytes())?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

fn keep_sign_in(id: &str, part: &Map<String, Value>) -> Result<(), AccountError> {
    let text = Value::Object(part.clone()).to_string();
    secrets().set(id, &text).map_err(store_failed)
}

/// Keeps the account the CLI is signed in to now, or brings the one kept up
/// to date. Returns it.
pub fn add_current(cli: &Cli, accounts: &mut Accounts) -> Result<Identity, AccountError> {
    let identity = cli.identity()?.ok_or(AccountError::SignedOut)?;
    let _held = lock_accounts([identity.id.as_str()]);
    let blob = cli.credential()?.ok_or(AccountError::SignedOut)?;
    let part = logic::sign_in(&blob)?;
    keep_sign_in(&identity.id, &part)?;
    accounts.keep(&identity);
    accounts.note_plan(&identity.id, logic::plan_of(&part));
    save(accounts)?;
    Ok(identity)
}

/// A lock for each account, held while its sign-in in tern's store is read
/// to be refreshed or changed: by a check that refreshes its token and by
/// every account step (keeping, switching, removing, renaming). So a switch
/// never writes a sign-in a refresh is about to replace, and a refresh never
/// starts on an account a switch has just made the one in use. Each lock
/// lives as long as tern, which keeps a handful of accounts.
fn account_lock(id: &str) -> &'static Mutex<()> {
    static LOCKS: Mutex<Vec<(String, &'static Mutex<()>)>> = Mutex::new(Vec::new());
    let mut locks = LOCKS.lock().unwrap_or_else(|err| err.into_inner());
    if let Some((_, lock)) = locks.iter().find(|(held, _)| held == id) {
        return lock;
    }
    let lock: &'static Mutex<()> = Box::leak(Box::new(Mutex::new(())));
    locks.push((id.to_owned(), lock));
    lock
}

/// Holds the locks of `ids`, taken in one order, so two steps never wait on
/// each other.
fn lock_accounts<'a>(ids: impl IntoIterator<Item = &'a str>) -> Vec<MutexGuard<'static, ()>> {
    let mut ids: Vec<&str> = ids.into_iter().collect();
    ids.sort_unstable();
    ids.dedup();
    ids.into_iter()
        .map(|id| {
            account_lock(id)
                .lock()
                .unwrap_or_else(|err| err.into_inner())
        })
        .collect()
}

/// An account's limits as a check read them.
#[derive(Debug, Clone, PartialEq)]
pub struct Checked {
    pub limits: UsageLimits,
    /// The token was refreshed, but tern could not save the new sign-in.
    pub unsaved: bool,
}

/// Where a check reads the usage and refreshes a token: Anthropic's own
/// addresses. A debug build takes `TERN_CLAUDE_USAGE_URL` and
/// `TERN_CLAUDE_TOKEN_URL` in their place for tests, only on this computer,
/// so a token never leaves for anywhere else.
struct Endpoints {
    usage: String,
    token: String,
}

impl Endpoints {
    fn here() -> Self {
        Self {
            usage: local_override("TERN_CLAUDE_USAGE_URL")
                .unwrap_or_else(|| usage::USAGE_URL.to_owned()),
            token: local_override("TERN_CLAUDE_TOKEN_URL")
                .unwrap_or_else(|| usage::TOKEN_URL.to_owned()),
        }
    }
}

fn local_override(name: &str) -> Option<String> {
    #[cfg(debug_assertions)]
    if let Ok(url) = std::env::var(name)
        && (url.starts_with("http://127.0.0.1:") || url.starts_with("http://localhost:"))
    {
        return Some(url);
    }
    let _ = name;
    None
}

/// How many times a refreshed sign-in is written before tern gives up on
/// saving it, and how long it waits more before each try.
const SAVE_TRIES: u32 = 3;
const SAVE_BACKOFF: std::time::Duration = std::time::Duration::from_millis(200);

/// Reads the limits of account `id`, one the CLI is not signed in to, with
/// the access token tern kept for it. A token that has expired is refreshed
/// first, and the new sign-in saved before anything uses it
/// (`docs/accounts.md`, "Checking the other accounts").
pub fn check_usage(id: &str) -> Result<Checked, CheckFailure> {
    let in_use = |id: &str| match Cli::here().map(|cli| cli.identity()) {
        Some(Ok(Some(identity))) => identity.id == id,
        Some(Ok(None)) => false,
        // Not knowing which account is in use, tern does not refresh one.
        Some(Err(_)) | None => true,
    };
    check_with(secrets().as_ref(), id, &Endpoints::here(), &in_use)
}

fn read_sign_in(store: &dyn TokenStore, id: &str) -> Result<Map<String, Value>, CheckFailure> {
    let text = store
        .get(id)
        .map_err(|_| CheckFailure::Unreadable)?
        .ok_or(CheckFailure::Missing)?;
    match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(sign_in)) => Ok(sign_in),
        _ => Err(CheckFailure::Missing),
    }
}

fn check_with(
    store: &dyn TokenStore,
    id: &str,
    at: &Endpoints,
    in_use: &dyn Fn(&str) -> bool,
) -> Result<Checked, CheckFailure> {
    if in_use(id) {
        return Err(CheckFailure::InUse);
    }
    // A token still good for a minute is used as it is, with no lock and
    // nothing written.
    let sign_in = read_sign_in(store, id)?;
    let (token, unsaved) = match usage::token(&sign_in, Timestamp::now()) {
        Ok(token) => (token.to_owned(), false),
        Err(CheckFailure::Expired) => {
            let _held = lock_accounts([id]);
            // A switch may have made it the one in use while this waited,
            // and another check may have refreshed it already.
            if in_use(id) {
                return Err(CheckFailure::InUse);
            }
            let sign_in = read_sign_in(store, id)?;
            match usage::token(&sign_in, Timestamp::now()) {
                Ok(token) => (token.to_owned(), false),
                Err(CheckFailure::Expired) => refresh(store, id, &sign_in, &at.token)?,
                Err(failure) => return Err(failure),
            }
        }
        Err(failure) => return Err(failure),
    };
    let limits = fetch_usage(&at.usage, &token)?;
    Ok(Checked { limits, unsaved })
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_global(Some(usage::TIMEOUT))
        .build()
        .into()
}

/// Refreshes `sign_in`, account `id`'s, at `url`, as the CLI does, with the
/// account's lock held. The new sign-in is written the moment Anthropic
/// answers, before anything else, and read back; when every try fails it is
/// used for this check only. Returns its access token and whether it could
/// not be saved. A failed refresh writes nothing.
fn refresh(
    store: &dyn TokenStore,
    id: &str,
    sign_in: &Map<String, Value>,
    url: &str,
) -> Result<(String, bool), CheckFailure> {
    let (_, request) = usage::refresh_request(sign_in)?;
    let mut response = agent()
        .post(url)
        .header("Content-Type", "application/json")
        .send(request.to_string())
        .map_err(|_| CheckFailure::Offline)?;
    let status = response.status().as_u16();
    let answer = response
        .body_mut()
        .read_to_string()
        .map_err(|_| CheckFailure::Offline)?;
    if !(200..300).contains(&status) {
        return Err(usage::refresh_failure(status, &answer));
    }
    let renewed =
        usage::refreshed(sign_in, &answer, Timestamp::now()).ok_or(CheckFailure::Unavailable)?;
    let token = renewed["claudeAiOauth"]["accessToken"]
        .as_str()
        .ok_or(CheckFailure::Unavailable)?
        .to_owned();
    let text = Value::Object(renewed).to_string();
    let saved = (0..SAVE_TRIES).any(|attempt| {
        if attempt > 0 {
            std::thread::sleep(SAVE_BACKOFF * attempt);
        }
        store.set(id, &text).is_ok() && store.get(id).ok().flatten().as_deref() == Some(&text)
    });
    Ok((token, !saved))
}

/// Reads `url` with `token`. No redirect is followed, so the token goes to
/// `url` alone, and no failure carries the server's words or the token.
fn fetch_usage(url: &str, token: &str) -> Result<UsageLimits, CheckFailure> {
    let mut response = agent()
        .get(url)
        .header("Authorization", &format!("Bearer {token}"))
        .header("anthropic-beta", usage::OAUTH_BETA)
        .header("Accept", "application/json")
        .call()
        .map_err(|_| CheckFailure::Offline)?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(usage::failure_of_status(status));
    }
    let body = response
        .body_mut()
        .read_to_string()
        .map_err(|_| CheckFailure::Offline)?;
    usage::limits(&body, Timestamp::now()).ok_or(CheckFailure::Unavailable)
}

/// Signs the CLI in to `target`: keeps the credential of the account signed
/// in now, then writes the target's credential and identity where the CLI
/// reads them.
pub fn switch(cli: &Cli, accounts: &mut Accounts, target: &str) -> Result<(), AccountError> {
    let on_disk = cli.identity()?;
    // Neither the account left nor the target is refreshed meanwhile.
    let _held = lock_accounts(
        [
            Some(target),
            on_disk.as_ref().map(|identity| identity.id.as_str()),
        ]
        .into_iter()
        .flatten(),
    );
    let plan = logic::plan(accounts, on_disk.as_ref(), target)?;
    let wanted: Map<String, Value> = match secrets().get(target).map_err(store_failed)? {
        Some(text) => match serde_json::from_str(&text) {
            Ok(Value::Object(part)) => part,
            _ => return Err(AccountError::Missing),
        },
        None => return Err(AccountError::Missing),
    };
    let oauth_account = accounts
        .get(target)
        .ok_or(AccountError::Unknown)?
        .oauth_account
        .clone();
    let current = cli.credential()?;
    if let logic::Plan::CaptureThenWrite { capture, .. } = &plan {
        // The CLI rotates the tokens while the account is in use, so the
        // copy tern kept goes stale.
        match current.as_deref().map(logic::sign_in) {
            Some(Ok(part)) => {
                keep_sign_in(&capture.id, &part)?;
                accounts.keep(capture);
                accounts.note_plan(&capture.id, logic::plan_of(&part));
            }
            None | Some(Err(CredentialError::SignedOut)) => {}
            Some(Err(error)) => return Err(error.into()),
        }
    }
    // The sign-in tern kept names the target's plan, which it may not have
    // noted yet.
    accounts.note_plan(target, logic::plan_of(&wanted));
    let blob = logic::swap_sign_in(current.as_deref(), &wanted)?;
    cli.write_credential(&blob)?;
    if let Err(error) = cli.write_identity(&oauth_account) {
        // Put the credential back, so the CLI's two halves agree.
        if let Some(old) = &current {
            let _ = cli.write_credential(old);
        }
        return Err(error);
    }
    save(accounts)
}

/// Forgets an account and its credential. The CLI stays signed in, and
/// while it is signed in to this account tern does not keep it again.
pub fn remove(cli: &Cli, accounts: &mut Accounts, id: &str) -> Result<(), AccountError> {
    let signed_in = cli.identity().ok().flatten().map(|identity| identity.id);
    let _held = lock_accounts([id]);
    secrets().delete(id).map_err(store_failed)?;
    accounts.remove(id, signed_in.as_deref());
    save(accounts)
}

/// Names an account.
pub fn rename(accounts: &mut Accounts, id: &str, label: &str) -> Result<(), AccountError> {
    let _held = lock_accounts([id]);
    accounts.rename(id, label);
    save(accounts)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io::{BufRead as _, BufReader, Read as _};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    /// What happened, in order: requests to the fake endpoints and writes to
    /// the store.
    type Events = Arc<Mutex<Vec<String>>>;

    /// A store that holds sign-ins, notes every write in `events` and can
    /// refuse the first writes.
    struct Store {
        kept: Mutex<HashMap<String, String>>,
        events: Events,
        refuse_writes: Mutex<u32>,
        refuses_reads: bool,
    }

    impl Store {
        fn new(events: &Events) -> Self {
            Self {
                kept: Mutex::default(),
                events: events.clone(),
                refuse_writes: Mutex::new(0),
                refuses_reads: false,
            }
        }

        fn with(self, id: &str, access: &str, expires_in_ms: i64) -> Self {
            let sign_in = serde_json::json!({
                "claudeAiOauth": {
                    "accessToken": access,
                    "refreshToken": format!("{access}-refresh"),
                    "expiresAt": Timestamp::now().as_millisecond() + expires_in_ms,
                    "subscriptionType": "max",
                },
                "organizationUuid": "o",
            });
            self.kept
                .lock()
                .unwrap()
                .insert(id.to_owned(), sign_in.to_string());
            self
        }

        fn sign_in(&self, id: &str) -> Value {
            serde_json::from_str(&self.kept.lock().unwrap()[id]).unwrap()
        }

        fn writes(&self) -> usize {
            self.events
                .lock()
                .unwrap()
                .iter()
                .filter(|event| event.starts_with("write"))
                .count()
        }
    }

    impl TokenStore for Store {
        fn get(&self, origin: &str) -> Result<Option<String>, saved::StoreError> {
            if self.refuses_reads {
                return Err(saved::StoreError("no".to_owned()));
            }
            Ok(self.kept.lock().unwrap().get(origin).cloned())
        }
        fn set(&self, origin: &str, token: &str) -> Result<(), saved::StoreError> {
            self.events.lock().unwrap().push(format!("write {origin}"));
            let mut refuse = self.refuse_writes.lock().unwrap();
            if *refuse > 0 {
                *refuse -= 1;
                return Err(saved::StoreError("disk full".to_owned()));
            }
            self.kept
                .lock()
                .unwrap()
                .insert(origin.to_owned(), token.to_owned());
            Ok(())
        }
        fn delete(&self, origin: &str) -> Result<(), saved::StoreError> {
            self.events.lock().unwrap().push(format!("write {origin}"));
            self.kept.lock().unwrap().remove(origin);
            Ok(())
        }
    }

    /// Fake usage and token endpoints on this computer. The token endpoint
    /// answers `token`; the usage endpoint answers `usage`. Each request is
    /// noted in `events` with the token it carried.
    fn endpoints(
        events: &Events,
        token: (u16, &'static str),
        usage: (u16, &'static str),
    ) -> Endpoints {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let events = events.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut head = String::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    head.push_str(&line);
                }
                let lower = head.to_ascii_lowercase();
                let length: usize = lower
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .and_then(|n| n.trim().parse().ok())
                    .unwrap_or(0);
                let mut body = vec![0; length];
                let _ = reader.read_exact(&mut body);
                let body = String::from_utf8_lossy(&body).to_string();
                let (event, (status, answer)) = if lower.starts_with("post /v1/oauth/token") {
                    let sent: Value = serde_json::from_str(&body).unwrap_or_default();
                    (
                        format!("token {}", sent["refresh_token"].as_str().unwrap_or("")),
                        token,
                    )
                } else {
                    let bearer = lower
                        .lines()
                        .find_map(|line| line.strip_prefix("authorization: bearer "))
                        .unwrap_or("")
                        .trim()
                        .to_owned();
                    let beta = lower.contains("anthropic-beta: oauth-2025-04-20");
                    (format!("usage {bearer} beta={beta}"), usage)
                };
                events.lock().unwrap().push(event);
                let reply = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                    answer.len()
                );
                let _ = std::io::Write::write_all(&mut stream, reply.as_bytes());
            }
        });
        Endpoints {
            usage: format!("{base}/api/oauth/usage"),
            token: format!("{base}/v1/oauth/token"),
        }
    }

    const USAGE: (u16, &str) = (
        200,
        r#"{"five_hour":{"utilization":12,"resets_at":null},"seven_day":{"utilization":34,"resets_at":null}}"#,
    );
    const REFRESHED: (u16, &str) = (
        200,
        r#"{"access_token":"new-access","refresh_token":"new-refresh","expires_in":28800}"#,
    );
    const HOUR: i64 = 3_600_000;
    fn not_in_use(_: &str) -> bool {
        false
    }

    fn events(events: &Events) -> Vec<String> {
        events.lock().unwrap().clone()
    }

    #[test]
    fn a_good_token_is_used_as_it_is_and_nothing_is_written() {
        let log = Events::default();
        let at = endpoints(&log, REFRESHED, USAGE);
        let store = Store::new(&log).with("good", "access", HOUR);
        let checked = check_with(&store, "good", &at, &not_in_use).unwrap();
        let used: Vec<f64> = checked
            .limits
            .windows
            .iter()
            .map(|w| w.used_percent)
            .collect();
        assert_eq!((used, checked.unsaved), (vec![12., 34.], false));
        assert_eq!(events(&log), ["usage access beta=true"]);
        assert_eq!(store.writes(), 0);
    }

    #[test]
    fn a_refreshed_sign_in_is_saved_before_the_usage_is_read() {
        let log = Events::default();
        let at = endpoints(&log, REFRESHED, USAGE);
        let store = Store::new(&log).with("expired", "old", -1);
        let checked = check_with(&store, "expired", &at, &not_in_use).unwrap();
        assert!(!checked.unsaved);
        assert_eq!(
            events(&log),
            [
                "token old-refresh",
                "write expired",
                "usage new-access beta=true"
            ]
        );
        let kept = store.sign_in("expired");
        assert_eq!(kept["claudeAiOauth"]["accessToken"], "new-access");
        assert_eq!(kept["claudeAiOauth"]["refreshToken"], "new-refresh");
        assert_eq!(kept["organizationUuid"], "o");
        assert!(
            kept["claudeAiOauth"]["expiresAt"].as_i64().unwrap()
                > Timestamp::now().as_millisecond() + 7 * HOUR
        );
    }

    #[test]
    fn a_failed_write_is_tried_again_then_the_new_pair_serves_this_check() {
        let log = Events::default();
        let at = endpoints(&log, REFRESHED, USAGE);
        // Refused twice, then saved.
        let store = Store::new(&log).with("retried", "old", -1);
        *store.refuse_writes.lock().unwrap() = 2;
        let checked = check_with(&store, "retried", &at, &not_in_use).unwrap();
        assert!(!checked.unsaved);
        assert_eq!(
            store.sign_in("retried")["claudeAiOauth"]["refreshToken"],
            "new-refresh"
        );

        // Refused every time: the usage is still read with the new token,
        // and the row says the sign-in was not saved.
        let log = Events::default();
        let at = endpoints(&log, REFRESHED, USAGE);
        let store = Store::new(&log).with("unsaved", "old", -1);
        *store.refuse_writes.lock().unwrap() = u32::MAX;
        let checked = check_with(&store, "unsaved", &at, &not_in_use).unwrap();
        assert!(checked.unsaved);
        assert_eq!(
            events(&log),
            [
                "token old-refresh",
                "write unsaved",
                "write unsaved",
                "write unsaved",
                "usage new-access beta=true"
            ]
        );
        assert_eq!(
            store.sign_in("unsaved")["claudeAiOauth"]["refreshToken"],
            "old-refresh"
        );
    }

    #[test]
    fn a_dead_refresh_token_writes_nothing_and_asks_to_sign_in_again() {
        let log = Events::default();
        let at = endpoints(&log, (400, r#"{"error":"invalid_grant"}"#), USAGE);
        let store = Store::new(&log).with("dead", "old", -1);
        let before = store.sign_in("dead");
        assert_eq!(
            check_with(&store, "dead", &at, &not_in_use),
            Err(CheckFailure::SignedOut)
        );
        assert_eq!(events(&log), ["token old-refresh"]);
        assert_eq!(store.sign_in("dead"), before);

        // Asked to wait: nothing written, the old pair kept.
        let log = Events::default();
        let at = endpoints(&log, (429, "{}"), USAGE);
        let store = Store::new(&log).with("busy", "old", -1);
        assert_eq!(
            check_with(&store, "busy", &at, &not_in_use),
            Err(CheckFailure::RateLimited)
        );
        assert_eq!(store.writes(), 0);
    }

    #[test]
    fn the_account_in_use_is_never_checked_or_refreshed() {
        let log = Events::default();
        let at = endpoints(&log, REFRESHED, USAGE);
        let store = Store::new(&log).with("active", "old", -1);
        assert_eq!(
            check_with(&store, "active", &at, &|_| true),
            Err(CheckFailure::InUse)
        );
        assert!(events(&log).is_empty());
    }

    #[test]
    fn two_checks_at_once_refresh_once() {
        let log = Events::default();
        let at = Arc::new(endpoints(&log, REFRESHED, USAGE));
        let store = Arc::new(Store::new(&log).with("twice", "old", -1));
        let runs: Vec<_> = (0..2)
            .map(|_| {
                let (at, store) = (at.clone(), store.clone());
                std::thread::spawn(move || check_with(store.as_ref(), "twice", &at, &not_in_use))
            })
            .collect();
        for run in runs {
            assert!(run.join().unwrap().is_ok());
        }
        let seen = events(&log);
        assert_eq!(seen.iter().filter(|e| e.starts_with("token")).count(), 1);
        assert_eq!(
            seen.iter()
                .filter(|e| *e == "usage new-access beta=true")
                .count(),
            2
        );
    }

    #[test]
    fn a_check_waiting_on_a_switch_to_its_account_does_not_refresh() {
        let log = Events::default();
        let at = endpoints(&log, REFRESHED, USAGE);
        let store = Arc::new(Store::new(&log).with("switched", "old", -1));
        let switched = Arc::new(AtomicBool::new(false));
        // The switch holds the account's lock...
        let held = lock_accounts(["switched"]);
        let run = {
            let (store, switched) = (store.clone(), switched.clone());
            std::thread::spawn(move || {
                check_with(store.as_ref(), "switched", &at, &move |_| {
                    switched.load(Ordering::SeqCst)
                })
            })
        };
        std::thread::sleep(std::time::Duration::from_millis(200));
        // ...and makes it the one in use before letting go.
        switched.store(true, Ordering::SeqCst);
        drop(held);
        assert_eq!(run.join().unwrap(), Err(CheckFailure::InUse));
        assert!(events(&log).is_empty());
        assert_eq!(store.writes(), 0);
    }

    #[test]
    fn other_failures_say_why() {
        let log = Events::default();
        let at = endpoints(&log, REFRESHED, (401, r#"{"error":{"message":"secret"}}"#));
        let store = Store::new(&log).with("refused", "access", HOUR);
        assert_eq!(
            check_with(&store, "refused", &at, &not_in_use),
            Err(CheckFailure::SignedOut)
        );
        let at = endpoints(&log, REFRESHED, (200, "{}"));
        assert_eq!(
            check_with(&store, "refused", &at, &not_in_use),
            Err(CheckFailure::Unavailable)
        );
        assert_eq!(
            check_with(&store, "nobody", &at, &not_in_use),
            Err(CheckFailure::Missing)
        );
        let refusing = Store {
            refuses_reads: true,
            ..Store::new(&log)
        };
        assert_eq!(
            check_with(&refusing, "refused", &at, &not_in_use),
            Err(CheckFailure::Unreadable)
        );
        // Nothing listens: offline, and the expired token is not lost.
        let dead = Endpoints {
            usage: "http://127.0.0.1:9/api/oauth/usage".to_owned(),
            token: "http://127.0.0.1:9/v1/oauth/token".to_owned(),
        };
        let store = Store::new(&log).with("offline", "old", -1);
        assert_eq!(
            check_with(&store, "offline", &dead, &not_in_use),
            Err(CheckFailure::Offline)
        );
        assert_eq!(store.writes(), 0);
    }
}
