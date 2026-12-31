//! Attachments and asset URLs in own mode: `attachments.createUploadUrl` with its upload route
//! (`assets/AttachmentUpload.ts`), `assets.createUrl` with the asset route
//! (`assets/AssetAccess.ts`, `http.ts`), and claiming a message's uploads for its thread
//! (`orchestration-v2/AttachmentClaims.ts`).
//!
//! Own mode serves the asset kinds tern asks for: a stored attachment, a media file by its
//! absolute path, and a page in a thread's folder with what it loads ([`workspace`]). The other
//! kinds (drafts, tool output images, project icons, app icons, theme backgrounds, source control
//! media), a media file named relative to its thread's folder or on a network share, and an
//! attachment shown as an MCP app are refused with an answer that names them, until a client of
//! own mode sends them.

pub mod claims;
pub mod document;
mod files;
pub mod http;
pub mod media;
pub mod names;
mod platform;
mod signer;
mod workspace;

use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::{Map, Value, json};

use document::DocumentText;
use signer::Signer;
use tern_server_files::{ServerPaths, node};
use tern_server_wire::schema::{js_trim, utf16_len};
use workspace::{Page, Refused};

/// `ATTACHMENT_UPLOAD_ROUTE_PREFIX` and `ASSET_ROUTE_PREFIX`.
pub const UPLOAD_ROUTE: &str = "/api/attachments/upload/";
pub const ASSET_ROUTE: &str = "/api/assets/";
/// `ATTACHMENT_UPLOAD_URL_TTL_MS`.
const UPLOAD_URL_TTL_MS: i64 = 10 * 60_000;
/// `ASSET_TOKEN_TTL_MS`.
const ASSET_URL_TTL_MS: i64 = 60 * 60 * 1000;
/// `HTML_ATTACHMENT_TOKEN_BUCKET_MS`.
const HTML_BUCKET_MS: i64 = 30 * 60 * 1000;
/// tern's own claim: the session a URL was made for, as session tokens name theirs.
const SESSION_CLAIM: &str = "sid";
/// `PENDING_ATTACHMENT_SWEEP_INTERVAL_MS`.
const SWEEP_INTERVAL_MS: f64 = 15.0 * 60_000.0;
/// `PROVIDER_SEND_TURN_SUPPORTED_IMAGE_MIME_TYPES`.
const SUPPORTED_IMAGE_TYPES: &[&str] = &["image/gif", "image/jpeg", "image/png", "image/webp"];
const MAX_IMAGE_BYTES: i64 = 10 * 1024 * 1024;
pub const MAX_FILE_BYTES: i64 = 50 * 1024 * 1024;

pub struct Assets {
    /// `userdata/attachments`.
    attachments_dir: String,
    signer: Signer,
    /// For `isServerInternalPath`: the databases and secrets no asset serves.
    paths: ServerPaths,
    home: String,
    last_sweep: Mutex<Option<f64>>,
    /// Extracts office documents' text (`DocumentText`) directly in Rust.
    documents: DocumentText,
}

/// A failure the RPC answers, or an input its schema refuses.
pub enum Failure {
    Error(Value),
    Defect(String),
}

/// `Schema.Int` within bounds, as JavaScript reads a JSON number.
fn int(value: Option<&Value>, min: i64, max: i64) -> Option<i64> {
    let number = value?.as_number()?;
    let n = match number.as_i64() {
        Some(n) => n,
        None => {
            let float = number.as_f64()?;
            if float.fract() != 0.0 || float.abs() >= 9_007_199_254_740_992.0 {
                return None;
            }
            float as i64
        }
    };
    (n.unsigned_abs() < 1 << 53 && (min..=max).contains(&n)).then_some(n)
}

/// `TrimmedNonEmptyString` with `isMaxLength`.
fn trimmed(value: Option<&Value>, max: usize) -> Option<String> {
    let text = js_trim(value?.as_str()?);
    (!text.is_empty() && utf16_len(text) <= max).then(|| text.to_owned())
}

/// An optional key: absent, or present and valid.
fn optional<T>(
    object: &Map<String, Value>,
    key: &str,
    read: impl FnOnce(Option<&Value>) -> Option<T>,
) -> Result<Option<T>, ()> {
    match object.get(key) {
        None => Ok(None),
        value => read(value).map(Some).ok_or(()),
    }
}

fn literal(value: Option<&Value>, allowed: &[&str]) -> Option<String> {
    let text = value?.as_str()?;
    allowed.contains(&text).then(|| text.to_owned())
}

