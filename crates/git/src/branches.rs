//! Where a new thread works: the project's folder, a new worktree, or a
//! worktree an earlier thread made, and on which branch.
//!
//! Ported from `BranchToolbar.logic.ts` in `upstream/apps/web/src/components`
//! and the branch helpers of `upstream/packages/shared/src/git.ts`.

use tern_protocol::command::WorkspaceStrategy;
use tern_protocol::ids::ProjectId;
use tern_protocol::vcs::VcsRef;

use tern_core::Shell;

/// The folder a new thread works in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Workspace {
    /// The project's own folder.
    #[default]
    Local,
    /// A worktree the server makes when the thread starts.
    NewWorktree,
    /// A worktree that already exists, such as an earlier thread's.
    Worktree(String),
}

/// What the user chose for a new thread.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choice {
    pub workspace: Workspace,
    /// The branch to work on, or with [`Workspace::NewWorktree`] the branch
    /// the worktree starts from. `None` takes what is checked out, or for a
    /// new worktree the default branch.
    pub branch: Option<String>,
}

/// A branch name as the user typed it, made one Git takes: spaces become
/// dashes. Ported from `sanitizeNewRefName`.
pub fn sanitize_new_ref_name(raw: &str) -> String {
    let mut name = String::new();
    let mut in_space = false;
    for character in raw.trim_matches(is_ascii_space).chars() {
        if is_ascii_space(character) {
            if !in_space {
                name.push('-');
            }
            in_space = true;
        } else {
            name.push(character);
            in_space = false;
        }
    }
    name
}

/// The whitespace `sanitizeNewRefName` turns into dashes.
fn is_ascii_space(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c')
}

/// The branch name of a remote branch once checked out, such as `main` for
/// `origin/main`. Ported from `deriveLocalBranchNameFromRemoteRef`.
pub fn local_name(name: &str, remote: Option<&str>) -> String {
    if let Some(rest) = remote.and_then(|remote| name.strip_prefix(&format!("{remote}/"))) {
        return rest.to_owned();
    }
    match name.find('/') {
        Some(index) if index > 0 && index < name.len() - 1 => name[index + 1..].to_owned(),
        _ => name.to_owned(),
    }
}

/// The branches in the order the picker lists them: the one checked out,
/// then the default, then the rest as the server listed them. A branch on
/// `origin` that has a local branch of the same name is left out.
///
/// Ported from the server's `listRefs` and `dedupeRemoteBranchesWithLocalMatches`.
pub fn sort(refs: Vec<VcsRef>) -> Vec<VcsRef> {
    let local: std::collections::HashSet<String> = refs
        .iter()
        .filter(|candidate| !candidate.is_remote)
        .map(|candidate| candidate.name.clone())
        .collect();
    let mut refs: Vec<VcsRef> = refs
        .into_iter()
        .filter(|candidate| {
            if !candidate.is_remote || candidate.remote_name.as_deref() != Some("origin") {
                return true;
            }
            let name = local_name(&candidate.name, None);
            name.is_empty() || !local.contains(&name)
        })
        .collect();
    // A stable sort keeps the server's order within each rank.
    refs.sort_by_key(
        |candidate| match (candidate.current, candidate.is_default) {
            (true, _) => 0,
            (false, true) => 1,
            (false, false) => 2,
        },
    );
    refs
}

/// Whether a branch named `name` shows for what the user typed: any name
/// for nothing typed, else a name containing the text, ignoring case, or
/// containing it as a branch name would spell it.
///
/// Ported from `shouldIncludeBranchPickerItem`.
pub fn matches(name: &str, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    let name = name.to_lowercase();
    if name.contains(&query) {
        return true;
    }
    let sanitized = sanitize_new_ref_name(&query);
    !sanitized.is_empty() && sanitized != query && name.contains(&sanitized)
}

/// The branches that show for `query`, in their order.
pub fn filter<'a>(refs: &'a [VcsRef], query: &str) -> Vec<&'a VcsRef> {
    refs.iter()
        .filter(|candidate| matches(&candidate.name, query))
        .collect()
}

