//! A provider's own global skills on disk (`tern_protocol::global_skills`): the `<name>/SKILL.md`
//! folders its agent reads for every project, listed, read and changed for the Skills settings.
//!
//! The driver says which folders those are (`Instance::skill_folders` in
//! `tern-server-providers`), and nothing here leaves them, whatever a caller sends:
//!
//! - A call names a folder by the path the list gave, which must be one of the driver's.
//! - A skill's name is one plain path component ([`is_folder_name`]), and a new one's follows the
//!   rules of the skills written in tern.
//! - What is a link, a skill's folder or its `SKILL.md`, is listed but neither read, written nor
//!   removed. The driver's folder itself may be one, as an account's folder links `skills` to the
//!   user's own (`docs/accounts.md`): the user or tern set that up, not the caller.
//! - A file is replaced by renaming a new one over it, which never writes through a link.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;
use sha2::{Digest, Sha256};
use tern_protocol::global_skills::{
    CreateGlobalSkillInput, GlobalSkill, GlobalSkillText, GlobalSkills, GlobalSkillsError,
    GlobalSkillsFolder, GlobalSkillsProblem as Problem, MAX_BYTES, SkillAccess,
    UpdateGlobalSkillInput,
};
use tern_server_paths::{access, canonicalize};

use crate::custom_skills::{frontmatter, is_folder_name, skill_md};

/// The file that makes a folder a skill.
const FILE: &str = "SKILL.md";

type Answer<T> = Result<T, GlobalSkillsError>;

fn refused(reason: Problem, detail: impl Into<String>) -> GlobalSkillsError {
    GlobalSkillsError {
        reason,
        detail: detail.into(),
    }
}

fn missing(name: &str) -> GlobalSkillsError {
    refused(Problem::Missing, format!("There is no skill \"{name}\"."))
}

/// Why `name` could not be read.
fn unread(name: &str, error: &io::Error) -> GlobalSkillsError {
    match error.kind() {
        io::ErrorKind::NotFound => missing(name),
        _ => refused(Problem::Unreadable, error.to_string()),
    }
}

/// Why a change could not be written.
fn unwritten(error: &io::Error) -> GlobalSkillsError {
    let reason = match error.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => Problem::ReadOnly,
        io::ErrorKind::NotFound => Problem::Missing,
        _ => Problem::Failed,
    };
    refused(reason, error.to_string())
}

/// The skills in each of `folders`, in their order.
pub fn list(folders: &[PathBuf]) -> GlobalSkills {
    GlobalSkills {
        folders: folders.iter().map(|folder| list_folder(folder)).collect(),
    }
}

fn list_folder(folder: &Path) -> GlobalSkillsFolder {
    let (access, skills) = match canonicalize(folder) {
        Ok(root) => match skills_in(&root) {
            Ok(found) => found,
            Err(_) => (SkillAccess::Unreadable, Vec::new()),
        },
        // Not there yet: its first skill makes it. A link that leads nowhere is there.
        Err(error)
            if error.kind() == io::ErrorKind::NotFound && folder.symlink_metadata().is_err() =>
        {
            let parent = folder.ancestors().find(|parent| parent.exists());
            let writable = parent.is_some_and(access::may_change);
            (editable(writable), Vec::new())
        }
        Err(_) => (SkillAccess::Unreadable, Vec::new()),
    };
    GlobalSkillsFolder {
        path: folder.display().to_string(),
        access,
        skills,
    }
}

fn editable(writable: bool) -> SkillAccess {
    if writable {
        SkillAccess::Edit
    } else {
        SkillAccess::ReadOnly
    }
}

/// What the server may do in `root`, and the skills there by name. A hidden folder, such as the
/// `.system` Codex keeps its own skills in, holds none of the user's.
fn skills_in(root: &Path) -> io::Result<(SkillAccess, Vec<GlobalSkill>)> {
    let mut names: Vec<String> = fs::read_dir(root)?
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| is_folder_name(name))
        .collect();
    names.sort();
    let skills = names
        .into_iter()
        .filter_map(|name| describe(root, name))
        .collect();
    Ok((editable(access::may_change(root)), skills))
}

