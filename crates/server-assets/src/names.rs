//! Where attachments live and what they are called, as `attachmentStore.ts` and
//! `attachmentPaths.ts` name them: `<thread segment>-<uuid>[-<extension>]` ids, files named
//! by the id and an extension in the attachments folder, and the sweep of stale uploads.

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use super::media::infer_image_extension;
use tern_server_files::node;

/// What a pending upload's id starts with until a message claims it for a thread.
pub const PENDING_SEGMENT: &str = "pending";
const THREAD_SEGMENT_MAX_CHARS: usize = 80;
/// `SAFE_IMAGE_FILE_EXTENSIONS`, with `.bin` last, in `ATTACHMENT_FILENAME_EXTENSIONS`'s order.
pub const SAFE_IMAGE_EXTENSIONS: &[&str] = &[
    ".avif", ".bmp", ".gif", ".heic", ".heif", ".ico", ".jpeg", ".jpg", ".png", ".svg", ".tiff",
    ".webp",
];
const PENDING_MAX_AGE_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;
const PARTIAL_UPLOAD_MAX_AGE_MS: f64 = 60.0 * 60.0 * 1000.0;

/// `ATTACHMENT_ID_PATTERN`.
#[expect(
    clippy::expect_used,
    reason = "the fixed ID pattern uses bounded hex groups and an optional alphanumeric suffix"
)]
static ID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^([a-z0-9_]+(?:-[a-z0-9_]+)*)-([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})(?:-([a-z0-9]{1,10}))?$",
    )
    .expect("valid id regex")
});

/// `normalizeAttachmentRelativePath`.
pub fn normalize_relative(raw: &str) -> Option<String> {
    let normalized = node::normalize(raw);
    let normalized = normalized.trim_start_matches(['/', '\\']);
    if normalized.is_empty() || normalized.starts_with("..") || normalized.contains('\0') {
        return None;
    }
    Some(normalized.replace('\\', "/"))
}

/// `resolveAttachmentRelativePath`: the file inside the attachments folder, or `None` for a path
/// that leaves it.
pub fn resolve_relative(attachments_dir: &str, relative: &str) -> Option<String> {
    let relative = normalize_relative(relative)?;
    let root = node::resolve(&[attachments_dir])?;
    let file = node::resolve(&[&node::join(&[&root, &relative])])?;
    (file != root && node::is_within_root(&file, &root)).then_some(file)
}

/// `toSafeThreadAttachmentSegment`.
pub fn thread_segment(thread_id: &str) -> Option<String> {
    let lowered = tern_server_wire::schema::js_trim(thread_id).to_lowercase();
    let mut segment = String::with_capacity(lowered.len());
    let mut in_run = false;
    for c in lowered.chars() {
        let allowed = c.is_ascii_alphanumeric() || c == '_' || c == '-';
        if allowed {
            in_run = false;
            // `-+` collapses to one, whether it came from the text or a replaced run.
            if c == '-' && segment.ends_with('-') {
                continue;
            }
            segment.push(c);
        } else if !in_run {
            in_run = true;
            if !segment.ends_with('-') {
                segment.push('-');
            }
        }
    }
    let segment = segment.trim_matches(['-', '_']);
    // Only ASCII is left, so characters are UTF-16 units.
    let segment = &segment[..segment.len().min(THREAD_SEGMENT_MAX_CHARS)];
    let segment = segment.trim_end_matches(['-', '_']);
    if segment.is_empty() {
        return None;
    }
    Some(if segment == PENDING_SEGMENT {
        "_pending".to_owned()
    } else {
        segment.to_owned()
    })
}

/// `attachmentFileExtension`: the name's extension, lowercased, or `.bin`.
pub fn file_extension(name: &str) -> String {
    let extension = node::extname(name).to_lowercase();
    let simple = extension
        .strip_prefix('.')
        .is_some_and(|rest| (1..=10).contains(&rest.len()) && rest.bytes().all(is_lower_alnum));
    // `.part` is reserved for uploads in flight, which the sweep deletes.
    if extension == ".part" || !simple {
        ".bin".to_owned()
    } else {
        extension
    }
}

fn is_lower_alnum(byte: u8) -> bool {
    byte.is_ascii_lowercase() || byte.is_ascii_digit()
}

/// `attachmentIdExtensionSuffix`.
fn id_suffix(extension: Option<&str>) -> String {
    let Some(extension) = extension.filter(|extension| !extension.is_empty()) else {
        return String::new();
    };
    let normalized = extension
        .strip_prefix('.')
        .unwrap_or(extension)
        .to_lowercase();
    if (1..=10).contains(&normalized.len()) && normalized.bytes().all(is_lower_alnum) {
        format!("-{normalized}")
    } else {
        "-bin".to_owned()
    }
}

