//! Claiming a message's uploads for its thread, as `ThreadMessageIntake.ts` does before it
//! dispatches the message (`claimPendingAttachments`, `releaseUnusedClaims`): each pending upload
//! is copied under an id that names the thread, with the text extracted beside it, and the
//! message carries the new ids. The pending upload stays, so a retry can claim it again, until
//! the sweep removes it.

use serde_json::{Value, json};

use super::{Assets, media, names};

/// `PROVIDER_SEND_TURN_MAX_ATTACHMENTS`.
const MAX_ATTACHMENTS: usize = 100;
/// `PROVIDER_SEND_TURN_MAX_TOTAL_IMAGE_BYTES`.
const MAX_TOTAL_IMAGE_BYTES: i64 = 80 * 1024 * 1024;

/// The attachments the message carries, and the files claiming made.
#[derive(Debug, Default)]
pub struct Claimed {
    pub attachments: Vec<Value>,
    pub paths: Vec<String>,
}

/// `AttachmentClaimError`.
#[derive(Debug, Clone, PartialEq)]
pub struct ClaimError {
    pub message: String,
    pub cause: Option<String>,
}

impl ClaimError {
    fn new(message: String) -> Self {
        Self {
            message,
            cause: None,
        }
    }

    /// As upstream's RPC encodes the error as a dispatch error's cause.
    pub fn to_json(&self) -> Value {
        let mut value = json!({ "name": "AttachmentClaimError", "message": self.message });
        if let Some(cause) = &self.cause {
            value["cause"] = json!({ "name": "SystemError", "message": cause });
        }
        value
    }
}

fn text<'a>(attachment: &'a Value, key: &str) -> &'a str {
    attachment.get(key).and_then(Value::as_str).unwrap_or("")
}

/// `getProviderAttachmentLimitError`.
fn limit_error(attachments: &[Value]) -> Option<String> {
    if attachments.len() > MAX_ATTACHMENTS {
        return Some(format!(
            "You can attach up to {MAX_ATTACHMENTS} files per message or question response."
        ));
    }
    let image_bytes: i64 = attachments
        .iter()
        .filter(|attachment| {
            text(attachment, "type") == "image"
                || ["image/gif", "image/jpeg", "image/png", "image/webp"]
                    .contains(&text(attachment, "mimeType").to_lowercase().as_str())
        })
        .filter_map(|attachment| attachment.get("sizeBytes").and_then(Value::as_i64))
        .sum();
    (image_bytes > MAX_TOTAL_IMAGE_BYTES).then(|| {
        "Images can total up to 80 MiB per message or question response. Use smaller images or send fewer at once."
            .to_owned()
    })
}

/// `releaseClaimedAttachments`: removes claimed files and the text beside them.
pub fn release(paths: &[String]) {
    for path in paths {
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(format!("{path}.txt"));
    }
}

/// `releaseUnusedClaims`: after a dispatch, removes what claiming made that the stored message
/// does not carry, as when a retry replays the first answer.
pub fn release_unused(assets: &Assets, paths: &[String], accepted: &[Value]) {
    let retained: Vec<String> = accepted
        .iter()
        .filter_map(|attachment| names::resolve(assets.attachments_dir(), attachment))
        .flat_map(|path| [format!("{path}.txt"), path])
        .collect();
    let unused: Vec<String> = paths
        .iter()
        .filter(|path| !retained.contains(path))
        .cloned()
        .collect();
    release(&unused);
}

/// `claimPendingAttachments`.
pub async fn claim(
    assets: &Assets,
    thread_id: &str,
    attachments: &[Value],
) -> Result<Claimed, ClaimError> {
    if let Some(error) = limit_error(attachments) {
        return Err(ClaimError::new(error));
    }
    let ids: std::collections::HashSet<&str> = attachments
        .iter()
        .map(|attachment| text(attachment, "id"))
        .collect();
    if ids.len() != attachments.len() {
        return Err(ClaimError::new(
            "Duplicate attachment ids are not allowed.".to_owned(),
        ));
    }
    if !attachments
        .iter()
        .any(|attachment| names::is_pending(text(attachment, "id")))
    {
        return Ok(Claimed {
            attachments: attachments.to_vec(),
            paths: Vec::new(),
        });
    }
    let mut claimed = Claimed::default();
    for attachment in attachments {
        match claim_one(assets, thread_id, attachment, &mut claimed.paths).await {
            Ok(attachment) => claimed.attachments.push(attachment),
            Err(error) => {
                release(&claimed.paths);
                return Err(error);
            }
        }
    }
    Ok(claimed)
}

