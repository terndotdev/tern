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
use std::sync::Mutex;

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
    let blob = cli.credential()?.ok_or(AccountError::SignedOut)?;
    let part = logic::sign_in(&blob)?;
    keep_sign_in(&identity.id, &part)?;
    accounts.keep(&identity);
    accounts.note_plan(&identity.id, logic::plan_of(&part));
    save(accounts)?;
    Ok(identity)
}

/// Reads the limits of account `id`, one the CLI is not signed in to, with
/// the access token tern kept for it. It only reads tern's store and writes
/// nothing: a token that has expired is not refreshed, since refreshing
/// rotates the refresh token before tern could save the new one
/// (`docs/accounts.md`, "Checking the other accounts").
pub fn check_usage(id: &str) -> Result<UsageLimits, CheckFailure> {
    check_with(secrets().as_ref(), id, &usage_url(), Timestamp::now())
}

fn check_with(
    store: &dyn TokenStore,
    id: &str,
    url: &str,
    now: Timestamp,
) -> Result<UsageLimits, CheckFailure> {
    let text = store
        .get(id)
        .map_err(|_| CheckFailure::Unreadable)?
        .ok_or(CheckFailure::Missing)?;
    let Ok(Value::Object(sign_in)) = serde_json::from_str::<Value>(&text) else {
        return Err(CheckFailure::Missing);
    };
    let token = usage::token(&sign_in, now)?;
    fetch_usage(url, token)
}

/// Where the usage is read: Anthropic's endpoint. A debug build takes
/// `TERN_CLAUDE_USAGE_URL` in its place for tests, only on this computer,
/// so a token never leaves for anywhere else.
fn usage_url() -> String {
    #[cfg(debug_assertions)]
    if let Ok(url) = std::env::var("TERN_CLAUDE_USAGE_URL")
        && (url.starts_with("http://127.0.0.1:") || url.starts_with("http://localhost:"))
    {
        return url;
    }
    usage::USAGE_URL.to_owned()
}

/// Reads `url` with `token`. No redirect is followed, so the token goes to
/// `url` alone, and no failure carries the server's words or the token.
fn fetch_usage(url: &str, token: &str) -> Result<UsageLimits, CheckFailure> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_global(Some(usage::TIMEOUT))
        .build()
        .into();
    let mut response = agent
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
    secrets().delete(id).map_err(store_failed)?;
    accounts.remove(id, signed_in.as_deref());
    save(accounts)
}

/// Names an account.
pub fn rename(accounts: &mut Accounts, id: &str, label: &str) -> Result<(), AccountError> {
    accounts.rename(id, label);
    save(accounts)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::io::{BufRead as _, BufReader, Read as _};
    use std::net::TcpListener;
    use std::sync::mpsc;

    use super::*;

    /// A store that holds sign-ins and notes every write.
    #[derive(Default)]
    struct Store {
        kept: RefCell<std::collections::HashMap<String, String>>,
        writes: RefCell<usize>,
        refuses: bool,
    }

    impl TokenStore for Store {
        fn get(&self, origin: &str) -> Result<Option<String>, saved::StoreError> {
            if self.refuses {
                return Err(saved::StoreError("no".to_owned()));
            }
            Ok(self.kept.borrow().get(origin).cloned())
        }
        fn set(&self, origin: &str, token: &str) -> Result<(), saved::StoreError> {
            *self.writes.borrow_mut() += 1;
            self.kept
                .borrow_mut()
                .insert(origin.to_owned(), token.to_owned());
            Ok(())
        }
        fn delete(&self, origin: &str) -> Result<(), saved::StoreError> {
            *self.writes.borrow_mut() += 1;
            self.kept.borrow_mut().remove(origin);
            Ok(())
        }
    }

    /// A fake usage endpoint on this computer that answers one request with
    /// `status` and `body`, and hands back the request's head.
    fn endpoint(status: u16, body: &'static str) -> (String, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/api/oauth/usage", listener.local_addr().unwrap());
        let (sent, heard) = mpsc::channel();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut head = String::new();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
                head.push_str(&line);
            }
            let _ = sent.send(head);
            let answer = format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            std::io::Write::write_all(&mut stream, answer.as_bytes()).unwrap();
            let _ = reader.read_to_end(&mut Vec::new());
        });
        (url, heard)
    }

    const NOW: &str = "2026-12-01T12:00:00Z";

    fn store_with(id: &str, expires_in_ms: i64) -> Store {
        let now: Timestamp = NOW.parse().unwrap();
        let store = Store::default();
        store.kept.borrow_mut().insert(
            id.to_owned(),
            serde_json::json!({
                "claudeAiOauth": {
                    "accessToken": "fake-access",
                    "refreshToken": "fake-refresh",
                    "expiresAt": now.as_millisecond() + expires_in_ms,
                },
            })
            .to_string(),
        );
        store
    }

    #[test]
    fn a_check_reads_the_kept_token_and_writes_nothing() {
        let (url, heard) = endpoint(
            200,
            r#"{"five_hour":{"utilization":12,"resets_at":null},"seven_day":{"utilization":34,"resets_at":null}}"#,
        );
        let store = store_with("a", 3_600_000);
        let before = store.kept.borrow().clone();
        let limits = check_with(&store, "a", &url, NOW.parse().unwrap()).unwrap();
        let used: Vec<f64> = limits.windows.iter().map(|w| w.used_percent).collect();
        assert_eq!(used, [12., 34.]);
        let head = heard.recv().unwrap().to_ascii_lowercase();
        assert!(head.starts_with("get /api/oauth/usage "), "{head}");
        assert!(head.contains("authorization: bearer fake-access"), "{head}");
        assert!(head.contains("anthropic-beta: oauth-2025-04-20"), "{head}");
        assert!(!head.contains("fake-refresh"), "{head}");
        assert_eq!(*store.writes.borrow(), 0);
        assert_eq!(*store.kept.borrow(), before);
    }

    #[test]
    fn an_expired_token_is_not_sent_or_refreshed() {
        // Nothing listens: a request would fail as offline, not expired.
        let store = store_with("a", -1);
        assert_eq!(
            check_with(&store, "a", "http://127.0.0.1:9/", NOW.parse().unwrap()),
            Err(CheckFailure::Expired)
        );
        assert_eq!(*store.writes.borrow(), 0);
    }

    #[test]
    fn a_refused_token_or_a_missing_sign_in_says_why() {
        let (url, _heard) = endpoint(401, r#"{"error":{"message":"secret detail"}}"#);
        let store = store_with("a", 3_600_000);
        assert_eq!(
            check_with(&store, "a", &url, NOW.parse().unwrap()),
            Err(CheckFailure::SignedOut)
        );
        let (url, _heard) = endpoint(429, "{}");
        assert_eq!(
            check_with(&store, "a", &url, NOW.parse().unwrap()),
            Err(CheckFailure::RateLimited)
        );
        let (url, _heard) = endpoint(200, "{}");
        assert_eq!(
            check_with(&store, "a", &url, NOW.parse().unwrap()),
            Err(CheckFailure::Unavailable)
        );
        assert_eq!(
            check_with(&store, "b", &url, NOW.parse().unwrap()),
            Err(CheckFailure::Missing)
        );
        let refusing = Store {
            refuses: true,
            ..Store::default()
        };
        assert_eq!(
            check_with(&refusing, "a", &url, NOW.parse().unwrap()),
            Err(CheckFailure::Unreadable)
        );
        assert_eq!(*store.writes.borrow(), 0);
    }
}
