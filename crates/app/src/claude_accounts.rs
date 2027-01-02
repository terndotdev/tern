//! The Claude accounts tern keeps, as a list in `claude-accounts.json` in
//! tern's folder. What to do with them is decided in
//! `tern_providers::claude_accounts`, and the folders they are signed in to
//! are in [`tern_providers::claude_profiles`]; the design is in `docs/accounts.md`.
//!
//! Everything here blocks, so it runs off the UI thread.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use jiff::Timestamp;
pub use tern_providers::claude_accounts::AccountError;
use tern_providers::claude_accounts::{self as logic, Account, Accounts, Added, Home, Identity};
use tern_providers::claude_profiles::{
    self as profiles, discard_folder, identity_in, identity_read, profile_path, profiles_dir,
};
use tern_providers::claude_switch as switching;
use tern_providers::claude_switch_log as switch_log;
use tokio::sync::oneshot;

use tern_connections::saved::{self, TokenStore};
use tern_core::dirs;

use crate::state::{AccountStep, StepEnd, Stepped};

/// Has what writes the whole list do so in the order the state asked for it. Each brings the
/// list as it was then, so one that came late would undo the one after it.
#[derive(Default)]
pub struct ListWrites {
    /// Ends as the last one does.
    last: Option<oneshot::Receiver<()>>,
}

impl ListWrites {
    /// `write`, once the one before it is over. It is not to be dropped on its way, as the
    /// next one starts then.
    pub fn in_turn<T, W>(&mut self, write: W) -> impl Future<Output = T> + Send + use<T, W>
    where
        W: FnOnce() -> T + Send,
    {
        let (over, next) = oneshot::channel();
        let before = self.last.replace(next);
        async move {
            if let Some(before) = before {
                // Nothing is ever sent: this ends as the one before drops its end.
                let _ = before.await;
            }
            let written = write();
            drop(over);
            written
        }
    }
}

fn list_path() -> Option<PathBuf> {
    Some(dirs::data()?.join("claude-accounts.json"))
}

static ACCOUNT_WRITES: Mutex<()> = Mutex::new(());

fn begin_write(lock: &Mutex<()>) -> Result<std::sync::MutexGuard<'_, ()>, AccountError> {
    lock.lock().map_err(|_| AccountError::SaveInterrupted)
}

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
    let path = list_path().ok_or_else(|| AccountError::Failed(dirs::UNKNOWN.to_owned()))?;
    let _write = begin_write(&ACCOUNT_WRITES)?;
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

/// Deletes the sign-ins tern kept before accounts had folders, once: its
/// Keychain items, or `claude-credentials.json` with `TERN_KEYCHAIN=off`.
/// None is read or used again. The accounts keep their names, order and
/// limits. When one cannot be deleted the list stays marked, so the next
/// start tries again.
pub fn drop_old_sign_ins(accounts: &mut Accounts) -> Result<(), AccountError> {
    if accounts.old_sign_ins_removed {
        return Ok(());
    }
    let dir = dirs::data().ok_or_else(|| AccountError::Failed(dirs::UNKNOWN.to_owned()))?;
    let list = dir.join("claude-accounts.json");
    if !list.exists() {
        // tern never kept an account here, so there is nothing to delete.
        accounts.old_sign_ins_removed = true;
        return Ok(());
    }
    if read_accounts(&list).is_none() {
        // Without the list, tern does not know which sign-ins it kept.
        return Err(AccountError::Failed(
            "the list of accounts does not read".to_owned(),
        ));
    }
    drop_from(old_sign_ins().as_ref(), &dir.join(OLD_SIGN_INS), accounts)?;
    save(accounts)
}

/// Where tern kept the old sign-ins with `TERN_KEYCHAIN=off`.
const OLD_SIGN_INS: &str = "claude-credentials.json";

fn old_sign_ins() -> Box<dyn TokenStore> {
    saved::secrets("-claude-accounts", OLD_SIGN_INS)
}

fn drop_from(
    store: &dyn TokenStore,
    file: &Path,
    accounts: &mut Accounts,
) -> Result<(), AccountError> {
    // The file goes whole, so it does not matter whether it still reads.
    match fs::remove_file(file) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    // One that stays does not keep the rest.
    let mut refused = None;
    for account in &accounts.accounts {
        if let Err(error) = store.delete(&account.id) {
            refused = Some(AccountError::Failed(error.0));
        }
    }
    if let Some(error) = refused {
        return Err(error);
    }
    accounts.tell_sign_in_again = !accounts.accounts.is_empty();
    accounts.old_sign_ins_removed = true;
    Ok(())
}

