//! WebKitGTK's temporary and persistent sessions share one network process.
//! A temporary view can resume a tab's TLS connection without another check.
//! Block that host in those views before the tab can create a TLS ticket.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;
use webkit6::{UserContentFilter, UserContentFilterStore, WebView, prelude::*};

thread_local! {
    static VIEWS: RefCell<Vec<glib::WeakRef<WebView>>> = const { RefCell::new(Vec::new()) };
    static FILTERS: RefCell<HashMap<u64, UserContentFilter>> = RefCell::default();
    static NEXT: Cell<u64> = const { Cell::new(0) };
}

pub(super) fn attach(view: &WebView) -> Option<()> {
    let scripts = view.user_content_manager()?;
    FILTERS.with_borrow(|filters| {
        for filter in filters.values() {
            scripts.add_filter(filter);
        }
    });
    VIEWS.with_borrow_mut(|views| {
        views.retain(|view| view.upgrade().is_some());
        views.push(view.downgrade());
    });
    Some(())
}

fn views() -> Vec<WebView> {
    VIEWS.with_borrow(|views| views.iter().filter_map(glib::WeakRef::upgrade).collect())
}

fn rules(host: &str) -> Option<Vec<u8>> {
    let mut escaped = String::new();
    for c in host.chars() {
        match c {
            '.' | '[' | ']' => escaped.push('\\'),
            '-' | '_' | ':' => {}
            c if c.is_ascii_alphanumeric() => {}
            _ => return None,
        }
        escaped.push(c);
    }
    // WebKit allows the leaf on every port. A second port can issue a
    // resumable ticket too. Match only that host, including URLs with userinfo.
    let rules = ["https", "wss"].map(|scheme| {
        serde_json::json!({
            "trigger": { "url-filter": format!("^{scheme}://([^/]*@)?{escaped}[:/]") },
            "action": { "type": "block" }
        })
    });
    serde_json::to_vec(&rules).ok()
}

pub(super) struct Guard(Option<u64>);

impl Guard {
    pub async fn prepare(host: &str) -> Option<Self> {
        glib::future_with_timeout(Duration::from_secs(3), Self::install(host))
            .await
            .ok()?
    }

    async fn install(host: &str) -> Option<Self> {
        let scratch = tempfile::tempdir().ok()?;
        let store = UserContentFilterStore::new(scratch.path().to_str()?);
        let id = NEXT.get();
        NEXT.set(id.checked_add(1)?);
        let rule = glib::Bytes::from_owned(rules(host)?);
        let filter = store.save_future(&format!("tern-{id}"), &rule).await.ok()?;
        let guard = Self(Some(id));
        FILTERS.with_borrow_mut(|filters| filters.insert(id, filter.clone()));
        let existing = views();
        for view in &existing {
            view.user_content_manager()?.add_filter(&filter);
        }
        // Wait for a round trip through each running web process. A page
        // that cannot answer in time prevents granting this exception.
        for view in existing {
            view.evaluate_javascript_future("0", Some(super::TERN_WORLD), None)
                .await
                .ok()?;
        }
        Some(guard)
    }

    pub fn keep(mut self) {
        self.0 = None;
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(id) = self.0
            && let Some(filter) = FILTERS.with_borrow_mut(|filters| filters.remove(&id))
        {
            for view in views() {
                if let Some(scripts) = view.user_content_manager() {
                    scripts.remove_filter(&filter);
                }
            }
        }
    }
}

pub(super) fn released() {
    let ids: Vec<_> = FILTERS.with_borrow(|filters| filters.keys().copied().collect());
    for id in ids {
        drop(Guard(Some(id)));
    }
}

#[cfg(test)]
#[test]
fn filters_cover_both_secure_schemes_and_match_literal_host_boundaries() {
    for (host, escaped) in [
        ("dev.test", r"dev\.test"),
        ("[::1]", r"\[::1\]"),
        ("127.0.0.1", r"127\.0\.0\.1"),
    ] {
        let rules: serde_json::Value = serde_json::from_slice(&rules(host).unwrap()).unwrap();
        for (index, scheme) in ["https", "wss"].into_iter().enumerate() {
            assert_eq!(
                rules[index]["trigger"]["url-filter"],
                format!("^{scheme}://([^/]*@)?{escaped}[:/]")
            );
            assert_eq!(rules[index]["action"]["type"], "block");
        }
    }
    assert!(rules("bad.*").is_none());
}