/// The branch the picker offers to create from `query`, or `None` when it
/// offers none: nothing typed, a name already listed, or a choice of the
/// branch a new worktree starts from, which must exist.
pub fn new_branch(query: &str, refs: &[VcsRef], choice: &Choice) -> Option<String> {
    if choice.workspace == Workspace::NewWorktree {
        return None;
    }
    let name = sanitize_new_ref_name(query);
    if name.is_empty() || refs.iter().any(|candidate| candidate.name == name) {
        return None;
    }
    Some(name)
}

/// The branch a new worktree starts from when the user picked none: the
/// default branch, else the one checked out. Ported from
/// `resolveDefaultWorktreeBaseBranch`.
pub fn default_base(refs: &[VcsRef]) -> Option<&str> {
    refs.iter()
        .find(|candidate| candidate.is_default)
        .or_else(|| refs.iter().find(|candidate| candidate.current))
        .map(|candidate| candidate.name.as_str())
}

/// The worktree the latest thread of a project worked in, which a new thread
/// can work in again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviousWorktree {
    pub worktree_path: String,
}

impl PreviousWorktree {
    /// The server will read this worktree's HEAD at launch.
    pub fn choice(self) -> Choice {
        Choice {
            workspace: Workspace::Worktree(self.worktree_path),
            branch: None,
        }
    }
}

/// The worktree of `project`'s most recently updated thread that is not
/// archived and has one, other than `current`. Ported from
/// `resolvePreviousWorktreeSeed`.
pub fn previous_worktree(
    shell: &Shell,
    project: &ProjectId,
    current: Option<&str>,
) -> Option<PreviousWorktree> {
    shell
        .threads
        .iter()
        .filter(|thread| &thread.project_id == project)
        .filter(|thread| thread.archived_at.is_none() && thread.deleted_at.is_none())
        .filter(|thread| {
            thread
                .worktree_path
                .as_deref()
                .is_some_and(|path| Some(path) != current)
        })
        // The timestamps are UTC in one fixed-width format, so text order is time order.
        .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
        .map(|thread| PreviousWorktree {
            worktree_path: thread.worktree_path.clone().unwrap_or_default(),
        })
}

/// What picking a branch does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    /// Nothing to check out: the choice becomes this.
    Choose(Choice),
    /// Check `ref_name` out in `cwd` first. Once it is, the thread works in
    /// `workspace` on the branch checked out, which for a remote branch is
    /// `local_name` unless the server names another.
    Checkout {
        cwd: String,
        ref_name: String,
        local_name: String,
        workspace: Workspace,
    },
}

/// What picking `picked` does for a new thread of the project at
/// `project_root` with `choice`. For a new worktree it is the branch to
/// start from. A branch checked out in another worktree takes the thread
/// there. Any other branch is checked out where the thread works, except
/// that the default branch takes it back to the project's folder.
///
/// Ported from `resolveBranchSelectionTarget` and `selectBranch`.
pub fn pick(choice: &Choice, project_root: &str, picked: &VcsRef) -> Pick {
    if choice.workspace == Workspace::NewWorktree {
        return Pick::Choose(Choice {
            workspace: Workspace::NewWorktree,
            branch: Some(picked.name.clone()),
        });
    }
    if let Some(checkout) = &picked.worktree_path {
        let workspace = if is_projects_checkout(checkout, project_root) {
            Workspace::Local
        } else {
            Workspace::Worktree(checkout.clone())
        };
        return Pick::Choose(Choice {
            workspace,
            branch: Some(picked.name.clone()),
        });
    }
    let workspace = match &choice.workspace {
        Workspace::Worktree(path) if !picked.is_default => Workspace::Worktree(path.clone()),
        _ => Workspace::Local,
    };
    let cwd = match &workspace {
        Workspace::Worktree(path) => path.clone(),
        _ => project_root.to_owned(),
    };
    let local_name = if picked.is_remote {
        local_name(&picked.name, picked.remote_name.as_deref())
    } else {
        picked.name.clone()
    };
    Pick::Checkout {
        cwd,
        ref_name: picked.name.clone(),
        local_name,
        workspace,
    }
}

