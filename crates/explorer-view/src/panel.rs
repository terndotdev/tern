//! The Files tab of the panel beside the conversation: the tree of the
//! thread's folder, as upstream's `FileBrowserPanel` shows it
//! (`upstream/apps/web/src/components/files`). A header with refresh, the
//! search box and "Expand all folders", then the rows, which only draw
//! while they are in view.
//!
//! The panel asks the workspace to list folders and search paths, and to
//! open a file, which it opens as a link to it opens. A file the workspace
//! previews in the tab shows beside the tree, under the crumbs of its path
//! ([`FilesPanel::render_subheader`]), as upstream's `FilePreviewPanel`
//! lays out its `FileBreadcrumbs` and `FileExplorerPane`.

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{self, Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_core::paths;
use tern_explorer::kept::Kept;
use tern_explorer::location::{Crumb, CrumbKind, Location};
use tern_explorer::remembered::Remembered;
use tern_explorer::tree::{self, FileTree, Key, Listing, Row, RowKind, Step, Ticket};
use tern_l10n::Locale;
use tern_protocol::project::{ListEntriesResult, SearchEntriesInput, SearchEntriesResult};
use tern_ui::banner::{self, Banner, Tone};
use tern_ui::live_tooltip::LiveTooltip as _;
use tern_ui::look::{self, Lucide};
use tern_ui::text;

use crate::icons;
use crate::text::t;

/// How tall a row is, as Pierre's compact rows.
const ROW_HEIGHT: f32 = 24.;

/// How far each level indents: Pierre's indent guide slot, half the icon's
/// width, and its compact level gap.
const INDENT: f32 = 14.;

pub use tern_explorer::kept::{PANE_MAX_WIDTH, PANE_MIN_WIDTH, PANE_WIDTH};
/// How wide the file stays at least, beside the tree.
pub const PANE_CONTENT_MIN_WIDTH: f32 = 256.;

/// The key context of the Files tab, which takes Cmd-F for its own search box.
pub const CONTEXT: &str = "FilesPanel";

/// What the tab asks of the workspace.
#[derive(Clone)]
pub enum FilesEvent {
    /// List a folder; the answer goes to [`FilesPanel::receive`].
    List(Listing),
    /// Search the paths; the answer goes to [`FilesPanel::receive_search`].
    Search(Ticket, SearchEntriesInput),
    /// Open the file at this path from the folder, as a link to it opens.
    Open(String),
    /// Copy a mention of the file at this path, as the composer writes one.
    CopyMention(String),
    /// Put a mention of the file at this path in the composer.
    AddToChat(String),
    /// Point the project at the folder it was moved to.
    ChangeFolder,
    /// Open the HTML or PDF file at this path from the folder in a browser
    /// tab, as upstream's "Open in browser".
    OpenInBrowser(String),
    /// The crumbs went to a folder, which the tree shows in place of the
    /// file.
    Folder,
    /// The open folders, whether the tree shows beside a file, or its width
    /// changed: [`FilesPanel::kept`] is what to keep for the next launch.
    Kept,
}

impl EventEmitter<FilesEvent> for FilesPanel {}

pub struct FilesPanel {
    tree: Option<FileTree>,
    /// The folders each tree had open.
    remembered: Remembered,
    /// The rows that show, worked out after each change.
    rows: Rc<[Row]>,
    query: Entity<InputState>,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    /// Whether the folder is on this Mac, so Finder and its apps can open
    /// what it holds.
    on_this_mac: bool,
    /// The panel can show a page in a browser tab.
    browser: bool,
    /// The last change the thread's agent made to its folder, as upstream's
    /// `deriveWorkspaceMutationId` names it; a new one reads the tree again.
    mutation: Option<String>,
    /// Whether the pointer is over the rows, which shows the indent guides.
    hovered: bool,
    /// The failure the user put away, which stays away until another
    /// comes or they try again.
    error_hidden: Option<String>,
    /// Whether the folder is a project's and is not there, so the failure
    /// offers to change it.
    folder_missing: bool,
    /// Where the tab is, once a file opened in it or the crumbs moved it.
    location: Option<Location>,
    /// Where the crumbs are scrolled to, and how wide their bar was last
    /// drawn.
    crumbs_scroll: ScrollHandle,
    crumbs_width: Pixels,
    /// What the first crumb says: the project's name.
    root_name: String,
    /// Whether the tree shows beside a file.
    explorer_open: bool,
    /// How wide the tree is beside a file.
    pane_width: Pixels,
    locale: Locale,
    _wait: Option<Task<()>>,
    _query_changes: Subscription,
}

impl Focusable for FilesPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl FilesPanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let locale = text::locale(cx);
        let placeholder = crate::text::text(locale).search_files;
        let query = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let query_changes = cx.subscribe(&query, |this, query, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                let text = query.read(cx).value().to_string();
                this.search_changed(text, cx);
            }
        });
        Self {
            tree: None,
            remembered: Remembered::default(),
            rows: Rc::from([]),
            query,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            on_this_mac: false,
            browser: false,
            mutation: None,
            hovered: false,
            error_hidden: None,
            folder_missing: false,
            location: None,
            crumbs_scroll: ScrollHandle::new(),
            crumbs_width: px(0.),
            root_name: String::new(),
            explorer_open: true,
            pane_width: px(PANE_WIDTH),
            locale,
            _wait: None,
            _query_changes: query_changes,
        }
    }

    /// Brings back what the tab kept from the last launch, before a tree
    /// shows.
    pub fn restore(&mut self, kept: Kept) {
        self.remembered = kept.remembered;
        self.explorer_open = kept.explorer_open;
        self.pane_width = px(f32::from(kept.pane_width));
    }

    /// What the tab keeps for the next launch.
    pub fn kept(&self) -> Kept {
        Kept {
            remembered: self.remembered.clone(),
            explorer_open: self.explorer_open,
            pane_width: tern_explorer::kept::pane_width(f32::from(self.pane_width)),
        }
    }

    /// The folder the tree shows, if any.
    pub fn folder(&self) -> Option<&str> {
        self.tree.as_ref().map(FileTree::root)
    }

    /// Whether the panel can show a page in a browser tab, which offers
    /// HTML and PDF files there.
    pub fn set_browser(&mut self, browser: bool) {
        self.browser = browser;
    }

    /// Shows the tree of `folder`, or nothing, and whether it is on this
    /// Mac. A folder shown before opens the folders it had open, and what
    /// the search box holds searches the new folder.
    pub fn set_folder(
        &mut self,
        folder: Option<String>,
        on_this_mac: bool,
        cx: &mut Context<Self>,
    ) {
        self.on_this_mac = on_this_mac;
        if self.folder() == folder.as_deref() {
            return;
        }
        self.remember(cx);
        self._wait = None;
        self.tree = None;
        self.location = None;
        if let Some(folder) = folder {
            let restoring = self.remembered.read(&folder);
            let (tree, step) = FileTree::new(folder, restoring);
            self.tree = Some(tree);
            self.follow(step, cx);
            let text = self.query.read(cx).value().to_string();
            self.search_changed(text, cx);
        }
        self.relist(cx);
        cx.notify();
    }

    /// Names the first crumb, after the project.
    pub fn set_root_name(&mut self, name: String) {
        self.root_name = name;
    }

    /// Where the tab is, if a file opened in it.
    pub fn location(&self) -> Option<&Location> {
        self.location.as_ref()
    }

    /// Whether the tab shows a file, beside the tree.
    pub fn previewing(&self) -> bool {
        self.location
            .as_ref()
            .is_some_and(|location| !location.is_folder())
    }

    /// The tab previews the file at `path`, from the folder: its crumbs
    /// show, and the tree selects it.
    pub fn show_file(&mut self, path: &str, cx: &mut Context<Self>) {
        self.location = Some(Location::file(path));
        self.reveal_crumb();
        self.reveal(path, cx);
    }

    /// Scrolls the crumbs to the place the tab shows, so a file's name shows
    /// under a long path too. Each crumb but the last has its menu after it.
    fn reveal_crumb(&self) {
        let Some(location) = &self.location else {
            return;
        };
        let crumbs = location.crumbs(&self.root_name);
        if let Some(at) = crumbs.iter().position(|crumb| crumb.current) {
            self.crumbs_scroll.scroll_to_item(at * 2);
        }
    }

    /// Takes how wide the crumbs' bar was drawn. A new width can leave the
    /// place the tab shows out of view.
    fn crumbs_drawn(&mut self, width: Pixels, cx: &mut Context<Self>) {
        if self.crumbs_width != width {
            self.crumbs_width = width;
            self.reveal_crumb();
            cx.notify();
        }
    }

    /// Whether the tree shows beside a file.
    pub fn explorer_open(&self) -> bool {
        self.explorer_open
    }

    /// How wide the tree is beside a file.
    pub fn pane_width(&self) -> Pixels {
        self.pane_width
    }

    /// How wide the tree shows beside a file in `available`: as wide as it
    /// was made, less what the file needs to keep
    /// [`PANE_CONTENT_MIN_WIDTH`], as upstream measures the row each time it
    /// resizes. A narrower panel takes from the tree first, down to its
    /// minimum, and gives it back when it widens again.
    pub fn pane_width_within(&self, available: Pixels) -> Pixels {
        fit_pane_width(self.pane_width, available)
    }

    /// Makes the tree `width` wide beside a file, within its bounds and
    /// leaving the file `available` less [`PANE_CONTENT_MIN_WIDTH`].
    pub fn set_pane_width(&mut self, width: Pixels, available: Pixels, cx: &mut Context<Self>) {
        self.pane_width = fit_pane_width(width, available);
        cx.notify();
    }

    /// Back to the width the tree has at first.
    pub fn reset_pane_width(&mut self, cx: &mut Context<Self>) {
        self.pane_width = px(PANE_WIDTH);
        cx.emit(FilesEvent::Kept);
        cx.notify();
    }

    fn toggle_explorer(&mut self, cx: &mut Context<Self>) {
        self.explorer_open = !self.explorer_open;
        cx.emit(FilesEvent::Kept);
        cx.notify();
    }

    /// Goes to the crumb at `path`: a folder shows in the tree in place of
    /// the file, and the file at the end of the crumbs opens again.
    fn go_to(&mut self, path: &str, kind: CrumbKind, cx: &mut Context<Self>) {
        let Some(location) = &self.location else {
            return;
        };
        if kind == CrumbKind::File {
            cx.emit(FilesEvent::Open(path.to_owned()));
            return;
        }
        self.location = Some(location.go_to(path));
        self.reveal_crumb();
        if path.is_empty() {
            if let Some(tree) = self.tree.as_mut() {
                tree.clear_selection();
            }
            self.relist(cx);
        } else if let Some(tree) = self.tree.as_mut() {
            let step = tree.reveal_folder(path);
            self.follow(step, cx);
            self.relist(cx);
        }
        cx.emit(FilesEvent::Folder);
        cx.notify();
    }

    /// Takes the last change the agent made to the folder, and reads the
    /// tree again when it is new, as upstream's
    /// `useWorkspaceMutationRefresh` does.
    pub fn set_mutation(&mut self, mutation: Option<String>, cx: &mut Context<Self>) {
        if self.mutation == mutation {
            return;
        }
        self.mutation = mutation;
        if self.mutation.is_some() && self.tree.as_ref().is_some_and(FileTree::ready) {
            self.refresh(cx);
        }
    }

    /// Says whether the folder is a project's and is not there.
    pub fn set_folder_missing(&mut self, missing: bool) {
        self.folder_missing = missing;
    }

    /// Takes the server's listing of `folder` in the tree of `root`.
    pub fn receive(
        &mut self,
        root: &str,
        folder: &str,
        ticket: Ticket,
        result: Result<ListEntriesResult, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(tree) = self.tree.as_mut().filter(|tree| tree.root() == root) else {
            return;
        };
        let step = tree.receive(folder, ticket, result);
        self.follow(step, cx);
        self.relist(cx);
        cx.notify();
    }

    /// Takes the server's paths that match the search sent with `ticket`.
    pub fn receive_search(
        &mut self,
        root: &str,
        ticket: Ticket,
        result: Result<SearchEntriesResult, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(tree) = self.tree.as_mut().filter(|tree| tree.root() == root) else {
            return;
        };
        tree.receive_search(ticket, result);
        self.relist(cx);
        cx.notify();
    }

    /// Opens the folders above `path`, from the folder, and selects it.
    pub fn reveal(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(tree) = self.tree.as_mut() else {
            return;
        };
        let step = tree.reveal(path);
        self.follow(step, cx);
        self.relist(cx);
        cx.notify();
    }

    /// Puts the keys on the rows.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    /// Whether the tab has the keys, in its rows or its search box.
    pub fn is_focused(&self, window: &Window, cx: &App) -> bool {
        self.focus.contains_focused(window, cx)
    }

    /// Keeps the open folders for the next time the tree shows, and says so
    /// when they changed.
    fn remember(&mut self, cx: &mut Context<Self>) {
        let Some(tree) = &self.tree else {
            return;
        };
        let before = self.remembered.clone();
        self.remembered.write(tree.root(), tree.remembered());
        if self.remembered != before {
            cx.emit(FilesEvent::Kept);
        }
    }

    fn relist(&mut self, cx: &mut Context<Self>) {
        self.remember(cx);
        self.rows = self
            .tree
            .as_ref()
            .map(FileTree::rows)
            .unwrap_or_default()
            .into();
        if let Some(tree) = self.tree.as_mut()
            && let Some(at) = tree.take_scroll_to(&self.rows)
        {
            self.scroll.scroll_to_item(at, ScrollStrategy::Center);
        }
    }

    /// Sends what a change to the tree asks for.
    fn follow(&mut self, step: Step, cx: &mut Context<Self>) {
        for listing in step.listings {
            cx.emit(FilesEvent::List(listing));
        }
        if let Some(path) = step.open {
            cx.emit(FilesEvent::Open(path));
        }
    }

    fn changed(&mut self, step: Step, cx: &mut Context<Self>) {
        self.follow(step, cx);
        self.relist(cx);
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(tree) = self.tree.as_mut() else {
            return;
        };
        let step = tree.refresh();
        let search = tree.refresh_search();
        self.follow(step, cx);
        if let Some(ticket) = search {
            self.send_search(ticket, cx);
        }
        cx.notify();
    }

    fn search_changed(&mut self, text: String, cx: &mut Context<Self>) {
        let Some(tree) = self.tree.as_mut() else {
            return;
        };
        match tree.set_search(text) {
            Some(ticket) => {
                self._wait = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(tree::SEARCH_DEBOUNCE_MS))
                        .await;
                    let _ = this.update(cx, |this, cx| this.send_search(ticket, cx));
                }));
            }
            None if !tree.searching() => self._wait = None,
            None => {}
        }
        self.relist(cx);
        cx.notify();
    }

    fn send_search(&mut self, ticket: Ticket, cx: &mut Context<Self>) {
        if let Some(input) = self.tree.as_ref().and_then(|tree| tree.search_due(ticket)) {
            cx.emit(FilesEvent::Search(ticket, input));
        }
    }

    fn toggle_all(&mut self, cx: &mut Context<Self>) {
        if let Some(tree) = self.tree.as_mut() {
            let step = tree.toggle_all();
            self.changed(step, cx);
        }
    }

    fn click(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(tree), Some(row)) = (self.tree.as_mut(), self.rows.get(at).cloned()) else {
            return;
        };
        let step = tree.click(&row);
        window.focus(&self.focus, cx);
        self.changed(step, cx);
    }

    fn toggle(&mut self, path: &str, cx: &mut Context<Self>) {
        if let Some(tree) = self.tree.as_mut() {
            let step = tree.toggle(path);
            self.changed(step, cx);
        }
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let modifiers = keystroke.modifiers;
        // Cmd+F on macOS and Ctrl+F on Linux, as the preview's find.
        if tern_ui::shortcut::primary_only(modifiers)
            && !modifiers.alt
            && !modifiers.shift
            && keystroke.key == "f"
        {
            cx.stop_propagation();
            self.focus_search(window, cx);
            return;
        }
        if modifiers.modified() || self.query.focus_handle(cx).is_focused(window) {
            return;
        }
        let key = match keystroke.key.as_str() {
            "up" => Key::Up,
            "down" => Key::Down,
            "left" => Key::Left,
            "right" => Key::Right,
            "home" => Key::Home,
            "end" => Key::End,
            "enter" | "space" => Key::Enter,
            _ => return,
        };
        let Some(tree) = self.tree.as_mut() else {
            return;
        };
        cx.stop_propagation();
        let step = tree.key(key, &self.rows);
        self.changed(step, cx);
    }

    fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.query.focus_handle(cx).focus(window, cx);
        window.dispatch_action(Box::new(input::SelectAll), cx);
    }

    /// Escape in the search box clears it, and then gives the keys back to
    /// the rows, as upstream's search field does.
    fn escape_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.query.read(cx).value().is_empty() {
            window.focus(&self.focus, cx);
        } else {
            self.query
                .update(cx, |query, cx| query.set_value("", window, cx));
            self.search_changed(String::new(), cx);
        }
    }

    fn relocalize(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let locale = text::locale(cx);
        if locale != self.locale {
            self.locale = locale;
            let placeholder = crate::text::text(locale).search_files;
            self.query.update(cx, |query, cx| {
                query.set_placeholder(placeholder, window, cx)
            });
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = t(cx);
        let tree = self.tree.as_ref();
        let pending = tree.is_some_and(|tree| tree.pending() && !tree.shows_skeleton());
        let refresh = look::icon_button(
            "files-refresh",
            Icon::new(IconName::RefreshCw).size_3p5(),
            if pending {
                t.refreshing
            } else {
                t.refresh_files
            },
        )
        .loading(pending)
        .on_click(cx.listener(|this, _, _, cx| this.refresh(cx)));
        let expand = tree.filter(|tree| tree.has_folders()).map(|tree| {
            let all = tree.showing_all();
            look::icon_button(
                "files-expand-all",
                Icon::new(if tree.all_open() {
                    Lucide::ChevronsDownUp
                } else {
                    Lucide::ChevronsUpDown
                })
                .size_3p5(),
                if all { t.collapse_all } else { t.expand_all },
            )
            .on_click(cx.listener(|this, _, _, cx| this.toggle_all(cx)))
        });
        look::panel_header(cx)
            .px_2()
            .child(refresh)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .capture_action(cx.listener(|this, _: &input::Escape, window, cx| {
                        cx.stop_propagation();
                        this.escape_search(window, cx);
                    }))
                    .child(Input::new(&self.query).appearance(false).small()),
            )
            .children(expand)
    }

    /// The lines under the header: that the search has more, that files are
    /// loading, or that nothing matched. What went wrong lies over them, in
    /// [`Self::render_error`].
    fn render_status(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (theme, t) = (cx.theme(), t(cx));
        let Some(tree) = &self.tree else {
            return Vec::new();
        };
        let line =
            |text: String, color: Hsla| div().px_3().py_1().text_xs().text_color(color).child(text);
        let mut lines = Vec::new();
        if tree.search_truncated() {
            lines.push(line(t.more_matches.into(), theme.muted_foreground).into_any_element());
        }
        let searching = tree.searching();
        let no_matches = searching && self.rows.is_empty();
        if tree.shows_skeleton() && self.rows.is_empty() {
            lines.push(files_skeleton(t.loading_files, cx).into_any_element());
        } else if no_matches && tree.search_pending() && !tree.search_answered() {
            lines.push(line(t.loading_files.into(), theme.muted_foreground).into_any_element());
        } else if no_matches
            && (tree.search_answered() || tree.ready() && tree.search_error().is_none())
        {
            lines.push(
                line(t.no_matching_files.into(), theme.muted_foreground)
                    .py_4()
                    .into_any_element(),
            );
        } else if !searching && tree.ready() && self.rows.is_empty() {
            lines.push(line(t.folder_empty.into(), theme.muted_foreground).into_any_element());
        }
        lines
    }

    /// Why a folder or the search could not be read, over the top of the
    /// rows, so they stay where they are when it comes and goes. Clicking
    /// it tries again.
    fn render_error(&self, cx: &mut Context<Self>) -> Option<Div> {
        let tree = self.tree.as_ref()?;
        let error = tree.error().or(tree.search_error())?.to_owned();
        if self.error_hidden.as_deref() == Some(error.as_str()) {
            return None;
        }
        let t = t(cx);
        let text = if self.folder_missing {
            let folder = self.folder().unwrap_or_default();
            (t.folder_missing)(folder)
        } else {
            (t.retry)(&error)
        };
        let change = self.folder_missing.then(|| {
            Button::new("change-project-folder")
                .outline()
                .xsmall()
                .label(t.change_folder)
                .on_click(cx.listener(|_, _, _, cx| cx.emit(FilesEvent::ChangeFolder)))
        });
        Some(
            banner::layer().child(
                Banner::new("files-error", Tone::Danger, text)
                    .when_some(change, Banner::action)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.error_hidden = None;
                        this.refresh(cx);
                    }))
                    .on_dismiss(
                        t.dismiss,
                        cx.listener(move |this, _, _, cx| {
                            this.error_hidden = Some(error.clone());
                            cx.notify();
                        }),
                    ),
            ),
        )
    }

    fn render_rows(&self, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.rows.clone();
        let selected = self
            .tree
            .as_ref()
            .and_then(|tree| tree.selected().map(str::to_owned));
        let panel = cx.weak_entity();
        let guides = self.hovered;
        let on_this_mac = self.on_this_mac;
        let browser = self.browser && on_this_mac;
        let root = self.folder().unwrap_or_default().to_owned();
        uniform_list("files-rows", rows.len(), move |range, _, cx| {
            range
                .map(|at| {
                    let row = &rows[at];
                    let selected = selected.as_deref() == Some(row.path.as_str());
                    render_row(at, row, selected, guides, &panel, cx)
                        .context_menu({
                            let (panel, row, root) = (panel.clone(), row.clone(), root.clone());
                            move |menu, _, cx| {
                                row_menu(menu, &panel, &row, &root, on_this_mac, browser, cx)
                            }
                        })
                        .into_any_element()
                })
                .collect()
        })
        .track_scroll(&self.scroll)
        .px_1()
        .py_1()
        .size_full()
        .into_any_element()
    }

    /// The bar over a file the tab previews, or over the folder its crumbs
    /// went to: the crumbs, `actions` for the file, and the switch for the
    /// tree beside it. `None` until a file opened in the tab.
    pub fn render_subheader(
        &mut self,
        actions: Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let location = self.location.as_ref()?;
        let crumbs = location.crumbs(&self.root_name);
        let current_file = (!location.is_folder()).then(|| location.path().to_owned());
        let (theme, t) = (cx.theme(), t(cx));
        let border = theme.border.opacity(0.6);
        let background = theme.background;
        let count = crumbs.len();
        let mut trail = h_flex()
            .id("files-crumbs")
            .size_full()
            .items_center()
            .text_xs()
            .overflow_x_scroll()
            .track_scroll(&self.crumbs_scroll);
        for (at, crumb) in crumbs.iter().enumerate() {
            trail = trail.child(self.render_crumb(at, crumb, cx));
            if at + 1 < count {
                trail = trail.child(self.render_crumb_menu(at, crumb, current_file.clone(), cx));
            }
        }
        let panel = cx.weak_entity();
        let drawn_width = self.crumbs_width;
        let measure = canvas(
            move |bounds, window, cx| {
                let width = bounds.size.width;
                if width != drawn_width {
                    // The views take no change while they are drawn.
                    window.defer(cx, move |_, cx| {
                        // The tab can close first.
                        let _ = panel.update(cx, |panel, cx| panel.crumbs_drawn(width, cx));
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();
        let toggle = self.previewing().then(|| {
            look::icon_button(
                "files-toggle-explorer",
                Icon::new(Lucide::FolderTree).size_3p5(),
                if self.explorer_open {
                    t.hide_explorer
                } else {
                    t.show_explorer
                },
            )
            .selected(self.explorer_open)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_explorer(cx)))
        });
        Some(
            h_flex()
                .flex_none()
                .h(px(40.))
                .gap_2()
                .px_3()
                .border_b_1()
                .border_color(border)
                .bg(background)
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .child(trail)
                        .child(measure),
                )
                .children(actions)
                .children(toggle)
                .into_any_element(),
        )
    }

    /// A crumb: the place the tab shows, or a folder or the file to go to,
    /// dimmed below the place the tab shows.
    fn render_crumb(&self, at: usize, crumb: &Crumb, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let hint: SharedString = if crumb.path.is_empty() {
            self.root_name.clone().into()
        } else {
            crumb.path.clone().into()
        };
        let label = div().max_w(px(160.)).truncate().child(crumb.label.clone());
        if crumb.current {
            return div()
                .id(("files-crumb", at))
                .flex_none()
                .px(px(2.))
                .text_color(theme.foreground)
                .font_weight(FontWeight::MEDIUM)
                .child(label)
                .live_tooltip(hint)
                .into_any_element();
        }
        let (path, kind) = (crumb.path.clone(), crumb.kind);
        let (hover_bg, hover_fg) = (theme.accent, theme.foreground);
        div()
            .id(("files-crumb", at))
            .flex_none()
            .px(px(2.))
            .rounded(px(4.))
            .cursor_pointer()
            .text_color(if crumb.descendant {
                theme.muted_foreground.opacity(0.7)
            } else {
                theme.muted_foreground
            })
            .hover(move |style| style.bg(hover_bg).text_color(hover_fg))
            .child(label)
            .live_tooltip(hint)
            .on_click(cx.listener(move |this, _, _, cx| this.go_to(&path, kind, cx)))
            .into_any_element()
    }

    /// The chevron after a crumb, which lists what its folder holds: its
    /// folders to look into and its files to open.
    fn render_crumb_menu(
        &self,
        at: usize,
        crumb: &Crumb,
        current_file: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = t(cx);
        let (panel, folder) = (cx.weak_entity(), crumb.path.clone());
        let label = if crumb.path.is_empty() {
            self.root_name.clone()
        } else {
            crumb.label.clone()
        };
        Button::new(("files-crumb-menu", at))
            .ghost()
            .xsmall()
            .flex_none()
            .icon(Icon::new(IconName::ChevronRight).size_3p5())
            .tooltip((t.browse_folder)(&label))
            .dropdown_menu(move |menu, window, cx| {
                folder_menu(
                    menu,
                    &panel,
                    &folder,
                    current_file.as_deref(),
                    0,
                    window,
                    cx,
                )
            })
            .into_any_element()
    }
}

/// How deep the crumbs' menus nest folders in folders; a folder deeper
/// than this, or not listed yet, opens in the tree instead.
const MENU_DEPTH: usize = 3;

/// What `folder` holds, as a crumb's menu lists it: its folders, as menus
/// of their own while they are listed, then its files.
fn folder_menu(
    menu: PopupMenu,
    panel: &WeakEntity<FilesPanel>,
    folder: &str,
    current_file: Option<&str>,
    depth: usize,
    window: &mut Window,
    cx: &mut Context<PopupMenu>,
) -> PopupMenu {
    let t = t(cx);
    let Some(entity) = panel.upgrade() else {
        return menu;
    };
    let entries = {
        let panel = entity.read(cx);
        let tree = panel.tree.as_ref();
        tree.and_then(|tree| tree.children(folder)).map(|entries| {
            entries
                .iter()
                .map(|entry| {
                    let listed = tree.is_some_and(|tree| tree.children(&entry.path).is_some());
                    (entry.clone(), listed)
                })
                .collect::<Vec<_>>()
        })
    };
    let Some(entries) = entries else {
        return menu.item(PopupMenuItem::new(t.loading).disabled(true));
    };
    if entries.is_empty() {
        return menu.item(PopupMenuItem::new(t.folder_empty).disabled(true));
    }
    let mut menu = menu.max_h(px(420.)).scrollable(true);
    for (entry, listed) in entries {
        let name = entry.name().to_owned();
        if entry.folder {
            if listed && depth < MENU_DEPTH {
                let (panel, path, current) = (
                    panel.clone(),
                    entry.path.clone(),
                    current_file.map(str::to_owned),
                );
                menu = menu.submenu_with_icon(
                    Some(icons::folder_icon(entry.ignored, cx)),
                    name,
                    window,
                    cx,
                    move |menu, window, cx| {
                        folder_menu(
                            menu,
                            &panel,
                            &path,
                            current.as_deref(),
                            depth + 1,
                            window,
                            cx,
                        )
                    },
                );
            } else {
                let (panel, path) = (panel.clone(), entry.path.clone());
                menu = menu.item(
                    PopupMenuItem::new(name)
                        .icon(icons::folder_icon(entry.ignored, cx))
                        .on_click(move |_, _, cx| {
                            let _ = panel
                                .update(cx, |panel, cx| panel.go_to(&path, CrumbKind::Folder, cx));
                        }),
                );
            }
        } else {
            let (panel, path) = (panel.clone(), entry.path.clone());
            menu = menu.item(
                PopupMenuItem::new(name.clone())
                    .icon(icons::file_icon(&name, entry.ignored, cx))
                    .checked(current_file == Some(entry.path.as_str()))
                    .on_click(move |_, _, cx| {
                        let _ = panel.update(cx, |_, cx| cx.emit(FilesEvent::Open(path.clone())));
                    }),
            );
        }
    }
    menu
}

impl Render for FilesPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.relocalize(window, cx);
        let t = t(cx);
        let root = v_flex()
            .id("files-panel")
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .on_key_down(cx.listener(|this, event, window, cx| this.key_down(event, window, cx)));
        if self.tree.is_none() {
            return root.child(look::empty_state(
                Lucide::Files,
                t.no_folder,
                Some(t.no_folder_hint.into()),
                cx,
            ));
        }
        let no_matches =
            self.tree.as_ref().is_some_and(FileTree::searching) && self.rows.is_empty();
        root.child(self.render_header(cx)).child(
            v_flex()
                .relative()
                .flex_1()
                .min_h_0()
                .children(self.render_status(cx))
                .when(!no_matches, |this| {
                    this.child(
                        div()
                            .id("files-rows-area")
                            .flex_1()
                            .min_h_0()
                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                this.hovered = *hovered;
                                cx.notify();
                            }))
                            .child(self.render_rows(cx)),
                    )
                })
                .children(self.render_error(cx)),
        )
    }
}