async fn claim_one(
    assets: &Assets,
    thread_id: &str,
    attachment: &Value,
    paths: &mut Vec<String>,
) -> Result<Value, ClaimError> {
    let id = text(attachment, "id");
    if !names::is_pending(id) {
        return Ok(attachment.clone());
    }
    let name = text(attachment, "name");
    let refused =
        |reason: &str| ClaimError::new(format!("Attachment '{name}' cannot be sent: {reason}."));
    let plan = names::plan_claim(assets.attachments_dir(), thread_id, id).map_err(refused)?;
    let size = std::fs::metadata(&plan.current_path).map_err(|error| ClaimError {
        message: format!("Attachment '{name}' cannot be sent: attachment not found."),
        cause: Some(error.to_string()),
    })?;
    if attachment.get("sizeBytes").and_then(Value::as_u64) != Some(size.len()) {
        return Err(refused("stored size does not match"));
    }
    let mut normalized = attachment.clone();
    let mime_type = text(attachment, "mimeType");
    let kind = text(attachment, "type");
    normalized["id"] = json!(plan.final_id);
    if kind == "file"
        && media::is_svg_attachment(name, mime_type)
        && !name.to_ascii_lowercase().ends_with(".svg")
    {
        normalized["name"] = json!(format!("{name}.svg"));
    }
    normalized["mimeType"] = json!(mime_type.to_lowercase());
    if names::resolve(assets.attachments_dir(), &normalized).as_deref() != Some(&plan.final_path) {
        return Err(refused("attachment type does not match the upload"));
    }
    std::fs::copy(&plan.current_path, &plan.final_path).map_err(|error| ClaimError {
        message: format!("Failed to claim attachment '{name}' for this thread."),
        cause: Some(error.to_string()),
    })?;
    paths.push(plan.final_path.clone());
    let sidecar = format!("{}.txt", plan.current_path);
    if std::path::Path::new(&sidecar).exists() {
        let target = format!("{}.txt", plan.final_path);
        match std::fs::copy(&sidecar, &target) {
            Ok(_) => paths.push(target),
            Err(_) => {
                let _ = std::fs::remove_file(&target);
            }
        }
    } else if let Some(extracted) = assets.ensure_text(&plan.final_path).await {
        paths.push(extracted);
    }
    Ok(normalized)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_server_files::node;

    fn assets() -> (tempfile::TempDir, std::sync::Arc<Assets>) {
        let base = tempfile::tempdir().unwrap();
        let state = base.path().join("userdata");
        std::fs::create_dir_all(&state).unwrap();
        let assets = Assets::new(base.path(), &state);
        (base, assets)
    }

    const PENDING: &str = "pending-11111111-1111-4111-8111-111111111111";

    fn image(id: &str, size: u64) -> Value {
        json!({ "type": "image", "id": id, "name": "a.png", "mimeType": "IMAGE/PNG", "sizeBytes": size })
    }

    #[tokio::test]
    async fn a_pending_upload_is_copied_under_the_threads_name() {
        let (_base, assets) = assets();
        let dir = assets.attachments_dir().to_owned();
        std::fs::write(format!("{dir}/{PENDING}.png"), b"12345").unwrap();
        let claimed = claim(&assets, "Thread 1", &[image(PENDING, 5)])
            .await
            .unwrap();
        let id = claimed.attachments[0]["id"].as_str().unwrap();
        assert!(id.starts_with("thread-1-"));
        assert_eq!(claimed.attachments[0]["mimeType"], "image/png");
        assert_eq!(
            claimed.paths,
            vec![node::join(&[&dir, &format!("{id}.png")])]
        );
        assert!(std::path::Path::new(&format!("{dir}/{PENDING}.png")).exists());
        // A retry that replays the first answer leaves no second copy.
        let again = claim(&assets, "Thread 1", &[image(PENDING, 5)])
            .await
            .unwrap();
        release_unused(&assets, &again.paths, &claimed.attachments);
        assert!(!std::path::Path::new(&again.paths[0]).exists());
        assert!(std::path::Path::new(&claimed.paths[0]).exists());
    }

    #[tokio::test]
    async fn a_claim_that_fails_leaves_nothing_behind() {
        let (_base, assets) = assets();
        let dir = assets.attachments_dir().to_owned();
        std::fs::write(format!("{dir}/{PENDING}.png"), b"12345").unwrap();
        let other = "pending-22222222-2222-4222-8222-222222222222";
        let refused = claim(&assets, "t", &[image(PENDING, 5), image(other, 5)]).await;
        assert_eq!(
            refused.unwrap_err().message,
            "Attachment 'a.png' cannot be sent: attachment not found (removed or expired)."
        );
        let left: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
        assert_eq!(left.len(), 1);
        assert_eq!(
            claim(&assets, "t", &[image(PENDING, 6)])
                .await
                .unwrap_err()
                .message,
            "Attachment 'a.png' cannot be sent: stored size does not match."
        );
        let mut jpeg = image(PENDING, 5);
        jpeg["mimeType"] = json!("image/jpeg");
        assert_eq!(
            claim(&assets, "t", &[jpeg]).await.unwrap_err().message,
            "Attachment 'a.png' cannot be sent: attachment type does not match the upload."
        );
        assert_eq!(
            claim(&assets, "t", &[image(PENDING, 5), image(PENDING, 5)])
                .await
                .unwrap_err()
                .message,
            "Duplicate attachment ids are not allowed."
        );
    }

    #[tokio::test]
    async fn attachments_already_claimed_pass_as_they_are() {
        let (_base, assets) = assets();
        let sent = [image("t-11111111-1111-4111-8111-111111111111", 5)];
        let claimed = claim(&assets, "t", &sent).await.unwrap();
        assert_eq!(claimed.attachments, sent);
        assert!(claimed.paths.is_empty());
    }
}
