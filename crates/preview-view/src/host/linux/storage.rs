//! WebKit website data for browser tabs and isolated page previews.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use tern_preview::profiles::Profile;

use gtk::glib;
use tern_preview::servers::is_local_url;
use webkit6::prelude::*;
use webkit6::{
    CookieAcceptPolicy, CookiePersistentStorage, NetworkSession, WebView, WebsiteDataTypes,
};

use super::super::{BrowserData, Storage};

pub(super) fn types(data: BrowserData) -> WebsiteDataTypes {
    use WebsiteDataTypes as Types;
    match data {
        BrowserData::Remove => Types::ALL,
        BrowserData::Cache => Types::MEMORY_CACHE | Types::DISK_CACHE,
        BrowserData::Sites => {
            Types::COOKIES
                | Types::SESSION_STORAGE
                | Types::LOCAL_STORAGE
                | Types::INDEXEDDB_DATABASES
                | Types::SERVICE_WORKER_REGISTRATIONS
                | Types::DOM_CACHE
                | Types::OFFLINE_APPLICATION_CACHE
        }
    }
}

thread_local! {
    static SHARED: RefCell<HashMap<Profile, NetworkSession>> = RefCell::default();
    static DEVELOPED: RefCell<Vec<NetworkSession>> = const { RefCell::new(Vec::new()) };
}

/// Held by each tab that shows a page a person is developing, or is about to.
/// While there is one, WebKit keeps the cookies another site sets from inside a
/// page, such as an API's or a sign-in's, which it refuses otherwise. It has one
/// policy for the whole session, so the other tabs keep them meanwhile too.
pub(super) struct Developed(NetworkSession);

impl Developed {
    /// None when `view` is not a tab, or `url` is of the wide web, where the
    /// same cookies let one site follow a person through others.
    pub(super) fn page(view: &WebView, url: &str, shows: super::Shows) -> Option<Self> {
        let session = view.network_session()?;
        (matches!(shows, super::Shows::Tab(_)) && is_local_url(url)).then(|| Self::new(session))
    }

    fn new(session: NetworkSession) -> Self {
        DEVELOPED.with_borrow_mut(|pages| pages.push(session.clone()));
        let developed = Self(session);
        developed.apply();
        developed
    }

    fn apply(&self) {
        if let Some(cookies) = self.0.cookie_manager() {
            cookies.set_accept_policy(if DEVELOPED.with_borrow(|pages| pages.contains(&self.0)) {
                CookieAcceptPolicy::Always
            } else {
                CookieAcceptPolicy::NoThirdParty
            });
        }
    }
}

impl Drop for Developed {
    fn drop(&mut self) {
        DEVELOPED.with_borrow_mut(|pages| {
            if let Some(index) = pages.iter().position(|session| session == &self.0) {
                pages.swap_remove(index);
            }
        });
        self.apply();
    }
}

pub(super) fn session(storage: Storage) -> Option<NetworkSession> {
    if let Storage::Shared(id) = storage
        && super::reset::blocked(id)
    {
        return None;
    }
    match storage {
        Storage::Shared(id) => SHARED.with_borrow_mut(|shared| {
            if let Some(session) = shared.get(&id) {
                return Some(session.clone());
            }
            let session = match id {
                Profile::Incognito => deny_downloads(NetworkSession::new_ephemeral()),
                Profile::Original | Profile::Named(_) => {
                    let [data, cache] = folders(id)?;
                    if matches!(id, Profile::Named(_)) {
                        prepare(&data).ok()?;
                        prepare(&cache).ok()?;
                    }
                    shared_session(&data, &cache)?
                }
            };
            shared.insert(id, session.clone());
            Some(session)
        }),
        Storage::None => Some(deny_downloads(NetworkSession::new_ephemeral())),
    }
}

pub(in crate::host) fn release(id: Profile) {
    SHARED.with_borrow_mut(|shared| shared.remove(&id));
}

fn folders(id: Profile) -> Option<[std::path::PathBuf; 2]> {
    let name = match id {
        Profile::Original => "preview".to_owned(),
        Profile::Named(bytes) => format!("preview-{}", uuid::Uuid::from_bytes(bytes).simple()),
        Profile::Incognito => return None,
    };
    Some([glib::user_data_dir(), glib::user_cache_dir()].map(|root| root.join("tern").join(&name)))
}

pub(super) fn remove(id: Profile) -> bool {
    matches!(id, Profile::Named(_))
        && folders(id).is_some_and(|paths| paths.iter().all(|path| erase(path).is_ok()))
}

