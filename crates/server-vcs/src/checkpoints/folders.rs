//! Tracked folders, submodules, and nested scope paths for checkpoints, ported from upstream's
//! `workspace/WorkspaceFolders.ts` and `orchestration-v2/CheckpointService.ts` (`nestedScopePaths`).
//!
//! Rust already reads the project (`ProjectStoreV2.get`) and task folder
//! (`TaskFolderStore.findContaining`) records from SQLite and passes them in [`ThreadStores`], so
//! this module reads only the filesystem.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};
use tern_server_files::node;

const TRACKED_FOLDERS_MAX: usize = 128;
const FOLDER_NAME_MAX: usize = 128;
const THREAD_SUBMODULES_MAX: usize = 32;
const CODE_WORKSPACE_EXTENSION: &str = ".code-workspace";
const T3_PROJECT_FILE_NAME: &str = "t3.json";

/// One entry of a project's `trackedFolders`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectTrackedFolder {
    pub path: String,
    pub name: String,
    pub discovered: bool,
}

/// The project record `WorkspaceFolders` reads (`ProjectStoreV2.get`).
#[derive(Debug, Clone)]
pub struct ProjectRecord {
    pub id: String,
    pub workspace_root: String,
    pub tracked_folders: Vec<ProjectTrackedFolder>,
}

/// One repository checkout recorded on a task folder.
#[derive(Debug, Clone)]
pub struct TaskFolderRepository {
    pub name: String,
    pub repository_path: String,
    pub worktree_path: String,
}

/// The task folder record `WorkspaceFolders` reads (`TaskFolderStore.findContaining`).
#[derive(Debug, Clone)]
pub struct TaskFolderRecord {
    pub root: String,
    pub project_id: String,
    pub project_root: String,
    pub anchor: String,
    pub project_path: String,
    pub project_is_worktree: bool,
    pub repositories: Vec<TaskFolderRepository>,
}

/// What Rust read from SQLite for a thread: its project and containing task folder.
#[derive(Debug, Clone, Default)]
pub struct ThreadStores {
    pub project: Option<ProjectRecord>,
    pub task_folder: Option<TaskFolderRecord>,
}

/// Thread identity for `WorkspaceFolders` (`projectId`, `worktreePath`).
#[derive(Debug, Clone)]
pub struct ThreadRef {
    pub project_id: String,
    pub worktree_path: Option<String>,
}

/// A tracked folder or submodule a thread reaches, besides its own cwd.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadFolder {
    pub name: String,
    pub path: String,
    pub is_git_repository: bool,
    /// The folder `path` is a checkout of. Absent when `path` is that folder.
    pub repository_path: Option<String>,
}

/// `WorkspaceFolders.ThreadWorkspace`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThreadWorkspace {
    pub folders: Vec<ThreadFolder>,
    pub extra_roots: Vec<String>,
}

impl ThreadWorkspace {
    /// Encodes as `ProviderAdapterV2RuntimeWorkspace` (stripping `repositoryPath`), or `None`
    /// when `folders` is empty.
    pub fn to_runtime_workspace(&self) -> Option<Value> {
        if self.folders.is_empty() {
            return None;
        }
        let folders: Vec<Value> = self
            .folders
            .iter()
            .map(|folder| {
                let mut map = Map::new();
                map.insert("name".to_owned(), json!(folder.name));
                map.insert("path".to_owned(), json!(folder.path));
                map.insert(
                    "isGitRepository".to_owned(),
                    json!(folder.is_git_repository),
                );
                Value::Object(map)
            })
            .collect();
        let mut out = Map::new();
        out.insert("folders".to_owned(), Value::Array(folders));
        out.insert("extraRoots".to_owned(), json!(self.extra_roots));
        Some(Value::Object(out))
    }
}

