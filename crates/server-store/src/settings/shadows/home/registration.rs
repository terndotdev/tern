//! The server records an explicit unregistered state before publishing a
//! home. An absent record (including a home issued by an older server) is
//! never an invitation to claim a home. Keep this outside the CLI directory
//! and the settings projection, without changing the shared ledger format.

use super::{Binding, CodexShadowHome, State, conflict, invalid, owned, require, sha256_hex};
use rustix::fs::{AtFlags, Mode, OFlags, openat, renameat, unlinkat};
use serde_json::Value;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use uuid::Uuid;

impl CodexShadowHome {
    /// Compare the verified CLI email and workspace to this home's account.
    /// Only an exclusive [`Self::prepare_for_login`] handle can complete a
    /// first registration. A retry with the same identity is harmless.
    /// The caller must establish both values from the same active account.
    /// Never substitute a display name, a cached identity or a caller hint.
    pub fn confirm_account(&self, email: &str, workspace_id: &str) -> Result<(), Value> {
        self.confirm(email, workspace_id).map_err(|_| conflict())
    }

    fn confirm(&self, email: &str, workspace: &str) -> io::Result<()> {
        for field in [email, workspace] {
            require(
                !field.is_empty() && !field.chars().any(|c| c.is_whitespace() || c.is_control()),
            )?;
        }
        // check returns the locked ledger after rechecking the live handles.
        let state = self.check()?;
        let binding = state.binding()?;
        let input =
            serde_json::to_vec(&(&binding.identity, email, workspace)).map_err(|_| invalid())?;
        let digest = sha256_hex(&input);
        match state.registration()? {
            Some(existing) => require(existing == digest),
            None => {
                require(self.login_base.is_some())?;
                state.register(binding, &digest)
            }
        }
    }
}

fn name(binding: &Binding) -> String {
    format!("account-{}", binding.generation)
}

// The identity already commits to the generation, reservation and home nonce.
// Seal the state as well, so a truncated digest cannot turn into "pending".
fn record(binding: &Binding, status: &str) -> String {
    let checksum = sha256_hex(format!("{}:{status}", binding.identity).as_bytes());
    format!("{status}\n{checksum}")
}

fn create(dir: &File, filename: &str, contents: &str) -> io::Result<()> {
    let mut file = File::from(openat(
        dir,
        filename,
        OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?);
    file.write_all(contents.as_bytes())?;
    file.sync_all()
}

impl State {
    pub(super) fn issue_registration(&self, binding: &Binding) -> io::Result<()> {
        create(&self.ledger, &name(binding), &record(binding, "pending"))?;
        self.ledger.sync_all()
    }

    pub(super) fn registration(&self) -> io::Result<Option<String>> {
        let binding = self.binding()?;
        let file = File::from(openat(
            &*self.ledger,
            name(binding),
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        owned(&file, true)?;
        let info = file.metadata()?;
        require(info.is_file() && info.nlink() == 1)?;
        let mut text = String::new();
        // One byte beyond two hexadecimal SHA-256 values and the newline.
        file.take(130).read_to_string(&mut text)?;
        let (status, _) = text.split_once('\n').ok_or_else(invalid)?;
        require(text == record(binding, status))?;
        if status == "pending" {
            return Ok(None);
        }
        require(status.len() == 64 && status.bytes().all(|b| b.is_ascii_hexdigit()))?;
        Ok(Some(status.to_owned()))
    }

    fn register(&self, binding: &Binding, digest: &str) -> io::Result<()> {
        let temp = format!(".register-{}", Uuid::new_v4());
        create(&self.ledger, &temp, &record(binding, digest))?;
        if let Err(error) = renameat(&*self.ledger, &temp, &*self.ledger, name(binding)) {
            let _ = unlinkat(&*self.ledger, &temp, AtFlags::empty());
            return Err(error.into());
        }
        self.ledger.sync_all()
    }
}
