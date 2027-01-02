//! The views of the pages over the conversation, and where the keys were before each
//! opened. Which pages there are and which lies over which, the state says.

use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::{App, AppContext as _, Entity, FocusHandle, Focusable as _, Subscription, Window};
use tern_backup_view::BackupView;
use tern_core::Unique;
use tern_listings_view::content::Content as ListingContent;
use tern_listings_view::link_menu::LinkMenu;
use tern_providers_view::content::Content as ProvidersContent;
use tern_scheduled::workflows::doing::FormAnswer;
use tern_scheduled_view::content::Content as Tasks;
use tern_scheduled_view::workflows::{Content, Link, WorkflowsPage};
use tern_sidebar_view::archive::ArchivePage;
use tern_usage_view::content::Content as UsageContent;
use tern_usage_view::page::UsagePage;
use tokio::sync::oneshot;

use crate::settings_page::SettingsPage;
use crate::settings_page::given::Given;
use crate::state::{Layer, LayerId};
use crate::workspace::listings::Listing;

pub(in crate::workspace) struct Pages {
    layers: Layers<LayerId, FocusHandle>,
    archive: Option<(LayerId, Entity<ArchivePage>)>,
    listing: Option<(LayerId, Listing)>,
    /// What that page shows of the window.
    pub(in crate::workspace) listing_content: Entity<ListingContent>,
    /// It is also here while a thread that it led to has its place.
    workflows: Option<(LayerId, Entity<WorkflowsPage>)>,
    /// What that page and the bar over a step show.
    pub(in crate::workspace) workflows_content: Entity<Content>,
    /// Their way to it and to the workspace while the server it names is on screen. Made as
    /// there is first something to show.
    pub(in crate::workspace) workflows_link: Option<Rc<Link>>,
    settings: Option<(LayerId, Entity<SettingsPage>, Subscription)>,
    /// What that page goes by of the window.
    pub(in crate::workspace) given: Entity<Given>,
    /// Its section that backs tern up. An export goes on when the settings close.
    pub(in crate::workspace) backup: Entity<BackupView>,
    /// What the settings show of the providers and their accounts, and so do the limits in the
    /// thread panel and the notice of a run that a limit stopped.
    pub(in crate::workspace) providers: Entity<ProvidersContent>,
    /// The scheduled tasks of the server on screen and what one can be made of, for the
    /// settings, the forms of the workflows and the messages that a task sent.
    pub(in crate::workspace) tasks: Entity<Tasks>,
    usage: Option<(LayerId, Entity<UsagePage>)>,
    /// What that page and its dialogs show of the window.
    pub(in crate::workspace) usage_content: Entity<UsageContent>,
    /// The menu of a link on the listing, which goes with it, by a number of its own.
    pub(in crate::workspace) link_menu: Option<(Unique, LinkMenu)>,
    /// The forms of the page of the workflows that wait for an answer, by the number the state
    /// has for each.
    pub(in crate::workspace) forms: HashMap<Unique, oneshot::Sender<FormAnswer>>,
    /// Set as a page that closes gives the keys back while the sidebar is hidden, where they
    /// may have been. Only the next frame shows whether that is still there.
    pub(in crate::workspace) given_back: bool,
}

/// The view of a page that opens.
pub(in crate::workspace) enum PageView {
    Archive(Entity<ArchivePage>),
    Listing(Listing),
    Workflows(Entity<WorkflowsPage>),
    Settings(Entity<SettingsPage>, Subscription),
    Usage(Entity<UsagePage>),
}

/// Where the keys were.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::workspace) struct Before<Page = LayerId, Focus = FocusHandle> {
    pub(in crate::workspace) focus: Focus,
    /// The page that this is on, which takes it along as it closes.
    pub(in crate::workspace) on: Option<Page>,
}

