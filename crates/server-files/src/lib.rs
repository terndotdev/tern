//! The stateless reads: host resources, filesystem browsing, project file
//! reads and search, and a folder's Git branches, answered word for word as
//! upstream answers them. They only read the disk, apart from [`tree`], which copies a
//! folder for the server's repairs of a database copied from another base dir.
//!
//! Each method takes its project folder as `cwd` in the payload, as
//! upstream's does. The server's own folders matter in two places: reads
//! refuse its state files, and the host's free disk space is measured where
//! it keeps its data ([`ServerPaths`]).
//!
//! Own mode answers them on its socket (`own::socket`), and `vcs.listRefs`
//! with [`refs::list`] through `own::vcs`.

pub mod browse;
pub mod collation;
pub mod git;
pub mod host;
pub mod index;
pub mod json;
pub mod listing;
pub mod metadata;
pub mod node;
mod platform;
pub mod project_file;
pub mod read_file;
pub mod refs;
pub mod tree;
pub mod wire;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
pub use tern_server_paths::{access, canonicalize, links, plain};

/// What Rust does with a read.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// The value its `Exit` succeeds with.
    Value(Value),
    /// The error its `Exit` fails with.
    Failure(Value),
    /// An unexpected failure outside the method's declared errors.
    Defect(&'static str),
    /// Rust has no answer: a payload upstream's schema refuses, or a case
    /// not ported.
    Unanswered,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Read {
    HostResources,
    Browse,
    Metadata,
    ReadFile,
    ListEntries,
    ListIgnoredFiles,
    SearchEntries,
    SearchContents,
    ListRefs,
}

/// How long the tests wait for what must come. It only stops a test that hangs, so it is far more
/// than a slow computer needs.
const PATIENCE: Duration = Duration::from_secs(60);

/// What the reads share across sockets.
pub struct Reads {
    /// `os.homedir()` of this process.
    home: Option<String>,
    /// The folders of the server that answers.
    paths: Option<ServerPaths>,
    pub(crate) indexes: index::Indexes,
    host: host::HostState,
    /// How long a content search looks for more once it found something.
    search_budget: Duration,
}

impl Reads {
    /// The reads of the server with `paths`, with this process's home.
    pub fn new(paths: ServerPaths) -> Arc<Self> {
        let home = std::env::home_dir().and_then(|home| home.to_str().map(str::to_owned));
        Self::build(home, Some(paths), index::SEARCH_BUDGET)
    }

    /// For tests: a fixed home and server folders, and content searches that find all there is
    /// however slow the computer is.
    pub fn with_paths(home: &str, paths: Option<ServerPaths>) -> Arc<Self> {
        Self::build(Some(home.to_owned()), paths, PATIENCE)
    }

    /// For tests: whether the content index of `cwd`, a resolved folder, has
    /// finished its scan and warmup, so fff answers the next content search.
    /// `false` while no search has started one.
    pub fn content_index_ready(&self, cwd: &str) -> Result<bool, String> {
        self.indexes
            .content_ready(cwd)
            .map_err(|error| format!("{error:?}"))
    }

    fn build(
        home: Option<String>,
        paths: Option<ServerPaths>,
        search_budget: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            home,
            paths,
            indexes: index::Indexes::default(),
            host: host::HostState::default(),
            search_budget,
        })
    }

    fn home(&self) -> Option<&str> {
        self.home.as_deref()
    }

    fn server_paths(&self) -> Option<&ServerPaths> {
        self.paths.as_ref()
    }

    /// Flags a folder's indexes for a rescan, as upstream does after it
    /// writes a file there.
    pub fn refresh(self: &Arc<Self>, cwd: String) {
        let reads = self.clone();
        tokio::task::spawn_blocking(move || reads.indexes.refresh(&reads, &cwd));
    }
}

/// The server's folders.
#[derive(Clone)]
pub struct ServerPaths {
    pub base_dir: String,
    state_dir: String,
    /// The home of the user the server runs for, when it has one.
    home: Option<String>,
}

impl ServerPaths {
    /// The folders of the base folder the server serves, with `home` for the worktrees folder.
    pub fn own(base_dir: &Path, state_dir: &Path, home: Option<&Path>) -> Self {
        Self {
            base_dir: base_dir.to_string_lossy().into_owned(),
            state_dir: state_dir.to_string_lossy().into_owned(),
            home: home
                .map(|home| home.to_string_lossy().into_owned())
                .filter(|home| !home.is_empty()),
        }
    }

    /// Where new worktrees go while `worktreesDirectory` is empty: `~/.tern/worktrees`, a short
    /// path without spaces, or the base folder's `worktrees` when there is no home.
    pub fn worktrees_dir(&self) -> String {
        match &self.home {
            Some(home) => node::join(&[home, ".tern", "worktrees"]),
            None => self.former_worktrees_dir(),
        }
    }

