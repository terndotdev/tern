//! The exception is for an exact leaf, not its issuer. WebKitGTK and
//! WebView2 cache it for the host on every port in the browser profile.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};

use super::{Access, Decisions, Profile, Rc};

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
    pub(super) decisions: Rc<Decisions>,
}

impl Access {
    pub fn leaf(&self, url: &str, problem: Problem, leaf: String) -> Option<Certificate> {
        let host = host(url)?;
        (!leaf.is_empty() && leaf.len() <= 128 * 1024).then_some(Certificate {
            host,
            leaf,
            generation: self.decisions.generation.get(),
            decisions: self.decisions.clone(),
            problem,
        })
    }
}

impl Certificate {
    pub(super) fn current(&self) -> bool {
        self.decisions.active() && self.generation == self.decisions.generation.get()
    }

    pub fn matches(&self, url: &str) -> bool {
        self.current() && host(url).as_ref() == Some(&self.host)
    }

    pub fn trusted(&self) -> bool {
        self.current()
            && if self.decisions.profile == Profile::Incognito {
                self.decisions.private.borrow().get(&self.host) == Some(&self.leaf)
            } else {
                path(self.decisions.profile).is_ok_and(|path| self.trusted_at(&path))
            }
    }

    fn trusted_at(&self, path: &Path) -> bool {
        read(path).is_ok_and(|saved| saved.get(&self.host) == Some(&self.leaf))
    }

    pub(super) fn save(&self) -> io::Result<()> {
        if self.decisions.profile == Profile::Incognito {
            self.decisions
                .private
                .borrow_mut()
                .insert(self.host.clone(), self.leaf.clone());
            return Ok(());
        }
        self.save_at(&path(self.decisions.profile)?)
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

fn path(profile: Profile) -> io::Result<PathBuf> {
    let dir = tern_core::dirs::data().ok_or_else(|| io::Error::other(tern_core::dirs::UNKNOWN))?;
    match profile {
        Profile::Original => Ok(dir.join("preview-certificates.json")),
        Profile::Named(id) => Ok(dir.join(format!(
            "preview-certificates-{:032x}.json",
            u128::from_be_bytes(id)
        ))),
        Profile::Incognito => Err(ErrorKind::InvalidInput.into()),
    }
}

fn read(path: &Path) -> io::Result<BTreeMap<String, String>> {
    if let Ok(metadata) = fs::symlink_metadata(path)
        && !metadata.is_file()
    {
        return Err(ErrorKind::InvalidInput.into());
    }
    match fs::read(path) {
        Ok(data) => Ok(serde_json::from_slice(&data)?),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(error) => Err(error),
    }
}

impl Decisions {
    /// Call on the UI thread after clearing site data, before replacing the
    /// engines' sessions. Clearing the HTTP cache alone preserves every decision.
    pub fn clear_certificates(&self) -> io::Result<()> {
        if !self.active() {
            return Ok(());
        }
        self.generation.set(self.generation.get().wrapping_add(1));
        if self.profile == Profile::Incognito {
            self.private.take();
            return Ok(());
        }
        clear_at(&path(self.profile)?)
    }
}

fn clear_at(path: &Path) -> io::Result<()> {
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
        let certificate = |url, leaf: &str| {
            Access::default()
                .leaf(url, Problem::Untrusted, leaf.into())
                .unwrap()
        };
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

    let access = Access::new(Profile::Incognito);
    let url = "https://localhost";
    let cert = access.leaf(url, Problem::Expired, "old".into()).unwrap();
    access.certificate(&events, url, cert, |allow| assert!(!allow));
    let HostEvent::Question(q) = rx.try_recv().unwrap() else {
        panic!()
    };
    assert!(q.pending());
    access.decisions.clear_certificates().unwrap();
    assert!(!q.pending());
}
