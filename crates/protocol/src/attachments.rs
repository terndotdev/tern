//! Images and files sent with a message.
//!
//! Ported from `UploadChatImageAttachment` and `ChatFileAttachment` in
//! `upstream/packages/contracts/src/chatAttachment.ts`, and
//! `AttachmentCreateUploadUrl*`, `AssetCreateUrl*` and `AssetResource` in
//! `assets.ts`. Images and files alike are uploaded to a URL the server
//! hands out, as upstream does when the server takes uploads, so a large one
//! never rides the connection in one frame.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// An image to upload, as a data URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageUpload {
    pub name: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub data_url: String,
}

/// Something to send with a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attachment {
    Image(ImageUpload),
    File(FileUpload),
}

impl Attachment {
    pub fn name(&self) -> &str {
        match self {
            Attachment::Image(image) => &image.name,
            Attachment::File(file) => &file.name,
        }
    }

    pub fn size_bytes(&self) -> u64 {
        match self {
            Attachment::Image(image) => image.size_bytes,
            Attachment::File(file) => file.bytes.len() as u64,
        }
    }
}

/// A file other than an image, with its contents, to upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileUpload {
    pub name: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

/// Takes a [`CreateUploadUrlInput`] and returns an [`UploadUrl`]: where to
/// POST the file's bytes.
pub const CREATE_UPLOAD_URL: &str = "attachments.createUploadUrl";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateUploadUrlInput {
    /// `image` or `file`.
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub name: String,
    pub mime_type: String,
    pub size_bytes: u64,
}

impl CreateUploadUrlInput {
    pub fn image(image: &ImageUpload) -> Self {
        Self {
            kind: "image",
            name: image.name.clone(),
            mime_type: image.mime_type.clone(),
            size_bytes: image.size_bytes,
        }
    }

    pub fn file(file: &FileUpload) -> Self {
        Self {
            kind: "file",
            name: file.name.clone(),
            mime_type: file.mime_type.clone(),
            size_bytes: file.bytes.len() as u64,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadUrl {
    pub attachment_id: String,
    /// Such as `/api/attachments/upload/…`, on the server's HTTP origin.
    pub relative_url: String,
}

/// The attachment a message carries for an uploaded image.
pub fn image_attachment(id: &str, image: &ImageUpload) -> Value {
    json!({
        "type": "image",
        "id": id,
        "name": image.name,
        "mimeType": image.mime_type,
        "sizeBytes": image.size_bytes,
    })
}

/// The attachment a message carries for an uploaded file.
pub fn file_attachment(id: &str, file: &FileUpload) -> Value {
    json!({
        "type": "file",
        "id": id,
        "name": file.name,
        "mimeType": file.mime_type,
        "sizeBytes": file.bytes.len(),
    })
}

/// Takes a [`CreateAssetUrlInput`] and returns an [`AssetUrl`]: where to GET
/// a stored attachment, such as an image a message carries, or a file.
pub const CREATE_ASSET_URL: &str = "assets.createUrl";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CreateAssetUrlInput {
    pub resource: AssetResource,
}

impl CreateAssetUrlInput {
    /// A stored attachment, to show inline.
    pub fn attachment(id: &str) -> Self {
        Self {
            resource: AssetResource::Attachment {
                attachment_id: id.to_owned(),
                disposition: "inline",
            },
        }
    }

    /// A media file anywhere on the server's machine, such as an image or a
    /// video, by its absolute path, as the thread `thread_id` names it. The
    /// server serves only media this way, not text.
    pub fn media_file(thread_id: &str, path: &str) -> Self {
        Self {
            resource: AssetResource::MediaFile {
                thread_id: thread_id.to_owned(),
                path: path.to_owned(),
            },
        }
    }

    /// A page inside the folder of the thread `thread_id`, by its path on the
    /// server's machine: an HTML file, a PDF or an image. The URL also serves
    /// what the page loads by relative URL. A server without the kind refuses
    /// it.
    pub fn workspace_file(thread_id: &str, path: &str) -> Self {
        Self {
            resource: AssetResource::WorkspaceFile {
                thread_id: thread_id.to_owned(),
                path: path.to_owned(),
            },
        }
    }
}

/// What an asset URL is for. Only the kinds tern asks for are here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "_tag")]
pub enum AssetResource {
    #[serde(rename = "attachment", rename_all = "camelCase")]
    Attachment {
        attachment_id: String,
        /// `inline` or `attachment`, a download.
        disposition: &'static str,
    },
    #[serde(rename = "media-file", rename_all = "camelCase")]
    MediaFile { thread_id: String, path: String },
    #[serde(rename = "workspace-file", rename_all = "camelCase")]
    WorkspaceFile { thread_id: String, path: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetUrl {
    /// Such as `/api/assets/…`, on the server's HTTP origin.
    pub relative_url: String,
}