/// `encodeURIComponent`.
fn encode_uri_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `decodeURIComponent`, or `None` for an escape that is not UTF-8.
fn decode_uri_component(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = std::str::from_utf8(bytes.get(index + 1..index + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// A signed token's payload: JSON as unpadded base64url. It names the `session` the URL is for,
/// if the URL ends with one ([`Assets::create_url`]).
fn encode_claims(claims: &Map<String, Value>, session: Option<&str>) -> String {
    let mut claims = claims.clone();
    if let Some(session) = session {
        claims.insert(SESSION_CLAIM.into(), json!(session));
    }
    tern_server_wire::encoding::base64url_encode(Value::Object(claims).to_string().as_bytes())
}

/// Whether the session a URL was made for has ended, as `live` tells. A URL that names none
/// lasts until it expires.
fn session_ended(claims: &Map<String, Value>, live: impl FnOnce(&str) -> bool) -> bool {
    claims
        .get(SESSION_CLAIM)
        .is_some_and(|session| !session.as_str().is_some_and(live))
}

fn decode_claims(payload: &str) -> Option<Map<String, Value>> {
    let bytes = tern_server_wire::encoding::base64url(payload)?;
    match serde_json::from_slice(&bytes).ok()? {
        Value::Object(claims) => Some(claims),
        _ => None,
    }
}

fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// An attachment upload's claims (`AttachmentUploadClaims`).
#[derive(Debug, Clone, PartialEq)]
pub struct UploadClaims {
    pub kind: String,
    pub attachment_id: String,
    pub name: String,
    pub mime_type: String,
    pub size_bytes: u64,
}

/// How an upload ended (`StoreAttachmentUploadResult`).
pub enum Stored {
    Ok,
    Refused(u16, String),
}

/// What an asset URL serves (`ResolvedAsset`, the kinds own mode issues).
pub enum Resolved {
    /// A stored attachment, served as a file.
    Attachment {
        path: String,
        download: bool,
        file_name: Option<String>,
        mime_type: Option<String>,
    },
    /// A media file opened and checked against the file the URL was made for, or a file of a
    /// thread's page.
    Media {
        path: String,
        mime_type: String,
        download: bool,
        /// The URL stays the same while the file changes, so a reload asks for it again.
        changes: bool,
        file: Box<files::Opened>,
    },
    /// A thread's page whose URL no longer works. Its tab stays open, so a reload says so.
    ExpiredPage,
}

impl Assets {
    pub fn new(base_dir: &Path, state_dir: &Path) -> Arc<Self> {
        let attachments_dir = state_dir.join("attachments");
        // Upstream makes the folder when it starts.
        let _ = std::fs::create_dir_all(&attachments_dir);
        let home = std::env::home_dir()
            .and_then(|home| home.into_os_string().into_string().ok())
            .unwrap_or_default();
        Arc::new(Self {
            attachments_dir: attachments_dir.to_string_lossy().into_owned(),
            signer: Signer::new(state_dir),
            paths: ServerPaths::own(base_dir, state_dir, Some(Path::new(&home))),
            home,
            last_sweep: Mutex::new(None),
            documents: DocumentText::new(),
        })
    }

    pub fn attachments_dir(&self) -> &str {
        &self.attachments_dir
    }

    /// `DocumentText.ensure`: the text extracted beside an office document into its `.txt`
    /// sidecar. Nothing for other files or documents that fail extraction.
    pub async fn ensure_text(&self, path: &str) -> Option<String> {
        self.documents.ensure(path).await
    }

    /// Sweeps stale uploads at most every 15 minutes, as `issueAttachmentUploadUrl` does.
    fn sweep_now_and_then(&self, now: f64) {
        let mut last = self
            .last_sweep
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if last.is_some_and(|last| now - last < SWEEP_INTERVAL_MS) {
            return;
        }
        *last = Some(now);
        let deleted = names::sweep(&self.attachments_dir, now);
        if deleted > 0 {
            tracing::info!(deleted, "removed expired attachment uploads");
        }
    }

    /// `attachments.createUploadUrl`: `{ attachmentId, relativeUrl, expiresAt }`.
    pub fn create_upload_url(
        &self,
        input: Option<&Value>,
        session: Option<&str>,
    ) -> Result<Value, Failure> {
        let refused = || {
            Failure::Defect("attachments.createUploadUrl payload does not match its schema".into())
        };
        let object = input.and_then(Value::as_object).ok_or_else(refused)?;
        let name = trimmed(object.get("name"), 255).ok_or_else(refused)?;
        // `AttachmentCreateUploadUrlInput`: an image, else a file.
        let image = matches!(object.get("type"), None | Some(Value::String(_)))
            && object.get("type").is_none_or(|kind| kind == "image");
        let (kind, mime_type, size_bytes) = if image
            && let Some(mime_type) = literal(object.get("mimeType"), SUPPORTED_IMAGE_TYPES)
            && let Some(size) = int(object.get("sizeBytes"), 1, MAX_IMAGE_BYTES)
        {
            ("image", mime_type, size)
        } else if object.get("type").is_some_and(|kind| kind == "file")
            && let Some(mime_type) = trimmed(object.get("mimeType"), 100)
            && let Some(size) = int(object.get("sizeBytes"), 1, MAX_FILE_BYTES)
        {
            ("file", mime_type, size)
        } else {
            return Err(refused());
        };
        let now = now_ms();
        self.sweep_now_and_then(now as f64);
        let name = if kind == "file"
            && media::is_svg_attachment(&name, &mime_type)
            && !name.to_ascii_lowercase().ends_with(".svg")
        {
            format!("{name}.svg")
        } else {
            name
        };
        let attachment_id = names::pending_id(
            (kind == "file")
                .then(|| names::file_extension(&name))
                .as_deref(),
        );
        let expires_at = now + UPLOAD_URL_TTL_MS;
        let mut claims = Map::new();
        claims.insert("version".into(), json!(1));
        claims.insert("kind".into(), json!("attachment-upload"));
        claims.insert("type".into(), json!(kind));
        claims.insert("attachmentId".into(), json!(attachment_id));
        claims.insert("name".into(), json!(name));
        claims.insert("mimeType".into(), json!(mime_type));
        claims.insert("sizeBytes".into(), json!(size_bytes));
        claims.insert("expiresAt".into(), json!(expires_at));
        let payload = encode_claims(&claims, session);
        let signature = self.signer.sign(&payload).map_err(|error| {
            Failure::Error(json!({
                "_tag": "AttachmentUploadSigningKeyError",
                "cause": { "name": "SecretStorePersistError", "message": error.to_string() },
            }))
        })?;
        Ok(json!({
            "attachmentId": attachment_id,
            "relativeUrl": format!("{UPLOAD_ROUTE}{payload}.{signature}"),
            "expiresAt": expires_at,
        }))
    }

    /// `validateAttachmentUploadToken`: the claims of a token this server signed that has not
    /// expired, for a session that is still `live`.
    pub fn upload_claims(
        &self,
        token: &str,
        live: impl FnOnce(&str) -> bool,
    ) -> Option<UploadClaims> {
        let mut parts = token.split('.');
        let (Some(payload), Some(signature), None) = (parts.next(), parts.next(), parts.next())
        else {
            return None;
        };
        if payload.is_empty() || signature.is_empty() {
            return None;
        }
        match self.signer.verify(payload, signature) {
            Ok(true) => {}
            Ok(false) => return None,
            Err(error) => {
                tracing::error!(%error, "failed to load the attachment upload signing key");
                return None;
            }
        }
        let claims = decode_claims(payload)?;
        let kind = match claims.get("type") {
            None => "image".to_owned(),
            value => literal(value, &["image", "file"])?,
        };
        let number = |key: &str| claims.get(key).and_then(Value::as_f64);
        let text = |key: &str| claims.get(key).and_then(Value::as_str).map(str::to_owned);
        if claims.get("version") != Some(&json!(1))
            || claims.get("kind") != Some(&json!("attachment-upload"))
            || number("expiresAt")? <= now_ms() as f64
            || session_ended(&claims, live)
        {
            return None;
        }
        let size = number("sizeBytes")?;
        Some(UploadClaims {
            kind,
            attachment_id: text("attachmentId")?,
            name: text("name")?,
            mime_type: text("mimeType")?,
            size_bytes: (size >= 0.0 && size.fract() == 0.0).then_some(size as u64)?,
        })
    }

    /// Where an upload's bytes go: the final file and the file they are written to first.
    fn upload_paths(&self, claims: &UploadClaims) -> Option<(String, String)> {
        let extension = if claims.kind == "file" {
            names::file_extension(&claims.name)
        } else {
            media::infer_image_extension(&claims.mime_type, Some(&claims.name))
        };
        let relative = format!("{}{extension}", claims.attachment_id);
        let final_path = names::resolve_relative(&self.attachments_dir, &relative)?;
        let part_path = names::resolve_relative(
            &self.attachments_dir,
            &format!("{relative}.{}.part", uuid::Uuid::new_v4()),
        )?;
        Some((final_path, part_path))
    }

    /// `storeAttachmentUpload`: writes the body to a part file, publishes it under the final name
    /// without replacing a file already there, and extracts a document's text.
    pub async fn store_upload<B>(&self, claims: &UploadClaims, body: B) -> Stored
    where
        B: hyper::body::Body<Data = bytes::Bytes> + Unpin,
    {
        let Some((final_path, part_path)) = self.upload_paths(claims) else {
            return Stored::Refused(500, "Failed to resolve attachment path.".into());
        };
        let stored = files::receive(claims.size_bytes, &final_path, &part_path, body).await;
        let _ = std::fs::remove_file(&part_path);
        match stored {
            Ok(files::Received::Published) => {
                self.ensure_text(&final_path).await;
                Stored::Ok
            }
            Ok(files::Received::WrongSize(received)) => Stored::Refused(
                400,
                format!("Body was {received} bytes, expected {}.", claims.size_bytes),
            ),
            Ok(files::Received::AlreadyUploaded) => {
                Stored::Refused(409, "Attachment already uploaded.".into())
            }
            Err(error) => {
                tracing::error!(%error, attachment = claims.attachment_id, "failed to persist attachment upload");
                Stored::Refused(500, "Failed to persist upload.".into())
            }
        }
    }

    /// `assets.createUrl` for the resources own mode serves. `workspace` answers the folder a
    /// thread works in.
    ///
    /// The URL is all a client shows to open the file, so one made for a `session` ends with it:
    /// [`Self::resolve`] refuses it once the session is revoked or expired.
    pub fn create_url(
        &self,
        input: Option<&Value>,
        session: Option<&str>,
        workspace: impl FnOnce(&str) -> Option<String>,
    ) -> Result<Value, Failure> {
        let refused =
            || Failure::Defect("assets.createUrl payload does not match its schema".into());
        let resource = input
            .and_then(Value::as_object)
            .and_then(|input| input.get("resource"))
            .and_then(Value::as_object)
            .ok_or_else(refused)?;
        match resource.get("_tag").and_then(Value::as_str) {
            Some("attachment") => {
                let attachment = Attachment::decode(resource).ok_or_else(refused)?;
                self.attachment_url(&attachment, session)
            }
            Some("media-file") => {
                let media = MediaFile::decode(resource).ok_or_else(refused)?;
                self.media_url(&media, session)
            }
            Some("workspace-file") => {
                let file = WorkspaceFile::decode(resource).ok_or_else(refused)?;
                self.workspace_url(&file, workspace(&file.thread_id), session)
            }
            Some(
                tag @ ("draft-workspace-file"
                | "tool-output-image"
                | "project-favicon"
                | "native-app-icon"
                | "environment-theme-background"
                | "github-media"),
            ) => Err(not_served(
                &Value::Object(resource.clone()),
                &format!("{tag} assets"),
            )),
            _ => Err(refused()),
        }
    }

    /// The URL that carries `claims`, signed, for the file at `path` below it, whose names are
    /// encoded already.
    fn sign_url(
        &self,
        claims: &Map<String, Value>,
        session: Option<&str>,
        path: &str,
        resource: &Value,
    ) -> Result<String, Failure> {
        let payload = encode_claims(claims, session);
        let signature = self.signer.sign(&payload).map_err(|error| {
            Failure::Error(json!({
                "_tag": "AssetSigningKeyLoadError",
                "resource": resource,
                "cause": { "name": "SecretStorePersistError", "message": error.to_string() },
            }))
        })?;
        Ok(format!("{ASSET_ROUTE}{payload}.{signature}/{path}"))
    }

    fn attachment_url(
        &self,
        attachment: &Attachment,
        session: Option<&str>,
    ) -> Result<Value, Failure> {
        let resource = attachment.encode();
        if attachment.render_intent.is_some() {
            return Err(not_served(
                &resource,
                "attachments shown as MCP apps (PR 13)",
            ));
        }
        let Some(path) = names::resolve_by_id(&self.attachments_dir, &attachment.attachment_id)
        else {
            return Err(Failure::Error(json!({
                "_tag": "AssetAttachmentNotFoundError",
                "resource": resource,
            })));
        };
        let extension = names::parse(&attachment.attachment_id).and_then(|parsed| parsed.extension);
        let generic_file = extension.is_some();
        let video_type = attachment
            .mime_type
            .as_deref()
            .map(|mime_type| js_trim(mime_type.split(';').next().unwrap_or("")).to_owned())
            .unwrap_or_default();
        let video = is_inline_video_type(&video_type);
        let inline_preview = match (&attachment.disposition, &extension) {
            (Some(disposition), Some(extension)) if disposition == "inline" => {
                inline_preview_type(extension)
            }
            _ => None,
        };
        let dimensions = if generic_file {
            None
        } else {
            files::js_real_path(&path)
                .ok()
                .and_then(|real| files::header_dimensions(&real))
        };
        let download = generic_file && !video && inline_preview.is_none();
        let mime_type = inline_preview.map(str::to_owned).or_else(|| {
            if video {
                Some(video_type)
            } else if download {
                attachment.mime_type.clone()
            } else {
                None
            }
        });
        let mut expires_at = now_ms() + ASSET_URL_TTL_MS;
        if mime_type.as_deref() == Some("text/html") {
            // Stable URLs let reloads of unchanged HTML hit the cache.
            expires_at = (expires_at + HTML_BUCKET_MS - 1) / HTML_BUCKET_MS * HTML_BUCKET_MS;
        }
        let mut claims = Map::new();
        claims.insert("version".into(), json!(1));
        claims.insert("kind".into(), json!("attachment"));
        claims.insert("attachmentId".into(), json!(attachment.attachment_id));
        if download {
            claims.insert("download".into(), json!(true));
        }
        if let Some(file_name) = &attachment.file_name {
            claims.insert("fileName".into(), json!(file_name));
        }
        if let Some(mime_type) = &mime_type {
            claims.insert("mimeType".into(), json!(mime_type));
        }
        claims.insert("expiresAt".into(), json!(expires_at));
        let file_name = attachment
            .file_name
            .clone()
            .unwrap_or_else(|| node::basename(&path));
        let url = self.sign_url(
            &claims,
            session,
            &encode_uri_component(&file_name),
            &resource,
        )?;
        let mut answer = Map::new();
        answer.insert("relativeUrl".into(), json!(url));
        answer.insert("expiresAt".into(), json!(expires_at));
        if let Some((width, height)) = dimensions {
            answer.insert(
                "imageDimensions".into(),
                json!({ "width": width, "height": height }),
            );
        }
        Ok(Value::Object(answer))
    }

    fn media_url(&self, media: &MediaFile, session: Option<&str>) -> Result<Value, Failure> {
        let resource = media.encode();
        // `toHostDrivePath` changes nothing on macOS.
        let requested = node::expand_home(&media.path, &self.home);
        if node::is_network_path(&media.path) || !node::is_absolute(&requested) {
            return Err(not_served(
                &resource,
                "media files named relative to a thread's folder or on a network share",
            ));
        }
        let not_found = || {
            Failure::Error(json!({
                "_tag": "AssetWorkspaceAssetNotFoundError",
                "resource": resource,
                "checkedPath": requested,
            }))
        };
        let inspection = |error: std::io::Error| {
            Failure::Error(json!({
                "_tag": "AssetWorkspaceAssetInspectionError",
                "resource": resource,
                "cause": { "name": "PlatformError", "message": error.to_string() },
            }))
        };
        let resolved = node::resolve(&[&requested]).unwrap_or_else(|| requested.clone());
        let canonical = files::canonical_file(&resolved, &self.paths)
            .map_err(inspection)?
            .ok_or_else(not_found)?;
        let download = media.disposition.is_some();
        if !download && media::host_preview_type(&node::extname(&canonical)).is_none() {
            return Err(Failure::Error(json!({
                "_tag": "AssetPreviewTypeValidationError",
                "resource": resource,
            })));
        }
        let extension = node::extname(&canonical).to_ascii_lowercase();
        let wants_dimensions =
            [".png", ".jpg", ".jpeg", ".gif", ".webp"].contains(&extension.as_str());
        let opened = files::open_media(&canonical, None)
            .map_err(inspection)?
            .ok_or_else(not_found)?;
        let dimensions = if wants_dimensions {
            opened.header_dimensions()
        } else {
            None
        };
        let expires_at = now_ms() + ASSET_URL_TTL_MS;
        let mut claims = Map::new();
        claims.insert("version".into(), json!(1));
        claims.insert("kind".into(), json!("media-file-exact"));
        claims.insert("filePath".into(), json!(canonical));
        if download {
            claims.insert("download".into(), json!(true));
        }
        claims.insert("device".into(), json!(opened.device()));
        claims.insert("inode".into(), json!(opened.inode()));
        claims.insert("expiresAt".into(), json!(expires_at));
        let url = self.sign_url(
            &claims,
            session,
            &encode_uri_component(&node::basename(&canonical)),
            &resource,
        )?;
        let mut answer = Map::new();
        answer.insert("relativeUrl".into(), json!(url));
        answer.insert("expiresAt".into(), json!(expires_at));
        if let Some((width, height)) = dimensions {
            answer.insert(
                "imageDimensions".into(),
                json!({ "width": width, "height": height }),
            );
        }
        answer.insert("fileRevision".into(), json!(opened.revision()));
        Ok(Value::Object(answer))
    }

    /// The URL of a page in the folder the thread works in. The page's path in that folder is the
    /// URL's, so what the page loads by relative URL comes to the same signature.
    fn workspace_url(
        &self,
        file: &WorkspaceFile,
        folder: Option<String>,
        session: Option<&str>,
    ) -> Result<Value, Failure> {
        let resource = file.encode();
        let folder = folder.unwrap_or_default();
        let refused = |why: Refused| Failure::Error(why.error(&resource, &file.path, &folder));
        if folder.is_empty() {
            return Err(refused(Refused::NoFolder));
        }
        let page = Page::find(&folder, &file.path, &self.home, &self.paths).map_err(refused)?;
        let (root, path) = page.signed().ok_or_else(|| {
            refused(Refused::Unreadable(
                "its path has names that are not text".to_owned(),
            ))
        })?;
        let expires_at = now_ms() + ASSET_URL_TTL_MS;
        let mut claims = Map::new();
        claims.insert("version".into(), json!(1));
        claims.insert("kind".into(), json!("workspace-file"));
        claims.insert("workspaceRoot".into(), json!(root));
        claims.insert("relativePath".into(), json!(path));
        claims.insert("expiresAt".into(), json!(expires_at));
        let encoded: Vec<String> = path.split('/').map(encode_uri_component).collect();
        let url = self.sign_url(&claims, session, &encoded.join("/"), &resource)?;
        Ok(json!({ "relativeUrl": url, "expiresAt": expires_at }))
    }

    /// `resolveAsset`: what a signed asset URL serves, or `None` for a URL that is not this
    /// server's, has expired, was made for a session that is not `live` any more, or names a file
    /// that changed. A page's says that it expired.
    pub fn resolve(
        &self,
        token: &str,
        relative: &str,
        live: impl FnOnce(&str) -> bool,
    ) -> Option<Resolved> {
        let mut parts = token.split('.');
        let (Some(payload), Some(signature)) = (parts.next(), parts.next()) else {
            return None;
        };
        if payload.is_empty() || signature.is_empty() {
            return None;
        }
        match self.signer.verify(payload, signature) {
            Ok(true) => {}
            Ok(false) => return None,
            Err(error) => {
                tracing::error!(%error, "failed to load the asset signing key");
                return None;
            }
        }
        let claims = decode_claims(payload)?;
        if claims.get("version") != Some(&json!(1)) {
            return None;
        }
        if claims.get("expiresAt").and_then(Value::as_f64)? <= now_ms() as f64 {
            return (claims.get("kind") == Some(&json!("workspace-file")))
                .then_some(Resolved::ExpiredPage);
        }
        if session_ended(&claims, live) {
            return None;
        }
        let text = |key: &str| claims.get(key).and_then(Value::as_str).map(str::to_owned);
        let download = claims.get("download") == Some(&Value::Bool(true));
        match claims.get("kind").and_then(Value::as_str)? {
            "attachment" => {
                let path = names::resolve_by_id(&self.attachments_dir, &text("attachmentId")?)?;
                std::fs::metadata(&path)
                    .ok()
                    .filter(std::fs::Metadata::is_file)?;
                Some(Resolved::Attachment {
                    path,
                    download,
                    file_name: text("fileName"),
                    mime_type: text("mimeType"),
                })
            }
            "media-file-exact" => {
                let file_path = text("filePath")?;
                if decode_uri_component(relative)? != node::basename(&file_path) {
                    return None;
                }
                let canonical = files::canonical_file(&file_path, &self.paths).ok()??;
                if canonical != file_path {
                    return None;
                }
                let mime_type = if download {
                    "application/octet-stream"
                } else {
                    media::host_preview_type(&node::extname(&canonical))?
                };
                let identity = (text("device")?, text("inode")?);
                let file = files::open_media(&canonical, Some(&identity)).ok()??;
                Some(Resolved::Media {
                    path: canonical,
                    mime_type: mime_type.to_owned(),
                    download,
                    changes: false,
                    file: Box::new(file),
                })
            }
            "workspace-file" => {
                let page = Page::of(&text("workspaceRoot")?, &text("relativePath")?);
                let relative = decode_uri_component(relative)?;
                let (path, mime_type, file) = page.open(&relative, &self.paths)?;
                Some(Resolved::Media {
                    path,
                    mime_type: mime_type.to_owned(),
                    download: false,
                    changes: true,
                    file: Box::new(file),
                })
            }
            // Own mode issues no other kind.
            _ => None,
        }
    }
}

/// `INLINE_VIDEO_MIME_TYPE_PATTERN`.
fn is_inline_video_type(mime_type: &str) -> bool {
    mime_type
        .get(..6)
        .is_some_and(|start| start.eq_ignore_ascii_case("video/"))
        && mime_type.len() > 6
        && mime_type[6..]
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_!#$&^.+-".contains(&byte))
}

/// `inlinePreviewMimeTypeForExtension`: the type an attachment shown inline is served as, by
/// the extension the server gave it.
fn inline_preview_type(extension: &str) -> Option<&'static str> {
    match extension {
        "svg" => Some("image/svg+xml"),
        "pdf" => Some("application/pdf"),
        "html" | "htm" => Some("text/html"),
        _ => media::host_preview_type(&format!(".{extension}")),
    }
}

/// A refusal for what own mode does not serve yet, as the error upstream's method answers with
/// for a context it cannot resolve, with a cause that names it.
fn not_served(resource: &Value, what: &str) -> Failure {
    Failure::Error(json!({
        "_tag": "AssetWorkspaceContextResolutionError",
        "resource": resource,
        "cause": format!("tern-server does not serve {what} yet."),
    }))
}

/// The `attachment` resource.
struct Attachment {
    attachment_id: String,
    file_name: Option<String>,
    mime_type: Option<String>,
    disposition: Option<String>,
    render_intent: Option<String>,
}

impl Attachment {
    fn decode(object: &Map<String, Value>) -> Option<Self> {
        Some(Self {
            attachment_id: trimmed(object.get("attachmentId"), 256)?,
            file_name: optional(object, "fileName", |value| trimmed(value, 255)).ok()?,
            mime_type: optional(object, "mimeType", |value| trimmed(value, 100)).ok()?,
            disposition: optional(object, "disposition", |value| {
                literal(value, &["inline", "attachment"])
            })
            .ok()?,
            render_intent: optional(object, "renderIntent", |value| literal(value, &["mcp-app"]))
                .ok()?,
        })
    }

    fn encode(&self) -> Value {
        let mut resource = Map::new();
        resource.insert("_tag".into(), json!("attachment"));
        resource.insert("attachmentId".into(), json!(self.attachment_id));
        for (key, value) in [
            ("fileName", &self.file_name),
            ("mimeType", &self.mime_type),
            ("disposition", &self.disposition),
            ("renderIntent", &self.render_intent),
        ] {
            if let Some(value) = value {
                resource.insert(key.into(), json!(value));
            }
        }
        Value::Object(resource)
    }
}

/// The `media-file` resource.
struct MediaFile {
    thread_id: String,
    path: String,
    disposition: Option<String>,
    host_only: bool,
}

impl MediaFile {
    fn decode(object: &Map<String, Value>) -> Option<Self> {
        Some(Self {
            thread_id: trimmed(object.get("threadId"), usize::MAX)?,
            path: trimmed(object.get("path"), 1024)?,
            disposition: optional(object, "disposition", |value| {
                literal(value, &["attachment"])
            })
            .ok()?,
            host_only: optional(object, "hostOnly", |value| {
                (value? == &Value::Bool(true)).then_some(true)
            })
            .ok()?
            .is_some(),
        })
    }

    fn encode(&self) -> Value {
        let mut resource = Map::new();
        resource.insert("_tag".into(), json!("media-file"));
        resource.insert("threadId".into(), json!(self.thread_id));
        resource.insert("path".into(), json!(self.path));
        if let Some(disposition) = &self.disposition {
            resource.insert("disposition".into(), json!(disposition));
        }
        if self.host_only {
            resource.insert("hostOnly".into(), json!(true));
        }
        Value::Object(resource)
    }
}

/// The `workspace-file` resource.
struct WorkspaceFile {
    thread_id: String,
    path: String,
}

impl WorkspaceFile {
    fn decode(object: &Map<String, Value>) -> Option<Self> {
        Some(Self {
            thread_id: trimmed(object.get("threadId"), usize::MAX)?,
            path: trimmed(object.get("path"), 1024)?,
        })
    }

    fn encode(&self) -> Value {
        json!({ "_tag": "workspace-file", "threadId": self.thread_id, "path": self.path })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assets() -> (tempfile::TempDir, Arc<Assets>) {
        let base = tempfile::tempdir().unwrap();
        let state = base.path().join("userdata");
        std::fs::create_dir_all(&state).unwrap();
        let assets = Assets::new(base.path(), &state);
        (base, assets)
    }

    /// These kinds do not depend on the thread's folder.
    fn no_folder(_: &str) -> Option<String> {
        None
    }

    /// These URLs were made for no session, so nobody is asked whether one is live.
    fn no_session(session: &str) -> bool {
        panic!("the URL names the session {session}")
    }

    fn token(url: &Value) -> String {
        url["relativeUrl"]
            .as_str()
            .unwrap()
            .strip_prefix(UPLOAD_ROUTE)
            .unwrap()
            .to_owned()
    }

    #[test]
    fn an_upload_url_carries_what_the_upload_must_match() {
        let (_base, assets) = assets();
        let url = assets
            .create_upload_url(Some(&json!({ "type": "file", "name": " draw ", "mimeType": "image/svg+xml", "sizeBytes": 5 })), None)
            .ok()
            .unwrap();
        let claims = assets.upload_claims(&token(&url), no_session).unwrap();
        assert_eq!(claims.name, "draw.svg");
        assert_eq!(claims.kind, "file");
        assert_eq!(claims.size_bytes, 5);
        assert!(claims.attachment_id.starts_with("pending-"));
        assert!(claims.attachment_id.ends_with("-svg"));
        assert_eq!(url["attachmentId"], json!(claims.attachment_id));
        // An image needs a type a provider takes.
        assert!(matches!(
            assets.create_upload_url(
                Some(&json!({ "name": "a.bmp", "mimeType": "image/bmp", "sizeBytes": 5 })),
                None
            ),
            Err(Failure::Defect(_))
        ));
        assert!(matches!(
            assets.create_upload_url(
                Some(&json!({ "type": "file", "name": "a", "mimeType": "x", "sizeBytes": 0 })),
                None
            ),
            Err(Failure::Defect(_))
        ));
    }

    #[test]
    fn only_this_servers_unexpired_whole_tokens_are_taken() {
        let (_base, assets) = assets();
        let url = assets
            .create_upload_url(
                Some(&json!({ "name": "a.png", "mimeType": "image/png", "sizeBytes": 5 })),
                None,
            )
            .ok()
            .unwrap();
        let token = token(&url);
        assert!(assets.upload_claims(&token, no_session).is_some());
        assert!(
            assets
                .upload_claims(&format!("{token}.x"), no_session)
                .is_none()
        );
        let (payload, _) = token.split_once('.').unwrap();
        assert!(
            assets
                .upload_claims(&format!("{payload}.AAAA"), no_session)
                .is_none()
        );
        let (_other_base, other) = super::tests::assets();
        assert!(other.upload_claims(&token, no_session).is_none());
    }

    #[test]
    fn an_attachment_shown_inline_is_a_download_unless_a_preview_can_show_it() {
        let (_base, assets) = assets();
        let dir = assets.attachments_dir().to_owned();
        let id = "t-11111111-1111-4111-8111-111111111111-txt";
        std::fs::write(format!("{dir}/{id}.txt"), "hello").unwrap();
        let url = assets
            .create_url(Some(&json!({ "resource": { "_tag": "attachment", "attachmentId": id, "disposition": "inline", "mimeType": "text/plain" } })), None, no_folder)
            .ok()
            .unwrap();
        let path = url["relativeUrl"]
            .as_str()
            .unwrap()
            .strip_prefix(ASSET_ROUTE)
            .unwrap();
        let (token, name) = path.split_once('/').unwrap();
        assert_eq!(name, format!("{id}.txt"));
        let Some(Resolved::Attachment {
            download,
            mime_type,
            ..
        }) = assets.resolve(token, name, no_session)
        else {
            panic!("the URL serves the attachment");
        };
        assert!(download);
        assert_eq!(mime_type.as_deref(), Some("text/plain"));
        let pdf = "t-11111111-1111-4111-8111-111111111112-pdf";
        std::fs::write(format!("{dir}/{pdf}.pdf"), "%PDF").unwrap();
        let url = assets
            .create_url(Some(&json!({ "resource": { "_tag": "attachment", "attachmentId": pdf, "disposition": "inline" } })), None, no_folder)
            .ok()
            .unwrap();
        let (token, name) = url["relativeUrl"].as_str().unwrap()[ASSET_ROUTE.len()..]
            .split_once('/')
            .unwrap();
        let Some(Resolved::Attachment {
            download,
            mime_type,
            ..
        }) = assets.resolve(token, name, no_session)
        else {
            panic!("the URL serves the attachment");
        };
        assert!(!download);
        assert_eq!(mime_type.as_deref(), Some("application/pdf"));
    }

    #[test]
    fn a_media_url_serves_only_the_file_it_was_made_for() {
        let (base, assets) = assets();
        let file = base.path().join("clip.png");
        std::fs::write(&file, b"png").unwrap();
        let path = file.to_string_lossy().into_owned();
        let url = assets
            .create_url(
                Some(
                    &json!({ "resource": { "_tag": "media-file", "threadId": "t", "path": path } }),
                ),
                None,
                no_folder,
            )
            .ok()
            .unwrap();
        let (token, name) = url["relativeUrl"].as_str().unwrap()[ASSET_ROUTE.len()..]
            .split_once('/')
            .unwrap();
        let (token, name) = (token.to_owned(), name.to_owned());
        assert!(assets.resolve(&token, &name, no_session).is_some());
        assert!(assets.resolve(&token, "other.png", no_session).is_none());
        // A file put in its place is another file. The old one is kept so a disk that reuses
        // inodes at once (Linux) cannot give the new file the same identity.
        std::fs::rename(&file, base.path().join("old.png")).unwrap();
        std::fs::write(&file, b"png2").unwrap();
        assert!(assets.resolve(&token, &name, no_session).is_none());
        // The server's own database is never served.
        let database = base.path().join("userdata/statev2.sqlite");
        std::fs::write(&database, b"db").unwrap();
        let refused = assets.create_url(Some(&json!({ "resource": { "_tag": "media-file", "threadId": "t", "path": database, "disposition": "attachment" } })), None, no_folder);
        assert!(
            matches!(refused, Err(Failure::Error(error)) if error["_tag"] == "AssetWorkspaceAssetNotFoundError")
        );
    }

    #[test]
    fn uri_components_round_trip_as_javascript_writes_them() {
        assert_eq!(encode_uri_component("a b(1)é.png"), "a%20b(1)%C3%A9.png");
        assert_eq!(
            decode_uri_component("a%20b(1)%C3%A9.png").as_deref(),
            Some("a b(1)é.png")
        );
        assert_eq!(decode_uri_component("%E0%A4%A"), None);
    }

    #[test]
    fn a_url_made_for_a_session_works_while_that_session_is_live() {
        let (_base, assets) = assets();
        let id = "t-11111111-1111-4111-8111-111111111111-txt";
        std::fs::write(format!("{}/{id}.txt", assets.attachments_dir()), "hello").unwrap();
        let input = json!({ "resource": { "_tag": "attachment", "attachmentId": id } });
        let url = assets
            .create_url(Some(&input), Some("phone"), no_folder)
            .ok()
            .unwrap();
        let (file, name) = url["relativeUrl"].as_str().unwrap()[ASSET_ROUTE.len()..]
            .split_once('/')
            .unwrap();
        let upload = assets
            .create_upload_url(
                Some(&json!({ "name": "a.png", "mimeType": "image/png", "sizeBytes": 5 })),
                Some("phone"),
            )
            .ok()
            .unwrap();
        let live = |session: &str| session == "phone";
        assert!(assets.resolve(file, name, live).is_some());
        assert!(assets.upload_claims(&token(&upload), live).is_some());
        let revoked = |session: &str| session != "phone";
        assert!(assets.resolve(file, name, revoked).is_none());
        assert!(assets.upload_claims(&token(&upload), revoked).is_none());
    }
}
