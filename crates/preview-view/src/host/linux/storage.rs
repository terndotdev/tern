//! WebKit website data for browser tabs and isolated page previews.

use std::cell::RefCell;
use std::path::Path;

use gtk::glib;
use webkit6::{CookiePersistentStorage, NetworkSession};

use super::super::Storage;

thread_local! {
    static SHARED: RefCell<Option<NetworkSession>> = const { RefCell::new(None) };
}

pub(super) fn session(storage: Storage) -> Option<NetworkSession> {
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
    fn browser_tabs_reuse_their_session_and_private_views_get_fresh_sessions() {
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
    }
}