/// The skill `name` in `root` as the list shows it, or `None` for what is no skill.
fn describe(root: &Path, name: String) -> Option<GlobalSkill> {
    let found = locate(root, &name).and_then(|dir| Ok((read_text(&dir, &name)?, dir)));
    let (access, description) = match found {
        Ok((text, dir)) => (
            editable(!is_read_only(root, &dir)),
            frontmatter(&text).description,
        ),
        Err(error) => match error.reason {
            // A link to anything else is none the agent reads.
            Problem::Linked if root.join(&name).join(FILE).is_file() => (SkillAccess::Linked, None),
            Problem::Unreadable => (SkillAccess::Unreadable, None),
            _ => return None,
        },
    };
    Some(GlobalSkill {
        name,
        description,
        access,
    })
}

/// The folder `path` names, when it is one of `folders`, as it is on disk.
fn root_of(folders: &[PathBuf], path: &str) -> Answer<PathBuf> {
    let folder = folders
        .iter()
        .find(|folder| folder.display().to_string() == path)
        .ok_or_else(|| {
            refused(
                Problem::Invalid,
                "That is not a folder of this provider's global skills.",
            )
        })?;
    canonicalize(folder).map_err(|error| unread(path, &error))
}

/// The folder of the skill `name` in `root`, which [`canonicalize`] gave. Neither it nor its
/// `SKILL.md` is a link.
fn locate(root: &Path, name: &str) -> Answer<PathBuf> {
    if !is_folder_name(name) {
        return Err(refused(
            Problem::Invalid,
            format!("\"{name}\" is not the name of a skill."),
        ));
    }
    let linked = || refused(Problem::Linked, format!("\"{name}\" is a link."));
    let dir = root.join(name);
    let folder = dir.symlink_metadata().map_err(|e| unread(name, &e))?;
    if folder.is_symlink() {
        return Err(linked());
    }
    if !folder.is_dir() {
        return Err(missing(name));
    }
    // Whatever else the system takes for another folder, such as a mount, is seen here.
    let real = canonicalize(&dir).map_err(|error| unread(name, &error))?;
    if real.parent() != Some(root) {
        return Err(linked());
    }
    let file = dir
        .join(FILE)
        .symlink_metadata()
        .map_err(|error| unread(name, &error))?;
    if file.is_symlink() {
        return Err(linked());
    }
    if !file.is_file() {
        return Err(missing(name));
    }
    Ok(dir)
}

/// The `SKILL.md` in `dir`, which [`locate`] gave.
fn read_text(dir: &Path, name: &str) -> Answer<String> {
    let too_long = || {
        refused(
            Problem::Unreadable,
            format!("\"{name}\" is longer than {MAX_BYTES} bytes."),
        )
    };
    // Refuses a link put there since.
    let file = access::open(&dir.join(FILE)).map_err(|error| unread(name, &error))?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| unread(name, &error))?;
    if bytes.len() > MAX_BYTES {
        return Err(too_long());
    }
    String::from_utf8(bytes)
        .map_err(|_| refused(Problem::Unreadable, format!("\"{name}\" is not text.")))
}

/// Whether the system, or the user's own mark on the file, keeps the skill in `dir` of `root` as
/// it is. A `root` that may not change counts too, since removing the skill would empty its folder
/// and then fail to take it out.
fn is_read_only(root: &Path, dir: &Path) -> bool {
    let marked = |metadata: fs::Metadata| metadata.permissions().readonly();
    !access::may_change(root)
        || !access::may_change(dir)
        || dir.join(FILE).symlink_metadata().is_ok_and(marked)
}

