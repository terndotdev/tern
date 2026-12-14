//! The folders a project works in besides its own, as upstream finds them on
//! disk: the repositories inside the project folder and the folders its
//! `.code-workspace` file lists, less those its `t3.json` leaves out.
//!
//! Ported from `workspace/WorkspaceFolders.ts` (`discoverFolders`,
//! `mergeProjectFolders`, `sameProjectFolders`, `parseGitmodulesPaths`) and
//! `project/worktreeContainer.ts`. A project's stored `trackedFolders` come
//! from here, so the order and the names must be upstream's.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Value, json};

/// `PROJECT_TRACKED_FOLDERS_MAX` in upstream's contracts.
pub const TRACKED_FOLDERS_MAX: usize = 128;
/// What `ProjectTrackedFolder.name` allows, in UTF-16 code units.
const FOLDER_NAME_MAX: usize = 128;
const CODE_WORKSPACE_EXTENSION: &str = ".code-workspace";
const T3_PROJECT_FILE_NAME: &str = "t3.json";

/// One entry of a project's `trackedFolders`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub path: String,
    pub name: String,
    /// Found inside the project folder rather than added by someone.
    pub discovered: bool,
}

impl Folder {
    /// The entry as upstream stores it: `discovered` only when set.
    pub fn to_json(&self) -> Value {
        let mut folder = json!({ "path": self.path, "name": self.name });
        if self.discovered {
            folder["discovered"] = json!(true);
        }
        folder
    }

    /// An entry of a stored list. A malformed one is `None`.
    pub fn from_json(value: &Value) -> Option<Self> {
        Some(Self {
            path: value.get("path")?.as_str()?.to_owned(),
            name: value.get("name")?.as_str()?.to_owned(),
            discovered: value.get("discovered").and_then(Value::as_bool) == Some(true),
        })
    }
}

/// `trackedFolders` as stored text, as upstream encodes it.
pub fn to_json_text(folders: &[Folder]) -> String {
    Value::Array(folders.iter().map(Folder::to_json).collect()).to_string()
}

/// Node's `path.resolve`: absolute against the current folder, with `.`,
/// `..` and repeated or trailing separators taken out, links left alone.
pub fn resolve(path: &str) -> PathBuf {
    let path = Path::new(path);
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("/"))
            .join(path)
    };
    let mut resolved = PathBuf::from("/");
    for component in joined.components() {
        match component {
            Component::Normal(part) => resolved.push(part),
            Component::ParentDir => {
                resolved.pop();
            }
            Component::RootDir | Component::CurDir | Component::Prefix(_) => {}
        }
    }
    resolved
}

/// `path.resolve(base, path)`.
fn resolve_from(base: &Path, path: &str) -> PathBuf {
    if Path::new(path).is_absolute() {
        resolve(path)
    } else {
        resolve(&base.join(path).to_string_lossy())
    }
}

/// `expandHomePath`: `~` and `~/…` name the home folder.
pub fn expand_home(value: &str, home: &Path) -> String {
    if value == "~" {
        return home.to_string_lossy().into_owned();
    }
    match value
        .strip_prefix("~/")
        .or_else(|| value.strip_prefix("~\\"))
    {
        Some(rest) => resolve(&home.join(rest).to_string_lossy())
            .to_string_lossy()
            .into_owned(),
        None => value.to_owned(),
    }
}

pub fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

/// `isWithinRoot`: `candidate` is `root` or inside it, by name.
pub fn is_within_root(candidate: &Path, root: &Path) -> bool {
    candidate.starts_with(root)
}

/// What a path resolves to, or the path itself when it does not resolve.
fn real_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Whether the path, followed through links, exists.
fn exists(path: &Path) -> bool {
    std::fs::metadata(path).is_ok()
}

/// A folder with its own history: `.git` is a folder, not the file a linked
/// worktree or a submodule keeps.
fn owns_history(folder: &Path) -> bool {
    std::fs::metadata(folder.join(".git")).is_ok_and(|metadata| metadata.is_dir())
}

