//! Scratch checkpoint capture index reuse, ported from upstream's `vcs/checkpointCaptureIndex.ts`.
//!
//! Each checkpoint scope keeps the scratch index of its last capture under
//! `<gitCommonDir>/tern-checkpoint-indexes/`, so the next capture's `git add` trusts the stat data
//! of files it already hashed instead of rehashing every untracked or modified file.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

use regex::Regex;
use serde_json::{Value, json};
use tern_server_files::node;
use tern_server_paths::programs;

use super::process::{CHECKPOINT_CAPTURE_OPERATION, GitInput, OutputMode, VcsError, VcsProcess};

const DIRECTORY: &str = "tern-checkpoint-indexes";
const IDLE_MS: u128 = 14 * 24 * 60 * 60 * 1000;
const MAX_INDEXES: usize = 32;
const LIST_MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Location {
    pub scope: String,
    pub cwd: String,
    pub directory: String,
}

/// Refs of one scope differ only in their last segment, the ordinal.
pub fn scope_of(checkpoint_ref: &str) -> &str {
    match checkpoint_ref.rfind('/') {
        Some(index) => &checkpoint_ref[..=index],
        None => "",
    }
}

/// Effect's `Hash.string`: 32-bit hash formatted as 8 lowercase hex digits.
fn hex_hash(value: &str) -> String {
    let mut h: i32 = 5381;
    for unit in value.encode_utf16() {
        h = h.wrapping_mul(33) ^ i32::from(unit);
    }
    format!("{:08x}", h as u32)
}

pub fn scope_directory_prefix(scope_ref_prefix: &str) -> String {
    format!("{}-", hex_hash(scope_ref_prefix))
}

pub fn store_root(git_common_dir: &str) -> String {
    node::join(&[git_common_dir, DIRECTORY])
}

pub fn locate(git_common_dir: &str, checkpoint_ref: &str, cwd: &str) -> Location {
    let scope = scope_of(checkpoint_ref).to_owned();
    let directory = node::join(&[
        &store_root(git_common_dir),
        &format!("{}{}", scope_directory_prefix(&scope), hex_hash(cwd)),
    ]);
    Location {
        scope,
        cwd: cwd.to_owned(),
        directory,
    }
}

/// Removes the capture indexes of scopes whose refs were deleted.
pub fn remove_for_scopes(git_common_dir: &str, scope_ref_prefixes: &[String]) {
    let root = store_root(git_common_dir);
    let prefixes: Vec<String> = scope_ref_prefixes
        .iter()
        .map(|prefix| scope_directory_prefix(prefix))
        .collect();
    let Ok(entries) = std::fs::read_dir(&root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if prefixes.iter().any(|prefix| name.starts_with(prefix)) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// The value Git uses for `key` in `git config --null --get-regexp` output: the last one, as
/// local config follows global and system. `Some(None)` marks a key written without a value.
pub fn last_config_value<'a>(stdout: &'a str, key: &str) -> Option<Option<&'a str>> {
    let mut value: Option<Option<&'a str>> = None;
    for record in stdout.split('\0') {
        match record.find('\n') {
            Some(newline) if &record[..newline] == key => {
                value = Some(Some(&record[newline + 1..]));
            }
            None if record == key => {
                value = Some(None);
            }
            _ => {}
        }
    }
    value
}

/// Git's boolean rules: a valueless key is true, an empty value false, and an integer true unless
/// zero. Integers parse as strtoimax base 0, then an optional k/m/g unit.
pub fn git_bool(value: Option<&str>) -> bool {
    #[expect(
        clippy::expect_used,
        reason = "the fixed boolean alternatives are literal words in a balanced group"
    )]
    static TRUE_WORD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(?:true|yes|on)$").expect("valid regex"));
    #[expect(
        clippy::expect_used,
        reason = "the fixed numeric alternatives use ordered digit ranges and balanced groups"
    )]
    static INTEGER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^\s*[+-]?(?:0x([\da-f]+)|([1-9]\d*|0[0-7]*))[kmg]?$").expect("valid regex")
    });
    #[expect(
        clippy::expect_used,
        reason = "the fixed case-insensitive hex class has ordered ranges"
    )]
    static NON_ZERO_HEX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)[1-9a-f]").expect("valid regex"));
    let Some(value) = value else {
        return true;
    };
    if TRUE_WORD.is_match(value) {
        return true;
    }
    let Some(captures) = INTEGER.captures(value) else {
        return false;
    };
    let digits = captures
        .get(1)
        .or_else(|| captures.get(2))
        .map_or("", |m| m.as_str());
    NON_ZERO_HEX.is_match(digits)
}

