//! Which projects share a group in the sidebar, and the order of groups
//! and of the threads in them.
//!
//! Ported from `upstream/packages/client-runtime/src/state/projectGrouping.ts`
//! and `upstream/packages/client-runtime/src/state/threadSort.ts`. A shell
//! holds one server's projects, so a project's folder alone tells it apart,
//! where upstream adds the environment's id.

use jiff::Timestamp;
use tern_core::paths::{self, key as folder_key};
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::shell::{ProjectShell, ThreadShell};

use super::settings::{Grouping, ProjectSort, SidebarSettings, ThreadSort};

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

/// Projects that show as one group.
#[derive(Debug, Clone)]
pub struct ProjectGroup<'a> {
    pub key: String,
    /// The members in the order the server lists them.
    pub projects: Vec<&'a ProjectShell>,
}

impl<'a> ProjectGroup<'a> {
    /// The project that stands for the group: its new threads start there,
    /// and its name and badge are the group's. The one at the repository's
    /// root, else the first.
    pub fn representative(&self) -> &'a ProjectShell {
        self.projects
            .iter()
            .copied()
            .find(|project| path_in_repository(project).as_deref() == Some(""))
            .unwrap_or(self.projects[0])
    }

    pub fn contains(&self, project: &ProjectId) -> bool {
        self.projects.iter().any(|member| &member.id == project)
    }
}

/// `projects` in their groups, in the order the server lists the first
/// member of each. An archived project is left out.
pub fn group_projects<'a>(
    projects: &'a [ProjectShell],
    settings: &SidebarSettings,
) -> Vec<ProjectGroup<'a>> {
    let mut groups: Vec<ProjectGroup<'a>> = Vec::new();
    for project in projects
        .iter()
        .filter(|project| project.archived_at.is_none())
    {
        let key = group_key(project, settings);
        match groups.iter_mut().find(|group| group.key == key) {
            Some(group) => group.projects.push(project),
            None => groups.push(ProjectGroup {
                key,
                projects: vec![project],
            }),
        }
    }
    groups
}

fn parse(at: Option<&str>) -> Option<Timestamp> {
    at?.parse().ok()
}

/// The time `thread` sorts by: when it was created, or, for the latest
/// message, when the user last wrote in it, else when it was created.
pub fn thread_time(thread: &ThreadShell, sort: ThreadSort) -> Option<Timestamp> {
    let created = || parse(Some(&thread.created_at)).or_else(|| parse(Some(&thread.updated_at)));
    match sort {
        ThreadSort::CreatedAt => created(),
        ThreadSort::UpdatedAt => parse(thread.latest_user_authored_message_at.as_deref())
            .or_else(|| parse(thread.latest_user_message_at.as_deref()))
            .or_else(created),
    }
}

/// New threads precede the saved order, newest first by `sort`. With
/// no saved order this is the automatic order of the whole group.
pub fn sort_threads(threads: &mut [&ThreadShell], sort: ThreadSort, order: Option<&[ThreadId]>) {
    let ranks: std::collections::HashMap<_, _> = order
        .unwrap_or_default()
        .iter()
        .enumerate()
        .map(|(rank, id)| (id, rank))
        .collect();
    threads.sort_by_cached_key(|thread| {
        (
            ranks.get(&thread.id).copied(),
            std::cmp::Reverse(thread_time(thread, sort)),
            thread.id.0.clone(),
        )
    });
}

/// Sorts `groups` newest first by their threads' times under `sort`, or
/// by their projects' own times when they have no thread. The name breaks
/// ties, then the key.
///
/// Ported from `sortProjectGroups` in
/// `upstream/apps/web/src/components/Sidebar.logic.ts`.
pub fn sort_groups(groups: &mut [ProjectGroup<'_>], threads: &[ThreadShell], sort: ProjectSort) {
    let thread_sort = match sort {
        ProjectSort::UpdatedAt => ThreadSort::UpdatedAt,
        ProjectSort::CreatedAt => ThreadSort::CreatedAt,
    };
    groups.sort_by_cached_key(|group| {
        let newest_thread = threads
            .iter()
            .filter(|thread| thread.lineage.is_listed() && group.contains(&thread.project_id))
            .filter_map(|thread| thread_time(thread, thread_sort))
            .max();
        let time = newest_thread.or_else(|| {
            group
                .projects
                .iter()
                .filter_map(|project| match sort {
                    ProjectSort::UpdatedAt => parse(Some(&project.updated_at))
                        .or_else(|| parse(Some(&project.created_at))),
                    ProjectSort::CreatedAt => parse(Some(&project.created_at)),
                })
                .max()
        });
        (
            std::cmp::Reverse(time),
            group.representative().title.to_lowercase(),
            group.key.clone(),
        )
    });
}
