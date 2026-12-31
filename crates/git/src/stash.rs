//! Git stashes of a thread's folder: where to find the `git` CLI, the
//! arguments of each stash command, how to read what they print, and which
//! of them the folder's state allows.
//!
//! The server offers no stash call, so tern runs the local `git` in the
//! folder, which it can only do for a server on this Mac. The app runs the
//! commands, and this module builds their arguments and reads their output.

use std::path::{Path, PathBuf};

use jiff::Timestamp;
use tern_core::cli::candidates;
use tern_protocol::vcs::VcsStatus;

use crate::git_actions::Reason;

#[cfg(unix)]
mod platform {
    use std::path::PathBuf;

    /// Where Homebrew and the Command Line Tools put `git`, for a Mac where
    /// it is not on `PATH`, as when tern starts from Finder.
    pub(super) fn known_binaries() -> Vec<PathBuf> {
        [
            "/opt/homebrew/bin/git",
            "/usr/local/bin/git",
            "/usr/bin/git",
        ]
        .map(PathBuf::from)
        .into()
    }
}

#[cfg(windows)]
mod platform {
    use std::path::PathBuf;

    use tern_core::dirs;

    /// Where Git for Windows puts `git`, installed for everyone or for one
    /// user.
    pub(super) fn known_binaries() -> Vec<PathBuf> {
        let programs = dirs::local_app_data().map(|folder| folder.join("Programs"));
        [Some(dirs::program_files()), programs]
            .into_iter()
            .flatten()
            .map(|folder| folder.join(r"Git\cmd\git.exe"))
            .collect()
    }
}

/// The places to look for the `git` CLI, in the order to try them: the path
/// the user chose, then each folder on `PATH`, then where the usual
/// installers put it. A place named twice is tried once.
pub fn git_candidates(
    chosen: Option<&str>,
    path: Option<&str>,
    home: Option<&Path>,
) -> Vec<PathBuf> {
    candidates("git", chosen, path, home, platform::known_binaries())
}

/// Reads `git --version`: "git version 2.39.5 (Apple Git-154)" is
/// "2.39.5 (Apple Git-154)".
pub fn parse_version(text: &str) -> Option<String> {
    let version = text.trim().strip_prefix("git version ")?.trim();
    (!version.is_empty()).then(|| version.to_owned())
}

/// One stash, as `git stash list` names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stash {
    /// Its place in the list, 0 for the latest, as in `stash@{0}`. It moves
    /// as stashes come and go, so the stash is acted on by its commit.
    pub index: usize,
    /// The stash's commit.
    pub oid: String,
    /// The branch it was made on, `None` on a detached HEAD.
    pub branch: Option<String>,
    /// The message given, or for a stash made without one the subject of the
    /// commit it was made on.
    pub message: String,
    /// Whether it was made without a message, as git's "WIP on" says.
    pub untitled: bool,
    /// When it was made.
    pub created: Option<Timestamp>,
}

impl Stash {
    /// The name git gives it now, `stash@{n}`.
    pub fn name(&self) -> String {
        format!("stash@{{{}}}", self.index)
    }
}

/// The arguments that list the stashes, one per line with its commit, name,
/// time and reflog subject apart.
pub fn list_args() -> Vec<String> {
    ["stash", "list", "--format=%H%x00%gd%x00%ct%x00%gs"]
        .map(str::to_owned)
        .to_vec()
}

/// Reads what [`list_args`] prints, latest first. A line it cannot read is
/// passed over.
pub fn parse_list(text: &str) -> Vec<Stash> {
    let mut stashes: Vec<Stash> = text.lines().filter_map(parse_line).collect();
    stashes.sort_by_key(|stash| stash.index);
    stashes
}

fn parse_line(line: &str) -> Option<Stash> {
    let mut fields = line.splitn(4, '\0');
    let oid = fields.next()?.trim();
    let index = fields
        .next()?
        .strip_prefix("stash@{")?
        .strip_suffix('}')?
        .parse()
        .ok()?;
    let created = fields
        .next()?
        .parse::<i64>()
        .ok()
        .and_then(|seconds| Timestamp::from_second(seconds).ok());
    let (branch, message, untitled) = parse_subject(fields.next().unwrap_or_default());
    (!oid.is_empty()).then(|| Stash {
        index,
        oid: oid.to_owned(),
        branch,
        message,
        untitled,
        created,
    })
}