/// Preserves a file's mtime/atime in whole seconds, matching Node's `utimes`.
#[cfg(unix)]
pub fn set_file_times_secs(path: &str, secs: i64) -> std::io::Result<()> {
    let ts = rustix::fs::Timespec {
        tv_sec: secs,
        tv_nsec: 0,
    };
    let times = rustix::fs::Timestamps {
        last_access: ts,
        last_modification: ts,
    };
    rustix::fs::utimensat(
        rustix::fs::CWD,
        Path::new(path),
        &times,
        rustix::fs::AtFlags::empty(),
    )
    .map_err(std::io::Error::from)
}

/// Preserves a file's mtime/atime in whole seconds, matching Node's `utimes`.
#[cfg(windows)]
pub fn set_file_times_secs(path: &str, secs: i64) -> std::io::Result<()> {
    let at = if secs >= 0 {
        UNIX_EPOCH + std::time::Duration::from_secs(secs.unsigned_abs())
    } else {
        UNIX_EPOCH - std::time::Duration::from_secs(secs.unsigned_abs())
    };
    let times = std::fs::FileTimes::new().set_accessed(at).set_modified(at);
    std::fs::File::options()
        .write(true)
        .open(path)?
        .set_times(times)
}

pub fn file_mtime_millis(path: &str) -> Option<u128> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    modified
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis())
}

fn stat_signature(file: &str) -> String {
    let Ok(meta) = std::fs::metadata(file) else {
        return "-".to_owned();
    };
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis().to_string())
        .unwrap_or_default();
    let size = meta.len();
    #[cfg(unix)]
    let ino = {
        use std::os::unix::fs::MetadataExt;
        meta.ino().to_string()
    };
    #[cfg(not(unix))]
    let ino = String::new();
    format!("{mtime}:{size}:{ino}")
}

/// What decides the blob `git add` records for a file whose stat is unchanged, outside the files
/// a capture stages: conversion config and attribute files above the folder or outside the tree.
pub async fn fingerprint(
    process: &VcsProcess,
    cwd: &str,
    config: &str,
    git_common_dir: &str,
    top_level: &str,
    prefix: &str,
    host_env: &HashMap<String, String>,
) -> Result<String, VcsError> {
    let global_attributes = if last_config_value(config, "core.attributesfile").is_none() {
        if let Some(xdg) = host_env.get("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            node::join(&[xdg, "git", "attributes"])
        } else if let Some(home) = host_env
            .get("HOME")
            .map(String::as_str)
            // Git for Windows reads the user's profile where none is set.
            .or_else(|| programs::home(host_env))
            .filter(|v| !v.is_empty())
        {
            node::join(&[home, ".config", "git", "attributes"])
        } else {
            String::new()
        }
    } else {
        let mut input = GitInput::new(
            CHECKPOINT_CAPTURE_OPERATION,
            cwd,
            vec![
                "config".to_owned(),
                "--type=path".to_owned(),
                "--get".to_owned(),
                "core.attributesFile".to_owned(),
            ],
        );
        input.allow_non_zero_exit = true;
        let out = process.run_git(input).await?;
        out.stdout
            .strip_suffix('\n')
            .unwrap_or(&out.stdout)
            .to_owned()
    };

    let mut parents = vec![""];
    let mut search_from = 0;
    while let Some(offset) = prefix[search_from..].find('/') {
        let end = search_from + offset;
        if end + 1 < prefix.len() {
            parents.push(&prefix[..=end]);
        }
        search_from = end + 1;
    }

    let mut files = Vec::with_capacity(2 + parents.len());
    files.push(node::join(&[git_common_dir, "info", "attributes"]));
    if global_attributes.is_empty() {
        files.push(String::new());
    } else {
        files.push(
            node::resolve(&[top_level, &global_attributes])
                .unwrap_or_else(|| node::join(&[top_level, &global_attributes])),
        );
    }
    for parent in parents {
        files.push(node::join(&[top_level, parent, ".gitattributes"]));
    }

    let signatures: Vec<String> = files
        .iter()
        .map(|file| {
            if file.is_empty() {
                "-".to_owned()
            } else {
                stat_signature(file)
            }
        })
        .collect();
    Ok(format!("{config}\0{}", signatures.join("\0")))
}

