//! Codex shadow instances on Windows, not supported yet (#1219): `home.rs` and `ledger.rs` rely
//! on Unix owners, modes and descriptor-relative opens. No row or home is ever made, so every
//! call that would make or open one fails.

fn unsupported() -> std::io::Error {
    let message = "Codex accounts that tern keeps apart are not available on Windows yet.";
    std::io::Error::new(std::io::ErrorKind::Unsupported, message)
}

pub(super) mod ledger {
    use super::super::Row;
    use std::{fs::File, io, path::Path};

    pub(in super::super) fn load(_path: &Path) -> io::Result<Vec<Row>> {
        Ok(Vec::new())
    }

    pub(in super::super) fn lock(_path: &Path, _create: bool) -> io::Result<File> {
        Err(super::unsupported())
    }

    pub(in super::super) fn read(_dir: &File) -> io::Result<Vec<Row>> {
        Err(super::unsupported())
    }

    pub(in super::super) fn save(_path: &Path, _rows: &[Row], _dir: &File) -> io::Result<()> {
        Err(super::unsupported())
    }
}

pub(super) mod home {
    use super::super::{Settings, conflict};
    use serde_json::Value;
    use std::{convert::Infallible, path::Path};

    /// The record `home.rs` keeps, so a row reads the same on every OS.
    #[derive(Clone, serde::Deserialize, serde::Serialize, PartialEq)]
    #[serde(deny_unknown_fields)]
    pub(in super::super) struct Binding {
        generation: uuid::Uuid,
        identity: String,
        ready: bool,
    }

    /// Never made on Windows.
    pub struct CodexShadowHome(Infallible);

    impl CodexShadowHome {
        pub fn prepare_for_login(_base_dir: &Path, _id: &str) -> Result<Self, Value> {
            Err(conflict())
        }

        pub fn path(&self) -> &Path {
            match self.0 {}
        }

        pub fn revalidate(&self) -> Result<(), Value> {
            match self.0 {}
        }

        pub fn confirm_account(&self, _email: &str, _workspace_id: &str) -> Result<(), Value> {
            match self.0 {}
        }
    }

    impl Settings {
        pub fn prepare_codex_shadow_home(&self, _id: &str) -> Result<CodexShadowHome, Value> {
            Err(conflict())
        }

        pub fn open_codex_shadow_home(&self, _id: &str) -> Result<CodexShadowHome, Value> {
            Err(conflict())
        }
    }
}