fn files_skeleton(label: &'static str, cx: &App) -> Stateful<Div> {
    use look::SkeletonShape::Line;

    v_flex()
        .id("files-loading")
        .role(Role::ProgressIndicator)
        .aria_label(label)
        .p_1()
        .children(
            [(0, 0.36), (1, 0.58), (1, 0.43), (0, 0.54), (0, 0.39)].map(|(depth, width)| {
                h_flex()
                    .h(px(ROW_HEIGHT))
                    .pl(px(6. + depth as f32 * INDENT))
                    .pr(px(6.))
                    .gap(px(6.))
                    .child(look::skeleton(Line, cx).size_3().flex_none())
                    .child(look::skeleton(Line, cx).w(relative(width)).h_2p5())
            }),
        )
}

/// A row: the indent with its guides, the chevron or the file's icon, the
/// name, and a spinner while a folder is first listed.
fn render_row(
    at: usize,
    row: &Row,
    selected: bool,
    guides: bool,
    panel: &WeakEntity<FilesPanel>,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let guide = theme.muted_foreground.opacity(0.25 * 0.75);
    let indent = (0..row.depth).map(|_| {
        div()
            .flex_none()
            .w(px(INDENT))
            .h_full()
            .pl(px(7.5))
            .child(div().w(px(1.)).h_full().when(guides, |this| this.bg(guide)))
    });
    let (icon, loading) = match row.kind {
        RowKind::Folder { open, loading } => (icons::chevron(open, cx), loading),
        RowKind::File => (
            icons::file_icon(tree::name(&row.path), row.ignored, cx),
            false,
        ),
    };
    let label = div()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_color(if row.ignored {
            theme.muted_foreground
        } else {
            theme.foreground
        })
        .when(row.matched, |this| this.font_weight(FontWeight::SEMIBOLD))
        .child(row.label.clone());
    let click = panel.clone();
    h_flex()
        .id(("files-row", at))
        .w_full()
        .h(px(ROW_HEIGHT))
        // 6px in, the border's 1px included.
        .px(px(5.))
        .gap(px(6.))
        .text_xs()
        .cursor_pointer()
        .map(|this| look::picked(this, selected, cx))
        .child(h_flex().h_full().flex_none().children(indent))
        .child(div().flex_none().child(icon))
        .child(label)
        .when(loading, |this| {
            this.child(
                look::Spinner::new()
                    .xsmall()
                    .color(theme.muted_foreground.opacity(0.6)),
            )
        })
        .on_click(move |_, window, cx| {
            let _ = click.update(cx, |panel, cx| panel.click(at, window, cx));
        })
}