fn revision(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The whole `SKILL.md` of the skill `name` in `folder`, one of `folders`.
pub fn read(folders: &[PathBuf], folder: &str, name: &str) -> Answer<GlobalSkillText> {
    let dir = locate(&root_of(folders, folder)?, name)?;
    let contents = read_text(&dir, name)?;
    Ok(GlobalSkillText {
        revision: revision(&contents),
        contents,
    })
}

/// Makes a skill in the first of `folders`, and says which folder that is. No other of them may
/// have one by the name, since the agent would find two.
pub fn create(folders: &[PathBuf], input: &CreateGlobalSkillInput) -> Answer<PathBuf> {
    // The rules of a skill written in tern, which also trim what they let through.
    let skill = json!({"description": input.description, "instructions": input.instructions});
    let checked = tern_protocol::skills::apply_patch(&json!({}), &json!({(&input.name): skill}))
        .map_err(|detail| refused(Problem::Invalid, detail))?;
    let Some((name, skill)) = checked.as_object().and_then(|skills| skills.iter().next()) else {
        return Err(refused(Problem::Invalid, "A skill needs a name."));
    };
    let text = |key: &str| skill[key].as_str().unwrap_or_default();
    let contents = skill_md(name, text("description"), text("instructions"));

    let taken = || {
        refused(
            Problem::Taken,
            format!("There is already a skill \"{name}\"."),
        )
    };
    let folder = folders.first().ok_or_else(|| {
        refused(
            Problem::Unsupported,
            "tern does not know this provider's global skills.",
        )
    })?;
    if folders
        .iter()
        .any(|folder| folder.join(name).symlink_metadata().is_ok())
    {
        return Err(taken());
    }
    fs::create_dir_all(folder).map_err(|error| unwritten(&error))?;
    let dir = canonicalize(folder)
        .map_err(|error| unwritten(&error))?
        .join(name);
    // Fails on what came there meanwhile, a link included.
    fs::create_dir(&dir).map_err(|error| match error.kind() {
        io::ErrorKind::AlreadyExists => taken(),
        _ => unwritten(&error),
    })?;
    if let Err(error) = write_whole(&dir, &contents) {
        // An empty folder would keep the name taken.
        let _ = fs::remove_dir(&dir);
        return Err(unwritten(&error));
    }
    Ok(folder.clone())
}

/// Replaces a skill's `SKILL.md`, unless it changed since the caller read it.
pub fn update(folders: &[PathBuf], input: &UpdateGlobalSkillInput) -> Answer<()> {
    let name = &input.name;
    if input.contents.trim().is_empty() || input.contents.len() > MAX_BYTES {
        return Err(refused(
            Problem::Invalid,
            format!("{name}: the text must be 1 to {MAX_BYTES} bytes."),
        ));
    }
    let root = root_of(folders, &input.folder)?;
    let dir = locate(&root, name)?;
    if revision(&read_text(&dir, name)?) != input.revision {
        return Err(refused(
            Problem::Changed,
            format!("\"{name}\" changed since it was opened."),
        ));
    }
    refuse_read_only(&root, &dir, name)?;
    write_whole(&dir, &input.contents).map_err(|error| unwritten(&error))
}

/// Removes the whole folder of the skill `name` in `folder`, one of `folders`. A link inside it
/// goes, not what it leads to.
pub fn delete(folders: &[PathBuf], folder: &str, name: &str) -> Answer<()> {
    let root = root_of(folders, folder)?;
    let dir = locate(&root, name)?;
    refuse_read_only(&root, &dir, name)?;
    fs::remove_dir_all(&dir).map_err(|error| unwritten(&error))
}

fn refuse_read_only(root: &Path, dir: &Path, name: &str) -> Answer<()> {
    if is_read_only(root, dir) {
        return Err(refused(
            Problem::ReadOnly,
            format!("\"{name}\" is read-only."),
        ));
    }
    Ok(())
}

/// Whether one of `folders` is `folder`, by whichever name: two accounts of an agent read one
/// folder through a link.
pub fn includes(folders: &[PathBuf], folder: &Path) -> bool {
    let Ok(real) = canonicalize(folder) else {
        return false;
    };
    folders
        .iter()
        .any(|known| canonicalize(known).is_ok_and(|known| known == real))
}

/// Writes the `SKILL.md` in `dir` whole or not at all, for an agent reading it meanwhile, with
/// the permissions of the one it replaces.
fn write_whole(dir: &Path, text: &str) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let next = NEXT.fetch_add(1, Ordering::Relaxed);
    let partial = dir.join(format!(".{FILE}.{}-{next}.partial", std::process::id()));
    let file = dir.join(FILE);
    let written = (|| {
        // A new file, never one a link of that name leads to.
        let mut new = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&partial)?;
        new.write_all(text.as_bytes())?;
        if let Ok(replaced) = file.symlink_metadata() {
            new.set_permissions(replaced.permissions())?;
        }
        drop(new);
        fs::rename(&partial, &file)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&partial);
    }
    written
}

#[cfg(test)]
mod tests;
