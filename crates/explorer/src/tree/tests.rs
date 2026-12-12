use super::*;

/// A tree answered at once from the fake project, so each test reads as the
/// user's steps.
struct Fixture {
    tree: FileTree,
}

fn answer(tree: &mut FileTree, step: Step) {
    let mut listings = step.listings;
    while let Some(listing) = listings.pop() {
        let result = crate::testing::list(&listing.input);
        let next = tree.receive(listing.folder(), listing.ticket, Ok(result));
        listings.extend(next.listings);
    }
}

impl Fixture {
    fn new(restoring: &[&str]) -> Self {
        let (mut tree, step) = FileTree::new(
            crate::testing::FOLDER.into(),
            restoring.iter().map(|path| (*path).to_owned()).collect(),
        );
        answer(&mut tree, step);
        Self { tree }
    }

    fn toggle(&mut self, path: &str) {
        let step = self.tree.toggle(path);
        answer(&mut self.tree, step);
    }

    fn labels(&self) -> Vec<String> {
        self.tree
            .rows()
            .iter()
            .map(|row| format!("{}{}", "  ".repeat(row.depth), row.label))
            .collect()
    }

    fn shows(&self, label: &str) -> bool {
        self.labels().iter().any(|shown| shown == label)
    }
}

fn listing(paths: &[(&str, EntryKind)]) -> ListEntriesResult {
    ListEntriesResult {
        entries: paths
            .iter()
            .map(|(path, kind)| ProjectEntry {
                path: (*path).to_owned(),
                kind: *kind,
                ignored: false,
            })
            .collect(),
        truncated: false,
    }
}

/// A tree of `/p` whose root holds `paths`.
fn tree_with(paths: &[(&str, EntryKind)]) -> FileTree {
    let (mut tree, step) = FileTree::new("/p".into(), Vec::new());
    let root = step.listings[0].clone();
    tree.receive("", root.ticket, Ok(listing(paths)));
    tree
}

#[test]
fn only_a_pending_first_root_read_shows_the_skeleton() {
    let (mut tree, first) = FileTree::new("/p".into(), Vec::new());
    assert!(tree.shows_skeleton());
    tree.receive("", first.listings[0].ticket, Err("Unavailable".into()));
    assert!(!tree.shows_skeleton());

    let retry = tree.refresh();
    assert!(!tree.shows_skeleton());
    tree.receive("", retry.listings[0].ticket, Ok(listing(&[])));
    assert!(tree.ready());
    assert!(tree.rows().is_empty());

    let refresh = tree.refresh();
    assert!(!tree.shows_skeleton());
    assert!(tree.rows().is_empty());
    tree.receive(
        "",
        refresh.listings[0].ticket,
        Ok(listing(&[("src", EntryKind::Directory)])),
    );
    let expansion = tree.toggle("src");
    assert!(!tree.shows_skeleton());
    assert!(matches!(
        tree.rows()[0].kind,
        RowKind::Folder { loading: true, .. }
    ));
    tree.receive("src", expansion.listings[0].ticket, Ok(listing(&[])));
    tree.refresh();
    assert_eq!(tree.rows()[0].path, "src");
    assert!(!tree.shows_skeleton());
}

#[test]
fn an_answer_from_a_replaced_tree_cannot_fill_its_replacement() {
    let (_, stale) = FileTree::new("/p".into(), Vec::new());
    let (mut tree, current) = FileTree::new("/p".into(), Vec::new());
    assert_ne!(stale.listings[0].ticket, current.listings[0].ticket);
    tree.receive(
        "",
        stale.listings[0].ticket,
        Ok(listing(&[("old", EntryKind::File)])),
    );
    assert!(tree.shows_skeleton());
    assert!(tree.rows().is_empty());
    tree.receive("", current.listings[0].ticket, Ok(listing(&[])));
    assert!(!tree.shows_skeleton());
}

#[test]
fn file_search_keeps_an_empty_answer_until_the_query_changes() {
    let mut tree = tree_with(&[]);
    let first = tree.set_search("abc".into()).unwrap();
    assert!(!tree.search_answered());
    tree.receive_search(
        first,
        Ok(SearchEntriesResult {
            entries: Vec::new(),
            truncated: false,
        }),
    );
    assert!(tree.search_answered());
    let refresh = tree.refresh_search().unwrap();
    assert!(tree.search_pending());
    assert!(tree.search_answered());
    tree.set_search("other".into());
    tree.receive_search(
        refresh,
        Ok(SearchEntriesResult {
            entries: Vec::new(),
            truncated: false,
        }),
    );
    assert!(!tree.search_answered());
}