    /// The base folder's `worktrees`, where new worktrees went before `~/.tern/worktrees`. The
    /// worktrees threads keep there stay managed.
    pub fn former_worktrees_dir(&self) -> String {
        node::join(&[&self.base_dir, "worktrees"])
    }

    /// The base folder's `scratch`, where No project threads kept their folders before
    /// `~/.tern/scratch`. Earlier threads stay there and keep working.
    pub fn former_scratch_dir(&self) -> String {
        node::join(&[&self.base_dir, "scratch"])
    }

    /// Upstream's `isServerInternalPath`: its secrets and databases, which
    /// file reads do not serve.
    pub fn is_internal(&self, file: &str) -> bool {
        let file = real_path_or_resolved(file);
        // macOS does not resolve `/dev/fd/N` to the open file's path.
        if node::is_within_root(&file, "/dev/fd") {
            return true;
        }
        let secrets = real_path_or_resolved(&node::join(&[&self.state_dir, "secrets"]));
        let state_dir = real_path_or_resolved(&self.state_dir);
        node::is_within_root(&file, &secrets)
            || (node::dirname(&file) == state_dir && node::basename(&file).contains(".sqlite"))
    }
}

/// Native `realpath`, or the path resolved when it cannot be.
fn real_path_or_resolved(path: &str) -> String {
    real_path(path)
        .ok()
        .or_else(|| node::resolve(&[path]))
        .unwrap_or_else(|| path.to_owned())
}

/// A folder's children in the order Node's `readdir` gives them: libuv's
/// `scandir` sorts names byte by byte.
pub fn read_dir(path: &str) -> std::io::Result<Vec<std::fs::DirEntry>> {
    let mut children: Vec<std::fs::DirEntry> =
        std::fs::read_dir(path)?.filter_map(Result::ok).collect();
    children.sort_by(|left, right| {
        left.file_name()
            .as_encoded_bytes()
            .cmp(right.file_name().as_encoded_bytes())
    });
    Ok(children)
}

/// `fs.realpath` as a string.
pub fn real_path(path: &str) -> std::io::Result<String> {
    canonicalize(path).map(|path| path.to_string_lossy().into_owned())
}

/// Opens the regular file at `real`, a path with its links followed, and not
/// one a link put there since. It never waits on a pipe.
pub fn open_resolved(real: &Path) -> std::io::Result<(std::fs::File, std::fs::Metadata)> {
    let file = access::open(real)?;
    let metadata = file.metadata()?;
    // A folder on the way may have become a link as well.
    if !metadata.is_file() || canonicalize(real)? != real {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("{} is no longer a file", real.display()),
        ));
    }
    Ok((file, metadata))
}

/// Answers one read, off the async threads since each one blocks on the
/// disk or on Git.
pub async fn answer(
    read: Read,
    payload: Option<&serde_json::value::RawValue>,
    reads: &Arc<Reads>,
) -> Outcome {
    let Some(payload) =
        payload.and_then(|payload| serde_json::from_str::<Value>(payload.get()).ok())
    else {
        return Outcome::Unanswered;
    };
    let reads = reads.clone();
    tokio::task::spawn_blocking(move || match read {
        Read::HostResources => host::answer(&reads, &payload),
        Read::Browse => browse::answer(&reads, &payload),
        Read::Metadata => metadata::answer(&reads, &payload),
        Read::ReadFile => read_file::answer(&reads, &payload),
        Read::ListEntries => listing::list_entries(&reads, &payload),
        Read::ListIgnoredFiles => listing::list_ignored_files(&reads, &payload),
        Read::SearchEntries => index::search_entries(&reads, &payload),
        Read::SearchContents => index::search_contents(&reads, &payload),
        Read::ListRefs => refs::answer(&reads, &payload),
    })
    .await
    .unwrap_or(Outcome::Unanswered)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_server_paths::testing::local;

    #[test]
    fn new_worktrees_go_under_the_home_and_the_base_folder_keeps_its_former_ones() {
        let base = local("/base");
        let state = local("/base/userdata");
        let (base, state) = (Path::new(&base), Path::new(&state));
        let home = local("/home/me");
        let with_home = ServerPaths::own(base, state, Some(Path::new(&home)));
        assert_eq!(with_home.worktrees_dir(), local("/home/me/.tern/worktrees"));
        assert_eq!(with_home.former_worktrees_dir(), local("/base/worktrees"));
        assert_eq!(with_home.former_scratch_dir(), local("/base/scratch"));
        // Without a home, new worktrees stay where they went before.
        for home in [None, Some(Path::new(""))] {
            let without = ServerPaths::own(base, state, home);
            assert_eq!(without.worktrees_dir(), local("/base/worktrees"));
            assert_eq!(without.former_worktrees_dir(), local("/base/worktrees"));
        }
    }
}
