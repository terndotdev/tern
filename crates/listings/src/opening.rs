//! Which project the Pull Requests and Issues pages open on. tern's own
//! setting, as upstream's pages always open on every project: the current
//! project by default, or every project as before. It only picks the project
//! menu's choice when a page opens; the page and its menu work as they do
//! after that. The rules are in `docs/ui.md` ("Pull Requests and Issues
//! pages").

use tern_protocol::ids::ProjectId;

/// What the pages open on, `listingsOpenOn` in `settings.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OpenOn {
    /// The project on screen: the open thread's, else the one a new thread
    /// would start in, else the first.
    #[default]
    CurrentProject,
    /// Every project, as upstream's pages open.
    AllProjects,
}

impl OpenOn {
    pub const ALL: [Self; 2] = [Self::CurrentProject, Self::AllProjects];

    /// The name `settings.json` keeps it under.
    pub fn key(self) -> &'static str {
        match self {
            Self::CurrentProject => "currentProject",
            Self::AllProjects => "allProjects",
        }
    }

    /// The choice `key` names, `None` for one this tern does not know, which
    /// then opens on the default.
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|open_on| open_on.key() == key)
    }
}

/// The project a page opens on, `None` for every project. `thread` is the
/// open thread's project, `draft` the one a new thread would start in, and
/// `listed` the projects the page's project menu lists, in its order. A
/// current project the menu does not list (none at all, or one that left)
/// opens on every project.
pub fn project(
    open_on: OpenOn,
    thread: Option<&ProjectId>,
    draft: Option<&ProjectId>,
    listed: &[ProjectId],
) -> Option<ProjectId> {
    if open_on == OpenOn::AllProjects {
        return None;
    }
    let current = thread.or(draft).or(listed.first())?;
    listed.contains(current).then(|| current.clone())
}

/// Whether a page the setting opened on `opened_on` widens to every project
/// once its first answer lands: the menu still shows that project, and the
/// answer says no host reads it (`hosts_projects`, how many projects the
/// answer's hosts list, is zero), as for a project with no GitHub remote. A
/// project the user picked themselves never widens.
pub fn widens(
    opened_on: Option<&ProjectId>,
    shown: Option<&ProjectId>,
    hosts_projects: u64,
) -> bool {
    opened_on.is_some() && shown == opened_on && hosts_projects == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(name: &str) -> ProjectId {
        ProjectId(name.into())
    }

    #[test]
    fn invariant_turned_off_the_pages_open_on_every_project() {
        let listed = [id("a"), id("b")];
        for thread in [None, Some(id("a")), Some(id("c"))] {
            for draft in [None, Some(id("b"))] {
                assert_eq!(
                    project(
                        OpenOn::AllProjects,
                        thread.as_ref(),
                        draft.as_ref(),
                        &listed
                    ),
                    None
                );
            }
        }
    }

    #[test]
    fn the_open_threads_project_comes_first_then_the_new_threads_then_the_first() {
        let listed = [id("a"), id("b"), id("c")];
        let open = |thread: Option<ProjectId>, draft: Option<ProjectId>| {
            project(
                OpenOn::CurrentProject,
                thread.as_ref(),
                draft.as_ref(),
                &listed,
            )
        };
        assert_eq!(open(Some(id("b")), Some(id("c"))), Some(id("b")));
        assert_eq!(open(None, Some(id("c"))), Some(id("c")));
        assert_eq!(open(None, None), Some(id("a")));
    }

    #[test]
    fn a_project_the_menu_does_not_list_opens_on_every_project() {
        let listed = [id("a")];
        assert_eq!(
            project(OpenOn::CurrentProject, Some(&id("gone")), None, &listed),
            None
        );
        // The open thread's project is the current one even when it is not
        // listed; the next one is not taken in its place.
        assert_eq!(
            project(
                OpenOn::CurrentProject,
                Some(&id("gone")),
                Some(&id("a")),
                &listed
            ),
            None
        );
        assert_eq!(project(OpenOn::CurrentProject, None, None, &[]), None);
    }

    #[test]
    fn settings_without_the_key_or_with_an_unknown_one_open_on_the_current_project() {
        assert_eq!(OpenOn::default(), OpenOn::CurrentProject);
        assert_eq!(OpenOn::from_key("later"), None);
        for open_on in OpenOn::ALL {
            assert_eq!(OpenOn::from_key(open_on.key()), Some(open_on));
        }
    }

    #[test]
    fn invariant_only_the_project_the_setting_picked_widens() {
        let a = id("a");
        assert!(widens(Some(&a), Some(&a), 0));
        // A host reads it, so its rows (or none) are what it has.
        assert!(!widens(Some(&a), Some(&a), 1));
        // The user moved to another project or to all before it landed.
        assert!(!widens(Some(&a), Some(&id("b")), 0));
        assert!(!widens(Some(&a), None, 0));
        // The page opened on every project.
        assert!(!widens(None, None, 0));
    }
}