#[test]
fn lists_the_root_in_pierres_order_with_folders_closed() {
    let fixture = Fixture::new(&[]);
    assert!(fixture.tree.ready());
    assert_eq!(
        fixture.labels(),
        [
            ".github",
            "crates",
            "docs",
            "node_modules",
            "src",
            "target",
            "web",
            ".env",
            ".gitignore",
            "Cargo.toml",
            "Dockerfile",
            "README.md",
        ]
    );
    let rows = fixture.tree.rows();
    let ignored: Vec<&str> = rows
        .iter()
        .filter(|row| row.ignored)
        .map(|row| row.label.as_str())
        .collect();
    assert_eq!(ignored, ["node_modules", "target", ".env"]);
}

#[test]
fn the_first_step_lists_the_root() {
    let (tree, step) = FileTree::new("/p".into(), Vec::new());
    assert_eq!(step.listings.len(), 1);
    assert_eq!(step.listings[0].folder(), "");
    assert_eq!(step.listings[0].input.cwd, "/p");
    assert!(!tree.ready());
}

#[test]
fn a_folder_lists_when_opened_and_folds_away_when_closed() {
    let mut fixture = Fixture::new(&[]);
    fixture.toggle("src");
    assert!(fixture.shows("  view"));
    assert!(fixture.shows("  main.rs"));
    fixture.toggle("src");
    assert!(!fixture.shows("  main.rs"));
    // Opened again, it shows what it listed without asking the server.
    assert!(fixture.tree.toggle("src").listings.is_empty());
    assert!(fixture.shows("  main.rs"));
}

#[test]
fn a_folder_whose_only_child_is_a_folder_shows_as_one_row() {
    let mut fixture = Fixture::new(&[]);
    // Opening ".github" lists it and opens its only child, which then
    // shows on its row.
    fixture.toggle(".github");
    let labels = fixture.labels();
    assert_eq!(labels[0], ".github/workflows");
    assert_eq!(labels[1], "  ci.yml");
    let rows = fixture.tree.rows();
    assert_eq!(rows[0].path, ".github/workflows");
    assert!(rows[0].is_open());

    // Closing the row closes both, so neither shows open on its own.
    fixture.toggle(".github/workflows");
    assert_eq!(fixture.labels()[0], ".github/workflows");
    assert!(!fixture.tree.rows()[0].is_open());
    assert!(fixture.tree.remembered().is_empty());
}

#[test]
fn opening_a_chain_stops_at_a_folder_with_more_than_one_child() {
    let mut fixture = Fixture::new(&[]);
    fixture.toggle("crates");
    let labels = fixture.labels();
    let at = labels
        .iter()
        .position(|label| label == "crates/app")
        .unwrap();
    assert_eq!(labels[at + 1], "  src");
    assert_eq!(labels[at + 2], "  Cargo.toml");
    assert!(!fixture.tree.rows()[at + 1].is_open());
}

#[test]
fn an_ignored_only_child_is_left_closed() {
    let mut tree = tree_with(&[("a", EntryKind::Directory)]);
    let step = tree.toggle("a");
    let a = step.listings[0].clone();
    let mut only = listing(&[("a/vendor", EntryKind::Directory)]);
    only.entries[0].ignored = true;
    let step = tree.receive("a", a.ticket, Ok(only));
    assert!(step.listings.is_empty());
    assert_eq!(tree.remembered(), ["a"]);

    // An ignored folder opens its ignored only child with it.
    let mut fixture = Fixture::new(&[]);
    fixture.toggle("node_modules");
    assert!(fixture.shows("node_modules/left-pad"));
    assert!(fixture.shows("  index.js"));
}

#[test]
fn an_answer_a_later_request_overtook_is_dropped() {
    let (mut tree, step) = FileTree::new("/p".into(), Vec::new());
    let first = step.listings[0].clone();
    let refresh = tree.refresh();
    let second = refresh.listings[0].clone();
    assert_ne!(first.ticket, second.ticket);
    tree.receive(
        "",
        first.ticket,
        Ok(listing(&[("old.rs", EntryKind::File)])),
    );
    assert!(!tree.ready());
    tree.receive(
        "",
        second.ticket,
        Ok(listing(&[("new.rs", EntryKind::File)])),
    );
    let labels: Vec<String> = tree.rows().into_iter().map(|row| row.label).collect();
    assert_eq!(labels, ["new.rs"]);
}

#[test]
fn a_listing_keeps_only_the_folders_children() {
    let tree = tree_with(&[("a.rs", EntryKind::File), ("deep/b.rs", EntryKind::File)]);
    let labels: Vec<String> = tree.rows().into_iter().map(|row| row.label).collect();
    assert_eq!(labels, ["a.rs"]);
}

