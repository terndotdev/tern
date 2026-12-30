//! The exception is for an exact leaf, not its issuer. WebKitGTK and
//! WebView2 cache it for the host on every port in the browser profile.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

use super::GENERATION;

/// Only errors an engine identified as recoverable belong here. Never map
/// revocation, weak algorithms or an unknown verification failure to one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Problem {
    Untrusted,
    Expired,
    WrongName,
}

pub struct Certificate {
    pub(super) host: String,
    pub(super) problem: Problem,
    leaf: String,
    generation: u64,
}

impl Certificate {
    pub fn new(url: &str, problem: Problem, leaf: String) -> Option<Self> {
        let host = host(url)?;
        (!leaf.is_empty() && leaf.len() <= 128 * 1024).then_some(Self {
            host,
            leaf,
            generation: GENERATION.get(),
            problem,
        })
    }

    pub fn matches(&self, url: &str) -> bool {
        self.generation == GENERATION.get() && host(url).as_ref() == Some(&self.host)
    }

    pub fn trusted(&self) -> bool {
        self.generation == GENERATION.get() && path().is_ok_and(|path| self.trusted_at(&path))
    }

    fn trusted_at(&self, path: &Path) -> bool {
        read(path).is_ok_and(|saved| saved.get(&self.host) == Some(&self.leaf))
    }

    pub(super) fn save(&self) -> io::Result<()> {
        self.save_at(&path()?)
    }

    fn save_at(&self, path: &Path) -> io::Result<()> {
        let mut saved = read(path)?;
        saved.insert(self.host.clone(), self.leaf.clone());
        let data = serde_json::to_vec(&saved)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        let mut file = fs::File::create_new(&tmp)?;
        let written = file.write_all(&data);
        drop(file);
        let result = written.and_then(|()| fs::rename(&tmp, path));
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }
}

fn host(url: &str) -> Option<String> {
    let url = url::Url::parse(url).ok()?;
    if !matches!(url.scheme(), "https" | "wss") {
        return None;
    }
    Some(url.host_str()?.to_owned())
}

fn path() -> io::Result<PathBuf> {
    let dir = tern_core::dirs::data().ok_or_else(|| io::Error::other(tern_core::dirs::UNKNOWN))?;
    Ok(dir.join("preview-certificates.json"))
}

fn read(path: &Path) -> io::Result<BTreeMap<String, String>> {
    match fs::read(path) {
        Ok(data) => Ok(serde_json::from_slice(&data)?),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(error) => Err(error),
    }
}

/// Call on the UI thread after clearing site data, before replacing the
/// engines' sessions. Clearing the HTTP cache alone preserves every decision.
pub fn clear_certificates() -> io::Result<()> {
    clear_at(&path()?)
}

fn clear_at(path: &Path) -> io::Result<()> {
    GENERATION.set(GENERATION.get().wrapping_add(1));
    match fs::remove_file(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hosts_leaf_covers_its_socket_but_not_a_replacement_or_another_host() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("exceptions");
        let certificate =
            |url, leaf: &str| Certificate::new(url, Problem::Untrusted, leaf.into()).unwrap();
        let first = certificate("https://localhost:4443", "leaf");
        assert!(!first.trusted_at(&path));
        first.save_at(&path).unwrap();
        assert!(certificate("wss://localhost:4444", "leaf").trusted_at(&path));
        assert!(!certificate("https://127.0.0.1", "leaf").trusted_at(&path));
        let next = certificate("https://localhost", "next");
        assert!(!next.trusted_at(&path));
        next.save_at(&path).unwrap();
        assert!(!first.trusted_at(&path));
        clear_at(&path).unwrap();
        assert!(!next.trusted_at(&path));
        clear_at(&path).unwrap();
        fs::write(&path, "broken").unwrap();
        assert!(!first.trusted_at(&path));
        assert!(first.save_at(&path).is_err());
    }
}

#[cfg(test)]
#[test]
fn clearing_site_data_invalidates_a_button_drawn_before_it_finished() {
    use crate::access::Access;
    use crate::host::HostEvent;
    let (events, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let scratch = tempfile::tempdir().unwrap();
    let access = Access::default();
    let url = "https://localhost";
    let cert = Certificate::new(url, Problem::Expired, "old".into()).unwrap();
    access.certificate(&events, url, cert, |allow| assert!(!allow));
    let HostEvent::Question(q) = rx.try_recv().unwrap() else {
        panic!()
    };
    assert!(q.pending());
    clear_at(&scratch.path().join("exceptions")).unwrap();
    assert!(!q.pending());
}