impl ThreadStores {
    /// Decodes `{ project, taskFolder }` as `turns/stores.rs` produces it.
    pub fn from_value(value: &Value) -> Self {
        let project = value
            .get("project")
            .and_then(Value::as_object)
            .and_then(|obj| {
                let id = obj.get("id")?.as_str()?.to_owned();
                let workspace_root = obj.get("workspaceRoot")?.as_str()?.to_owned();
                let tracked_folders = obj
                    .get("trackedFolders")
                    .and_then(Value::as_array)
                    .map(|list| {
                        list.iter()
                            .filter_map(|item| {
                                Some(ProjectTrackedFolder {
                                    path: item.get("path")?.as_str()?.to_owned(),
                                    name: item.get("name")?.as_str()?.to_owned(),
                                    discovered: item.get("discovered").and_then(Value::as_bool)
                                        == Some(true),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                Some(ProjectRecord {
                    id,
                    workspace_root,
                    tracked_folders,
                })
            });
        let task_folder = value
            .get("taskFolder")
            .and_then(Value::as_object)
            .and_then(|obj| {
                let repositories = obj
                    .get("repositories")
                    .and_then(Value::as_array)
                    .map(|list| {
                        list.iter()
                            .filter_map(|repo| {
                                Some(TaskFolderRepository {
                                    name: repo.get("name")?.as_str()?.to_owned(),
                                    repository_path: repo
                                        .get("repositoryPath")?
                                        .as_str()?
                                        .to_owned(),
                                    worktree_path: repo.get("worktreePath")?.as_str()?.to_owned(),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                Some(TaskFolderRecord {
                    root: obj.get("root")?.as_str()?.to_owned(),
                    project_id: obj.get("projectId")?.as_str()?.to_owned(),
                    project_root: obj.get("projectRoot")?.as_str()?.to_owned(),
                    anchor: obj.get("anchor")?.as_str()?.to_owned(),
                    project_path: obj.get("projectPath")?.as_str()?.to_owned(),
                    project_is_worktree: obj
                        .get("projectIsWorktree")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    repositories,
                })
            });
        Self {
            project,
            task_folder,
        }
    }
}

impl ThreadRef {
    pub fn from_value(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        Some(Self {
            project_id: obj.get("projectId")?.as_str()?.to_owned(),
            worktree_path: obj
                .get("worktreePath")
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
    }
}

/// `WorkspaceFolders.forThread`.
pub fn for_thread(thread: &ThreadRef, stores: &ThreadStores) -> Result<ThreadWorkspace, String> {
    if let Some(worktree_path) = thread.worktree_path.as_deref() {
        return match stores.task_folder.as_ref() {
            None => Ok(ThreadWorkspace::default()),
            Some(task_folder) => Ok(for_task_folder(worktree_path, task_folder, stores)),
        };
    }
    let project = read_project(stores, &thread.project_id)?;
    let tracked = project_folders(project);
    if tracked.is_empty() {
        return Ok(ThreadWorkspace::default());
    }
    let mut folders = Vec::new();
    for folder in tracked {
        if exists(&node::join(&[&folder.path, ".git"])) {
            folders.push(ThreadFolder {
                name: folder.name,
                path: folder.path,
                is_git_repository: true,
                repository_path: None,
            });
        } else if exists(&folder.path) {
            folders.push(ThreadFolder {
                name: folder.name,
                path: folder.path,
                is_git_repository: false,
                repository_path: None,
            });
        }
    }
    let project_root = real_path(&project.workspace_root);
    let mut extra_roots = Vec::new();
    let mut seen_extra = HashSet::new();
    for folder in &folders {
        let real = real_path(&folder.path);
        if !node::is_within_root(&real, &project_root) {
            if seen_extra.insert(folder.path.clone()) {
                extra_roots.push(folder.path.clone());
            }
            if seen_extra.insert(real.clone()) {
                extra_roots.push(real);
            }
        }
    }
    Ok(ThreadWorkspace {
        folders,
        extra_roots,
    })
}

/// `WorkspaceFolders.submodules`.
pub fn submodules(
    thread: &ThreadRef,
    stores: &ThreadStores,
    folders: &[ThreadFolder],
) -> Vec<ThreadFolder> {
    let project_root = read_project(stores, &thread.project_id)
        .ok()
        .map(|project| resolve_path(&project.workspace_root));
    let own = thread.worktree_path.as_deref().map(resolve_path);
    let Some(root) = own.or_else(|| project_root.clone()) else {
        return Vec::new();
    };
    let identity = project_root.unwrap_or_else(|| root.clone());
    let mut roots = vec![(root, identity)];
    for folder in folders {
        if folder.is_git_repository {
            roots.push((
                folder.path.clone(),
                folder
                    .repository_path
                    .clone()
                    .unwrap_or_else(|| folder.path.clone()),
            ));
        }
    }
    submodules_of(&roots)
}

/// `CheckpointService.nestedScopePaths`: per scope id, the other scopes' folders inside its own
/// (relative, `/`-separated), excluding declared submodules.
pub fn nested_scope_paths(scopes: &[(&str, &str)]) -> HashMap<String, Vec<String>> {
    let resolved: Vec<(&str, String)> = scopes
        .iter()
        .map(|(id, cwd)| {
            let real = std::fs::canonicalize(cwd)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|_| resolve_path(cwd));
            (*id, real)
        })
        .collect();
    let mut nested = HashMap::new();
    for (outer_id, outer_cwd) in &resolved {
        let mut inside = Vec::new();
        for (_, inner_cwd) in &resolved {
            let rel = node::relative(outer_cwd, inner_cwd);
            if rel.is_empty() || rel == ".." || rel.starts_with("../") || node::is_absolute(&rel) {
                continue;
            }
            if !inside.contains(&rel) {
                inside.push(rel);
            }
        }
        if inside.is_empty() {
            continue;
        }
        let gitmodules =
            std::fs::read_to_string(node::join(&[outer_cwd, ".gitmodules"])).unwrap_or_default();
        let submodules: HashSet<String> = parse_gitmodules_paths(&gitmodules).into_iter().collect();
        let excluded: Vec<String> = inside
            .into_iter()
            .filter(|rel| !submodules.contains(rel))
            .collect();
        if !excluded.is_empty() {
            nested.insert((*outer_id).to_owned(), excluded);
        }
    }
    nested
}

fn read_project<'a>(
    stores: &'a ThreadStores,
    project_id: &str,
) -> Result<&'a ProjectRecord, String> {
    match stores.project.as_ref() {
        Some(project) if project.id == project_id => Ok(project),
        _ => Err(format!("Project {project_id} was not found.")),
    }
}

fn for_task_folder(
    worktree_path: &str,
    task_folder: &TaskFolderRecord,
    stores: &ThreadStores,
) -> ThreadWorkspace {
    let cwd = real_path(worktree_path);
    let mut folders: Vec<ThreadFolder> = task_folder
        .repositories
        .iter()
        .map(|repo| ThreadFolder {
            name: repo.name.clone(),
            path: repo.worktree_path.clone(),
            is_git_repository: true,
            repository_path: Some(repo.repository_path.clone()),
        })
        .collect();
    folders.extend(checked_out_since(&cwd, task_folder, stores));
    let mut extra_roots = Vec::new();
    let mut seen_extra = HashSet::new();
    for folder in &folders {
        let real = real_path(&folder.path);
        if !node::is_within_root(&real, &cwd) {
            if seen_extra.insert(folder.path.clone()) {
                extra_roots.push(folder.path.clone());
            }
            if seen_extra.insert(real.clone()) {
                extra_roots.push(real);
            }
        }
    }
    ThreadWorkspace {
        folders,
        extra_roots,
    }
}

fn checked_out_since(
    cwd: &str,
    task_folder: &TaskFolderRecord,
    stores: &ThreadStores,
) -> Vec<ThreadFolder> {
    let Ok(project) = read_project(stores, &task_folder.project_id) else {
        return Vec::new();
    };
    let mut recorded = HashSet::new();
    for repo in &task_folder.repositories {
        recorded.insert(repo.repository_path.as_str());
        recorded.insert(repo.worktree_path.as_str());
    }
    let mut found = Vec::new();
    for folder in project_folders(project) {
        if recorded.contains(folder.path.as_str())
            || !node::is_within_root(&folder.path, &task_folder.anchor)
        {
            continue;
        }
        let rel = node::relative(&task_folder.anchor, &folder.path);
        let checkout = node::join(&[&task_folder.root, &rel]);
        if recorded.contains(checkout.as_str()) || !exists(&node::join(&[&checkout, ".git"])) {
            continue;
        }
        let real = real_path(&checkout);
        if real == cwd || !node::is_within_root(&real, cwd) {
            continue;
        }
        found.push(ThreadFolder {
            name: folder.name,
            path: checkout,
            is_git_repository: true,
            repository_path: Some(folder.path),
        });
    }
    found
}

struct SubmoduleBudget {
    left: usize,
    visited: HashSet<String>,
}

fn submodules_of(roots: &[(String, String)]) -> Vec<ThreadFolder> {
    let mut budget = SubmoduleBudget {
        left: THREAD_SUBMODULES_MAX,
        visited: roots.iter().map(|(path, _)| real_path(path)).collect(),
    };
    let mut found = Vec::new();
    for (path, identity) in roots {
        submodules_below(path, identity, &mut budget, &mut found);
    }
    let taken: HashSet<&str> = roots.iter().map(|(path, _)| path.as_str()).collect();
    found
        .into_iter()
        .filter(|folder| !taken.contains(folder.path.as_str()))
        .collect()
}

fn submodules_below(
    root_path: &str,
    root_identity: &str,
    budget: &mut SubmoduleBudget,
    out: &mut Vec<ThreadFolder>,
) {
    let text = std::fs::read_to_string(node::join(&[root_path, ".gitmodules"])).unwrap_or_default();
    let mut seen_rel = HashSet::new();
    let real_root = real_path(root_path);
    for relative in parse_gitmodules_paths(&text) {
        if !seen_rel.insert(relative.clone()) {
            continue;
        }
        let folder = resolve_from(root_path, &relative);
        let identity = resolve_from(root_identity, &relative);
        if folder == root_path || !node::is_within_root(&folder, root_path) {
            continue;
        }
        if budget.left == 0 || !exists(&node::join(&[&folder, ".git"])) {
            continue;
        }
        let real = real_path(&folder);
        if !node::is_within_root(&real, &real_root) {
            continue;
        }
        if budget.left == 0 || !budget.visited.insert(real) {
            continue;
        }
        budget.left -= 1;
        out.push(ThreadFolder {
            name: node::basename(&folder),
            path: folder.clone(),
            is_git_repository: true,
            repository_path: (identity != folder).then(|| identity.clone()),
        });
        submodules_below(&folder, &identity, budget, out);
    }
}

fn project_folders(project: &ProjectRecord) -> Vec<ProjectTrackedFolder> {
    merge_project_folders(
        &discover_folders(&project.workspace_root),
        &project.tracked_folders,
    )
}

fn merge_project_folders(
    discovered: &[ProjectTrackedFolder],
    tracked: &[ProjectTrackedFolder],
) -> Vec<ProjectTrackedFolder> {
    let found: HashSet<&str> = discovered.iter().map(|f| f.path.as_str()).collect();
    let added: Vec<ProjectTrackedFolder> = tracked
        .iter()
        .filter(|f| !f.discovered && !found.contains(f.path.as_str()))
        .take(TRACKED_FOLDERS_MAX)
        .cloned()
        .collect();
    let room = TRACKED_FOLDERS_MAX - added.len();
    discovered.iter().take(room).cloned().chain(added).collect()
}

fn discover_folders(workspace_root: &str) -> Vec<ProjectTrackedFolder> {
    let home = std::env::home_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "/".to_owned());
    let root = resolve_path(&node::expand_home(workspace_root.trim(), &home));
    let ignored = ignored_repositories(&root);
    if ignored
        .iter()
        .any(|entry| node::is_within_root(&root, entry))
    {
        return Vec::new();
    }
    let Some(found) = scan_folders(&root) else {
        return Vec::new();
    };
    let real_root = real_path(&root);
    found
        .into_iter()
        .filter(|(path, _, is_git)| {
            *is_git
                && !ignored
                    .iter()
                    .any(|entry| path == entry || node::is_within_root(path, entry))
        })
        .filter(|(path, _, _)| {
            let real = real_path(path);
            owns_history(path) && real != real_root && node::is_within_root(&real, &real_root)
        })
        .map(|(path, name, _)| ProjectTrackedFolder {
            path,
            name,
            discovered: true,
        })
        .collect()
}

fn scan_folders(root: &str) -> Option<Vec<(String, String, bool)>> {
    let names = sorted_names(root)?;
    let listed = names
        .iter()
        .find(|name| name.ends_with(CODE_WORKSPACE_EXTENSION))
        .and_then(|file| code_workspace_folders(root, file))
        .unwrap_or_default();
    let mut children = Vec::new();
    for name in names.iter().filter(|name| is_listed(name)) {
        let folder = node::join(&[root, name]);
        if owns_history(&folder) {
            children.push((folder, bounded_name(name)));
            continue;
        }
        if exists(&node::join(&[&folder, ".git"])) {
            continue;
        }
        for child in sorted_names(&folder).unwrap_or_default() {
            if !is_listed(&child) {
                continue;
            }
            let nested = node::join(&[&folder, &child]);
            if owns_history(&nested) {
                let name = bounded_name(&node::basename(&nested));
                children.push((nested, name));
            }
        }
    }
    let submodules: HashSet<String> = parse_gitmodules_paths(
        &std::fs::read_to_string(node::join(&[root, ".gitmodules"])).unwrap_or_default(),
    )
    .into_iter()
    .collect();
    let real_root = real_path(root);
    let mut seen = HashSet::new();
    let mut folders = Vec::new();
    for (path, name) in listed.into_iter().chain(children) {
        let real = real_path(&path);
        if seen.contains(&real) || node::is_within_root(&real_root, &real) {
            continue;
        }
        seen.insert(real);
        let rel = node::relative(root, &path);
        if submodules.contains(&rel) {
            continue;
        }
        if exists(&node::join(&[&path, ".git"])) {
            folders.push((path, name, true));
        } else if exists(&path) {
            folders.push((path, name, false));
        }
    }
    Some(folders)
}

fn code_workspace_folders(root: &str, file_name: &str) -> Option<Vec<(String, String)>> {
    let text = std::fs::read_to_string(node::join(&[root, file_name])).ok()?;
    let Value::Object(document) = parse_lenient_json(&text)? else {
        return None;
    };
    let folders = match document.get("folders") {
        None => return Some(Vec::new()),
        Some(Value::Array(folders)) => folders,
        Some(_) => return None,
    };
    let mut entries = Vec::new();
    for folder in folders {
        let Value::Object(folder) = folder else {
            return None;
        };
        let field = |key: &str| match folder.get(key) {
            None => Some(None),
            Some(Value::String(v)) => Some(Some(v.as_str())),
            Some(_) => None,
        };
        let (path, name) = (field("path")?, field("name")?);
        entries.push((path, name));
    }
    Some(
        entries
            .into_iter()
            .filter_map(|(path, name)| {
                let path = path.filter(|p| !p.is_empty())?;
                let resolved = resolve_from(root, path);
                if resolved.trim() != resolved {
                    return None;
                }
                let named = bounded_name(name.unwrap_or_default().trim());
                let name = if named.is_empty() {
                    bounded_name(&node::basename(&resolved))
                } else {
                    named
                };
                Some((resolved, name))
            })
            .collect(),
    )
}

fn ignored_repositories(root: &str) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(node::join(&[root, T3_PROJECT_FILE_NAME])) else {
        return Vec::new();
    };
    let Some(Value::Object(file)) = parse_lenient_json(&text) else {
        return Vec::new();
    };
    match file.get("ignoreRepositories") {
        Some(Value::Array(entries)) if entries.iter().all(Value::is_string) => entries
            .iter()
            .filter_map(Value::as_str)
            .map(|entry| resolve_from(root, entry))
            .collect(),
        _ => Vec::new(),
    }
}

fn parse_lenient_json(text: &str) -> Option<Value> {
    static COMMENTS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"("(?:[^"\\]|\\.)*")|//[^\r\n]*|/\*[\s\S]*?\*/"#).unwrap());
    static TRAILING_COMMAS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"("(?:[^"\\]|\\.)*")|,(\s*[}\]])"#).unwrap());
    let stripped = COMMENTS.replace_all(text, |captures: &regex::Captures<'_>| {
        captures
            .get(1)
            .map_or_else(|| " ".to_owned(), |s| s.as_str().to_owned())
    });
    let stripped =
        TRAILING_COMMAS.replace_all(&stripped, |captures: &regex::Captures<'_>| {
            match (captures.get(1), captures.get(2)) {
                (Some(s), _) => s.as_str().to_owned(),
                (None, Some(b)) => b.as_str().to_owned(),
                (None, None) => String::new(),
            }
        });
    serde_json::from_str(&stripped).ok()
}

/// `parseGitmodulesPaths`: the submodule paths a `.gitmodules` file declares, relative to its
/// folder with `/` separators.
pub fn parse_gitmodules_paths(text: &str) -> Vec<String> {
    static SECTION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?s)^\s*\[((?:"(?:\\.|[^"\\])*"|[^\]"])*)\]"#).unwrap());
    static SUBMODULE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?is)^submodule(?:\.([a-z0-9.-]*))?(?:\s+"((?:\\.|[^"\\])*)")?$"#).unwrap()
    });
    static ENTRY: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?is)^\s*([a-z][a-z0-9-]*)\s*=(.*)$").unwrap());
    static ESCAPED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)\\(.)").unwrap());

    let lines: Vec<&str> = text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();
    let mut paths: Vec<(String, String)> = Vec::new();
    let mut submodule: Option<String> = None;
    let mut index = 0;
    while index < lines.len() {
        let mut rest = lines[index].to_owned();
        while let Some(header) = SECTION.captures(&rest) {
            let inside = header.get(1).map_or("", |m| m.as_str());
            let (dotted, quoted) = SUBMODULE.captures(inside).map_or((None, None), |section| {
                (
                    section.get(1).map(|m| m.as_str().to_lowercase()),
                    section
                        .get(2)
                        .map(|m| ESCAPED.replace_all(m.as_str(), "$1").into_owned()),
                )
            });
            submodule = match (dotted, quoted) {
                (Some(d), Some(q)) => Some(format!("{d}.{q}")),
                (d, q) => d.or(q),
            };
            let consumed = header.get(0).map_or(0, |m| m.end());
            rest = rest[consumed..].to_owned();
        }
        let Some(entry) = ENTRY.captures(&rest) else {
            index += 1;
            continue;
        };
        let key = entry.get(1).map_or("", |m| m.as_str()).to_lowercase();
        let mut raw: Vec<char> = entry.get(2).map_or("", |m| m.as_str()).chars().collect();
        let mut value = String::new();
        let mut blank = String::new();
        let mut quoted = false;
        let mut at = 0;
        while at < raw.len() {
            let ch = raw[at];
            if !quoted && matches!(ch, ' ' | '\t' | '\r') {
                if !value.is_empty() {
                    blank.push(ch);
                }
                at += 1;
                continue;
            }
            if !quoted && matches!(ch, '#' | ';') {
                break;
            }
            value.push_str(&blank);
            blank.clear();
            if ch == '"' {
                quoted = !quoted;
            } else if ch != '\\' {
                value.push(ch);
            } else if at == raw.len() - 1 {
                index += 1;
                raw.extend(lines.get(index).copied().unwrap_or_default().chars());
            } else {
                at += 1;
                match raw[at] {
                    'n' => value.push('\n'),
                    't' => value.push('\t'),
                    'b' => value.push('\u{8}'),
                    other => value.push(other),
                }
            }
            at += 1;
        }
        if let Some(name) = &submodule
            && key == "path"
        {
            let path = value.trim_end_matches('/').to_owned();
            match paths.iter_mut().find(|(existing, _)| existing == name) {
                Some(entry) => entry.1 = path,
                None => paths.push((name.clone(), path)),
            }
        }
        index += 1;
    }
    paths
        .into_iter()
        .map(|(_, path)| path)
        .filter(|path| !path.is_empty())
        .collect()
}

