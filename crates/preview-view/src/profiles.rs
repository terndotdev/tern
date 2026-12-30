//! One browser profile can have tabs in several threads and windows. A
//! sleeping tab still owns its session, even after it drops its web view.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::sync::LazyLock;

use gpui_kit::{App, Global};
use tern_preview::profiles::{Catalog, Profile, Profiles};

use crate::{host, text::t};

#[derive(Default)]
pub(crate) struct Book {
    list: Profiles,
    failed: bool,
    pub busy: HashSet<Profile>,
}
impl Global for Book {}

pub(crate) fn init(cx: &mut App) {
    #[cfg(windows)]
    host::retry_private(cx);
    let list = Catalog::here().and_then(|catalog| catalog.load().ok());
    cx.set_global(Book {
        failed: list.is_none(),
        list: list.unwrap_or_default(),
        ..Default::default()
    });
}

pub(crate) fn failed(cx: &App) -> bool {
    cx.try_global::<Book>().is_some_and(|book| book.failed)
}

pub(crate) fn list(cx: &App) -> &Profiles {
    static EMPTY: LazyLock<Profiles> = LazyLock::new(Profiles::default);
    cx.try_global::<Book>().map_or(&EMPTY, |book| &book.list)
}

pub(crate) fn save(next: Profiles, cx: &mut App) -> bool {
    let Some(catalog) = Catalog::here() else {
        return false;
    };
    if failed(cx) || catalog.save(list(cx), &next).is_err() {
        return false;
    }
    cx.default_global::<Book>().list = next;
    cx.refresh_windows();
    true
}

pub(crate) fn label(id: Profile, cx: &App) -> &str {
    match id {
        Profile::Original => t(cx).original,
        Profile::Incognito => t(cx).incognito,
        Profile::Named(_) => list(cx).name(id).unwrap_or(t(cx).unavailable),
    }
}

pub(crate) fn available(id: Profile, cx: &App) -> bool {
    !failed(cx)
        && list(cx).available(id)
        && (!matches!(id, Profile::Named(_)) || host::supports_named())
}

thread_local! {
    static OPEN: RefCell<HashMap<Profile, Weak<Life>>> = RefCell::default();
}

pub(crate) struct Life(pub Profile);

impl Life {
    pub fn find(id: Profile) -> Option<Rc<Self>> {
        OPEN.with_borrow(|open| open.get(&id).and_then(Weak::upgrade))
    }

    pub fn tab(id: Profile) -> Rc<Self> {
        Self::find(id).unwrap_or_else(|| {
            let life = Rc::new(Self(id));
            OPEN.with_borrow_mut(|open| open.insert(id, Rc::downgrade(&life)));
            life
        })
    }
}

impl Drop for Life {
    fn drop(&mut self) {
        OPEN.with_borrow_mut(|open| open.remove(&self.0));
        if self.0 == Profile::Incognito {
            host::forget_private();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_last_tab_or_window_ends_the_private_session() {
        let private = Profile::Incognito;
        let tab = Life::tab(private);
        let decisions = tern_preview::access::Decisions::for_profile(private);
        let popup = tab.clone();
        let other = Life::tab(private);
        assert!(Rc::ptr_eq(&tab, &other));
        let closing = Rc::downgrade(&tab);
        drop((tab, other));
        assert!(closing.upgrade().is_some());
        assert!(decisions.active());
        drop(popup);
        assert!(Life::find(private).is_none());
        assert!(!decisions.active());
        let _new = Life::tab(private);
        assert!(closing.upgrade().is_none());
    }
}
