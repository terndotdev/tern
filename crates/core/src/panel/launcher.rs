//! What the panel offers to open, as upstream's `RightPanelEmptyState` and
//! the "+" after its tabs do (`apps/web/src/components/RightPanelTabs.tsx`):
//! each surface in upstream's order with its key, and why one cannot open
//! on the screen the user is on.

use super::{ToolLayout, ToolTab};

/// A surface the launcher opens.
///
/// Upstream also offers a side chat (S). It joins as a variant here, in
/// upstream's place in [`Surface::ORDER`] with upstream's key, once the
/// panel can show it as its own kind of tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Surface {
    /// A new browser tab, upstream's "Browser".
    Browser,
    /// A new terminal of the thread as a panel tab, upstream's "Terminal".
    Terminal,
    /// A new subagent of the thread, which the user starts. tern's own;
    /// upstream's subagents come only from the agent.
    Subagent,
    Tool(ToolTab),
    /// A window of another Mac app, mirrored. tern's own; upstream has none.
    MacApp,
}

impl Surface {
    /// Every surface, in the order the launcher lists them: upstream's
    /// order, with tern's own tools beside their nearest upstream item.
    pub const ORDER: [Surface; 11] = [
        Surface::Browser,
        Surface::Terminal,
        Surface::Subagent,
        Surface::Tool(ToolTab::Search),
        Surface::Tool(ToolTab::Explorer),
        Surface::Tool(ToolTab::Changes),
        Surface::Tool(ToolTab::SourceControl),
        Surface::Tool(ToolTab::PullRequest),
        Surface::Tool(ToolTab::Device),
        Surface::MacApp,
        Surface::Tool(ToolTab::Docker),
    ];

    /// The letter that opens it while the launcher shows: upstream's where
    /// upstream has the item, else one from its name upstream leaves free.
    pub fn shortcut(self) -> char {
        match self {
            Surface::Browser => 'B',
            Surface::Terminal => 'T',
            // U for subagent; S is upstream's side chat.
            Surface::Subagent => 'U',
            Surface::Tool(ToolTab::Search) => 'E',
            Surface::Tool(ToolTab::Changes) => 'D',
            Surface::Tool(ToolTab::SourceControl) => 'G',
            Surface::Tool(ToolTab::PullRequest) => 'P',
            // Upstream's "Device", M for mobile.
            Surface::Tool(ToolTab::Device) => 'M',
            Surface::Tool(ToolTab::Docker) => 'O',
            Surface::Tool(ToolTab::Explorer) => 'F',
            // A for app; M is the device's.
            Surface::MacApp => 'A',
        }
    }
}

/// Why a surface cannot open here, as upstream's `SURFACE_UNAVAILABLE_HINTS`
/// say it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unavailable {
    /// It is about a thread, and none is on screen.
    NoThread,
    /// It works in a folder, and the screen has none.
    NoProject,
    /// The folder is not a Git repository.
    NotGit,
    /// The thread's branch has no pull request.
    NoPullRequest,
    /// The server runs on another machine, which the local CLI cannot see.
    NotThisMac,
    /// The thread on screen is a side chat, which starts no subagents.
    SideChat,
}

/// What the screen the user is on has, which decides what can open.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Place {
    /// A thread of a server is on screen, not a draft.
    pub thread: bool,
    /// That thread is a side chat.
    pub side_chat: bool,
    /// The screen has a folder: the thread's worktree or project folder.
    pub folder: bool,
    /// Whether that folder is a Git repository, once it was read. Unread
    /// counts as one, as upstream does until its status comes.
    pub git_repo: Option<bool>,
    /// The thread's branch has a pull request.
    pub pull_request: bool,
    /// The server runs on this Mac.
    pub this_mac: bool,
    /// tern can mirror another app's window, as it can on macOS.
    pub mac_apps: bool,
    /// tern has a web view to show a page in, as it has on macOS.
    pub browser: bool,
}

/// A surface the launcher lists, and why it cannot open, if it cannot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Offer {
    pub surface: Surface,
    pub unavailable: Option<Unavailable>,
}

impl Offer {
    pub fn available(&self) -> bool {
        self.unavailable.is_none()
    }
}

/// What the launcher lists at `place`, in [`Surface::ORDER`]. A tool the
/// user hid is left out, since the panel does not open it, and so are the
/// Mac app where tern cannot mirror one and the browser where it has no web
/// view.
pub fn offers(place: &Place, layout: &ToolLayout) -> Vec<Offer> {
    Surface::ORDER
        .into_iter()
        .filter(|surface| match surface {
            Surface::Tool(tool) => !layout.is_hidden(*tool),
            Surface::MacApp => place.mac_apps,
            Surface::Browser => place.browser,
            Surface::Terminal | Surface::Subagent => true,
        })
        .map(|surface| Offer {
            surface,
            unavailable: unavailable(surface, place),
        })
        .collect()
}

