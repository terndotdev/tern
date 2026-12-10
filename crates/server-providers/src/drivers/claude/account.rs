//! The account Claude Code is signed in to, from `oauthAccount` in its `.claude.json`, and when it
//! changes on disk (`docs/server.md` step 7). The CLI rewrites that file often for other
//! reasons, so the account is compared, not the file's time; the time and length only say when
//! to read it again.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use serde_json::Value;

/// How often the file is looked at.
pub const POLL: std::time::Duration = std::time::Duration::from_secs(2);

/// `claudeAccountConfigPath`: `<configDir>/.claude.json` for an instance with its own Claude
/// home, else `~/.claude.json`.
pub fn config_path(config_dir: Option<&str>, home: &str) -> PathBuf {
    Path::new(config_dir.unwrap_or(home)).join(".claude.json")
}

/// The file's `oauthAccount`: `Err` when the file is there but does not read as JSON, as while
/// the CLI writes it.
fn oauth_account(path: &Path) -> Result<Option<Value>, ()> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    let config: Value = serde_json::from_str(&text).map_err(|_| ())?;
    Ok(config
        .get("oauthAccount")
        .filter(|account| account.is_object())
        .cloned())
}

/// The signed-in account and its organization, `None` when signed out.
pub fn account_key(account: Option<&Value>) -> Option<String> {
    let account = account?;
    let field = |key: &str| {
        account[key]
            .as_str()
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let id = field("accountUuid").or_else(|| field("emailAddress"))?;
    Some(match field("organizationUuid") {
        Some(organization) => format!("{id}/{organization}"),
        None => id,
    })
}

/// `readClaudeOrganizationId`: the organization of the saved sign-in, read only with the user's
/// usage access.
pub fn organization_id(path: &Path) -> Option<String> {
    oauth_account(path).ok().flatten()?["organizationUuid"]
        .as_str()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

#[derive(Clone, Debug, PartialEq)]
struct Seen {
    stamp: Option<(SystemTime, u64)>,
    account: Option<String>,
}

/// What tern last saw of an instance's sign-in, and a generation that moves with each change, so
/// work begun before a change can tell it is stale.
pub struct SignInWatch {
    path: PathBuf,
    seen: Mutex<Option<Seen>>,
    generation: AtomicU64,
}

impl SignInWatch {
    /// A watch of `path` that has looked once, so only later changes count.
    pub fn new(path: PathBuf) -> Self {
        let watch = Self {
            path,
            seen: Mutex::new(None),
            generation: AtomicU64::new(0),
        };
        watch.look();
        watch
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// Looks at the file now: reads the account when its time or length moved, and returns
    /// whether the account changed, moving the generation. A file that does not read yet keeps
    /// the account seen before and is read again next time.
    pub fn look(&self) -> bool {
        let stamp = std::fs::metadata(&self.path).ok().map(|meta| {
            (
                meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                meta.len(),
            )
        });
        let mut seen = self
            .seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if seen.as_ref().is_some_and(|seen| seen.stamp == stamp) {
            return false;
        }
        let account = match stamp {
            None => None,
            Some(_) => match oauth_account(&self.path) {
                Ok(account) => account_key(account.as_ref()),
                Err(()) => return false,
            },
        };
        let changed = seen.as_ref().is_some_and(|seen| seen.account != account);
        *seen = Some(Seen { stamp, account });
        if changed {
            self.generation.fetch_add(1, Ordering::SeqCst);
        }
        changed
    }
}
