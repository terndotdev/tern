//! The Claude accounts tern keeps, as a list in `claude-accounts.json` in
//! tern's folder. What to do with them is decided in
//! `tern_providers::claude_accounts`, and the folders they are signed in to
//! are in [`crate::claude_profiles`]; the design is in `docs/accounts.md`.
//!
//! Everything here blocks, so it runs off the UI thread.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use jiff::Timestamp;
pub use tern_providers::claude_accounts::AccountError;
use tern_providers::claude_accounts::{self as logic, Account, Accounts, Added, Identity};

use tern_connections::saved;

use crate::claude_profiles::{
    discard_folder, identity_in, identity_read, profile_path, profiles_dir,
};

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

/// Keeps the account folder `name` is signed in to, which a sign-in in it
/// named. An account kept already keeps its own folder, and this one is
/// signed out with Claude Code, with `binary`, and removed.
pub fn keep_added(
    accounts: &mut Accounts,
    name: &str,
    binary: &str,
) -> Result<Identity, AccountError> {
    let folder = profile_path(name)?;
    let identity = identity_in(&folder.join(".claude.json"))?.ok_or(AccountError::NeedsSignIn)?;
    match accounts.add_in_folder(&identity, name) {
        Added::AlreadyKept => {
            discard_folder(name, binary)?;
            Err(AccountError::AlreadyKept)
        }
        Added::New | Added::SignedInAgain => {
            save(accounts)?;
            Ok(identity)
        }
    }
}

/// Settles the account folders no account has, which tern left when it quit
/// while one was being added: an account signed in to one is kept, as it
/// would have been, and a folder with none to keep goes. One that cannot be
/// settled stays for the next start. Returns whether an account was kept.
pub fn settle_leftovers(accounts: &mut Accounts) -> bool {
    // Without a list that reads, every folder would look left over.
    let reads = list_path().is_some_and(|path| read_accounts(&path).is_some());
    let Some(entries) = profiles_dir().and_then(|dir| fs::read_dir(dir).ok()) else {
        return false;
    };
    if !reads {
        return false;
    }
    let mut kept = false;
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let known = accounts
            .accounts
            .iter()
            .any(|account| account.folder() == Some(name.as_str()));
        if known || profile_path(&name).is_err() {
            continue;
        }
        let signed_in = profile_path(&name)
            .and_then(|folder| identity_read(&folder.join(".claude.json")))
            .map(|identity| identity.is_some());
        kept |= match signed_in {
            Ok(true) => keep_added(accounts, &name, "claude").is_ok(),
            Ok(false) => {
                let _ = discard_folder(&name, "claude");
                false
            }
            Err(_) => false,
        };
    }
    kept
}

/// Forgets account `id`: signs its folder out with Claude Code, then
/// removes the folder. The account stays when the sign-out fails.
pub fn remove(
    accounts: &mut Accounts,
    active: Option<&str>,
    id: &str,
    binary: &str,
) -> Result<(), AccountError> {
    logic::removable(accounts, active, id)?;
    if let Some(name) = accounts
        .get(id)
        .and_then(Account::folder)
        .map(str::to_owned)
    {
        discard_folder(&name, binary)?;
    }
    accounts.remove(id);
    save(accounts)
}

/// Names an account.
pub fn rename(accounts: &mut Accounts, id: &str, label: &str) -> Result<(), AccountError> {
    accounts.rename(id, label);
    save(accounts)
}