#[test]
fn a_refresh_lists_what_shows_and_the_rest_when_it_shows() {
    let mut fixture = Fixture::new(&[]);
    fixture.toggle("src");
    fixture.toggle("src/view");
    fixture.toggle("docs");
    fixture.toggle("docs");
    let step = fixture.tree.refresh();
    let mut folders: Vec<&str> = step.listings.iter().map(Listing::folder).collect();
    folders.sort();
    assert_eq!(folders, ["", "src", "src/view"]);
    answer(&mut fixture.tree, step);
    // The closed folder is read again once it opens.
    let step = fixture.tree.toggle("docs");
    let folders: Vec<&str> = step.listings.iter().map(Listing::folder).collect();
    assert_eq!(folders, ["docs"]);
}

#[test]
fn a_folder_that_went_away_is_let_go() {
    let mut tree = tree_with(&[("a", EntryKind::Directory), ("b", EntryKind::Directory)]);
    for folder in ["a", "b"] {
        let step = tree.toggle(folder);
        let listed = step.listings[0].clone();
        let file = format!("{folder}/x");
        let other = format!("{folder}/y");
        tree.receive(
            folder,
            listed.ticket,
            Ok(listing(&[
                (&file, EntryKind::File),
                (&other, EntryKind::File),
            ])),
        );
    }
    let step = tree.refresh();
    let root = step
        .listings
        .iter()
        .find(|listing| listing.folder().is_empty())
        .unwrap()
        .clone();
    tree.receive("", root.ticket, Ok(listing(&[("b", EntryKind::Directory)])));
    assert_eq!(tree.remembered(), ["b"]);
    assert!(tree.rows().iter().all(|row| !row.path.starts_with('a')));
}

#[test]
fn a_failed_listing_shows_its_error_and_a_refresh_tries_again() {
    let (mut tree, step) = FileTree::new("/p".into(), Vec::new());
    let root = step.listings[0].clone();
    tree.receive("", root.ticket, Err("No such folder.".into()));
    assert_eq!(tree.error(), Some("No such folder."));
    let step = tree.refresh();
    assert_eq!(step.listings.len(), 1);
    tree.receive("", step.listings[0].ticket, Ok(listing(&[])));
    assert_eq!(tree.error(), None);
    assert!(tree.ready());
}

#[test]
fn opens_last_times_folders_as_they_are_listed() {
    let fixture = Fixture::new(&["src", "src/view", "docs"]);
    assert!(fixture.shows("    panel.rs"));
    assert!(fixture.shows("  ui.md"));
    assert_eq!(fixture.tree.remembered(), ["docs", "src", "src/view"]);
}

#[test]
fn expand_all_opens_every_folder_but_the_ignored_ones() {
    let mut fixture = Fixture::new(&[]);
    assert!(fixture.tree.has_folders());
    assert!(!fixture.tree.showing_all());
    let step = fixture.tree.toggle_all();
    answer(&mut fixture.tree, step);
    assert!(fixture.tree.all_open());
    assert!(fixture.shows("  ci.yml"));
    assert!(fixture.shows("    panel.rs"));
    assert!(
        !fixture
            .labels()
            .iter()
            .any(|label| label.contains("index.js"))
    );
    // Closing one folder turns it off; the button then opens them again.
    fixture.toggle("docs");
    assert!(!fixture.tree.showing_all());
    let step = fixture.tree.toggle_all();
    answer(&mut fixture.tree, step);
    assert!(fixture.tree.showing_all());
    fixture.tree.toggle_all();
    assert!(fixture.tree.rows().iter().all(|row| !row.is_open()));
}

#[test]
fn the_keys_move_open_and_close() {
    let mut fixture = Fixture::new(&[]);
    let rows = fixture.tree.rows();
    fixture.tree.key(Key::Down, &rows);
    assert_eq!(fixture.tree.selected(), Some(".github"));
    fixture.tree.key(Key::Down, &rows);
    assert_eq!(fixture.tree.selected(), Some("crates"));
    let step = fixture.tree.key(Key::Right, &rows);
    answer(&mut fixture.tree, step);
    // The folder opened with its only child, so its row is now that child.
    let rows = fixture.tree.rows();
    assert_eq!(rows[1].path, "crates/app");
    fixture.tree.key(Key::Home, &rows);
    fixture.tree.key(Key::Down, &rows);
    fixture.tree.key(Key::Right, &rows);
    assert_eq!(fixture.tree.selected(), Some("crates/app/src"));
    fixture.tree.key(Key::Left, &rows);
    assert_eq!(fixture.tree.selected(), Some("crates/app"));
    fixture.tree.key(Key::Left, &rows);
    assert!(!fixture.tree.rows()[1].is_open());
    let rows = fixture.tree.rows();
    fixture.tree.key(Key::End, &rows);
    assert_eq!(fixture.tree.selected(), Some("README.md"));
    let step = fixture.tree.key(Key::Enter, &rows);
    assert_eq!(step.open.as_deref(), Some("README.md"));
    fixture.tree.key(Key::Home, &rows);
    assert_eq!(fixture.tree.selected(), Some(".github"));
}