pub struct ClaimInput<'a> {
    pub location: &'a Location,
    pub fingerprint: &'a str,
    pub top_level: &'a str,
    pub prefix: &'a str,
    pub exclude_paths: &'a [String],
    pub head: &'a str,
    pub index_file: &'a str,
    pub env: &'a [(String, Option<String>)],
    pub index_config: &'a [&'a str],
}

/// Moves the scope's index to `index_file` and makes it hold exactly what a rebuilt index would
/// before `git add`. Returns the tree it held, or `None` to rebuild.
pub async fn claim(process: &VcsProcess, input: &ClaimInput<'_>) -> Option<String> {
    let meta_file = node::join(&[&input.location.directory, "meta.json"]);
    let raw = std::fs::read_to_string(&meta_file).ok()?;
    // Claimed before use: a capture that fails from here on leaves nothing to trust.
    std::fs::remove_file(&meta_file).ok()?;
    let meta: Value = serde_json::from_str(&raw).ok()?;
    let scope = meta.get("scope")?.as_str()?;
    let cwd = meta.get("cwd")?.as_str()?;
    let tree = meta.get("tree")?.as_str()?;
    let fp = meta.get("fingerprint")?.as_str()?;

    let saved_index = node::join(&[&input.location.directory, &format!("index.{tree}")]);
    std::fs::rename(&saved_index, input.index_file).ok()?;

    if scope != input.location.scope || cwd != input.location.cwd || fp != input.fingerprint {
        return None;
    }

    let excluded: Vec<String> = input
        .exclude_paths
        .iter()
        .map(|entry| {
            let trimmed = entry
                .strip_prefix("./")
                .unwrap_or(entry)
                .trim_end_matches('/');
            format!("{}{trimmed}", input.prefix)
        })
        .collect();
    if excluded.iter().any(|entry| {
        entry == input.prefix
            || entry == ".."
            || entry.starts_with("../")
            || entry.ends_with("/..")
            || entry.contains("/../")
    }) {
        return None;
    }

    let is_staged = |entry_path: &str| {
        entry_path.starts_with(input.prefix)
            && !excluded.iter().any(|entry| {
                entry_path == entry
                    || (entry_path.starts_with(entry.as_str())
                        && entry_path.as_bytes().get(entry.len()) == Some(&b'/'))
            })
    };

    let mut diff_input = GitInput::new(
        CHECKPOINT_CAPTURE_OPERATION,
        input.top_level,
        vec![
            "diff-tree".to_owned(),
            "-r".to_owned(),
            "-z".to_owned(),
            "--raw".to_owned(),
            "--no-abbrev".to_owned(),
            "--no-renames".to_owned(),
            tree.to_owned(),
            input.head.to_owned(),
        ],
    );
    diff_input.max_output_bytes = LIST_MAX_OUTPUT_BYTES;
    diff_input.output_mode = OutputMode::Error;
    let diff = process.run_git(diff_input).await.ok()?;

    let fields: Vec<&str> = diff.stdout.split('\0').collect();
    let mut updates: Vec<String> = Vec::new();
    let mut candidates: Vec<(String, String)> = Vec::new();
    let mut kept: HashSet<String> = HashSet::new();

    let mut idx = 0;
    while idx + 1 < fields.len() {
        let header = fields[idx].strip_prefix(':').unwrap_or(fields[idx]);
        let mut parts = header.split(' ');
        let old_mode = parts.next().unwrap_or("");
        let new_mode = parts.next().unwrap_or("");
        let old_oid = parts.next().unwrap_or("");
        let new_oid = parts.next().unwrap_or("");
        let entry_path = fields[idx + 1];
        idx += 2;

        if entry_path.contains('\u{FFFD}') {
            return None;
        }
        if !is_staged(entry_path)
            || old_mode == "000000"
            || (old_mode == "160000" && new_mode == "000000")
        {
            if new_mode == "000000" {
                updates.push(format!("0 {old_oid}\t{entry_path}"));
            } else {
                updates.push(format!("{new_mode} {new_oid}\t{entry_path}"));
            }
        } else if new_mode == "000000" {
            candidates.push((entry_path.to_owned(), old_oid.to_owned()));
        } else if old_mode != "160000" {
            kept.insert(old_oid.to_owned());
        }
    }

    if !candidates.is_empty() {
        let mut stdin = String::new();
        for (path, _) in &candidates {
            stdin.push_str("./");
            stdin.push_str(path);
            stdin.push('\0');
        }
        let stdin_len = stdin.len();
        let mut ignore_input = GitInput::new(
            CHECKPOINT_CAPTURE_OPERATION,
            input.top_level,
            vec![
                "check-ignore".to_owned(),
                "--no-index".to_owned(),
                "-z".to_owned(),
                "--stdin".to_owned(),
            ],
        );
        ignore_input.stdin = Some(stdin.into_bytes());
        ignore_input.allow_non_zero_exit = true;
        ignore_input.max_output_bytes = stdin_len.max(1);
        ignore_input.output_mode = OutputMode::Error;
        let ignored = process.run_git(ignore_input).await.ok()?;
        if ignored.exit_code > 1 {
            return None;
        }
        let ignored_paths: HashSet<&str> = ignored
            .stdout
            .split('\0')
            .map(|entry| entry.strip_prefix("./").unwrap_or(entry))
            .collect();

        let mut directories: HashSet<String> = HashSet::new();
        for (entry_path, _) in &candidates {
            let mut slice = entry_path.as_str();
            while let Some(end) = slice.rfind('/') {
                if end == 0 {
                    break;
                }
                let dir = &slice[..end];
                if !directories.insert(dir.to_owned()) {
                    break;
                }
                slice = dir;
            }
        }
        let mut repositories: HashSet<String> = HashSet::new();
        for dir in directories {
            if Path::new(&node::join(&[input.top_level, &dir, ".git"])).exists() {
                repositories.insert(dir);
            }
        }
        let inside_repository = |entry_path: &str| {
            let mut slice = entry_path;
            while let Some(end) = slice.rfind('/') {
                if end == 0 {
                    break;
                }
                let dir = &slice[..end];
                if repositories.contains(dir) {
                    return true;
                }
                slice = dir;
            }
            false
        };

        for (entry_path, oid) in &candidates {
            if ignored_paths.contains(entry_path.as_str()) || inside_repository(entry_path) {
                updates.push(format!("0 {oid}\t{entry_path}"));
            } else {
                kept.insert(oid.clone());
            }
        }
    }

    if !kept.is_empty() {
        let mut stdin = String::new();
        for oid in &kept {
            stdin.push_str(oid);
            stdin.push('\n');
        }
        let mut cat_input = GitInput::new(
            CHECKPOINT_CAPTURE_OPERATION,
            input.top_level,
            vec![
                "cat-file".to_owned(),
                "--batch-check=%(objectname) %(objecttype)".to_owned(),
            ],
        );
        cat_input.stdin = Some(stdin.into_bytes());
        cat_input.max_output_bytes = kept.len() * 128;
        cat_input.output_mode = OutputMode::Error;
        let objects = process.run_git(cat_input).await.ok()?;
        let present: HashSet<&str> = objects.stdout.split('\n').collect();
        for oid in &kept {
            if !present.contains(format!("{oid} blob").as_str()) {
                return None;
            }
        }
    }

    if !updates.is_empty() {
        let index_ms = file_mtime_millis(input.index_file)?;
        let index_time = (index_ms / 1000) as i64;
        if index_time <= 0 {
            return None;
        }
        let mut args: Vec<String> = input.index_config.iter().map(|s| (*s).to_owned()).collect();
        args.extend([
            "update-index".to_owned(),
            "-z".to_owned(),
            "--index-info".to_owned(),
        ]);
        let mut update_input = GitInput::new(CHECKPOINT_CAPTURE_OPERATION, input.top_level, args);
        let mut stdin = updates.join("\0");
        stdin.push('\0');
        update_input.stdin = Some(stdin.into_bytes());
        update_input.env = input.env.to_vec();
        process.run_git(update_input).await.ok()?;
        set_file_times_secs(input.index_file, index_time).ok()?;
    }

    Some(tree.to_owned())
}

