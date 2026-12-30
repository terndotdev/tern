//! WebKit website data for browser tabs and isolated page previews.

use std::cell::{Cell, RefCell};
use std::path::Path;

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
    static SHARED: RefCell<Option<NetworkSession>> = const { RefCell::new(None) };
    static DEVELOPED: Cell<usize> = const { Cell::new(0) };
}

/// Held by each tab that shows a page a person is developing, or is about to.
/// While there is one, WebKit keeps the cookies another site sets from inside a
/// page, such as an API's or a sign-in's, which it refuses otherwise. It has one
/// policy for the whole session, so the other tabs keep them meanwhile too.
pub(super) struct Developed(NetworkSession);

impl Developed {
    /// None when `view` is not a tab, or `url` is of the wide web, where the
    /// same cookies let one site follow a person through others.
    pub(super) fn page(view: &WebView, url: &str) -> Option<Self> {
        let session = view.network_session()?;
        (!session.is_ephemeral() && is_local_url(url)).then(|| Self::new(session))
    }

    fn new(session: NetworkSession) -> Self {
        DEVELOPED.set(DEVELOPED.get() + 1);
        let developed = Self(session);
        developed.apply();
        developed
    }

    fn apply(&self) {
        if let Some(cookies) = self.0.cookie_manager() {
            cookies.set_accept_policy(match DEVELOPED.get() {
                0 => CookieAcceptPolicy::NoThirdParty,
                _ => CookieAcceptPolicy::Always,
            });
        }
    }
}

impl Drop for Developed {
    fn drop(&mut self) {
        DEVELOPED.set(DEVELOPED.get() - 1);
        self.apply();
    }
}

/// WebKitGTK has no inverse to allow_tls_certificate_for_host. New views
/// must get a new session, including the next one opened from a blank tab.
pub(super) fn forget_certificates() {
    SHARED.take();
}

pub(super) fn session(storage: Storage) -> Option<NetworkSession> {
    if storage == Storage::Shared && super::reset::blocked() {
        return None;
    }
    match storage {
        Storage::Shared => SHARED.with(|shared| {
            let data = glib::user_data_dir().join("tern/preview");
            let cache = glib::user_cache_dir().join("tern/preview");
            shared_session(&mut shared.borrow_mut(), &data, &cache)
        }),
        Storage::None => Some(deny_downloads(NetworkSession::new_ephemeral())),
    }
}

fn shared_session(
    shared: &mut Option<NetworkSession>,
    data: &Path,
    cache: &Path,
) -> Option<NetworkSession> {
    if let Some(session) = shared.as_ref() {
        return Some(session.clone());
    }
    let cookies = data.join("cookies.sqlite");
    std::fs::create_dir_all(data).ok()?;
    std::fs::create_dir_all(cache).ok()?;
    let session = NetworkSession::new(Some(data.to_str()?), Some(cache.to_str()?));
    // WebKit keeps cookies in memory until explicitly given a cookie store.
    session
        .cookie_manager()?
        .set_persistent_storage(cookies.to_str()?, CookiePersistentStorage::Sqlite);
    let session = deny_downloads(session);
    *shared = Some(session.clone());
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
        let mut shared = None;

        let browser = shared_session(&mut shared, &data, &cache).unwrap();
        let next_tab = shared_session(&mut shared, &data, &cache).unwrap();
        let frame = session(Storage::None).unwrap();
        let rendered_page = session(Storage::None).unwrap();

        assert_eq!(browser, next_tab);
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

        let one = Developed::new(browser.clone());
        let two = Developed::new(browser.clone());
        assert_eq!(policy(), CookieAcceptPolicy::Always);
        drop(one);
        assert_eq!(policy(), CookieAcceptPolicy::Always);
        drop(two);
        assert_eq!(policy(), CookieAcceptPolicy::NoThirdParty);

        SHARED.set(shared);
        forget_certificates();
        let fresh = SHARED
            .with_borrow_mut(|shared| shared_session(shared, &data, &cache))
            .unwrap();
        assert_ne!(fresh, browser);
        forget_certificates();
    }
}
