//! WebKit website data for browser tabs and isolated page previews.

use std::cell::RefCell;

use gtk::glib;
use webkit6::{CookiePersistentStorage, NetworkSession};

use super::super::Storage;

thread_local! {
    static SHARED: RefCell<Option<NetworkSession>> = const { RefCell::new(None) };
}

pub(super) fn session(storage: Storage) -> Option<NetworkSession> {
    match storage {
        Storage::Shared => SHARED.with(|shared| {
            let mut shared = shared.borrow_mut();
            if let Some(session) = shared.as_ref() {
                return Some(session.clone());
            }
            let data = glib::user_data_dir().join("tern/preview");
            let cache = glib::user_cache_dir().join("tern/preview");
            let cookies = data.join("cookies.sqlite");
            let session = persistent(data.to_str()?, cache.to_str()?, cookies.to_str()?)?;
            *shared = Some(session.clone());
            Some(session)
        }),
        Storage::None => Some(deny_downloads(NetworkSession::new_ephemeral())),
    }
}

fn persistent(data: &str, cache: &str, cookies: &str) -> Option<NetworkSession> {
    std::fs::create_dir_all(data).ok()?;
    std::fs::create_dir_all(cache).ok()?;
    let session = NetworkSession::new(Some(data), Some(cache));
    // WebKit keeps cookies in memory until explicitly given a cookie store.
    session
        .cookie_manager()?
        .set_persistent_storage(cookies, CookiePersistentStorage::Sqlite);
    Some(deny_downloads(session))
}

fn deny_downloads(session: NetworkSession) -> NetworkSession {
    // The preview has no download UI. One handler covers all views in a session.
    session.connect_download_started(|_, download| download.cancel());
    session
}