#[test]
fn a_click_opens_a_file_and_toggles_a_folder() {
    let mut fixture = Fixture::new(&[]);
    let rows = fixture.tree.rows();
    let readme = rows.iter().find(|row| row.label == "README.md").unwrap();
    assert_eq!(
        fixture.tree.click(readme).open.as_deref(),
        Some("README.md")
    );
    assert_eq!(fixture.tree.selected(), Some("README.md"));
    let docs = rows.iter().find(|row| row.label == "docs").unwrap();
    let step = fixture.tree.click(docs);
    assert_eq!(step.open, None);
    assert_eq!(step.listings.len(), 1);
}

#[test]
fn search_filters_to_matches_with_the_servers_from_closed_folders() {
    let mut fixture = Fixture::new(&[]);
    let ticket = fixture.tree.set_search(" ROWS ".into()).unwrap();
    // While the server searches, only listed paths can match.
    assert!(fixture.tree.search_pending());
    assert!(fixture.tree.rows().is_empty());
    let input = fixture.tree.search_due(ticket).unwrap();
    assert_eq!(input.query, "ROWS");
    assert_eq!(input.limit, SEARCH_LIMIT);
    fixture
        .tree
        .receive_search(ticket, Ok(crate::testing::search(&input)));
    assert!(!fixture.tree.search_pending());
    assert_eq!(fixture.labels(), ["src/view", "  rows.rs"]);
    let rows = fixture.tree.rows();
    assert!(rows[1].matched);
    assert!(!rows[0].matched);

    // Closing a folder in the search keeps its row.
    fixture.toggle("src/view");
    assert_eq!(fixture.labels(), ["src/view"]);

    // Clearing the search shows the tree as it was.
    assert_eq!(fixture.tree.set_search(String::new()), None);
    assert!(!fixture.shows("  rows.rs"));
    assert!(!fixture.tree.searching());
}

#[test]
fn a_new_query_supersedes_the_one_out() {
    let mut fixture = Fixture::new(&[]);
    let first = fixture.tree.set_search("doc".into()).unwrap();
    let second = fixture.tree.set_search("docs".into()).unwrap();
    assert_eq!(fixture.tree.search_due(first), None);
    assert!(fixture.tree.search_due(second).is_some());
    // Spaces around the same query do not search again.
    assert_eq!(fixture.tree.set_search(" docs".into()), None);
    fixture.tree.receive_search(first, Err("late".into()));
    assert_eq!(fixture.tree.search_error(), None);
}

#[test]
fn reveal_opens_the_folders_above_and_scrolls_once() {
    let mut fixture = Fixture::new(&[]);
    let step = fixture.tree.reveal("src/view/rows.rs");
    let mut folders: Vec<&str> = step.listings.iter().map(Listing::folder).collect();
    folders.sort();
    assert_eq!(folders, ["src", "src/view"]);
    answer(&mut fixture.tree, step);
    let rows = fixture.tree.rows();
    let at = fixture.tree.take_scroll_to(&rows).unwrap();
    assert_eq!(rows[at].path, "src/view/rows.rs");
    assert_eq!(fixture.tree.take_scroll_to(&rows), None);
    assert_eq!(fixture.tree.selected(), Some("src/view/rows.rs"));
}

#[test]
fn a_folder_the_crumbs_go_to_opens_before_the_folder_above_it_is_listed() {
    let (mut tree, first) = FileTree::new(crate::testing::FOLDER.into(), Vec::new());
    let step = tree.reveal_folder("src/view");
    answer(&mut tree, first);
    answer(&mut tree, step);
    let labels: Vec<String> = tree.rows().iter().map(|row| row.label.clone()).collect();
    assert!(labels.iter().any(|label| label == "panel.rs"), "{labels:?}");
    assert_eq!(tree.selected(), Some("src/view"));
}

#[test]
fn a_revealed_folder_opens_and_its_children_list() {
    let mut fixture = Fixture::new(&[]);
    let step = fixture.tree.reveal("src");
    answer(&mut fixture.tree, step);
    assert!(fixture.shows("  main.rs"));
    assert_eq!(fixture.tree.selected(), Some("src"));
    let names: Vec<&str> = fixture
        .tree
        .children("src")
        .unwrap()
        .iter()
        .map(Entry::name)
        .collect();
    assert_eq!(names, ["view", "main.rs", "tree.rs"]);
    assert!(fixture.tree.children("docs").is_none());
    let step = fixture.tree.list_folder("docs");
    assert_eq!(step.listings.len(), 1);
    answer(&mut fixture.tree, step);
    assert!(fixture.tree.list_folder("docs").listings.is_empty());
}