/// `createPendingAttachmentId`.
pub fn pending_id(extension: Option<&str>) -> String {
    format!(
        "{PENDING_SEGMENT}-{}{}",
        uuid::Uuid::new_v4(),
        id_suffix(extension)
    )
}

/// `createAttachmentId`.
pub fn thread_id_for(thread_id: &str, extension: Option<&str>) -> Option<String> {
    Some(format!(
        "{}-{}{}",
        thread_segment(thread_id)?,
        uuid::Uuid::new_v4(),
        id_suffix(extension)
    ))
}

/// An id's parts: its thread segment, uuid and extension, lowercased.
pub struct Parsed {
    pub segment: String,
    pub uuid: String,
    pub extension: Option<String>,
}

/// `parseThreadSegmentFromAttachmentId`, `parseAttachmentUuid` and `parseAttachmentFileExtension`.
pub fn parse(id: &str) -> Option<Parsed> {
    let normalized = normalize_relative(id)?;
    if normalized.contains('/') || normalized.contains('.') {
        return None;
    }
    let captures = ID.captures(&normalized)?;
    Some(Parsed {
        segment: captures[1].to_lowercase(),
        uuid: captures[2].to_lowercase(),
        extension: captures.get(3).map(|found| found.as_str().to_lowercase()),
    })
}

pub fn is_pending(id: &str) -> bool {
    parse(id).is_some_and(|parsed| parsed.segment == PENDING_SEGMENT)
}

/// `attachmentRelativePath`: the file an image or a file is stored as.
pub fn relative_path(attachment: &Value) -> Option<String> {
    let id = attachment.get("id")?.as_str()?;
    let name = attachment.get("name").and_then(Value::as_str).unwrap_or("");
    match attachment.get("type")?.as_str()? {
        "image" => {
            let mime_type = attachment.get("mimeType")?.as_str()?;
            Some(format!(
                "{id}{}",
                infer_image_extension(mime_type, Some(name))
            ))
        }
        "file" => Some(format!("{id}{}", file_extension(name))),
        _ => None,
    }
}

/// `resolveAttachmentPath`.
pub fn resolve(attachments_dir: &str, attachment: &Value) -> Option<String> {
    resolve_relative(attachments_dir, &relative_path(attachment)?)
}

/// `resolveAttachmentPathById`: the stored file an id names, when it exists.
pub fn resolve_by_id(attachments_dir: &str, id: &str) -> Option<String> {
    let normalized = normalize_relative(id)?;
    if normalized.contains('/') || normalized.contains('.') {
        return None;
    }
    if let Some(extension) = parse(&normalized).and_then(|parsed| parsed.extension) {
        let path = resolve_relative(attachments_dir, &format!("{normalized}.{extension}"))?;
        return Path::new(&path).exists().then_some(path);
    }
    SAFE_IMAGE_EXTENSIONS
        .iter()
        .chain(&[".bin"])
        .filter_map(|extension| {
            resolve_relative(attachments_dir, &format!("{normalized}{extension}"))
        })
        .find(|path| Path::new(path).exists())
}

/// `ResourceCleanupService.cleanupAttachments`: removes each attachment's file and the text
/// extracted beside it. An id that names no file leaves nothing to remove.
pub fn cleanup(attachments_dir: &str, ids: &[String]) -> std::io::Result<()> {
    for id in ids {
        let path = resolve_by_id(attachments_dir, id).or_else(|| {
            let extension = parse(id)?.extension?;
            resolve_relative(attachments_dir, &format!("{id}.{extension}"))
        });
        let Some(path) = path else { continue };
        for file in [path.clone(), format!("{path}.txt")] {
            match std::fs::remove_file(&file) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
        }
    }
    Ok(())
}

/// `planAttachmentClaim`: where a pending upload goes when a message to `thread_id` sends it.
pub struct Claim {
    pub final_id: String,
    pub current_path: String,
    pub final_path: String,
}

pub fn plan_claim(
    attachments_dir: &str,
    thread_id: &str,
    attachment_id: &str,
) -> Result<Claim, &'static str> {
    let Some(parsed) = parse(attachment_id) else {
        return Err("invalid attachment id");
    };
    if thread_segment(thread_id).is_none() {
        return Err("invalid thread id");
    }
    if parsed.segment != PENDING_SEGMENT {
        return Err("attachment must be a pending upload");
    }
    let Some(current_path) = resolve_by_id(attachments_dir, attachment_id) else {
        return Err("attachment not found (removed or expired)");
    };
    let Some(final_id) = thread_id_for(thread_id, parsed.extension.as_deref()) else {
        return Err("failed to create attachment id");
    };
    let Some(final_path) = resolve_relative(
        attachments_dir,
        &format!("{final_id}{}", node::extname(&current_path)),
    ) else {
        return Err("failed to resolve attachment path");
    };
    Ok(Claim {
        final_id,
        current_path,
        final_path,
    })
}