/// Checks whether any `.gitattributes` file changed between `previous_tree` and `tree`.
pub async fn attributes_changed(
    process: &VcsProcess,
    cwd: &str,
    previous_tree: &str,
    tree: &str,
    env: &[(String, Option<String>)],
) -> Result<bool, VcsError> {
    let mut input = GitInput::new(
        CHECKPOINT_CAPTURE_OPERATION,
        cwd,
        vec![
            "diff-tree".to_owned(),
            "-r".to_owned(),
            "-z".to_owned(),
            "--name-only".to_owned(),
            "--no-renames".to_owned(),
            previous_tree.to_owned(),
            tree.to_owned(),
            "--".to_owned(),
            ":(top,glob)**/.gitattributes".to_owned(),
        ],
    );
    input.env = env.to_vec();
    input.max_output_bytes = 1;
    input.output_mode = OutputMode::Truncate;
    let result = process.run_git(input).await?;
    Ok(!result.stdout.is_empty())
}

/// Keeps a published capture's index, hard-linked before anything else rewrote it, for the next.
pub fn save(location: &Location, index_file: &str, tree: &str, fingerprint: &str) {
    let _ = save_inner(location, index_file, tree, fingerprint);
    let _ = std::fs::remove_file(index_file);
}

fn save_inner(
    location: &Location,
    index_file: &str,
    tree: &str,
    fingerprint: &str,
) -> std::io::Result<()> {
    let directory = &location.directory;
    let root = node::dirname(directory);
    std::fs::create_dir_all(directory)?;
    let index_name = format!("index.{tree}");
    std::fs::rename(index_file, node::join(&[directory, &index_name]))?;
    let meta_file = node::join(&[directory, "meta.json"]);
    let meta_tmp = format!("{meta_file}.tmp");
    let meta_json = json!({
        "scope": location.scope,
        "cwd": location.cwd,
        "tree": tree,
        "fingerprint": fingerprint,
    })
    .to_string();
    std::fs::write(&meta_tmp, meta_json)?;
    std::fs::rename(&meta_tmp, &meta_file)?;

    if let Ok(entries) = std::fs::read_dir(directory) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("index.") && name != index_name {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let mut others: Vec<(String, u128)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&root) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let full = node::join(&[&root, &name]);
            if full == *directory {
                continue;
            }
            let at = file_mtime_millis(&full).unwrap_or(0);
            others.push((name, at));
        }
    }
    others.sort_by_key(|item| std::cmp::Reverse(item.1));
    for (index, (entry, at)) in others.into_iter().enumerate() {
        if index >= MAX_INDEXES - 1 || now.saturating_sub(at) > IDLE_MS {
            let _ = std::fs::remove_dir_all(node::join(&[&root, &entry]));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_last_config_value_and_git_bool() {
        let out = "core.sparsecheckout\nfalse\0core.sparsecheckout\ntrue\0core.bare\0";
        assert_eq!(
            last_config_value(out, "core.sparsecheckout"),
            Some(Some("true"))
        );
        assert_eq!(last_config_value(out, "core.bare"), Some(None));
        assert_eq!(last_config_value(out, "core.missing"), None);

        assert!(git_bool(None));
        assert!(git_bool(Some("true")));
        assert!(git_bool(Some("YES")));
        assert!(git_bool(Some("on")));
        assert!(git_bool(Some("1")));
        assert!(git_bool(Some("0x10")));
        assert!(git_bool(Some("2k")));
        assert!(!git_bool(Some("")));
        assert!(!git_bool(Some("false")));
        assert!(!git_bool(Some("0")));
        assert!(!git_bool(Some("0x00")));
    }

    #[test]
    fn scope_of_keeps_trailing_slash() {
        assert_eq!(
            scope_of("refs/tern/orchestration-v2/checkpoints/abc/ordinal/3"),
            "refs/tern/orchestration-v2/checkpoints/abc/ordinal/"
        );
    }
}
