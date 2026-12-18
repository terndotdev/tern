//! A fake project's folders and files, listed, searched and read as a
//! server would, for examples and tests that run without one. Behind the
//! `testing` feature.

use tern_protocol::project::{
    EntryKind, ListEntriesInput, ListEntriesResult, ProjectEntry, SearchEntriesInput,
    SearchEntriesResult,
};

/// The fake project's folder.
pub const FOLDER: &str = "/work/tern";

/// Every file and folder of the fake project, a folder ending in `/`, and
/// whether Git ignores it. Listed in no order, as a file system lists them.
const ENTRIES: &[(&str, bool)] = &[
    ("src/", false),
    ("src/main.rs", false),
    ("src/tree.rs", false),
    ("src/view/", false),
    ("src/view/panel.rs", false),
    ("src/view/rows.rs", false),
    ("README.md", false),
    ("Cargo.toml", false),
    (".gitignore", false),
    (".github/", false),
    (".github/workflows/", false),
    (".github/workflows/ci.yml", false),
    ("crates/", false),
    ("crates/app/", false),
    ("crates/app/src/", false),
    ("crates/app/src/lib.rs", false),
    ("crates/app/Cargo.toml", false),
    ("docs/", false),
    ("docs/ui.md", false),
    ("docs/logo.svg", false),
    ("docs/screenshot.png", false),
    ("web/", false),
    ("web/package.json", false),
    ("web/index.tsx", false),
    ("web/styles.css", false),
    ("Dockerfile", false),
    ("target/", true),
    ("target/debug/", true),
    ("node_modules/", true),
    ("node_modules/left-pad/", true),
    ("node_modules/left-pad/index.js", true),
    (".env", true),
];

fn entry(path: &str, ignored: bool) -> ProjectEntry {
    let (path, kind) = match path.strip_suffix('/') {
        Some(folder) => (folder, EntryKind::Directory),
        None => (path, EntryKind::File),
    };
    ProjectEntry {
        path: path.to_owned(),
        kind,
        ignored,
    }
}

/// The children of the folder `input` names, as `projects.listEntries`
/// lists them.
pub fn list(input: &ListEntriesInput) -> ListEntriesResult {
    let entries = ENTRIES
        .iter()
        .map(|(path, ignored)| entry(path, *ignored))
        .filter(|entry| {
            let parent = entry.path.rfind('/').map_or("", |at| &entry.path[..at]);
            parent == input.directory_path
        })
        .collect();
    ListEntriesResult {
        entries,
        truncated: false,
    }
}

/// The paths that hold the query, as `projects.searchEntries` finds them,
/// leaving out what Git ignores as the server's index does.
pub fn search(input: &SearchEntriesInput) -> SearchEntriesResult {
    let query = input.query.to_lowercase();
    let entries: Vec<ProjectEntry> = ENTRIES
        .iter()
        .filter(|(_, ignored)| !ignored)
        .map(|(path, _)| entry(path, false))
        .filter(|entry| entry.path.to_lowercase().contains(&query))
        .collect();
    let truncated = entries.len() > input.limit as usize;
    SearchEntriesResult {
        entries: entries.into_iter().take(input.limit as usize).collect(),
        truncated,
    }
}

/// The text of the fake project's file at `path`, from the folder, as
/// `projects.readFile` reads it: a few lines of its own for some files, and
/// a line naming it for the rest.
pub fn text(path: &str) -> String {
    let own = match path {
        "src/main.rs" => "fn main() {\n    tern::run();\n}\n",
        "README.md" => "# tern\n\nA desktop client for coding agents.\n",
        "Cargo.toml" => "[package]\nname = \"tern\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        _ => return format!("The text of {path}\n"),
    };
    own.to_owned()
}