/// A named store may be new. Do not let a link in place of its directory
/// alias another profile, including the original one.
fn prepare(path: &Path) -> std::io::Result<()> {
    let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    for directory in [parent, path] {
        std::fs::create_dir_all(directory)?;
        if !std::fs::symlink_metadata(directory)?.is_dir() {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
    }
    Ok(())
}

/// Pin the parent, refusing a redirected tern folder. remove_dir_all itself
/// does not follow symlinks in the tree. A retry may find either tree gone.
fn erase(path: &Path) -> std::io::Result<()> {
    use rustix::fs::{Mode, OFlags, open};
    use std::os::fd::AsRawFd;
    let Some((parent, name)) = path.parent().zip(path.file_name()) else {
        return Err(std::io::ErrorKind::InvalidInput.into());
    };
    let parent = match open(
        parent,
        OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::NOENT) => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let pinned =
        std::path::PathBuf::from(format!("/proc/self/fd/{}", parent.as_raw_fd())).join(name);
    match std::fs::symlink_metadata(&pinned) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Ok(meta) if !meta.is_dir() => return Err(std::io::ErrorKind::InvalidInput.into()),
        Err(error) => return Err(error),
        Ok(_) => {}
    }
    match std::fs::remove_dir_all(pinned) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn shared_session(data: &Path, cache: &Path) -> Option<NetworkSession> {
    let cookies = data.join("cookies.sqlite");
    std::fs::create_dir_all(data).ok()?;
    std::fs::create_dir_all(cache).ok()?;
    let session = NetworkSession::new(Some(data.to_str()?), Some(cache.to_str()?));
    // WebKit keeps cookies in memory until explicitly given a cookie store.
    session
        .cookie_manager()?
        .set_persistent_storage(cookies.to_str()?, CookiePersistentStorage::Sqlite);
    let session = deny_downloads(session);
    Some(session)
}

fn deny_downloads(session: NetworkSession) -> NetworkSession {
    // The preview has no download UI. One handler covers all views in a session.
    session.connect_download_started(|_, download| download.cancel());
    session
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn erasure_is_repeatable_and_never_follows_a_redirect() {
        let root = tempfile::tempdir().unwrap();
        let outside = root.path().join("keep");
        let parent = root.path().join("tern");
        std::fs::create_dir_all(outside.join("profile")).unwrap();
        std::os::unix::fs::symlink(&outside, &parent).unwrap();
        let profile = parent.join("profile");
        assert!(erase(&profile).is_err());
        assert!(prepare(&profile).is_err());
        std::fs::remove_file(&parent).unwrap();
        std::fs::create_dir(&parent).unwrap();
        std::os::unix::fs::symlink(&outside, &profile).unwrap();
        assert!(prepare(&profile).is_err());
        assert!(erase(&profile).is_err());
        std::fs::remove_file(&profile).unwrap();
        prepare(&profile).unwrap();
        std::os::unix::fs::symlink(&outside, profile.join("link")).unwrap();
        erase(&profile).unwrap();
        erase(&profile).unwrap();
        assert!(!profile.exists());
        assert!(outside.join("profile").is_dir());
        assert!(!remove(Profile::Original));
    }

    #[test]
    fn clearing_cache_leaves_every_kind_of_site_storage_alone() {
        let cache = types(BrowserData::Cache);
        let sites = types(BrowserData::Sites);
        assert_eq!(
            cache,
            WebsiteDataTypes::MEMORY_CACHE | WebsiteDataTypes::DISK_CACHE
        );
        assert!(!sites.intersects(cache));
        assert!(sites.contains(
            WebsiteDataTypes::COOKIES
                | WebsiteDataTypes::SESSION_STORAGE
                | WebsiteDataTypes::LOCAL_STORAGE
                | WebsiteDataTypes::INDEXEDDB_DATABASES
                | WebsiteDataTypes::SERVICE_WORKER_REGISTRATIONS
                | WebsiteDataTypes::DOM_CACHE
        ));
    }

    #[test]
    fn tabs_share_a_session_whose_other_sites_keep_cookies_while_one_is_developed() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let cache = root.path().join("cache");
        let browser = shared_session(&data, &cache).unwrap();
        let private = Storage::Shared(Profile::Incognito);
        let next_tab = session(private).unwrap();
        assert_eq!(next_tab, session(private).unwrap());
        assert!(next_tab.is_ephemeral());
        release(Profile::Incognito);
        assert_ne!(next_tab, session(private).unwrap());
        let frame = session(Storage::None).unwrap();
        let rendered_page = session(Storage::None).unwrap();

        assert_ne!(browser, next_tab);
        assert!(!browser.is_ephemeral());
        assert!(data.is_dir() && cache.is_dir());
        assert!(frame.is_ephemeral() && rendered_page.is_ephemeral());
        assert_ne!(frame, rendered_page);
        assert_ne!(frame, browser);

        // Here, since WebKit aborts when two tests use it from their threads.
        let policy = || {
            let cookies = browser.cookie_manager().unwrap();
            let asked = cookies.accept_policy_future();
            glib::MainContext::default().block_on(asked).unwrap()
        };
        assert_eq!(policy(), CookieAcceptPolicy::NoThirdParty);

        let _other = Developed::new(next_tab);
        let one = Developed::new(browser.clone());
        let two = Developed::new(browser.clone());
        assert_eq!(policy(), CookieAcceptPolicy::Always);
        drop(one);
        assert_eq!(policy(), CookieAcceptPolicy::Always);
        drop(two);
        assert_eq!(policy(), CookieAcceptPolicy::NoThirdParty);

        SHARED.with_borrow_mut(|stores| stores.insert(Profile::Original, browser.clone()));
        release(Profile::Original);
        assert!(
            SHARED.with_borrow(|stores| !stores.contains_key(&Profile::Original)
                && stores.contains_key(&Profile::Incognito))
        );
        release(Profile::Incognito);
    }
}