/// Reads a stash's reflog subject: "On main: message" for one made with a
/// message, "WIP on main: 1a2b3c4 subject" for one made without.
fn parse_subject(subject: &str) -> (Option<String>, String, bool) {
    let (rest, untitled) = match subject.strip_prefix("WIP on ") {
        Some(rest) => (rest, true),
        None => match subject.strip_prefix("On ") {
            Some(rest) => (rest, false),
            None => return (None, subject.trim().to_owned(), false),
        },
    };
    // A branch name cannot hold a colon, so the first one ends it.
    let Some((branch, message)) = rest.split_once(": ") else {
        return (None, subject.trim().to_owned(), false);
    };
    let branch = (branch != "(no branch)").then(|| branch.to_owned());
    let mut message = message.trim();
    if untitled {
        // The short commit before the subject says nothing a person reads.
        if let Some((commit, subject)) = message.split_once(' ')
            && commit.chars().all(|char| char.is_ascii_hexdigit())
        {
            message = subject.trim();
        }
    }
    (branch, message.to_owned(), untitled)
}

/// The arguments that stash the working changes, with `message` when it is
/// not blank, and the untracked files too when asked.
pub fn push_args(message: &str, include_untracked: bool) -> Vec<String> {
    let mut args = vec!["stash".to_owned(), "push".to_owned()];
    if include_untracked {
        args.push("--include-untracked".to_owned());
    }
    let message = message.trim();
    if !message.is_empty() {
        args.push("--message".to_owned());
        args.push(message.to_owned());
    }
    args
}

/// What can be done to a stash in the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Brings its changes back and keeps it.
    Apply,
    /// Brings its changes back and drops it, unless they conflict.
    Pop,
    /// Deletes it.
    Drop,
}

/// The arguments that do `action` to the stash whose commit is `oid`, by
/// the name it has in `list` now, or `None` when it is gone.
pub fn action_args(action: Action, list: &[Stash], oid: &str) -> Option<Vec<String>> {
    let stash = list.iter().find(|stash| stash.oid == oid)?;
    let verb = match action {
        Action::Apply => "apply",
        Action::Pop => "pop",
        Action::Drop => "drop",
    };
    Some(vec!["stash".to_owned(), verb.to_owned(), stash.name()])
}

/// The arguments that print a stash's changes as a patch, its untracked
/// files included.
pub fn show_args(oid: &str) -> Vec<String> {
    [
        "stash",
        "show",
        "--patch",
        "--include-untracked",
        "--no-color",
        "--no-ext-diff",
        oid,
    ]
    .map(str::to_owned)
    .to_vec()
}

/// A stash command, to run on a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    Push {
        message: String,
        include_untracked: bool,
    },
    /// An action on the stash whose commit this is.
    Entry(Action, String),
}

/// How a stash command ended well.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Done {
    Stashed,
    /// There was nothing to stash.
    NothingToStash,
    Applied,
    Popped,
    Dropped,
}

/// Why a stash command did not do what it was asked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The changes came back with conflicts to resolve in the files. A pop
    /// keeps the stash then.
    Conflicts,
    /// Changes in the folder would be overwritten, in these files.
    WouldOverwrite(Vec<String>),
    /// The stash is no longer in the list.
    Gone,
    /// What git said.
    Other(String),
}

/// Reads how `op` ended from whether git succeeded and what it printed,
/// with `LC_ALL=C` so it prints English.
pub fn outcome(op: &Op, success: bool, stdout: &str, stderr: &str) -> Result<Done, Failure> {
    let said = format!("{stdout}\n{stderr}");
    if said.contains("CONFLICT") {
        return Err(Failure::Conflicts);
    }
    if said.contains("would be overwritten") {
        // The files follow the line that says so, each on a tabbed line. A
        // status git prints with them lists files with tabs too.
        let files = said
            .lines()
            .skip_while(|line| !line.contains("would be overwritten"))
            .skip(1)
            .take_while(|line| line.starts_with('\t'))
            .map(|line| line.trim().to_owned())
            .filter(|line| !line.is_empty())
            .collect();
        return Err(Failure::WouldOverwrite(files));
    }
    if !success {
        let text = if stderr.trim().is_empty() {
            stdout
        } else {
            stderr
        };
        return Err(Failure::Other(text.trim().to_owned()));
    }
    Ok(match op {
        Op::Push { .. } if said.contains("No local changes to save") => Done::NothingToStash,
        Op::Push { .. } => Done::Stashed,
        Op::Entry(Action::Apply, _) => Done::Applied,
        Op::Entry(Action::Pop, _) => Done::Popped,
        Op::Entry(Action::Drop, _) => Done::Dropped,
    })
}