/// JavaScript's default sort compares UTF-16 code units.
fn utf16_order(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// The names in a folder, sorted as upstream sorts them. A folder that
/// cannot be read has none.
fn sorted_names(folder: &Path) -> Option<Vec<String>> {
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

/// `boundedName`: trimmed, and at most 128 UTF-16 code units without
/// splitting a surrogate pair.
pub fn bounded_name(name: &str) -> String {
    let trimmed = name.trim_start();
    let mut units = 0;
    let mut end = trimmed.len();
    for (index, character) in trimmed.char_indices() {
        let width = character.len_utf16();
        if units + width > FOLDER_NAME_MAX {
            end = index;
            break;
        }
        units += width;
    }
    trimmed[..end].trim_end().to_owned()
}

fn base_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The folders a `.code-workspace` file lists, or `None` when it cannot be
/// read or does not match its shape.
fn code_workspace_folders(root: &Path, file_name: &str) -> Option<Vec<(PathBuf, String)>> {
    let text = std::fs::read_to_string(root.join(file_name)).ok()?;
    let Value::Object(document) = tern_server_files::json::parse_lenient(&text)? else {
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
            Some(Value::String(value)) => Some(Some(value.as_str())),
            Some(_) => None,
        };
        let (path, name) = (field("path")?, field("name")?);
        entries.push((path, name));
    }
    Some(
        entries
            .into_iter()
            .filter_map(|(path, name)| {
                let path = path.filter(|path| !path.is_empty())?;
                let resolved = resolve_from(root, path);
                let text = resolved.to_string_lossy();
                if text.trim() != text {
                    return None;
                }
                let named = bounded_name(name.unwrap_or_default().trim());
                let name = if named.is_empty() {
                    bounded_name(&base_name(&resolved))
                } else {
                    named
                };
                Some((resolved, name))
            })
            .collect(),
    )
}

/// The repositories a scan finds: the folders a `.code-workspace` file
/// lists, then each child with its own history, or the children of a plain
/// child that have one. `None` when the folder cannot be read.
fn scan(root: &Path) -> Option<Vec<(PathBuf, String, bool)>> {
    let names = sorted_names(root)?;
    let listed = names
        .iter()
        .find(|name| name.ends_with(CODE_WORKSPACE_EXTENSION))
        .and_then(|file| code_workspace_folders(root, file))
        .unwrap_or_default();
    let mut children = Vec::new();
    for name in names.iter().filter(|name| is_listed(name)) {
        let folder = root.join(name);
        if owns_history(&folder) {
            children.push((folder, bounded_name(name)));
            continue;
        }
        if exists(&folder.join(".git")) {
            continue;
        }
        for child in sorted_names(&folder).unwrap_or_default() {
            if !is_listed(&child) {
                continue;
            }
            let nested = folder.join(&child);
            if owns_history(&nested) {
                let name = bounded_name(&base_name(&nested));
                children.push((nested, name));
            }
        }
    }
    let submodules: HashSet<String> = parse_gitmodules_paths(
        &std::fs::read_to_string(root.join(".gitmodules")).unwrap_or_default(),
    )
    .into_iter()
    .collect();
    let real_root = real_path(root);
    let mut seen = HashSet::new();
    let mut folders = Vec::new();
    for (path, name) in listed.into_iter().chain(children) {
        let real = real_path(&path);
        // The scanned folder and its parents are never tracked, however a
        // link names them.
        if seen.contains(&real) || is_within_root(&real_root, &real) {
            continue;
        }
        seen.insert(real);
        let relative = relative(root, &path);
        if submodules.contains(&relative) {
            continue;
        }
        if exists(&path.join(".git")) {
            folders.push((path, name, true));
        } else if exists(&path) {
            folders.push((path, name, false));
        }
    }
    Some(folders)
}

/// Node's `path.relative(from, to)` with `/` separators, for resolved paths.
fn relative(from: &Path, to: &Path) -> String {
    let from: Vec<_> = from.components().collect();
    let to: Vec<_> = to.components().collect();
    let common = from.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let mut parts: Vec<String> =
        std::iter::repeat_n("..".to_owned(), from.len() - common).collect();
    parts.extend(
        to[common..]
            .iter()
            .map(|part| part.as_os_str().to_string_lossy().into_owned()),
    );
    parts.join("/")
}

/// The paths `t3.json` names in `ignoreRepositories`.
///
/// Upstream honors the list only when the whole file passes its schema;
/// this reads the list whatever the other fields hold.
fn ignored_repositories(root: &Path) -> Vec<PathBuf> {
    let Ok(text) = std::fs::read_to_string(root.join(T3_PROJECT_FILE_NAME)) else {
        return Vec::new();
    };
    let Some(Value::Object(file)) = tern_server_files::json::parse_lenient(&text) else {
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

/// `discoverFolders`: the repositories inside a project folder, read from
/// disk, less those its `t3.json` leaves out. A folder outside the project is
/// never found this way.
pub fn discover(workspace_root: &str) -> Vec<Folder> {
    let root = resolve(&expand_home(workspace_root.trim(), &home()));
    let ignored = ignored_repositories(&root);
    if ignored.iter().any(|entry| is_within_root(&root, entry)) {
        return Vec::new();
    }
    let Some(found) = scan(&root) else {
        return Vec::new();
    };
    let real_root = real_path(&root);
    found
        .into_iter()
        .filter(|(path, _, is_git)| {
            *is_git
                && !ignored
                    .iter()
                    .any(|entry| path == entry || is_within_root(entry, path))
        })
        .filter(|(path, _, _)| {
            let real = real_path(path);
            owns_history(path) && real != real_root && is_within_root(&real, &real_root)
        })
        .map(|(path, name, _)| Folder {
            path: path.to_string_lossy().into_owned(),
            name,
            discovered: true,
        })
        .collect()
}

/// `mergeProjectFolders`: the found repositories, then the folders someone
/// added, which win when both do not fit.
pub fn merge(discovered: &[Folder], tracked: &[Folder]) -> Vec<Folder> {
    let found: HashSet<&str> = discovered
        .iter()
        .map(|folder| folder.path.as_str())
        .collect();
    let added: Vec<Folder> = tracked
        .iter()
        .filter(|folder| !folder.discovered && !found.contains(folder.path.as_str()))
        .take(TRACKED_FOLDERS_MAX)
        .cloned()
        .collect();
    let room = TRACKED_FOLDERS_MAX - added.len();
    discovered.iter().take(room).cloned().chain(added).collect()
}

/// `sameProjectFolders`.
pub fn same(left: &[Folder], right: &[Folder]) -> bool {
    left == right
}

/// `parseGitmodulesPaths`: the submodule paths a `.gitmodules` file
/// declares, relative to its folder with `/` separators.
pub fn parse_gitmodules_paths(text: &str) -> Vec<String> {
    static SECTION: LazyLock<Regex> = LazyLock::new(|| {
        #[expect(
            clippy::expect_used,
            reason = "the fixed bracketed section pattern compiles in the gitmodules tests"
        )]
        let pattern = Regex::new(r#"(?s)^\s*\[((?:"(?:\\.|[^"\\])*"|[^\]"])*)\]"#)
            .expect("valid Git config section pattern");
        pattern
    });
    static SUBMODULE: LazyLock<Regex> = LazyLock::new(|| {
        #[expect(
            clippy::expect_used,
            reason = "the fixed dotted and quoted subsection pattern compiles in the gitmodules tests"
        )]
        let pattern =
            Regex::new(r#"(?is)^submodule(?:\.([a-z0-9.-]*))?(?:\s+"((?:\\.|[^"\\])*)")?$"#)
                .expect("valid Git submodule section pattern");
        pattern
    });
    static ENTRY: LazyLock<Regex> = LazyLock::new(|| {
        #[expect(
            clippy::expect_used,
            reason = "the fixed key and value pattern compiles in the gitmodules tests"
        )]
        let pattern = Regex::new(r"(?is)^\s*([a-z][a-z0-9-]*)\s*=(.*)$")
            .expect("valid Git config entry pattern");
        pattern
    });
    static ESCAPED: LazyLock<Regex> = LazyLock::new(|| {
        #[expect(
            clippy::expect_used,
            reason = "the fixed backslash and character pattern compiles in the quoted submodule test"
        )]
        let pattern = Regex::new(r"(?s)\\(.)").expect("valid Git subsection escape pattern");
        pattern
    });

    let lines: Vec<&str> = text
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .collect();
    // By submodule name, in the order first named.
    let mut paths: Vec<(String, String)> = Vec::new();
    let mut submodule: Option<String> = None;
    let mut index = 0;
    while index < lines.len() {
        let mut rest = lines[index].to_owned();
        while let Some(header) = SECTION.captures(&rest) {
            let inside = header.get(1).map_or("", |inside| inside.as_str());
            let (dotted, quoted) = SUBMODULE.captures(inside).map_or((None, None), |section| {
                (
                    section.get(1).map(|name| name.as_str().to_lowercase()),
                    section
                        .get(2)
                        .map(|name| ESCAPED.replace_all(name.as_str(), "$1").into_owned()),
                )
            });
            submodule = match (dotted, quoted) {
                (Some(dotted), Some(quoted)) => Some(format!("{dotted}.{quoted}")),
                (dotted, quoted) => dotted.or(quoted),
            };
            let consumed = header.get(0).map_or(0, |whole| whole.end());
            rest = rest[consumed..].to_owned();
        }
        let Some(entry) = ENTRY.captures(&rest) else {
            index += 1;
            continue;
        };
        let key = entry.get(1).map_or("", |key| key.as_str()).to_lowercase();
        let mut raw: Vec<char> = entry
            .get(2)
            .map_or("", |raw| raw.as_str())
            .chars()
            .collect();
        let mut value = String::new();
        let mut blank = String::new();
        let mut quoted = false;
        let mut at = 0;
        while at < raw.len() {
            let character = raw[at];
            if !quoted && matches!(character, ' ' | '\t' | '\r') {
                if !value.is_empty() {
                    blank.push(character);
                }
                at += 1;
                continue;
            }
            if !quoted && matches!(character, '#' | ';') {
                break;
            }
            value.push_str(&blank);
            blank.clear();
            if character == '"' {
                quoted = !quoted;
            } else if character != '\\' {
                value.push(character);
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

/// The environment upstream runs Git with here: no inherited repository
/// selectors, and bare repositories opened only when named.
fn git(workspace_root: &Path, args: &[&str]) -> Option<String> {
    let mut command = Command::new("git");
    command.arg("-C").arg(workspace_root).args(args);
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        command.env_remove(name);
    }
    let count = std::env::var("GIT_CONFIG_COUNT").ok();
    let count = match count.as_deref().map(str::trim) {
        None | Some("") => Some(0),
        Some(count) => count.parse::<u32>().ok(),
    };
    if let Some(count) = count {
        command
            .env("GIT_CONFIG_COUNT", (count + 1).to_string())
            .env(format!("GIT_CONFIG_KEY_{count}"), "safe.bareRepository")
            .env(format!("GIT_CONFIG_VALUE_{count}"), "explicit");
    }
    let output = command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn is_inside(parent: &Path, child: &Path) -> bool {
    child != parent && child.starts_with(parent)
}

/// Whether a folder only holds a repository's metadata and worktrees, which
/// upstream refuses as a project (`makeIsWorktreeContainer`). Anything this
/// cannot establish answers false.
pub fn is_worktree_container(workspace_root: &Path) -> bool {
    let Ok(contents) = std::fs::read_to_string(workspace_root.join(".git")) else {
        return false;
    };
    let Some(target) = contents
        .strip_prefix("gitdir: ")
        .map(|target| target.trim_end_matches(['\r', '\n']))
        .filter(|target| !target.is_empty())
    else {
        return false;
    };
    let (Ok(root), Ok(git_dir)) = (
        std::fs::canonicalize(workspace_root),
        std::fs::canonicalize(resolve_from(workspace_root, target)),
    ) else {
        return false;
    };
    if !is_inside(&root, &git_dir) {
        return false;
    }
    let Some(is_bare) = git(workspace_root, &["rev-parse", "--is-bare-repository"]) else {
        return false;
    };
    if is_bare.trim() != "true" {
        if git(
            workspace_root,
            &["rev-parse", "--quiet", "--verify", "HEAD^{commit}"],
        )
        .is_none()
        {
            return false;
        }
        if git_dir.join("index").try_exists().unwrap_or(true) {
            return false;
        }
    }
    let Some(worktrees) =
        git(workspace_root, &["worktree", "list", "--porcelain", "-z"]).or_else(|| {
            git(workspace_root, &["worktree", "list", "--porcelain"])
                .map(|text| text.replace('\n', "\0"))
        })
    else {
        return false;
    };
    worktrees
        .split('\0')
        .filter(|field| !field.is_empty())
        .filter_map(|field| field.strip_prefix("worktree "))
        .skip(1)
        .any(|path| std::fs::canonicalize(path).is_ok_and(|worktree| is_inside(&root, &worktree)))
}

/// Folders as a stored list holds them, skipping malformed entries.
pub fn from_json_list(value: &Value) -> Vec<Folder> {
    value
        .as_array()
        .map(|folders| folders.iter().filter_map(Folder::from_json).collect())
        .unwrap_or_default()
}

/// The stored list's text parsed, or empty when it is not a list.
pub fn from_json_text(text: &str) -> Vec<Folder> {
    serde_json::from_str::<Value>(text)
        .map(|value| from_json_list(&value))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_bounded_without_splitting_a_pair() {
        assert_eq!(bounded_name("  name  "), "name");
        let long = "a".repeat(127) + "😀";
        assert_eq!(bounded_name(&long), "a".repeat(127));
        assert_eq!(bounded_name(&"b".repeat(200)).len(), 128);
    }

    #[test]
    fn gitmodules_paths_follow_git_syntax() {
        let text = "[submodule \"vendor/a\"]\n\tpath = vendor/a/\n[submodule \"b\"] path = \"lib b\" # note\n[core]\n\tpath = no\n";
        assert_eq!(parse_gitmodules_paths(text), ["vendor/a", "lib b"]);
    }

    #[test]
    fn gitmodules_quoted_and_dotted_names_keep_order_across_crlf() {
        let text = r#"[submodule "vendor\]\"a"] PATH = old
[SubModule.LIB.Core]
path = libs/old
[submodule "last"] path = last/
[submodule "vendor]\"a"] path = "vendor\\pkg\"x"/ ; note
[submodule.lib.core] path = libs/core\
-v2/
"#
        .replace('\n', "\r\n");
        assert_eq!(
            parse_gitmodules_paths(&text),
            [r#"vendor\pkg"x"#, "libs/core-v2", "last"]
        );
    }

    #[test]
    fn gitmodules_paths_preserve_malformed_section_handling() {
        let text = r#"[submodule "kept"] path = old
[submodule "unterminated]
path = still-kept
[submodule "extra" garbage] path = ignored
[submodule] path = ignored
[submodule "last"] path = final
"#;
        assert_eq!(parse_gitmodules_paths(text), ["still-kept", "final"]);
    }

    #[test]
    fn added_folders_win_over_found_ones_when_both_do_not_fit() {
        let found: Vec<Folder> = (0..TRACKED_FOLDERS_MAX)
            .map(|index| Folder {
                path: format!("/p/{index}"),
                name: index.to_string(),
                discovered: true,
            })
            .collect();
        let added = [Folder {
            path: "/elsewhere".into(),
            name: "elsewhere".into(),
            discovered: false,
        }];
        let merged = merge(&found, &added);
        assert_eq!(merged.len(), TRACKED_FOLDERS_MAX);
        assert_eq!(merged.last(), added.last());
    }
}