fn unavailable(surface: Surface, place: &Place) -> Option<Unavailable> {
    let git = || match (place.folder, place.git_repo) {
        (false, _) => Some(Unavailable::NoProject),
        (true, Some(false)) => Some(Unavailable::NotGit),
        (true, _) => None,
    };
    match surface {
        Surface::Tool(ToolTab::Search | ToolTab::Explorer) => {
            (!place.folder).then_some(Unavailable::NoProject)
        }
        // The diff is of the thread's turns, in its repository.
        Surface::Tool(ToolTab::Changes) if !place.thread => Some(Unavailable::NoThread),
        Surface::Tool(ToolTab::Changes | ToolTab::SourceControl) => git(),
        Surface::Tool(ToolTab::PullRequest) => {
            (!place.pull_request).then_some(Unavailable::NoPullRequest)
        }
        Surface::Tool(ToolTab::Device) => (!place.thread).then_some(Unavailable::NoThread),
        // A terminal is the thread's and starts in its folder, so a draft
        // has none.
        Surface::Terminal if !place.thread => Some(Unavailable::NoThread),
        Surface::Terminal => (!place.folder).then_some(Unavailable::NoProject),
        // A subagent starts from a thread the server lists, beside it.
        Surface::Subagent if !place.thread => Some(Unavailable::NoThread),
        Surface::Subagent => place.side_chat.then_some(Unavailable::SideChat),
        Surface::Tool(ToolTab::Docker) => (!place.this_mac).then_some(Unavailable::NotThisMac),
        // Another app on this Mac, whatever the screen shows.
        Surface::MacApp => None,
        // A web page, wherever the server runs; a file opens only from
        // this Mac's, which the tab says when one is typed.
        Surface::Browser => None,
    }
}

/// Whether any listed surface can open, which upstream's "+" needs to show.
pub fn any_available(offers: &[Offer]) -> bool {
    offers.iter().any(Offer::available)
}

/// The surface a key opens: the available one whose letter it is, in either
/// case. A key pressed with Command, Control or Option opens none, as
/// upstream's `surfaceShortcutActionForKey`.
pub fn for_key(offers: &[Offer], key: &str, modified: bool) -> Option<Surface> {
    if modified {
        return None;
    }
    let mut chars = key.chars();
    let (Some(key), None) = (chars.next(), chars.next()) else {
        return None;
    };
    offers
        .iter()
        .find(|offer| offer.available() && offer.surface.shortcut().eq_ignore_ascii_case(&key))
        .map(|offer| offer.surface)
}

/// The row the arrow keys and the pointer highlight, among the surfaces that
/// can open, as upstream's empty state keeps it: none at first, then moving
/// around the ends.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Highlight(Option<usize>);

impl Highlight {
    /// The highlighted place among `count` available surfaces, kept inside
    /// them when the list got shorter.
    pub fn get(self, count: usize) -> Option<usize> {
        match count {
            0 => None,
            _ => self.0.map(|index| index.min(count - 1)),
        }
    }

    pub fn set(&mut self, index: Option<usize>) {
        self.0 = index;
    }

    /// Down or right: the next one, the first after the last.
    pub fn next(&mut self, count: usize) {
        if count > 0 {
            self.0 = Some(self.get(count).map_or(0, |index| (index + 1) % count));
        }
    }

    /// Up or left: the one before, the last before the first or at first.
    pub fn previous(&mut self, count: usize) {
        if count > 0 {
            self.0 = Some(
                self.get(count)
                    .map_or(count - 1, |index| (index + count - 1) % count),
            );
        }
    }