/// What to read again after a stash command, and whether the stash whose
/// changes show is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Followup {
    pub reload_list: bool,
    /// The folder's state and the diff, which a command that touched the
    /// working changes moved.
    pub refresh_status: bool,
    /// Whether the stash shown in the diff was dropped, so the diff goes
    /// back to the thread's changes.
    pub leave_shown: bool,
}

/// What follows `op`, ended with `result`, while `shown` is the commit of
/// the stash whose changes show. A command that failed may still have
/// touched the folder, as an apply with conflicts does, so it reads
/// everything again too.
pub fn followup(op: &Op, result: &Result<Done, Failure>, shown: Option<&str>) -> Followup {
    let removed = match (op, result) {
        (Op::Entry(_, oid), Ok(Done::Popped | Done::Dropped)) => Some(oid.as_str()),
        (Op::Entry(_, oid), Err(Failure::Gone)) => Some(oid.as_str()),
        _ => None,
    };
    Followup {
        reload_list: true,
        refresh_status: !matches!(
            (op, result),
            (Op::Entry(Action::Drop, _), _)
                | (_, Ok(Done::NothingToStash))
                | (_, Err(Failure::Gone))
        ),
        leave_shown: removed.is_some() && removed == shown,
    }
}

/// Whether the stash whose commit is `shown` is still in `list`.
pub fn still_listed(list: &[Stash], shown: &str) -> bool {
    list.iter().any(|stash| stash.oid == shown)
}

/// The stashes of the thread's folder, and the command running on them.
#[derive(Debug, Default)]
pub struct Stashes {
    folder: Option<String>,
    /// The list once read, or why it could not be.
    list: Option<Result<Vec<Stash>, String>>,
    running: Option<Op>,
    /// How the last command ended, in the folder it ran in.
    report: Option<(String, Op, Result<Done, Failure>)>,
}

impl Stashes {
    /// The folder the list is of.
    pub fn folder(&self) -> Option<&str> {
        self.folder.as_deref()
    }

    /// The list once read, or why it could not be.
    pub fn list(&self) -> Option<&Result<Vec<Stash>, String>> {
        self.list.as_ref()
    }

    /// The command running, one at a time.
    pub fn running(&self) -> Option<&Op> {
        self.running.as_ref()
    }

    /// How the last command ended, in the folder it ran in.
    pub fn report(&self) -> Option<&(String, Op, Result<Done, Failure>)> {
        self.report.as_ref()
    }

    /// Follows the thread to `folder`, whose stashes are not read yet. How a
    /// command that ran while another thread showed ended still shows, in
    /// the folder it ran in.
    pub fn follow(&mut self, folder: Option<String>) {
        self.folder = folder;
        self.list = None;
        self.report
            .take_if(|(ran_in, _, _)| Some(&*ran_in) != self.folder.as_ref());
    }

    /// Reads the stashes of `folder`. The list shown stays until the answer.
    pub fn start_read(&mut self, folder: Option<String>) {
        self.folder = folder;
    }

    /// Takes in the list, or why it could not be read.
    pub fn finish_read(&mut self, list: Result<Vec<Stash>, String>) {
        self.list = Some(list);
    }

    /// Lets go of the list, when nothing can read it.
    pub fn forget_list(&mut self) {
        self.list = None;
    }

    /// `op` started.
    pub fn start(&mut self, op: Op) {
        self.running = Some(op);
        self.report = None;
    }

    /// The command running ended.
    pub fn end(&mut self) {
        self.running = None;
    }