/// A file a browser tab shows, as upstream's `isBrowserPreviewFile`.
fn is_page(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase();
    [".html", ".htm", ".pdf"]
        .iter()
        .any(|extension| name.ends_with(extension))
}

/// The menu of a row: upstream's items with Orca's, for what the row is and
/// where the folder is.
fn row_menu(
    menu: PopupMenu,
    panel: &WeakEntity<FilesPanel>,
    row: &Row,
    root: &str,
    on_this_mac: bool,
    browser: bool,
    cx: &App,
) -> PopupMenu {
    let t = t(cx);
    let absolute = paths::join(root, &row.path);
    let emit = |event: FilesEvent| {
        let panel = panel.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            let _ = panel.update(cx, |_, cx| cx.emit(event.clone()));
        }
    };
    let copy = |text: String| {
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
            tern_ui::copy_feedback::copy_from_menu(
                ClipboardItem::new_string(text.clone()),
                window,
                cx,
            );
        }
    };
    let here = on_this_mac.then(|| absolute.clone());
    let menu = match row.kind {
        RowKind::File => menu.item(
            PopupMenuItem::new(t.open)
                .icon(IconName::File)
                .on_click(emit(FilesEvent::Open(row.path.clone()))),
        ),
        RowKind::Folder { open, .. } => {
            let (panel, path) = (panel.clone(), row.path.clone());
            menu.item(
                PopupMenuItem::new(if open {
                    t.collapse_folder
                } else {
                    t.expand_folder
                })
                .icon(if open {
                    Lucide::ChevronsDownUp
                } else {
                    Lucide::ChevronsUpDown
                })
                .on_click(move |_, _, cx| {
                    let _ = panel.update(cx, |panel, cx| panel.toggle(&path, cx));
                }),
            )
        }
    };
    let menu = menu.when(browser && is_page(&row.path) && !row.is_folder(), |menu| {
        menu.item(
            PopupMenuItem::new(t.open_in_browser)
                .icon(Lucide::Globe)
                .on_click(emit(FilesEvent::OpenInBrowser(row.path.clone()))),
        )
    });
    let menu = match &here {
        Some(absolute) => {
            let (open, reveal) = (absolute.clone(), absolute.clone());
            menu.when(!row.is_folder(), |menu| {
                menu.item(
                    PopupMenuItem::new(t.open_with_default_app)
                        .icon(IconName::ExternalLink)
                        .on_click(move |_, _, cx| cx.open_with_system(std::path::Path::new(&open))),
                )
            })
            .item(
                PopupMenuItem::new(t.reveal_in_finder)
                    .icon(IconName::FolderOpen)
                    .on_click(move |_, _, cx| cx.reveal_path(std::path::Path::new(&reveal))),
            )
        }
        None => menu,
    };
    menu.separator()
        .item(
            PopupMenuItem::new(t.copy_path)
                .icon(IconName::Copy)
                .on_click(copy(absolute)),
        )
        .item(
            PopupMenuItem::new(t.copy_relative_path)
                .icon(IconName::Copy)
                .on_click(copy(row.path.clone())),
        )
        .item(
            PopupMenuItem::new(t.copy_mention)
                .icon(Lucide::AtSign)
                .on_click(emit(FilesEvent::CopyMention(row.path.clone()))),
        )
        .separator()
        .item(
            PopupMenuItem::new(t.add_to_chat)
                .icon(Lucide::MessageSquarePlus)
                .on_click(emit(FilesEvent::AddToChat(row.path.clone()))),
        )
}

