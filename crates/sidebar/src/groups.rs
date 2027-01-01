//! Which projects share a group in the sidebar, and the order of groups
//! and of the threads in them.
//!
//! Ported from `upstream/packages/client-runtime/src/state/projectGrouping.ts`
//! and `upstream/packages/client-runtime/src/state/threadSort.ts`. A shell
//! holds one server's projects, so a project's folder alone tells it apart,
//! where upstream adds the environment's id.

use std::collections::HashMap;

use jiff::Timestamp;
use tern_core::paths::{self, key as folder_key};
use tern_protocol::ids::ProjectId;
use tern_protocol::shell::{ProjectShell, ThreadShell};

use super::settings::{Grouping, ProjectSort, SidebarSettings, ThreadSort};
use super::spot::{ProjectSpot, Spots};

/// Where `project`'s folder sits in its repository: `Some("")` at the
/// root, `Some("sub/dir")` below it, `None` outside it or when unknown.
fn path_in_repository(project: &ProjectShell) -> Option<String> {
    let root = project.repository_identity.as_ref()?.root_path.as_deref()?;
    let (root, folder) = (folder_key(root), folder_key(&project.workspace_root));
    if root.is_empty() || folder.is_empty() {
        return None;
    }
    if folder == root {
        return Some(String::new());
    }
    paths::relative(&folder, &root)
}

/// Whether `project`'s folder is the root of its repository.
pub(crate) fn is_at_root(project: &ProjectShell) -> bool {
    path_in_repository(project).as_deref() == Some("")
}

/// The key of the group of the project in `folder` alone.
pub fn key_of_folder(folder: &str) -> String {
    format!("folder:{}", folder_key(folder))
}

/// The key of the group `project` joins, including its grouping override.
pub fn group_key(project: &ProjectShell, settings: &SidebarSettings) -> String {
    let grouping = settings.grouping_for(&project.workspace_root);
    let folder = || key_of_folder(&project.workspace_root);
    if grouping == Grouping::Separate {
        return folder();
    }
    let Some(identity) = &project.repository_identity else {
        return folder();
    };
    let repository = identity
        .origin
        .as_ref()
        .map_or(identity.canonical_key.as_str(), |origin| {
            origin.canonical_key.as_str()
        });
    if repository.trim().is_empty() {
        return folder();
    }
    match path_in_repository(project) {
        Some(path) if grouping == Grouping::RepositoryPath && !path.is_empty() => {
            format!("repository:{repository}::{path}")
        }
        _ => format!("repository:{repository}"),
    }
}

fn parse(at: Option<&str>) -> Option<Timestamp> {
    at?.parse().ok()
}

/// The time `thread` sorts by: when it was created, or, for the latest
/// message, when the user last wrote in it, else when it was created.
pub(crate) fn thread_time(thread: &ThreadShell, sort: ThreadSort) -> Option<Timestamp> {
    let created = || parse(Some(&thread.created_at)).or_else(|| parse(Some(&thread.updated_at)));
    match sort {
        ThreadSort::CreatedAt => created(),
        ThreadSort::UpdatedAt => parse(thread.latest_user_authored_message_at.as_deref())
            .or_else(|| parse(thread.latest_user_message_at.as_deref()))
            .or_else(created),
    }
}

/// The time `project` itself sorts by.
pub(crate) fn project_time(project: &ProjectShell, sort: ProjectSort) -> Option<Timestamp> {
    let created = || parse(Some(&project.created_at));
    match sort {
        ProjectSort::UpdatedAt => parse(Some(&project.updated_at)).or_else(created),
        ProjectSort::CreatedAt => created(),
    }
}

/// Projects that show as one group.
#[derive(Debug, Clone)]
pub struct ProjectGroup<'a> {
    pub key: &'a str,
    /// The members in the order the server lists them. There is one at least.
    pub projects: Vec<&'a ProjectSpot>,
}

impl<'a> ProjectGroup<'a> {
    /// The project that stands for the group: its new threads start there,
    /// and its name and badge are the group's. The one at the repository's
    /// root, else the first.
    pub fn representative(&self) -> &'a ProjectSpot {
        let mut projects = self.projects.iter().copied();
        let at_root = projects.find(|project| project.at_root);
        at_root.unwrap_or(self.projects[0])
    }

    pub fn contains(&self, project: &ProjectId) -> bool {
        self.projects.iter().any(|member| &member.id == project)
    }
}

/// The groups of a server's projects, newest first by their threads' times, or by their
/// projects' own where they have no thread. The name breaks ties, then the key.
///
/// Ported from `sortProjectGroups` in
/// `upstream/apps/web/src/components/Sidebar.logic.ts`.
pub fn sorted_groups(spots: &Spots) -> Vec<ProjectGroup<'_>> {
    let mut groups: Vec<ProjectGroup<'_>> = Vec::new();
    for project in &spots.projects {
        match groups.iter_mut().find(|group| group.key == project.group) {
            Some(group) => group.projects.push(project),
            None => groups.push(ProjectGroup {
                key: &project.group,
                projects: vec![project],
            }),
        }
    }
    let mut newest: HashMap<&ProjectId, Timestamp> = HashMap::new();
    for thread in &spots.threads {
        if let Some(time) = thread.group_time {
            let newest = newest.entry(&thread.project).or_insert(time);
            *newest = time.max(*newest);
        }
    }
    groups.sort_by_cached_key(|group| {
        let projects = || group.projects.iter();
        let of_threads = projects().filter_map(|project| newest.get(&project.id).copied());
        let of_projects = || projects().filter_map(|project| project.time);
        (
            std::cmp::Reverse(of_threads.max().or_else(|| of_projects().max())),
            group.representative().title.to_lowercase(),
            group.key,
        )
    });
    groups
}