    /// Says how `op` ended in `folder`.
    pub fn set_report(&mut self, folder: String, op: Op, result: Result<Done, Failure>) {
        self.report = Some((folder, op, result));
    }

    pub fn clear_report(&mut self) {
        self.report = None;
    }
}

/// Why a stash command cannot run now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blocked {
    /// The server runs on another machine, whose folders the local `git`
    /// cannot reach.
    Remote,
    /// No `git` CLI was found.
    NoGit,
    /// The folder is not in a repository, or its state is not known yet.
    NotRepo,
    /// A stash command is running.
    Busy,
    /// There are no working changes to stash.
    NoChanges,
    /// The folder's state shown may be out of date, for this reason, so
    /// whether it has changes to stash is not known.
    Unsettled(Reason),
}

/// Where tern stands to run stash commands on a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Context<'a> {
    /// Whether the server runs on this Mac.
    pub local: bool,
    pub git_found: bool,
    pub status: Option<&'a VcsStatus>,
    /// Why `status` may be out of date, as while it is read again.
    pub unsettled: Option<Reason>,
    pub busy: bool,
}

impl Context<'_> {
    /// Why the stashes cannot be listed or acted on, if they cannot.
    pub fn entries_blocked(&self) -> Option<Blocked> {
        if !self.local {
            Some(Blocked::Remote)
        } else if !self.git_found {
            Some(Blocked::NoGit)
        } else if !self.status.is_some_and(|status| status.is_repo) {
            Some(Blocked::NotRepo)
        } else if self.busy {
            Some(Blocked::Busy)
        } else {
            None
        }
    }

    /// Why the working changes cannot be stashed, if they cannot.
    pub fn push_blocked(&self) -> Option<Blocked> {
        self.entries_blocked()
            .or(self.unsettled.map(Blocked::Unsettled))
            .or_else(|| {
                (!self
                    .status
                    .is_some_and(|status| status.has_working_tree_changes))
                .then_some(Blocked::NoChanges)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(oid: &str, index: usize, time: i64, subject: &str) -> String {
        format!("{oid}\0stash@{{{index}}}\0{time}\0{subject}")
    }

    #[test]
    fn the_list_reads_latest_first_with_branch_and_message() {
        let text = [
            line("bbb", 1, 1_700_000_000, "On main: try a new greeting"),
            line(
                "aaa",
                0,
                1_700_000_600,
                "WIP on feat/x: 6bc16b6 initial commit",
            ),
            line("ccc", 2, 1_699_000_000, "On (no branch): detached work"),
        ]
        .join("\n");
        let list = parse_list(&text);
        assert_eq!(
            list.iter()
                .map(|stash| stash.oid.as_str())
                .collect::<Vec<_>>(),
            ["aaa", "bbb", "ccc"]
        );
        assert_eq!(list[0].branch.as_deref(), Some("feat/x"));
        assert_eq!(list[0].message, "initial commit");
        assert!(list[0].untitled);
        assert_eq!(list[0].name(), "stash@{0}");
        assert_eq!(list[0].created, Timestamp::from_second(1_700_000_600).ok());
        assert_eq!(list[1].message, "try a new greeting");
        assert!(!list[1].untitled);
        assert_eq!(list[2].branch, None);
        assert_eq!(list[2].message, "detached work");
    }

    #[test]
    fn a_message_keeps_its_colons_and_an_odd_line_is_passed_over() {
        let text = [
            line("aaa", 0, 1, "On main: fix: the login form"),
            "not a stash line".to_owned(),
            line("bbb", 1, 2, "custom subject"),
        ]
        .join("\n");
        let list = parse_list(&text);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].message, "fix: the login form");
        assert_eq!(list[1].branch, None);
        assert_eq!(list[1].message, "custom subject");
    }

    #[test]
    fn a_stash_is_acted_on_by_the_name_it_has_now() {
        let list = parse_list(
            &[
                line("new", 0, 2, "On main: b"),
                line("old", 1, 1, "On main: a"),
            ]
            .join("\n"),
        );
        assert_eq!(
            action_args(Action::Pop, &list, "old"),
            Some(vec!["stash".into(), "pop".into(), "stash@{1}".into()])
        );
        assert_eq!(action_args(Action::Drop, &list, "gone"), None);
    }

    #[test]
    fn a_blank_message_is_left_out() {
        assert_eq!(push_args("  ", false), ["stash", "push"]);
        assert_eq!(
            push_args(" wip ", true),
            ["stash", "push", "--include-untracked", "--message", "wip"]
        );
    }

    #[test]
    fn outcomes_read_conflicts_overwrites_and_nothing_to_stash() {
        let pop = Op::Entry(Action::Pop, "aaa".into());
        assert_eq!(
            outcome(&pop, false, "CONFLICT (content): Merge conflict in f\n", ""),
            Err(Failure::Conflicts)
        );
        let overwrite = "error: Your local changes to the following files would be overwritten by merge:\n\tsrc/a.rs\n\tb.txt\nPlease commit your changes or stash them before you merge.\nAborting\n";
        let status = "On branch main\nChanges not staged for commit:\n\tmodified:   src/a.rs\n";
        assert_eq!(
            outcome(&pop, false, status, overwrite),
            Err(Failure::WouldOverwrite(vec![
                "src/a.rs".into(),
                "b.txt".into()
            ]))
        );
        let push = Op::Push {
            message: String::new(),
            include_untracked: false,
        };
        assert_eq!(
            outcome(&push, true, "No local changes to save\n", ""),
            Ok(Done::NothingToStash)
        );
        assert_eq!(
            outcome(&pop, true, "Dropped refs/stash@{0}", ""),
            Ok(Done::Popped)
        );
        assert_eq!(
            outcome(&pop, false, "", "fatal: something\n"),
            Err(Failure::Other("fatal: something".into()))
        );
    }

    #[test]
    fn a_popped_or_dropped_stash_that_shows_leaves_the_diff() {
        let pop = Op::Entry(Action::Pop, "aaa".into());
        assert!(followup(&pop, &Ok(Done::Popped), Some("aaa")).leave_shown);
        assert!(!followup(&pop, &Ok(Done::Popped), Some("bbb")).leave_shown);
        // A pop with conflicts keeps the stash.
        let conflicted = followup(&pop, &Err(Failure::Conflicts), Some("aaa"));
        assert!(!conflicted.leave_shown);
        assert!(conflicted.reload_list && conflicted.refresh_status);
        let apply = Op::Entry(Action::Apply, "aaa".into());
        assert!(!followup(&apply, &Ok(Done::Applied), Some("aaa")).leave_shown);
        let drop = Op::Entry(Action::Drop, "aaa".into());
        let dropped = followup(&drop, &Ok(Done::Dropped), Some("aaa"));
        assert!(dropped.leave_shown && dropped.reload_list);
        // A drop leaves the working changes alone.
        assert!(!dropped.refresh_status);
    }

    #[test]
    fn every_command_reads_the_list_again() {
        let push = Op::Push {
            message: "m".into(),
            include_untracked: true,
        };
        let stashed = followup(&push, &Ok(Done::Stashed), None);
        assert!(stashed.reload_list && stashed.refresh_status && !stashed.leave_shown);
        let nothing = followup(&push, &Ok(Done::NothingToStash), None);
        assert!(nothing.reload_list && !nothing.refresh_status);
    }

    fn status(is_repo: bool, changes: bool) -> VcsStatus {
        VcsStatus {
            is_repo,
            has_primary_remote: false,
            is_default_ref: true,
            ref_name: Some("main".into()),
            has_working_tree_changes: changes,
            working_tree: Default::default(),
            has_upstream: false,
            ahead_count: 0,
            behind_count: 0,
            ahead_of_default_count: None,
            pr: None,
        }
    }

    #[test]
    fn stashing_needs_changes_but_the_list_does_not() {
        let clean = status(true, false);
        let context = Context {
            local: true,
            git_found: true,
            status: Some(&clean),
            unsettled: None,
            busy: false,
        };
        assert_eq!(context.push_blocked(), Some(Blocked::NoChanges));
        assert_eq!(context.entries_blocked(), None);
        let dirty = status(true, true);
        let context = Context {
            status: Some(&dirty),
            ..context
        };
        assert_eq!(context.push_blocked(), None);
        // While the status is read again, the changes it shows may be gone.
        let reading = Context {
            unsettled: Some(Reason::NoStatus),
            ..context
        };
        assert_eq!(
            reading.push_blocked(),
            Some(Blocked::Unsettled(Reason::NoStatus))
        );
        assert_eq!(reading.entries_blocked(), None);
        let busy = Context {
            busy: true,
            ..context
        };
        assert_eq!(busy.push_blocked(), Some(Blocked::Busy));
        assert_eq!(busy.entries_blocked(), Some(Blocked::Busy));
    }

    #[test]
    fn a_server_elsewhere_or_no_git_blocks_everything() {
        let dirty = status(true, true);
        let remote = Context {
            local: false,
            git_found: true,
            status: Some(&dirty),
            unsettled: None,
            busy: false,
        };
        assert_eq!(remote.push_blocked(), Some(Blocked::Remote));
        let no_git = Context {
            local: true,
            git_found: false,
            ..remote
        };
        assert_eq!(no_git.entries_blocked(), Some(Blocked::NoGit));
        let unknown = Context {
            git_found: true,
            status: None,
            ..no_git
        };
        assert_eq!(unknown.entries_blocked(), Some(Blocked::NotRepo));
        let not_repo_status = status(false, false);
        let not_repo = Context {
            status: Some(&not_repo_status),
            ..unknown
        };
        assert_eq!(not_repo.push_blocked(), Some(Blocked::NotRepo));
    }

    // Not on Windows: the `git_is_looked_for_where_chosen_then_on_path_then_where_installers_put_it` below covers it.
    #[cfg(unix)]
    #[test]
    fn git_is_looked_for_where_chosen_then_on_path_then_where_installers_put_it() {
        let home = Path::new("/Users/me");
        let found = git_candidates(
            Some("~/bin/git"),
            Some("/usr/bin::relative:/opt/x"),
            Some(home),
        );
        assert_eq!(
            found,
            [
                "/Users/me/bin/git",
                "/usr/bin/git",
                "/opt/x/git",
                "/opt/homebrew/bin/git",
                "/usr/local/bin/git",
            ]
            .map(PathBuf::from)
        );
    }

    // Not on macOS, Linux: the `git_is_looked_for_where_chosen_then_on_path_then_where_installers_put_it` above covers it.
    #[cfg(windows)]
    #[test]
    fn git_is_looked_for_where_chosen_then_on_path_then_where_installers_put_it() {
        let installed = tern_core::dirs::program_files().join(r"Git\cmd\git.exe");
        let found = git_candidates(
            Some(r"~\bin\git.exe"),
            Some(r"D:\Tools\git;relative"),
            Some(Path::new(r"C:\Users\Jo")),
        );
        assert_eq!(found[0], Path::new(r"C:\Users\Jo\bin\git.exe"));
        let place = |path: &Path| found.iter().position(|found| found == path);
        let on_path = place(Path::new(r"D:\Tools\git\git.exe"));
        assert!(
            on_path.is_some() && on_path < place(&installed),
            "{found:?}"
        );
    }

    #[test]
    fn the_version_is_read_from_what_git_prints() {
        assert_eq!(
            parse_version("git version 2.39.5 (Apple Git-154)\n").as_deref(),
            Some("2.39.5 (Apple Git-154)")
        );
        assert_eq!(parse_version("nope"), None);
    }

    #[test]
    fn another_folder_forgets_the_list_but_keeps_how_its_own_command_ended() {
        let op = Op::Entry(Action::Pop, "aaa".into());
        let mut stashes = Stashes::default();
        stashes.start_read(Some("/project".into()));
        stashes.finish_read(Ok(Vec::new()));
        stashes.start(op.clone());
        // The command ends in its folder while another thread shows.
        stashes.follow(Some("/worktree".into()));
        assert!(stashes.list().is_none());
        assert_eq!(stashes.running(), Some(&op));
        stashes.end();
        stashes.set_report("/project".into(), op, Ok(Done::Popped));

        stashes.follow(Some("/project".into()));
        assert!(stashes.report().is_some());
        stashes.follow(Some("/worktree".into()));
        assert!(stashes.report().is_none());
    }
}
