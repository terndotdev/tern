//! WebKitGTK's temporary and persistent sessions share one network process.
//! Another profile or an inline page can resume TLS without another check.
//! Block that host in those views before the tab can create a TLS ticket.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;
use tern_preview::profiles::Profile;
use webkit6::NetworkSession;
use webkit6::{UserContentFilter, UserContentFilterStore, WebView, prelude::*};

thread_local! {
    static VIEWS: RefCell<Vec<glib::WeakRef<WebView>>> = const { RefCell::new(Vec::new()) };
    static FILTERS: RefCell<HashMap<u64, Filter>> = RefCell::default();
    static NEXT: Cell<u64> = const { Cell::new(0) };
}

// Compare the native session, not just the profile ID. A new private session
// must not inherit the previous one's tickets while the process is alive.
struct Filter {
    profile: Profile,
    owner: glib::WeakRef<NetworkSession>,
    rule: UserContentFilter,
}

impl Filter {
    fn applies(&self, view: &WebView) -> bool {
        self.owner
            .upgrade()
            .is_none_or(|owner| view.network_session().as_ref() != Some(&owner))
    }
}

pub(super) fn attach(view: &WebView) -> Option<()> {
    let scripts = view.user_content_manager()?;
    FILTERS.with_borrow(|filters| {
        for filter in filters.values() {
            if filter.applies(view) {
                scripts.add_filter(&filter.rule);
            }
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
    pub async fn prepare(host: &str, profile: Profile, owner: &NetworkSession) -> Option<Self> {
        glib::future_with_timeout(Duration::from_secs(3), Self::install(host, profile, owner))
            .await
            .ok()?
    }

    async fn install(host: &str, profile: Profile, owner: &NetworkSession) -> Option<Self> {
        let scratch = tempfile::tempdir().ok()?;
        let store = UserContentFilterStore::new(scratch.path().to_str()?);
        let id = NEXT.get();
        NEXT.set(id.checked_add(1)?);
        let rule = glib::Bytes::from_owned(rules(host)?);
        let filter = store.save_future(&format!("tern-{id}"), &rule).await.ok()?;
        let guard = Self(Some(id));
        let entry = Filter {
            profile,
            owner: owner.downgrade(),
            rule: filter.clone(),
        };
        let existing: Vec<_> = views()
            .into_iter()
            .filter(|view| entry.applies(view))
            .collect();
        FILTERS.with_borrow_mut(|filters| filters.insert(id, entry));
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
                if filter.applies(&view)
                    && let Some(scripts) = view.user_content_manager()
                {
                    scripts.remove_filter(&filter.rule);
                }
            }
        }
    }
}

pub(super) fn released(profile: Profile) {
    let ids: Vec<_> = FILTERS.with_borrow(|filters| {
        filters
            .iter()
            .filter_map(|(&id, f)| (f.profile == profile).then_some(id))
            .collect()
    });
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
