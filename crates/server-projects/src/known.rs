//! The folders a client may write files in, as upstream's `KnownWorkspaces`
//! (`workspace/KnownWorkspaces.ts`) decides: a project's folder or one it
//! tracks, a folder under the managed worktrees folders, or a thread's
//! worktree there or one Git lists for the thread's project.
//!
//! A client names its folder, so the folder is checked against what the
//! server keeps rather than trusted.

use std::collections::HashMap;
use std::time::Duration;

use rusqlite::Transaction;
use serde_json::Value;
use tern_server_files::{git, node, real_path};

/// How long `git worktree list` may take for one project.
const LIST_WORKTREES_TIMEOUT: Duration = Duration::from_secs(10);

/// What the server keeps that names folders: read once per check.
#[derive(Debug, Default)]
pub struct Workspaces {
    /// The managed worktrees folders, as the settings name them.
    pub managed: Vec<String>,
    /// Each project's id, folder, and the folders it tracks.
    pub projects: Vec<Project>,
    /// Each thread's worktree with its project's id.
    pub threads: Vec<(String, String)>,
}

#[derive(Debug)]
pub struct Project {
    pub id: String,
    pub workspace_root: String,
    pub tracked_folders: Vec<String>,
}

impl Workspaces {
    /// The projects and thread worktrees in the database, with the managed
    /// folders from the settings, the server's own `worktrees_dir`, the
    /// `former_worktrees_dir` new worktrees went to before it, and `home`
    /// for `~`.
    pub fn read(
        transaction: &Transaction<'_>,
        settings: &Value,
        worktrees_dir: &str,
        former_worktrees_dir: &str,
        home: &str,
    ) -> rusqlite::Result<Self> {
        let mut statement = transaction.prepare(
            "SELECT project_id, workspace_root, tracked_folders_json FROM projection_projects \
             WHERE deleted_at IS NULL",
        )?;
        let projects = statement
            .query_map([], |row| {
                let tracked: String = row.get(2)?;
                Ok(Project {
                    id: row.get(0)?,
                    workspace_root: row.get(1)?,
                    tracked_folders: tracked_folders(&tracked),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut statement = transaction.prepare(
            "SELECT DISTINCT json_extract(payload_json, '$.worktreePath'), project_id \
             FROM orchestration_v2_projection_threads \
             WHERE deleted_at IS NULL AND json_extract(payload_json, '$.worktreePath') IS NOT NULL",
        )?;
        let threads = statement
            .query_map([], |row| {
                // A worktree path that is not text names no folder.
                let worktree = match row.get::<_, rusqlite::types::Value>(0)? {
                    rusqlite::types::Value::Text(text) => Some(text),
                    _ => None,
                };
                Ok(worktree.map(|worktree| (worktree, row.get::<_, String>(1))))
            })?
            .filter_map(|row| match row {
                Ok(Some((worktree, project))) => Some(project.map(|project| (worktree, project))),
                Ok(None) => None,
                Err(error) => Some(Err(error)),
            })
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(Self {
            managed: managed_directories(settings, worktrees_dir, former_worktrees_dir, home),
            projects,
            threads,
        })
    }

    /// `KnownWorkspaces.contains`: whether `real`, a path with its links
    /// resolved, lies in a folder the server knows. `list_worktrees` lists
    /// the worktrees Git keeps for a project's folder.
    pub fn contains(
        &self,
        real: &str,
        mut list_worktrees: impl FnMut(&str) -> Vec<String>,
    ) -> bool {
        let within = |root: Option<String>| root.is_some_and(|root| is_within(real, &root));
        if self
            .managed
            .iter()
            .any(|directory| within(resolve_root(directory)))
        {
            return true;
        }
        if self
            .projects
            .iter()
            .any(|project| within(resolve_root(&project.workspace_root)))
        {
            return true;
        }
        // After every project folder: most tracked folders sit inside one.
        if self
            .projects
            .iter()
            .flat_map(|project| &project.tracked_folders)
            .any(|folder| within(resolve_root(folder)))
        {
            return true;
        }
        let mut listed: HashMap<&str, Vec<String>> = HashMap::new();
        for (worktree, project_id) in &self.threads {
            // A relative path would depend on the server's working folder.
            if !node::is_absolute(worktree) || !within(resolve_root(worktree)) {
                continue;
            }
            let Some(lexical) = node::resolve(&[worktree]) else {
                continue;
            };
            if self
                .managed
                .iter()
                .any(|directory| is_within(&lexical, directory))
            {
                return true;
            }
            let Some(project) = self
                .projects
                .iter()
                .find(|project| &project.id == project_id)
            else {
                continue;
            };
            let paths = listed.entry(project_id).or_insert_with(|| {
                list_worktrees(&project.workspace_root)
                    .iter()
                    .filter_map(|path| resolve_root(path))
                    .collect()
            });
            if resolve_root(worktree).is_some_and(|real| paths.contains(&real)) {
                return true;
            }
        }
        false
    }
}

/// The worktrees Git keeps for the repository at `cwd`, as upstream's
/// `listWorktreePaths` reads `git worktree list --porcelain -z`; none when
/// Git fails.
pub fn list_worktrees(cwd: &str) -> Vec<String> {
    let output = git::run(git::Run {
        args: &["worktree", "list", "--porcelain", "-z"],
        cwd,
        stdin: None,
        timeout: LIST_WORKTREES_TIMEOUT,
        max_output_bytes: 1024 * 1024,
        allow_non_zero_exit: false,
        env: &[],
    });
    output
        .map(|output| worktree_paths(&output.stdout))
        .unwrap_or_default()
}

fn worktree_paths(porcelain: &str) -> Vec<String> {
    porcelain
        .split('\0')
        .filter_map(|field| field.strip_prefix("worktree "))
        .map(str::to_owned)
        .collect()
}

fn tracked_folders(json: &str) -> Vec<String> {
    serde_json::from_str::<Vec<Value>>(json)
        .unwrap_or_default()
        .iter()
        .filter_map(|folder| folder.get("path")?.as_str().map(str::to_owned))
        .collect()
}

/// `managedWorktreesDirectories`: the server's own folder and the one it
/// used before (`<base>/worktrees`, whose worktrees threads still work in),
/// then the setting's and the ones it named before, each when it is usable.
fn managed_directories(settings: &Value, default: &str, former: &str, home: &str) -> Vec<String> {
    let mut directories = vec![default.to_owned()];
    if former != default {
        directories.push(former.to_owned());
    }
    let current = settings["worktreesDirectory"].as_str().unwrap_or_default();
    let previous = settings["previousWorktreesDirectories"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str);
    for setting in std::iter::once(current).chain(previous) {
        if let Some(directory) = worktrees_directory(setting, default, home)
            && !directories.contains(&directory)
        {
            directories.push(directory);
        }
    }
    directories
}

/// `resolveWorktreesDirectory`: the setting when it is an absolute folder
/// that is not a root, the server's own folder when it is empty.
fn worktrees_directory(setting: &str, default: &str, home: &str) -> Option<String> {
    if setting.is_empty() {
        return Some(default.to_owned());
    }
    let expanded = node::expand_home(setting, home);
    if !node::is_absolute(&expanded) {
        return None;
    }
    let resolved = node::resolve(&[&expanded])?;
    (node::dirname(&resolved) != resolved).then_some(resolved)
}

/// A folder with its links resolved; a missing one as named. One that
/// cannot resolve for another reason, or a filesystem root, grants nothing.
fn resolve_root(value: &str) -> Option<String> {
    let resolved = node::resolve(&[value])?;
    let root = match real_path(&resolved) {
        Ok(real) => real,
        Err(error) if node::error_code(&error) == "ENOENT" => resolved,
        Err(_) => return None,
    };
    (node::dirname(&root) != root).then_some(root)
}

/// `isWithinRoot`: `candidate` is `root` or inside it.
fn is_within(candidate: &str, root: &str) -> bool {
    let relative = node::relative(root, candidate);
    relative.is_empty()
        || (relative != ".." && !relative.starts_with("../") && !node::is_absolute(&relative))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(dir: &tempfile::TempDir, name: &str) -> String {
        let path = dir.path().join(name);
        std::fs::create_dir_all(&path).unwrap();
        real_path(path.to_str().unwrap()).unwrap()
    }

    #[test]
    fn a_folder_counts_inside_a_project_tracked_or_managed_folder() {
        let dir = tempfile::tempdir().unwrap();
        let project = folder(&dir, "project");
        let tracked = folder(&dir, "tracked");
        let managed = folder(&dir, "worktrees");
        let stranger = folder(&dir, "stranger");
        let workspaces = Workspaces {
            managed: vec![managed.clone()],
            projects: vec![Project {
                id: "p".into(),
                workspace_root: project.clone(),
                tracked_folders: vec![tracked.clone()],
            }],
            threads: Vec::new(),
        };
        let never = |_: &str| -> Vec<String> { panic!("no thread worktree to list") };
        assert!(workspaces.contains(&format!("{project}/src"), never));
        assert!(workspaces.contains(&tracked, never));
        assert!(workspaces.contains(&format!("{managed}/a-1"), never));
        assert!(!workspaces.contains(&stranger, never));
        // A sibling that shares the name's start is not inside.
        assert!(!workspaces.contains(&format!("{project}-other"), never));
    }

    #[test]
    fn a_thread_worktree_counts_only_when_managed_or_listed_by_git() {
        let dir = tempfile::tempdir().unwrap();
        let project = folder(&dir, "project");
        let listed = folder(&dir, "listed");
        let unlisted = folder(&dir, "unlisted");
        let workspaces = Workspaces {
            managed: Vec::new(),
            projects: vec![Project {
                id: "p".into(),
                workspace_root: project.clone(),
                tracked_folders: Vec::new(),
            }],
            threads: vec![
                (listed.clone(), "p".into()),
                (unlisted.clone(), "gone".into()),
                ("relative/path".into(), "p".into()),
            ],
        };
        let mut asked = Vec::new();
        let mut list = |root: &str| {
            asked.push(root.to_owned());
            vec![project.clone(), listed.clone()]
        };
        assert!(workspaces.contains(&format!("{listed}/file.md"), &mut list));
        // The unlisted worktree's project is gone, so Git is never asked for it.
        assert!(!workspaces.contains(&unlisted, &mut list));
        assert_eq!(asked, std::slice::from_ref(&project));
    }

    #[test]
    fn managed_folders_come_from_the_settings_when_usable() {
        let settings = serde_json::json!({
            "worktreesDirectory": "~/trees",
            "previousWorktreesDirectories": ["/old", "relative", "/"],
        });
        assert_eq!(
            managed_directories(
                &settings,
                "/home/me/.tern/worktrees",
                "/base/worktrees",
                "/home/me"
            ),
            [
                "/home/me/.tern/worktrees",
                "/base/worktrees",
                "/home/me/trees",
                "/old"
            ]
        );
        // The former folder keeps the worktrees threads made there managed, once.
        assert_eq!(
            managed_directories(
                &Value::Null,
                "/home/me/.tern/worktrees",
                "/base/worktrees",
                "/home/me"
            ),
            ["/home/me/.tern/worktrees", "/base/worktrees"]
        );
        assert_eq!(
            managed_directories(
                &Value::Null,
                "/base/worktrees",
                "/base/worktrees",
                "/home/me"
            ),
            ["/base/worktrees"]
        );
        // A setting that names the former folder does not list it twice.
        let former = serde_json::json!({ "worktreesDirectory": "/base/worktrees" });
        assert_eq!(
            managed_directories(
                &former,
                "/home/me/.tern/worktrees",
                "/base/worktrees",
                "/home/me"
            ),
            ["/home/me/.tern/worktrees", "/base/worktrees"]
        );
    }

    #[test]
    fn git_worktree_paths_come_from_porcelain_records() {
        let porcelain =
            "worktree /r\0HEAD abc\0branch refs/heads/main\0\0worktree /r/wt\0detached\0\0";
        assert_eq!(worktree_paths(porcelain), ["/r", "/r/wt"]);
    }
}