/// `width` for the tree beside a file in `available`, within the tree's
/// bounds and leaving the file [`PANE_CONTENT_MIN_WIDTH`] while the tree can
/// give it.
fn fit_pane_width(width: Pixels, available: Pixels) -> Pixels {
    let max = (available - px(PANE_CONTENT_MIN_WIDTH))
        .min(px(PANE_MAX_WIDTH))
        .max(px(PANE_MIN_WIDTH));
    width.clamp(px(PANE_MIN_WIDTH), max)
}

#[cfg(test)]
mod tests {
    use gpui_kit::Focusable as _;
    use gpui_kit::component::Root;
    use gpui_kit::{
        AppContext as _, Context, Entity, IntoElement, ParentElement as _, Pixels, Render,
        Styled as _, TestAppContext, VisualTestContext, Window, div, px,
    };

    use super::{FilesPanel, PANE_MIN_WIDTH, fit_pane_width};

    /// The bar of crumbs over a file, `width` wide.
    struct Bar {
        files: Entity<FilesPanel>,
        width: Pixels,
    }

    impl Render for Bar {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let bar = self
                .files
                .update(cx, |files, cx| files.render_subheader(Vec::new(), cx));
            div().w(self.width).children(bar)
        }
    }

    #[gpui_kit::test]
    fn the_files_name_stays_in_view_as_the_file_and_the_width_change(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let mut made = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let bar = cx.new(|cx| Bar {
                files: cx.new(|cx| FilesPanel::new(window, cx)),
                width: px(600.),
            });
            made = Some(bar.clone());
            Root::new(bar, window, cx)
        });
        let bar = made.unwrap();
        let files = bar.read_with(cx, |bar, _| bar.files.clone());
        let name_in_view = |crumb: usize, cx: &mut VisualTestContext| {
            cx.run_until_parked();
            files.read_with(cx, |files, _| {
                let (scroll, view) = (&files.crumbs_scroll, files.crumbs_scroll.bounds());
                let name = scroll.bounds_for_item(crumb * 2).unwrap();
                let left = name.left() + scroll.offset().x;
                let right = name.right() + scroll.offset().x;
                assert!(view.size.width > px(0.));
                left >= view.left() - px(1.) && right <= view.right() + px(1.)
            })
        };
        files.update(cx, |files, cx| {
            files.show_file("crates/explorer-view/src/nested/deeper/panel.rs", cx)
        });
        bar.update(cx, |_, cx| cx.notify());
        assert!(name_in_view(6, cx));
        bar.update(cx, |bar, cx| {
            bar.width = px(260.);
            cx.notify();
        });
        assert!(name_in_view(6, cx));
        files.update(cx, |files, cx| files.show_file("README.md", cx));
        bar.update(cx, |_, cx| cx.notify());
        assert!(name_in_view(1, cx));
        files.update(cx, |files, cx| {
            files.show_file("crates/explorer-view/src/nested/other/location.rs", cx)
        });
        bar.update(cx, |_, cx| cx.notify());
        assert!(name_in_view(6, cx));
    }

    #[gpui_kit::test]
    fn the_platforms_find_chord_focuses_the_search(cx: &mut TestAppContext) {
        cx.update(gpui_kit::component::init);
        let mut made = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let files = cx.new(|cx| FilesPanel::new(window, cx));
            made = Some(files.clone());
            Root::new(files, window, cx)
        });
        let files = made.unwrap();
        // The other platform's chord leaves the rows focused.
        let (primary, other) = if tern_ui::shortcut::PRIMARY_IS_CONTROL {
            ("ctrl-f", "cmd-f")
        } else {
            ("cmd-f", "ctrl-f")
        };
        let search_focused = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            files.update_in(cx, |files, window, cx| {
                files.query.focus_handle(cx).is_focused(window)
            })
        };
        let focus_rows = |cx: &mut VisualTestContext| {
            files.update_in(cx, |files, window, cx| window.focus(&files.focus, cx));
            cx.run_until_parked();
        };
        focus_rows(cx);
        cx.simulate_keystrokes(other);
        assert!(!search_focused(cx), "{other} focused the search");
        focus_rows(cx);
        cx.simulate_keystrokes(primary);
        assert!(search_focused(cx), "{primary} left the search unfocused");
    }

    #[test]
    fn a_narrower_panel_takes_from_the_tree_first() {
        // The default tree in the narrowest tool panel would leave the file
        // 104 wide: the tree gives way down to its minimum instead.
        assert_eq!(fit_pane_width(px(256.), px(360.)), px(PANE_MIN_WIDTH));
        assert_eq!(fit_pane_width(px(256.), px(480.)), px(224.));
        // With room, the tree keeps the width it was made.
        assert_eq!(fit_pane_width(px(256.), px(600.)), px(256.));
    }
}
