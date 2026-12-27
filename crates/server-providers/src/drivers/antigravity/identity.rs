//! Display metadata and duplicate detection for the managed personal Google file store.

use std::collections::{HashMap, hash_map::Entry};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use serde_json::{Value, json};
use tern_server_acp_antigravity::local_auth::MAX_STORE_BYTES;
use tern_server_paths::access::{self, Identity};

use super::sessions::Failure;
use super::settings::GOOGLE_TOKEN_FILES;
use super::{Core, lock};

/// A file as it was when it was read.
#[derive(Clone, PartialEq, Eq)]
struct FileVersion {
    identity: Identity,
    size: u64,
    modified: SystemTime,
    #[cfg(unix)]
    changed: (i64, i64),
}

impl FileVersion {
    fn read(file: &File) -> io::Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let metadata = file.metadata()?;
        Ok(Self {
            identity: access::identity(file)?,
            size: metadata.len(),
            modified: metadata.modified()?,
            #[cfg(unix)]
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        })
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Account {
    email: String,
    profile: Vec<Identity>,
    store: FileVersion,
}

impl Account {
    pub(super) fn shares_storage(&self, other: &Self) -> bool {
        self.profile.last() == other.profile.last() || self.store.identity == other.store.identity
    }
}

/// Check every managed path component and all Google store names before trusting the file. It is
/// opened without following a link, or waiting for one swapped for a FIFO.
fn scan(core: &Core) -> io::Result<(Vec<Identity>, Option<File>)> {
    let root = &core.host.state_dir;
    let directory = core.settings.profile.join("antigravity-acp");
    let relative = directory.strip_prefix(root).map_err(io::Error::other)?;
    let mut current = root.clone();
    let mut profile = Vec::new();
    for part in relative {
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.is_dir() => profile.push(access::identity_at(&current)?),
            Ok(_) => return Err(io::Error::other("Invalid managed profile directory")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok((vec![], None)),
            Err(error) => return Err(error),
        }
    }
    let mut store = None;
    for (index, name) in GOOGLE_TOKEN_FILES.iter().enumerate() {
        let path = directory.join(name);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() && index == 0 => store = Some(access::open(&path)?),
            Ok(_) => return Err(io::Error::other("Unexpected Google credential store")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok((profile, store))
}

/// A fresh login must begin with a real, empty profile and leave that same profile in place.
pub(super) struct EmptyProfile(Vec<Identity>);

impl EmptyProfile {
    pub(super) fn read(core: &Core) -> Option<Self> {
        let (profile, store) = scan(core).ok()?;
        (!profile.is_empty() && store.is_none()).then_some(Self(profile))
    }

    pub(super) fn contains(&self, account: &Account) -> bool {
        self.0 == account.profile
    }
}

fn read(core: &Core) -> io::Result<Option<Account>> {
    let (profile, store) = scan(core)?;
    let Some(file) = store else {
        return Ok(None);
    };
    if !file.metadata()?.is_file() || access::names(&file)? != 1 {
        return Ok(None);
    }
    let store = FileVersion::read(&file)?;
    if store.size > MAX_STORE_BYTES {
        return Ok(None);
    }
    let mut raw = String::new();
    file.take(MAX_STORE_BYTES + 1).read_to_string(&mut raw)?;
    let (after, store_after) = scan(core)?;
    let Some(file) = store_after else {
        return Ok(None);
    };
    if profile != after || store != FileVersion::read(&file)? || raw.len() as u64 != store.size {
        return Ok(None);
    }
    let Some(email) = super::probe::parse_stored_token(&raw).and_then(|auth| auth.email) else {
        return Ok(None);
    };
    let Some((local, domain)) = email.split_once('@') else {
        return Ok(None);
    };
    if local.is_empty()
        || domain.is_empty()
        || domain.contains('@')
        || email
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Ok(None);
    }
    Ok(Some(Account {
        email,
        profile,
        store,
    }))
}

pub(super) fn account(core: &Core) -> Option<Account> {
    if !core.settings.managed_google() {
        return None;
    }
    read(core).ok().flatten()
}

pub(super) struct SessionIdentity {
    account: Account,
    tier: Option<String>,
}

pub(super) fn session(
    core: &Core,
    setup: &Value,
    before: Option<&Account>,
) -> Option<SessionIdentity> {
    let before = before?;
    let account = account(core)?;
    if &account != before {
        return None;
    }
    let tier = setup
        .pointer("/_meta/antigravity/tier/name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    Some(SessionIdentity { account, tier })
}

pub(super) fn stamp(core: &Core, draft: &mut Value) {
    let status = draft["auth"]["status"].as_str();
    if !core.settings.managed_google() || status == Some("unauthenticated") {
        return;
    }
    let authenticated = status == Some("authenticated");
    if let Some(auth) = draft["auth"].as_object_mut() {
        auth.shift_remove("label");
        if let Some(account) = account(core) {
            let observed = lock(&core.google_identity);
            let session = observed
                .as_ref()
                .filter(|session| session.account == account);
            if !authenticated || session.is_some() {
                auth.insert("email".into(), json!(account.email));
            }
            if let Some(tier) = session.and_then(|session| session.tier.as_deref()) {
                auth.insert("label".into(), json!(tier));
            }
        }
    }
}

/// Serialize duplicate decisions with sign-out and instance registration. Code logins can
/// overlap, but a store first seen during a pending login cannot win the duplicate decision.
#[derive(Default)]
pub(super) struct Logins {
    pub(super) complete: tokio::sync::Mutex<()>,
    pending: std::sync::Mutex<HashMap<PathBuf, Option<Account>>>,
}

pub(super) struct Pending<'a> {
    logins: &'a Logins,
    profile: &'a Path,
}

pub(super) struct DuplicateAccount {
    pub(super) core: Arc<Core>,
    pub(super) account: Option<Account>,
    pub(super) settled: bool,
}

impl DuplicateAccount {
    /// Existing instances have no managed file. Use the last status supplied by
    /// the normal local probe, without opening the user's profile or keyring.
    pub(super) fn unchanged(&self, current: &Account) -> bool {
        match &self.account {
            Some(previous) => {
                !current.shares_storage(previous) && account(&self.core).as_ref() == Some(previous)
            }
            None => local_matches(&self.core, current),
        }
    }
}

fn local_matches(core: &Core, current: &Account) -> bool {
    if core.managed() {
        return false;
    }
    let auth = lock(&core.local_auth);
    auth.authenticated
        && auth
            .email
            .as_ref()
            .is_some_and(|email| email.eq_ignore_ascii_case(&current.email))
}

impl Logins {
    pub(super) fn begin<'a>(&'a self, core: &'a Core) -> Result<Pending<'a>, Failure> {
        let profile = core.settings.profile.as_path();
        match lock(&self.pending).entry(profile.to_path_buf()) {
            Entry::Occupied(_) => {
                return Err(Failure::setup(
                    "start",
                    "Google sign-in is already using this profile. Try again.",
                ));
            }
            Entry::Vacant(entry) => {
                entry.insert(account(core));
            }
        }
        Ok(Pending {
            logins: self,
            profile,
        })
    }

    pub(super) fn duplicate(&self, core: &Core, current: &Account) -> Option<DuplicateAccount> {
        let pending = lock(&self.pending);
        let mut candidates: Vec<_> = lock(&core.shared.cores)
            .values()
            .filter_map(std::sync::Weak::upgrade)
            .filter(|other| other.id != core.id)
            .collect();
        candidates.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        candidates.into_iter().find_map(|other| {
            if local_matches(&other, current) {
                return Some(DuplicateAccount {
                    core: other,
                    account: None,
                    settled: true,
                });
            }
            let previous = account(&other)?;
            let in_progress = pending.get(&other.settings.profile);
            if in_progress.is_some_and(|before| before.as_ref() != Some(&previous))
                || !previous.email.eq_ignore_ascii_case(&current.email)
            {
                return None;
            }
            Some(DuplicateAccount {
                core: other,
                account: Some(previous),
                settled: in_progress.is_none(),
            })
        })
    }
}

impl Drop for Pending<'_> {
    fn drop(&mut self) {
        lock(&self.logins.pending).remove(self.profile);
    }
}