/// Merges a background reading into the saved account as it is now.
pub fn save_usage(reading: &Account) -> Result<(), AccountError> {
    let path = list_path().ok_or_else(|| AccountError::Failed(dirs::UNKNOWN.to_owned()))?;
    let _write = begin_write(&ACCOUNT_WRITES)?;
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
    let dir = path.parent().ok_or(AccountError::SaveInterrupted)?;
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
            Err(AccountError::AlreadyKept {
                account: identity.id,
            })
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
    if !accounts.old_sign_ins_removed {
        // Once the list forgets the account, tern could not find the old
        // sign-in it failed to delete at the start.
        old_sign_ins()
            .delete(id)
            .map_err(|error| AccountError::Failed(error.0))?;
    }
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

/// Does `step` with `list`, and gives that back also when it failed.
pub fn step(mut list: Accounts, step: AccountStep) -> StepEnd {
    let result = match step {
        AccountStep::MakeFolder { default_home } => {
            profiles::make_folder(&default_home).map(Stepped::Made)
        }
        AccountStep::Keep { folder, binary } => keep(&mut list, &folder, &binary),
        AccountStep::Settle { folder, binary } => settle(&mut list, &folder, &binary),
        AccountStep::KeepAccountIn {
            folder,
            account,
            binary,
        } => profiles::keep_account_in(&folder, &account, &binary).map(|()| Stepped::Done),
        AccountStep::Switch {
            to,
            active,
            default_home,
        } => ready(&mut list, &to, active.as_deref(), &default_home).map(Stepped::Ready),
        AccountStep::Move { account, slot } => move_to(&mut list, &account, slot),
        AccountStep::Rename { account, label } => {
            rename(&mut list, &account, &label).map(|()| Stepped::Done)
        }
        AccountStep::Remove {
            account,
            active,
            binary,
        } => remove(&mut list, active.as_deref(), &account, &binary).map(|()| Stepped::Done),
    };
    (list, result)
}

fn keep(list: &mut Accounts, folder: &str, binary: &str) -> Result<Stepped, AccountError> {
    keep_added(list, folder, binary).map(|identity| Stepped::Kept(identity.id))
}

fn settle(list: &mut Accounts, folder: &str, binary: &str) -> Result<Stepped, AccountError> {
    let config = profile_path(folder)?.join(".claude.json");
    match identity_in(&config) {
        Ok(Some(_)) => keep(list, folder, binary),
        Ok(None) | Err(_) => discard_folder(folder, binary).map(|()| Stepped::Done),
    }
}

/// Readies the home of the account `to` for Claude to run there, and gives it.
fn ready(
    list: &mut Accounts,
    to: &str,
    active: Option<&str>,
    default_home: &Path,
) -> Result<Home, AccountError> {
    let home = logic::switch_home(list, active, to)?;
    let left = active.and_then(|id| list.get(id)?.folder());
    let left = left.map(|folder| profiles::bring_back(&profile_path(folder)?, default_home));
    if let Some(Err(error)) = left {
        // The switch goes on: the changes stay in the folder for the next one.
        switch_log::write(&format!(
            "bringing the settings of the account in use back failed: {error:?}"
        ));
    }
    if let Home::Profile { folder } = &home {
        let path = profile_path(folder)?;
        // A folder signed out outside tern needs a sign-in again.
        let named = identity_in(&path.join(".claude.json"))?;
        if named.is_none_or(|named| named.id != to) {
            list.signed_out(to);
            save(list)?;
            return Err(AccountError::NeedsSignIn);
        }
        profiles::share(&path, default_home)?;
    }
    Ok(home)
}

fn move_to(list: &mut Accounts, id: &str, slot: usize) -> Result<Stepped, AccountError> {
    if switching::move_account(&mut list.accounts, id, slot) {
        save(list)?;
    }
    Ok(Stepped::Done)
}

/// Names an account.
pub fn rename(accounts: &mut Accounts, id: &str, label: &str) -> Result<(), AccountError> {
    accounts.rename(id, label);
    save(accounts)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn interrupted_writes_stay_blocked() {
        let lock = Mutex::new(());
        let _ = std::panic::catch_unwind(|| {
            let _guard = begin_write(&lock).unwrap();
            panic!("interrupted write");
        });
        assert!(matches!(
            begin_write(&lock),
            Err(AccountError::SaveInterrupted)
        ));
        assert!(lock.is_poisoned());
    }

    #[test]
    fn a_missing_parent_stops_the_write() {
        assert!(matches!(
            write_accounts(Path::new(""), &Accounts::default()),
            Err(AccountError::SaveInterrupted)
        ));
    }

    /// A store of old sign-ins by account, which can refuse a deletion.
    struct Store {
        kept: RefCell<HashSet<String>>,
        refuses: Option<&'static str>,
    }

    impl TokenStore for Store {
        fn get(&self, _: &str) -> Result<Option<String>, saved::StoreError> {
            panic!("an old sign-in is never read")
        }
        fn set(&self, _: &str, _: &str) -> Result<(), saved::StoreError> {
            panic!("an old sign-in is never written")
        }
        fn delete(&self, id: &str) -> Result<(), saved::StoreError> {
            if self.refuses == Some(id) {
                return Err(saved::StoreError("the Keychain is locked".to_owned()));
            }
            self.kept.borrow_mut().remove(id);
            Ok(())
        }
    }

    fn store(refuses: Option<&'static str>) -> Store {
        Store {
            kept: RefCell::new(["one", "two", "three"].map(str::to_owned).into()),
            refuses,
        }
    }

    /// A list as tern wrote it before accounts had folders.
    fn old_list() -> Accounts {
        serde_json::from_value(serde_json::json!({
            "accounts": [
                { "id": "two", "label": "Work", "email": "two@example.com",
                  "organization": null, "oauthAccount": { "accountUuid": "two" },
                  "plan": "default_claude_max_20x" },
                { "id": "one", "label": null, "email": "one@example.com",
                  "organization": null, "oauthAccount": { "accountUuid": "one" } },
                { "id": "three", "label": null, "email": "three@example.com",
                  "organization": null, "oauthAccount": { "accountUuid": "three" } },
            ],
            "declined": "four",
        }))
        .unwrap()
    }

    #[test]
    fn the_old_sign_ins_go_and_the_accounts_keep_their_names_and_order() {
        let scratch = tempfile::tempdir().unwrap();
        let file = scratch.path().join(OLD_SIGN_INS);
        // It goes even when it does not read.
        fs::write(&file, "{ half").unwrap();
        let store = store(None);
        let mut accounts = old_list();

        drop_from(&store, &file, &mut accounts).unwrap();

        assert!(store.kept.borrow().is_empty());
        assert!(!file.exists());
        assert!(accounts.old_sign_ins_removed);
        let names: Vec<&str> = accounts.accounts.iter().map(Account::name).collect();
        assert_eq!(names, ["Work", "one@example.com", "three@example.com"]);

        // The one the default home is signed in to goes on; the rest wait.
        let identity = identity_of("one");
        accounts.default_signed_in(Some(&identity));
        let homes: Vec<&Home> = accounts.accounts.iter().map(|a| &a.home).collect();
        assert_eq!(homes, [&Home::SignedOut, &Home::Default, &Home::SignedOut]);
        assert!(accounts.take_sign_in_again(), "told");
        assert!(!accounts.take_sign_in_again(), "only once");
    }

    #[test]
    fn a_sign_in_that_cannot_be_deleted_is_tried_again_next_time() {
        let scratch = tempfile::tempdir().unwrap();
        let file = scratch.path().join(OLD_SIGN_INS);
        let mut accounts = old_list();
        let store = store(Some("one"));
        assert!(drop_from(&store, &file, &mut accounts).is_err());
        assert_eq!(
            *store.kept.borrow(),
            HashSet::from(["one".to_owned()]),
            "the rest go all the same"
        );
        assert!(!accounts.old_sign_ins_removed);
        assert!(!accounts.tell_sign_in_again);
    }

    #[test]
    fn someone_with_the_default_account_only_is_told_nothing() {
        let scratch = tempfile::tempdir().unwrap();
        let mut accounts = old_list();
        accounts.accounts.retain(|account| account.id == "one");
        drop_from(
            &store(None),
            &scratch.path().join(OLD_SIGN_INS),
            &mut accounts,
        )
        .unwrap();
        accounts.default_signed_in(Some(&identity_of("one")));
        assert!(!accounts.take_sign_in_again());
    }

    fn identity_of(id: &str) -> Identity {
        logic::identity(&serde_json::json!({ "oauthAccount": { "accountUuid": id } }).to_string())
            .unwrap()
    }
}
