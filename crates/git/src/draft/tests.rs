use super::*;

fn listed(is_repo: bool) -> Result<Refs, String> {
    Ok(Refs {
        is_repo,
        refs: Vec::new(),
    })
}

fn worktree(path: &str) -> Choice {
    Choice {
        workspace: Workspace::Worktree(path.into()),
        branch: None,
    }
}

#[test]
fn a_refresh_keeps_an_empty_answer_for_the_same_folder() {
    let mut draft = Draft::default();
    draft.start_read("/project".into());
    assert!(draft.is_first_read());
    draft.finish_read(listed(true));
    draft.start_read("/project".into());
    assert!(!draft.is_first_read());
    assert!(draft.refs().unwrap().refs.is_empty());
    draft.finish_read(Err("Could not list branches".into()));
    assert!(draft.refs().is_some());

    draft.start_read("/worktree".into());
    assert!(draft.is_first_read());
    assert!(draft.refs().is_none());
    draft.finish_read(Err("Could not list branches".into()));
    assert!(!draft.is_first_read());
    assert_eq!(draft.read_error(), Some("Could not list branches"));
}

#[test]
fn the_projects_default_applies_until_the_user_chooses() {
    let mut draft = Draft::default();
    draft.take_default(Some(ThreadEnvMode::Worktree));
    assert_eq!(draft.choice().workspace, Workspace::NewWorktree);

    // A folder outside a repository has no worktrees.
    draft.start_read("/project".into());
    draft.finish_read(listed(false));
    draft.take_default(Some(ThreadEnvMode::Worktree));
    assert_eq!(draft.choice().workspace, Workspace::Local);
    assert!(!draft.offers_git());

    assert!(draft.choose(worktree("/worktree")));
    assert!(!draft.choose(worktree("/worktree")));
    draft.take_default(None);
    assert_eq!(draft.worktree(), Some("/worktree"));
    assert!(draft.offers_git());
}

#[test]
fn a_checkout_moves_the_thread_only_once_it_lands() {
    let mut draft = Draft::default();
    assert_eq!(draft.checked_out(Ok(None)), None);

    draft.check_out(Workspace::Worktree("/worktree".into()), "topic".into());
    assert!(draft.is_checking_out());
    assert_eq!(
        draft.checked_out(Err("Local changes".into())),
        Some(Err("Local changes".into()))
    );
    assert!(!draft.is_checking_out());
    assert_eq!(*draft.choice(), Choice::default());

    draft.check_out(Workspace::Local, "topic".into());
    assert_eq!(draft.checked_out(Ok(None)), Some(Ok(())));
    assert_eq!(draft.choice().branch.as_deref(), Some("topic"));

    draft.check_out(Workspace::Local, "topic".into());
    assert_eq!(draft.checked_out(Ok(Some("topic-1".into()))), Some(Ok(())));
    assert_eq!(draft.choice().branch.as_deref(), Some("topic-1"));
}
