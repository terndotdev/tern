//! A native back/forward list goes away with its web view. Keep a bounded
//! list of the pages we saw, without replaying visits to rebuild that list.

use super::*;

const LIMIT: usize = 64;

#[derive(Default)]
pub(super) struct History {
    pages: Vec<Target>,
    index: usize,
    /// Before the first discard the browser still owns the whole list.
    restored: bool,
    moving: bool,
    native_only: bool,
}

impl History {
    pub(super) fn discard(&mut self) {
        self.restored = true;
        self.moving = true;
    }

    /// Even after leaving a POST result the user can return to it. Never
    /// turn that entry into a GET or keep the body to replay it ourselves.
    pub(super) fn keep_native(&mut self) {
        *self = Self {
            native_only: true,
            ..Self::default()
        };
    }

    pub(super) fn visit(&mut self, page: Target, navigation: &Navigation) {
        if self.moving
            && let Some(current) = self.pages.get_mut(self.index)
        {
            *current = page;
        } else if self.pages.get(self.index) != Some(&page) {
            // A swipe or history.back() bypasses our buttons. A new visit
            // would have removed all forward entries.
            if navigation.can_go_forward
                && let Some(index) = self.pages.iter().rposition(|known| known == &page)
            {
                self.index = index;
                return;
            }
            self.pages.truncate(self.index + 1);
            if self.pages.len() == LIMIT {
                self.pages.remove(0);
            }
            self.index = self.pages.len();
            self.pages.push(page);
        }
        self.moving = false;
    }

    pub(super) fn buttons(&self, navigation: &mut Navigation) {
        if self.restored {
            navigation.can_go_back = self.index > 0;
            navigation.can_go_forward = self.index + 1 < self.pages.len();
        }
    }

    pub(super) fn step(&mut self, forward: bool) -> Option<Target> {
        let index = if forward {
            self.index + 1
        } else {
            self.index.checked_sub(1)?
        };
        let page = self.pages.get(index)?;
        self.index = index;
        self.moving = true;
        self.restored.then(|| page.clone())
    }

    pub(super) fn new_load(&mut self) {
        self.moving = false;
    }
}

impl Session {
    /// A page that can be loaded again without giving it any new file access.
    /// A blob URL belongs to this web view alone, so keep that view instead.
    pub fn resume_target(&self) -> Option<Target> {
        if self.history.native_only {
            return None;
        }
        let target = self.target.as_ref()?;
        let Some(url) = self.page_url() else {
            return Some(target.clone());
        };
        if url == target.address() {
            return Some(target.clone());
        }
        self.reachable(url)
    }

    /// What loads `url`, an address the page has or names. A file is one its
    /// page may read, by its path alone.
    pub(super) fn reachable(&self, url: &str) -> Option<Target> {
        let parsed = url::Url::parse(url).ok()?;
        match parsed.scheme() {
            "http" | "https" => Some(Target::Web(url.to_owned())),
            "file" => {
                // A file grant represents a path, not its query or fragment.
                if parsed.query().is_some() || parsed.fragment().is_some() {
                    return None;
                }
                let root = self.target.as_ref()?.file_root()?;
                let path = crate::address::file_path(url)?;
                let place = crate::address::Place {
                    folder: Some(root),
                    this_mac: true,
                };
                let file = crate::address::open_file(&path, place).ok()?;
                (file.file_root() == Some(root)).then_some(file)
            }
            _ => None,
        }
    }

    fn travel(&mut self, forward: bool) {
        self.failure = None;
        self.leave_load();
        if let Some(target) = self.history.step(forward) {
            self.history.buttons(&mut self.navigation);
            self.load(target);
            self.history.moving = true;
        } else {
            self.call(if forward { Call::Forward } else { Call::Back });
        }
    }

    pub fn go_back(&mut self) {
        if self.navigation.can_go_back {
            self.travel(false);
        }
    }

    pub fn go_forward(&mut self) {
        if self.navigation.can_go_forward {
            self.travel(true);
        }
    }
}