fn resolve_path(path: &str) -> String {
    if node::is_absolute(path) {
        node::resolve(&[path]).unwrap_or_else(|| path.to_owned())
    } else {
        let cwd = std::env::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| "/".to_owned());
        node::resolve(&[&cwd, path]).unwrap_or_else(|| path.to_owned())
    }
}

fn resolve_from(base: &str, path: &str) -> String {
    if node::is_absolute(path) {
        resolve_path(path)
    } else {
        node::resolve(&[base, path]).unwrap_or_else(|| node::join(&[base, path]))
    }
}

fn real_path(path: &str) -> String {
    std::fs::canonicalize(path)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_owned())
}

fn exists(path: &str) -> bool {
    std::fs::metadata(Path::new(path)).is_ok()
}

fn owns_history(folder: &str) -> bool {
    std::fs::metadata(node::join(&[folder, ".git"])).is_ok_and(|meta| meta.is_dir())
}

fn utf16_order(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

fn sorted_names(folder: &str) -> Option<Vec<String>> {
    let mut names: Vec<String> = std::fs::read_dir(folder)
        .ok()?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .collect();
    names.sort_by(|a, b| utf16_order(a, b));
    Some(names)
}

fn is_listed(name: &str) -> bool {
    !name.starts_with('.') && name != "node_modules"
}

fn bounded_name(name: &str) -> String {
    let trimmed = name.trim_start();
    let mut units = 0;
    let mut end = trimmed.len();
    for (index, ch) in trimmed.char_indices() {
        let width = ch.len_utf16();
        if units + width > FOLDER_NAME_MAX {
            end = index;
            break;
        }
        units += width;
    }
    trimmed[..end].trim_end().to_owned()
}