/// Whether `checkout` is the checkout the project's folder is in.
fn is_projects_checkout(checkout: &str, project_root: &str) -> bool {
    let checkout = checkout.trim_end_matches('/');
    let root = project_root.trim_end_matches('/');
    root == checkout || root.starts_with(&format!("{checkout}/"))
}

/// The folder a new branch is created and checked out in: where the thread
/// works.
pub fn checkout_folder<'a>(choice: &'a Choice, project_root: &'a str) -> &'a str {
    match &choice.workspace {
        Workspace::Worktree(path) => path,
        _ => project_root,
    }
}

/// Where a new thread with `choice` works, as its launch says it, or `None`
/// for a new worktree with no branch to start from. `refs` is what the
/// project's folder lists, `None` until it arrives; a folder that is not in
/// a repository always works in place.
pub fn strategy(choice: &Choice, refs: Option<&Refs>) -> Option<WorkspaceStrategy> {
    if refs.is_some_and(|refs| !refs.is_repo) && !matches!(choice.workspace, Workspace::Worktree(_))
    {
        return Some(WorkspaceStrategy::Root { branch: None });
    }
    let branch = choice.branch.clone();
    Some(match &choice.workspace {
        Workspace::Local => WorkspaceStrategy::Root { branch },
        Workspace::Worktree(path) => WorkspaceStrategy::ExistingWorktree {
            worktree_path: path.clone(),
            branch,
        },
        Workspace::NewWorktree => WorkspaceStrategy::Worktree {
            base_ref: branch.or_else(|| {
                refs.and_then(|refs| default_base(&refs.refs))
                    .map(str::to_owned)
            })?,
            branch: None,
        },
    })
}

/// The branches of a project's folder, in the picker's order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Refs {
    /// False for a folder that is not in a repository.
    pub is_repo: bool,
    pub refs: Vec<VcsRef>,
}

impl From<tern_protocol::vcs::ListRefsResult> for Refs {
    fn from(result: tern_protocol::vcs::ListRefsResult) -> Self {
        Self {
            is_repo: result.is_repo,
            refs: sort(result.refs),
        }
    }
}

impl Refs {
    /// The branch checked out in the folder.
    pub fn current(&self) -> Option<&str> {
        self.refs
            .iter()
            .find(|candidate| candidate.current && !candidate.is_remote)
            .map(|candidate| candidate.name.as_str())
    }
}

/// What the branch control of a new thread says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchLabel {
    /// The branch the thread works on.
    Branch(String),
    /// The branch a new worktree starts from.
    From(String),
    /// No branch is known yet.
    None,
}

/// What the branch control says for `choice`. Ported from
/// `resolveBranchTriggerLabel`.
pub fn branch_label(choice: &Choice, refs: Option<&Refs>) -> BranchLabel {
    let listed = |pick: fn(&Refs) -> Option<&str>| refs.and_then(pick).map(str::to_owned);
    match &choice.workspace {
        Workspace::NewWorktree => choice
            .branch
            .clone()
            .or_else(|| listed(|refs| default_base(&refs.refs)))
            .map_or(BranchLabel::None, BranchLabel::From),
        Workspace::Local => choice
            .branch
            .clone()
            .or_else(|| listed(Refs::current))
            .map_or(BranchLabel::None, BranchLabel::Branch),
        Workspace::Worktree(_) => {
            listed(Refs::current).map_or(BranchLabel::None, BranchLabel::Branch)
        }
    }
}