/// The open pages, the lowest first, each with where the keys go back to as it closes.
struct Layers<Page, Focus> {
    open: Vec<(Page, Option<Before<Page, Focus>>)>,
    /// Where the keys were before what closed last, until someone has the window and gives
    /// them back.
    left: Option<Option<Before<Page, Focus>>>,
}

impl<Page: Copy + PartialEq, Focus: Clone> Layers<Page, Focus> {
    fn new() -> Self {
        Self {
            open: Vec::new(),
            left: None,
        }
    }

    /// Lets go of the pages that `open` does not name. Where the keys would go back to one
    /// of them, they go where it would have given them.
    fn keep(&mut self, open: impl Fn(Page) -> bool) {
        let mut left = None;
        for at in 0..self.open.len() {
            let (id, before) = self.open[at].clone();
            if open(id) {
                continue;
            }
            for (_, other) in &mut self.open {
                if other.as_ref().is_some_and(|other| other.on == Some(id)) {
                    other.clone_from(&before);
                }
            }
            // Of several that close together, the lowest was there first.
            left.get_or_insert(before);
        }
        self.open.retain(|(id, _)| open(*id));
        self.left = left.or(self.left.take());
    }

    /// Notes that the page `id` opened and where the keys were `before`. `order` has the
    /// open pages as they lie now.
    fn opened(&mut self, id: Page, before: Option<Before<Page, Focus>>, order: &[Page]) {
        self.open.push((id, before));
        let place = |(id, _): &(Page, _)| order.iter().position(|open| open == id);
        self.open.sort_by_key(place);
    }

    fn has(&self, id: Page) -> bool {
        self.open.iter().any(|(open, _)| *open == id)
    }
}

impl Pages {
    pub(in crate::workspace) fn new(
        providers: Entity<ProvidersContent>,
        tasks: Entity<Tasks>,
        usage_content: Entity<UsageContent>,
        listing_content: Entity<ListingContent>,
        given: Entity<Given>,
        cx: &mut App,
    ) -> Self {
        Self {
            layers: Layers::new(),
            archive: None,
            listing: None,
            listing_content,
            workflows: None,
            workflows_content: cx.new(|_| Content::default()),
            workflows_link: None,
            settings: None,
            backup: crate::backup::view(given.clone(), cx),
            given,
            providers,
            tasks,
            usage: None,
            usage_content,
            link_menu: None,
            forms: HashMap::new(),
            given_back: false,
        }
    }

    /// Drops the views of the pages that are not among `layers`, but for the one of the
    /// `workflows`, which can wait behind a thread.
    pub(in crate::workspace) fn keep(
        &mut self,
        layers: &[(Layer, LayerId)],
        workflows: Option<LayerId>,
    ) {
        let is_open = |id: LayerId| layers.iter().any(|(_, open)| *open == id);
        self.layers.keep(is_open);
        self.archive.take_if(|(id, _)| !is_open(*id));
        if self.listing.take_if(|(id, _)| !is_open(*id)).is_some() {
            self.link_menu = None;
        }
        self.workflows.take_if(|(id, _)| workflows != Some(*id));
        self.settings.take_if(|(id, ..)| !is_open(*id));
        self.usage.take_if(|(id, _)| !is_open(*id));
    }

    pub(in crate::workspace) fn answer_form(&mut self, form: Unique, answer: FormAnswer) {
        if let Some(waits) = self.forms.remove(&form) {
            // It can have closed meanwhile.
            let _ = waits.send(answer);
        }
    }

    pub(in crate::workspace) fn has_opened(&self, id: LayerId) -> bool {
        self.layers.has(id)
    }

    /// Notes where the keys were `before` the page `id` opened, which `layers` has now.
    pub(in crate::workspace) fn opened(
        &mut self,
        id: LayerId,
        before: Option<Before>,
        layers: &[(Layer, LayerId)],
    ) {
        let order: Vec<_> = layers.iter().map(|(_, id)| *id).collect();
        self.layers.opened(id, before, &order);
    }