    /// The pointer left the row at `index`; the highlight goes with it.
    pub fn leave(&mut self, index: usize) {
        if self.0 == Some(index) {
            self.0 = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(tool: ToolTab) -> Surface {
        Surface::Tool(tool)
    }

    fn everywhere() -> Place {
        Place {
            thread: true,
            side_chat: false,
            folder: true,
            git_repo: Some(true),
            pull_request: true,
            this_mac: true,
            mac_apps: true,
            browser: true,
        }
    }

    fn reasons(place: Place) -> Vec<(Surface, Option<Unavailable>)> {
        offers(&place, &ToolLayout::default())
            .into_iter()
            .map(|offer| (offer.surface, offer.unavailable))
            .collect()
    }

    #[test]
    fn a_thread_with_everything_offers_every_surface_in_order() {
        let offers = offers(&everywhere(), &ToolLayout::default());
        assert!(offers.iter().all(Offer::available));
        let order: Vec<Surface> = offers.iter().map(|offer| offer.surface).collect();
        assert_eq!(order, Surface::ORDER);
    }

    #[test]
    fn with_no_thread_on_screen_each_says_why() {
        assert_eq!(
            reasons(Place::default()),
            [
                (Surface::Terminal, Some(Unavailable::NoThread)),
                (Surface::Subagent, Some(Unavailable::NoThread)),
                (tool(ToolTab::Search), Some(Unavailable::NoProject)),
                (tool(ToolTab::Explorer), Some(Unavailable::NoProject)),
                (tool(ToolTab::Changes), Some(Unavailable::NoThread)),
                (tool(ToolTab::SourceControl), Some(Unavailable::NoProject)),
                (tool(ToolTab::PullRequest), Some(Unavailable::NoPullRequest)),
                (tool(ToolTab::Device), Some(Unavailable::NoThread)),
                (tool(ToolTab::Docker), Some(Unavailable::NotThisMac)),
            ]
        );
    }

    #[test]
    fn git_surfaces_need_a_repository_once_it_is_known() {
        let place = Place {
            git_repo: Some(false),
            ..everywhere()
        };
        let reasons = reasons(place);
        assert!(reasons.contains(&(tool(ToolTab::Changes), Some(Unavailable::NotGit))));
        assert!(reasons.contains(&(tool(ToolTab::SourceControl), Some(Unavailable::NotGit))));
        assert!(reasons.contains(&(tool(ToolTab::Search), None)));
        // Until the folder is read, it counts as a repository.
        let unread = Place {
            git_repo: None,
            ..everywhere()
        };
        assert!(
            offers(&unread, &ToolLayout::default())
                .iter()
                .all(Offer::available)
        );
    }

    #[test]
    fn w_opens_nothing_since_the_work_board_left() {
        let offers = offers(&everywhere(), &ToolLayout::default());
        assert_eq!(for_key(&offers, "w", false), None);
    }

    #[test]
    fn a_hidden_tool_is_not_offered() {
        let mut layout = ToolLayout::default();
        layout.hide(ToolTab::Docker);
        layout.hide(ToolTab::Search);
        let listed: Vec<Surface> = offers(&everywhere(), &layout)
            .iter()
            .map(|offer| offer.surface)
            .collect();
        assert!(!listed.contains(&tool(ToolTab::Docker)));
        assert!(!listed.contains(&tool(ToolTab::Search)));
        assert_eq!(listed.len(), Surface::ORDER.len() - 2);
    }

    #[test]
    fn the_plus_shows_while_anything_can_open() {
        assert!(!any_available(&offers(
            &Place::default(),
            &ToolLayout::default()
        )));
        let mac = Place {
            this_mac: true,
            ..Place::default()
        };
        assert!(any_available(&offers(&mac, &ToolLayout::default())));
    }

    #[test]
    fn every_surface_has_its_own_letter() {
        let mut letters: Vec<char> = Surface::ORDER
            .iter()
            .map(|surface| surface.shortcut())
            .collect();
        letters.sort_unstable();
        letters.dedup();
        assert_eq!(letters.len(), Surface::ORDER.len());
        // Upstream's letters for the items it has.
        assert_eq!(tool(ToolTab::Changes).shortcut(), 'D');
        assert_eq!(tool(ToolTab::PullRequest).shortcut(), 'P');
        assert_eq!(tool(ToolTab::Device).shortcut(), 'M');
        assert_eq!(tool(ToolTab::Explorer).shortcut(), 'F');
        assert_eq!(Surface::MacApp.shortcut(), 'A');
        assert_eq!(Surface::Browser.shortcut(), 'B');
    }

    #[test]
    fn the_browser_opens_first_wherever_tern_has_a_web_view() {
        let place = Place {
            browser: true,
            ..Place::default()
        };
        let offers = offers(&place, &ToolLayout::default());
        assert_eq!(
            offers.first(),
            Some(&Offer {
                surface: Surface::Browser,
                unavailable: None,
            })
        );
        assert_eq!(for_key(&offers, "b", false), Some(Surface::Browser));
        // Without a web view it is not listed.
        assert!(
            !super::offers(&Place::default(), &ToolLayout::default())
                .iter()
                .any(|offer| offer.surface == Surface::Browser)
        );
    }

    #[test]
    fn a_terminal_opens_from_a_thread_with_a_folder() {
        let terminal = |place: Place| {
            reasons(place)
                .into_iter()
                .find(|(surface, _)| *surface == Surface::Terminal)
                .map(|(_, reason)| reason)
        };
        assert_eq!(terminal(everywhere()), Some(None));
        // Upstream's second surface, after the browser, on T.
        assert_eq!(
            offers(&everywhere(), &ToolLayout::default())[1].surface,
            Surface::Terminal
        );
        assert_eq!(
            for_key(&offers(&everywhere(), &ToolLayout::default()), "t", false),
            Some(Surface::Terminal)
        );
        let draft = Place {
            thread: false,
            ..everywhere()
        };
        assert_eq!(terminal(draft), Some(Some(Unavailable::NoThread)));
        let no_folder = Place {
            folder: false,
            ..everywhere()
        };
        assert_eq!(terminal(no_folder), Some(Some(Unavailable::NoProject)));
    }

    #[test]
    fn a_subagent_starts_from_a_thread_that_is_not_a_side_chat() {
        let subagent = |place: Place| {
            reasons(place)
                .into_iter()
                .find(|(surface, _)| *surface == Surface::Subagent)
                .map(|(_, reason)| reason)
        };
        // Any thread starts one, with or without a folder.
        assert_eq!(subagent(everywhere()), Some(None));
        let no_folder = Place {
            folder: false,
            ..everywhere()
        };
        assert_eq!(subagent(no_folder), Some(None));
        let side_chat = Place {
            side_chat: true,
            ..everywhere()
        };
        assert_eq!(subagent(side_chat), Some(Some(Unavailable::SideChat)));
        let draft = Place {
            thread: false,
            ..everywhere()
        };
        assert_eq!(subagent(draft), Some(Some(Unavailable::NoThread)));
        assert_eq!(
            for_key(&offers(&everywhere(), &ToolLayout::default()), "u", false),
            Some(Surface::Subagent)
        );
    }

    #[test]
    fn a_mac_app_opens_anywhere_tern_can_mirror_one() {
        let mac = Place {
            mac_apps: true,
            ..Place::default()
        };
        let offers = offers(&mac, &ToolLayout::default());
        assert!(offers.contains(&Offer {
            surface: Surface::MacApp,
            unavailable: None,
        }));
        assert!(any_available(&offers));
        assert_eq!(for_key(&offers, "a", false), Some(Surface::MacApp));
        // Off macOS it is not listed.
        assert!(
            !super::offers(&Place::default(), &ToolLayout::default())
                .iter()
                .any(|offer| offer.surface == Surface::MacApp)
        );
    }

    #[test]
    fn a_letter_opens_only_an_available_surface() {
        let place = Place {
            pull_request: false,
            ..everywhere()
        };
        let offers = offers(&place, &ToolLayout::default());
        assert_eq!(for_key(&offers, "d", false), Some(tool(ToolTab::Changes)));
        assert_eq!(for_key(&offers, "D", false), Some(tool(ToolTab::Changes)));
        assert_eq!(for_key(&offers, "m", false), Some(tool(ToolTab::Device)));
        assert_eq!(for_key(&offers, "p", false), None);
        assert_eq!(for_key(&offers, "d", true), None);
        assert_eq!(for_key(&offers, "x", false), None);
        assert_eq!(for_key(&offers, "down", false), None);
    }

    #[test]
    fn the_arrows_go_around_the_ends() {
        let mut highlight = Highlight::default();
        assert_eq!(highlight.get(3), None);
        highlight.next(3);
        assert_eq!(highlight.get(3), Some(0));
        highlight.previous(3);
        assert_eq!(highlight.get(3), Some(2));
        highlight.next(3);
        assert_eq!(highlight.get(3), Some(0));

        let mut highlight = Highlight::default();
        highlight.previous(3);
        assert_eq!(highlight.get(3), Some(2));
        // Nothing to highlight with nothing to open.
        let mut empty = Highlight::default();
        empty.next(0);
        assert_eq!(empty.get(0), None);
    }

    #[test]
    fn the_highlight_stays_inside_a_shorter_list_and_leaves_with_the_pointer() {
        let mut highlight = Highlight::default();
        highlight.set(Some(4));
        assert_eq!(highlight.get(2), Some(1));
        highlight.next(2);
        assert_eq!(highlight.get(2), Some(0));
        highlight.leave(1);
        assert_eq!(highlight.get(2), Some(0));
        highlight.leave(0);
        assert_eq!(highlight.get(2), None);
    }
}