/// The last part of a folder's path, which names a worktree.
pub fn folder_name(path: &str) -> &str {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocol::ids::ThreadId;
    use tern_protocol::shell::ThreadShell;

    fn branch(name: &str) -> VcsRef {
        VcsRef {
            name: name.into(),
            is_remote: false,
            remote_name: None,
            current: false,
            is_default: false,
            worktree_path: None,
        }
    }

    fn remote(name: &str) -> VcsRef {
        VcsRef {
            is_remote: true,
            remote_name: Some(name.split('/').next().unwrap().into()),
            ..branch(name)
        }
    }

    fn names(refs: &[VcsRef]) -> Vec<&str> {
        refs.iter()
            .map(|candidate| candidate.name.as_str())
            .collect()
    }

    const ROOT: &str = "/code/app";

    #[test]
    fn names_take_dashes_for_spaces() {
        assert_eq!(sanitize_new_ref_name("  fix the\tbuild "), "fix-the-build");
        assert_eq!(sanitize_new_ref_name("a  \n b"), "a-b");
        assert_eq!(sanitize_new_ref_name("feature/로그인"), "feature/로그인");
        assert_eq!(sanitize_new_ref_name("   "), "");
    }

    #[test]
    fn a_remote_branch_checks_out_without_its_remote() {
        assert_eq!(local_name("origin/main", Some("origin")), "main");
        assert_eq!(
            local_name("upstream/feature/x", Some("upstream")),
            "feature/x"
        );
        assert_eq!(local_name("origin/main", None), "main");
        assert_eq!(local_name("main", None), "main");
        assert_eq!(local_name("origin/", None), "origin/");
    }

    #[test]
    fn the_checked_out_branch_then_the_default_come_first() {
        let refs = vec![
            branch("b"),
            VcsRef {
                is_default: true,
                ..branch("main")
            },
            branch("a"),
            VcsRef {
                current: true,
                ..branch("work")
            },
        ];
        assert_eq!(names(&sort(refs)), ["work", "main", "b", "a"]);
    }

    #[test]
    fn origin_branches_with_a_local_twin_are_left_out() {
        let refs = vec![
            branch("main"),
            remote("origin/main"),
            remote("origin/only-remote"),
            remote("fork/main"),
        ];
        assert_eq!(
            names(&sort(refs)),
            ["main", "origin/only-remote", "fork/main"]
        );
    }

    #[test]
    fn typing_filters_by_name_or_by_branch_spelling() {
        let refs = vec![
            branch("main"),
            branch("Feature/Login"),
            branch("fix-the-build"),
        ];
        assert_eq!(filter(&refs, "").len(), 3);
        assert_eq!(names_of(filter(&refs, "LOGIN")), ["Feature/Login"]);
        assert_eq!(names_of(filter(&refs, "the build")), ["fix-the-build"]);
        assert!(filter(&refs, "nothing").is_empty());
    }

    fn names_of(refs: Vec<&VcsRef>) -> Vec<&str> {
        refs.iter()
            .map(|candidate| candidate.name.as_str())
            .collect()
    }

    #[test]
    fn a_new_branch_is_offered_for_a_name_not_listed() {
        let refs = vec![branch("main"), branch("fix-it")];
        let local = Choice::default();
        assert_eq!(
            new_branch("new work", &refs, &local),
            Some("new-work".into())
        );
        assert_eq!(new_branch("fix it", &refs, &local), None);
        assert_eq!(new_branch("  ", &refs, &local), None);
        // A new worktree starts from a branch that exists.
        let worktree = Choice {
            workspace: Workspace::NewWorktree,
            branch: None,
        };
        assert_eq!(new_branch("new work", &refs, &worktree), None);
    }

    #[test]
    fn a_new_worktree_starts_from_the_default_else_the_checked_out_branch() {
        let mut refs = vec![
            branch("a"),
            VcsRef {
                current: true,
                ..branch("work")
            },
        ];
        assert_eq!(default_base(&refs), Some("work"));
        refs[0].is_default = true;
        assert_eq!(default_base(&refs), Some("a"));
        assert_eq!(default_base(&[]), None);
    }

    #[test]
    fn picking_a_base_for_a_new_worktree_checks_nothing_out() {
        let choice = Choice {
            workspace: Workspace::NewWorktree,
            branch: None,
        };
        assert_eq!(
            pick(&choice, ROOT, &remote("origin/dev")),
            Pick::Choose(Choice {
                workspace: Workspace::NewWorktree,
                branch: Some("origin/dev".into()),
            })
        );
    }

    #[test]
    fn picking_a_branch_checks_it_out_in_the_projects_folder() {
        assert_eq!(
            pick(&Choice::default(), ROOT, &remote("origin/dev")),
            Pick::Checkout {
                cwd: ROOT.into(),
                ref_name: "origin/dev".into(),
                local_name: "dev".into(),
                workspace: Workspace::Local,
            }
        );
    }

    #[test]
    fn a_branch_checked_out_elsewhere_takes_the_thread_there() {
        let elsewhere = VcsRef {
            worktree_path: Some("/wt/feature".into()),
            ..branch("feature")
        };
        assert_eq!(
            pick(&Choice::default(), ROOT, &elsewhere),
            Pick::Choose(Choice {
                workspace: Workspace::Worktree("/wt/feature".into()),
                branch: Some("feature".into()),
            })
        );
        // The project's own checkout keeps the thread in its folder.
        let here = VcsRef {
            current: true,
            worktree_path: Some(format!("{ROOT}/")),
            ..branch("main")
        };
        assert_eq!(
            pick(&Choice::default(), ROOT, &here),
            Pick::Choose(Choice {
                workspace: Workspace::Local,
                branch: Some("main".into()),
            })
        );
    }

    #[test]
    fn in_a_worktree_a_branch_checks_out_there_but_the_default_goes_home() {
        let choice = Choice {
            workspace: Workspace::Worktree("/wt/old".into()),
            branch: Some("old".into()),
        };
        assert_eq!(
            pick(&choice, ROOT, &branch("next")),
            Pick::Checkout {
                cwd: "/wt/old".into(),
                ref_name: "next".into(),
                local_name: "next".into(),
                workspace: Workspace::Worktree("/wt/old".into()),
            }
        );
        let main = VcsRef {
            is_default: true,
            ..branch("main")
        };
        assert_eq!(
            pick(&choice, ROOT, &main),
            Pick::Checkout {
                cwd: ROOT.into(),
                ref_name: "main".into(),
                local_name: "main".into(),
                workspace: Workspace::Local,
            }
        );
        assert_eq!(checkout_folder(&choice, ROOT), "/wt/old");
        assert_eq!(checkout_folder(&Choice::default(), ROOT), ROOT);
    }

    fn listed(is_repo: bool) -> Refs {
        Refs {
            is_repo,
            refs: vec![VcsRef {
                current: true,
                ..branch("main")
            }],
        }
    }

    #[test]
    fn the_launch_works_where_the_choice_says() {
        let refs = listed(true);
        let local = Choice::default();
        assert_eq!(
            strategy(&local, Some(&refs)),
            Some(WorkspaceStrategy::Root { branch: None })
        );
        let on_branch = Choice {
            workspace: Workspace::Local,
            branch: Some("dev".into()),
        };
        assert_eq!(
            strategy(&on_branch, Some(&refs)),
            Some(WorkspaceStrategy::Root {
                branch: Some("dev".into())
            })
        );
        let existing = Choice {
            workspace: Workspace::Worktree("/wt/old".into()),
            branch: Some("old".into()),
        };
        assert_eq!(
            strategy(&existing, Some(&refs)),
            Some(WorkspaceStrategy::ExistingWorktree {
                worktree_path: "/wt/old".into(),
                branch: Some("old".into()),
            })
        );
        let new_from_dev = Choice {
            workspace: Workspace::NewWorktree,
            branch: Some("dev".into()),
        };
        assert_eq!(
            strategy(&new_from_dev, Some(&refs)),
            Some(WorkspaceStrategy::Worktree {
                base_ref: "dev".into(),
                branch: None,
            })
        );
    }

    #[test]
    fn reusing_a_worktree_leaves_its_current_branch_to_the_server() {
        let choice = PreviousWorktree {
            worktree_path: "/wt/old".into(),
        }
        .choice();
        let selected = Some(WorkspaceStrategy::ExistingWorktree {
            worktree_path: "/wt/old".into(),
            branch: None,
        });
        assert_eq!(branch_label(&choice, None), BranchLabel::None);
        assert_eq!(
            branch_label(&choice, Some(&listed(true))),
            BranchLabel::Branch("main".into())
        );
        assert_eq!(strategy(&choice, Some(&listed(true))), selected);
        // If the folder disappeared, the launch must not run in the project.
        assert_eq!(strategy(&choice, Some(&Refs::default())), selected);
    }

    #[test]
    fn a_new_worktree_needs_a_branch_to_start_from() {
        let choice = Choice {
            workspace: Workspace::NewWorktree,
            branch: None,
        };
        assert_eq!(
            strategy(&choice, Some(&listed(true))),
            Some(WorkspaceStrategy::Worktree {
                base_ref: "main".into(),
                branch: None,
            })
        );
        // Before the branches arrive there is none to start from.
        assert_eq!(strategy(&choice, None), None);
    }

    #[test]
    fn a_folder_outside_a_repository_works_in_place() {
        let choice = Choice {
            workspace: Workspace::NewWorktree,
            branch: Some("dev".into()),
        };
        assert_eq!(
            strategy(&choice, Some(&listed(false))),
            Some(WorkspaceStrategy::Root { branch: None })
        );
    }

    #[test]
    fn the_branch_control_names_the_branch_or_the_base() {
        let refs = listed(true);
        assert_eq!(
            branch_label(&Choice::default(), Some(&refs)),
            BranchLabel::Branch("main".into())
        );
        assert_eq!(branch_label(&Choice::default(), None), BranchLabel::None);
        let worktree = Choice {
            workspace: Workspace::NewWorktree,
            branch: None,
        };
        assert_eq!(
            branch_label(&worktree, Some(&refs)),
            BranchLabel::From("main".into())
        );
    }

    fn thread(id: &str, updated_at: &str, worktree: Option<&str>) -> ThreadShell {
        let mut shell = Shell::default();
        let frame = include_str!("../../protocol/tests/fixtures/shell-stream.jsonl")
            .lines()
            .next()
            .unwrap();
        let messages = tern_protocol::rpc::decode_frame(frame).unwrap();
        let [tern_protocol::rpc::ServerMessage::Chunk { values, .. }] = messages.as_slice() else {
            panic!("expected one chunk");
        };
        shell.apply(serde_json::from_value(values[0].clone()).unwrap());
        let mut row = shell.threads.remove(0);
        row.id = ThreadId(id.into());
        row.updated_at = updated_at.into();
        row.worktree_path = worktree.map(str::to_owned);
        row.branch = worktree.map(|path| folder_name(path).to_owned());
        row
    }

    #[test]
    fn the_previous_worktree_is_the_latest_threads() {
        let mut shell = Shell {
            threads: vec![
                thread("old", "2026-11-30T01:00:00.000Z", Some("/wt/old")),
                thread("new", "2026-11-30T03:00:00.000Z", Some("/wt/new")),
                thread("local", "2026-11-30T04:00:00.000Z", None),
            ],
            ..Default::default()
        };
        let project = shell.threads[0].project_id.clone();
        assert_eq!(
            previous_worktree(&shell, &project, None),
            Some(PreviousWorktree {
                worktree_path: "/wt/new".into(),
            })
        );
        // Not the one the thread is in already.
        assert_eq!(
            previous_worktree(&shell, &project, Some("/wt/new")).map(|seed| seed.worktree_path),
            Some("/wt/old".into())
        );
        // Not an archived thread's, nor another project's.
        shell.threads[1].archived_at = Some("2026-11-30T05:00:00.000Z".into());
        shell.threads[0].project_id = ProjectId("other".into());
        assert_eq!(previous_worktree(&shell, &project, None), None);
    }

    #[test]
    fn a_worktree_is_named_by_its_folder() {
        assert_eq!(folder_name("/wt/feature-x/"), "feature-x");
        assert_eq!(folder_name("/wt/feature-x"), "feature-x");
        assert_eq!(folder_name("/"), "/");
    }
}