    pub(in crate::workspace) fn insert(&mut self, id: LayerId, view: PageView) {
        match view {
            PageView::Archive(page) => self.archive = Some((id, page)),
            PageView::Listing(page) => self.listing = Some((id, page)),
            PageView::Workflows(page) => self.workflows = Some((id, page)),
            PageView::Settings(page, events) => self.settings = Some((id, page, events)),
            PageView::Usage(page) => self.usage = Some((id, page)),
        }
    }

    /// Where the keys were before what closed last. `None` where nothing closed since this
    /// was asked last.
    pub(in crate::workspace) fn take_left(&mut self) -> Option<Option<Before>> {
        self.layers.left.take()
    }

    /// Has the pages that are open go back to the window itself, as what had the keys before
    /// them is not drawn any more.
    pub(in crate::workspace) fn forget_before(&mut self) {
        self.layers
            .open
            .iter_mut()
            .for_each(|(_, before)| *before = None);
        self.layers.left = None;
    }

    pub(in crate::workspace) fn has_left(&self) -> bool {
        self.layers.left.is_some()
    }

    /// Where the keys are now.
    pub(in crate::workspace) fn focused(&self, window: &Window, cx: &App) -> Option<Before> {
        let focus = window.focused(cx)?;
        let has = |page: FocusHandle| page.contains_focused(window, cx);
        let archive = self.archive.as_ref();
        let archive = archive.filter(|(_, page)| has(page.focus_handle(cx)));
        let listing = self.listing.as_ref();
        let listing = listing.filter(|(_, page)| has(page.focus_handle(cx)));
        let workflows = self.workflows.as_ref();
        let workflows = workflows.filter(|(_, page)| page.read(cx).has_focus(window, cx));
        let settings = self.settings.as_ref();
        let settings = settings.filter(|(_, page, _)| page.read(cx).has_focus(window, cx));
        let usage = self.usage.as_ref();
        let usage = usage.filter(|(_, page)| has(page.read(cx).focus_handle().clone()));
        let on = [
            archive.map(|(id, _)| *id),
            listing.map(|(id, _)| *id),
            workflows.map(|(id, _)| *id),
            settings.map(|(id, ..)| *id),
            usage.map(|(id, _)| *id),
        ];
        let on = on.into_iter().flatten().next();
        Some(Before { focus, on })
    }

    pub(in crate::workspace) fn archive(&self) -> Option<&Entity<ArchivePage>> {
        self.archive.as_ref().map(|(_, page)| page)
    }

    pub(in crate::workspace) fn listing(&self) -> Option<&Listing> {
        self.listing.as_ref().map(|(_, page)| page)
    }

    /// The page of the workflows, whether it is open or a thread has its place.
    pub(in crate::workspace) fn workflows(&self) -> Option<&Entity<WorkflowsPage>> {
        self.workflows.as_ref().map(|(_, page)| page)
    }

    pub(in crate::workspace) fn settings(&self) -> Option<&Entity<SettingsPage>> {
        self.settings.as_ref().map(|(_, page, _)| page)
    }

    pub(in crate::workspace) fn usage(&self) -> Option<&Entity<UsagePage>> {
        self.usage.as_ref().map(|(_, page)| page)
    }

    /// Whether each page of `layers` has its view, and there is no other.
    pub(in crate::workspace) fn match_layers(&self, layers: &[(Layer, LayerId)]) -> bool {
        let views = [
            self.archive.as_ref().map(|(id, _)| *id),
            self.listing.as_ref().map(|(id, _)| *id),
            self.workflows.as_ref().map(|(id, _)| *id),
            self.settings.as_ref().map(|(id, ..)| *id),
            self.usage.as_ref().map(|(id, _)| *id),
        ];
        let noted = self.layers.open.iter().map(|(id, _)| *id);
        let ids = || layers.iter().map(|(_, id)| *id);
        noted.eq(ids()) && ids().all(|id| views.contains(&Some(id)))
    }
}

#[cfg(test)]
mod tests;