/// `parseAttachmentIdFromRelativePath`.
fn id_from_relative(relative: &str) -> Option<String> {
    let normalized = normalize_relative(relative)?;
    if normalized.contains('/') {
        return None;
    }
    let dot = normalized.rfind('.').filter(|dot| *dot > 0)?;
    let id = &normalized[..dot];
    (!id.contains('.')).then(|| id.to_owned())
}

/// `sweepStalePendingAttachments`: removes uploads no message claimed within a day, and uploads
/// left in flight for an hour. Answers how many it removed.
pub fn sweep(attachments_dir: &str, now_ms: f64) -> usize {
    let Ok(entries) = std::fs::read_dir(attachments_dir) else {
        return 0;
    };
    let mut deleted = 0;
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let partial = name.ends_with(".part");
        if !partial {
            let stem = match name.strip_suffix(".txt") {
                Some(stem) if stem.contains('.') => stem,
                _ => &name,
            };
            if !id_from_relative(stem).is_some_and(|id| is_pending(&id)) {
                continue;
            }
        }
        let Some(path) = resolve_relative(attachments_dir, &name) else {
            continue;
        };
        let max_age = if partial {
            PARTIAL_UPLOAD_MAX_AGE_MS
        } else {
            PENDING_MAX_AGE_MS
        };
        let modified = std::fs::metadata(&path)
            .and_then(|metadata| metadata.modified())
            .ok()
            .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok());
        if let Some(modified) = modified
            && now_ms - modified.as_secs_f64() * 1000.0 > max_age
            && std::fs::remove_file(&path).is_ok()
        {
            deleted += 1;
        }
    }
    deleted
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_server_paths::testing::local;

    #[test]
    fn a_thread_segment_keeps_ids_inside_the_attachments_folder() {
        assert_eq!(
            thread_segment(" T2 Pending! ").as_deref(),
            Some("t2-pending")
        );
        assert_eq!(thread_segment("pending").as_deref(), Some("_pending"));
        assert_eq!(thread_segment("--__ü__--").as_deref(), None);
        assert_eq!(thread_segment("a//b..c").as_deref(), Some("a-b-c"));
        let long = "x".repeat(79) + "-y";
        assert_eq!(thread_segment(&long).as_deref(), Some(&"x".repeat(79)[..]));
    }

    #[test]
    fn a_file_keeps_a_short_lowercase_extension_and_anything_else_is_bin() {
        assert_eq!(file_extension("notes.TXT"), ".txt");
        assert_eq!(file_extension("upload.part"), ".bin");
        assert_eq!(file_extension("archive.tar.gz"), ".gz");
        assert_eq!(file_extension("README"), ".bin");
        assert_eq!(file_extension("x.verylongextension"), ".bin");
        assert_eq!(file_extension(".bashrc"), ".bin");
    }

    #[test]
    fn ids_name_their_thread_and_extension() {
        let parsed = parse("t2-pending-787E4B76-45c0-40d0-9adb-96ac61c4c154-TXT").unwrap();
        assert_eq!(parsed.segment, "t2-pending");
        assert_eq!(parsed.uuid, "787e4b76-45c0-40d0-9adb-96ac61c4c154");
        assert_eq!(parsed.extension.as_deref(), Some("txt"));
        assert!(is_pending("pending-787e4b76-45c0-40d0-9adb-96ac61c4c154"));
        assert!(parse("pending-787e4b76-45c0-40d0-9adb-96ac61c4c154.png").is_none());
        assert!(parse("../pending-787e4b76-45c0-40d0-9adb-96ac61c4c154").is_none());
        assert!(pending_id(Some(".Md")).ends_with("-md"));
        assert!(pending_id(Some(".tar-gz")).ends_with("-bin"));
    }

    #[test]
    fn a_relative_path_never_leaves_the_folder() {
        let attachments = local("/a/attachments");
        assert_eq!(
            resolve_relative(&attachments, "x.png"),
            Some(local("/a/attachments/x.png"))
        );
        assert_eq!(resolve_relative(&attachments, "../x.png"), None);
        assert_eq!(
            resolve_relative(&attachments, "/x.png"),
            Some(local("/a/attachments/x.png"))
        );
        assert_eq!(resolve_relative(&attachments, "."), None);
        // Nor where the folder is a whole drive, whose root ends with a separator.
        assert_eq!(
            resolve_relative(&local("/"), "x.png"),
            Some(local("/x.png"))
        );
        assert_eq!(resolve_relative(&local("/"), "."), None);
    }
}
