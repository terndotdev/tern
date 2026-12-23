//! Serves only explicitly granted local files through a per-tab origin.
//! WebView2 never receives a native file URL.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Read as _;
use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

use url::Url;
use wry::http::{Method, Request, Response, StatusCode};
use wry::{RequestAsyncResponder, WebViewBuilder};

const FILE_SCHEME: &str = "tern-preview-file";
const MAX_RESOURCE: u64 = 64 * 1024 * 1024;

// These Win32 flags are taken by std::os::windows::fs::OpenOptionsExt.
const SHARE_READ: u32 = 1;
const READ_ATTRIBUTES: u32 = 0x80;
const BACKUP_SEMANTICS: u32 = 0x0200_0000;
const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const REPARSE_POINT: u32 = 0x400;

#[derive(Default)]
struct Content {
    roots: HashMap<String, PathBuf>,
}

#[derive(Clone, Default)]
pub(super) struct Files(Arc<Mutex<Content>>);

impl Files {
    pub(super) fn register<'a>(
        &self,
        builder: WebViewBuilder<'a>,
    ) -> std::io::Result<WebViewBuilder<'a>> {
        let (send, receive) = mpsc::sync_channel::<(Request<Vec<u8>>, RequestAsyncResponder)>(32);
        let files = self.clone();
        std::thread::Builder::new()
            .name("preview-files".into())
            .spawn(move || {
                while let Ok((request, responder)) = receive.recv() {
                    responder.respond(files.response(request));
                }
            })?;
        Ok(builder
            .with_asynchronous_custom_protocol(FILE_SCHEME.into(), move |_, request, responder| {
                answer_or_queue(&send, request, responder)
            }))
    }

    pub(super) fn grant(&self, path: &Path, root: &Path) -> Option<String> {
        // Only the approved file/root arrive here. UNC and device paths
        // never become paths that a page can open.
        if !(tern_preview::address::local_preview_path(root)
            && tern_preview::address::local_preview_path(path))
        {
            return None;
        }
        let root = root.canonicalize().ok()?;
        let path = path.canonicalize().ok()?;
        if !(tern_preview::address::local_preview_path(&root)
            && tern_preview::address::local_preview_path(&path))
        {
            return None;
        }
        let relative = path.strip_prefix(&root).ok()?;
        let encoded = Url::from_file_path(Path::new(r"C:\").join(relative)).ok()?;
        let encoded = encoded.path().strip_prefix("/C:")?;
        let mut content = self.0.lock().ok()?;
        let id = content
            .roots
            .iter()
            .find(|(_, current)| **current == root)
            .map(|(key, _)| key.clone())
            .unwrap_or_else(|| {
                let key = uuid::Uuid::new_v4().simple().to_string();
                content.roots.insert(key.clone(), root);
                key
            });
        // Wry rewrites an initial custom URL, but load_url calls Navigate
        // as-is. Relative resource URLs stay on this intercepted origin.
        Some(format!("http://{FILE_SCHEME}.{id}.localhost{encoded}"))
    }

    pub(super) fn private(uri: &str) -> bool {
        Url::parse(uri).is_ok_and(|url| url.scheme() == "http" && file_origin(&url).is_some())
    }

    fn path(&self, url: &Url) -> Option<(PathBuf, PathBuf)> {
        let id = file_origin(url)?;
        let converted = Url::parse(&format!("file:///C:{}", url.path()))
            .ok()?
            .to_file_path()
            .ok()?;
        let relative = converted.strip_prefix(Path::new(r"C:\")).ok()?;
        if relative.as_os_str().is_empty() || !relative.components().all(normal) {
            return None;
        }
        let root = self.0.lock().ok()?.roots.get(id)?.clone();
        Some((root, relative.to_owned()))
    }

    pub(super) fn address(&self, uri: &str) -> Option<String> {
        let url = Url::parse(uri).ok()?;
        let (root, relative) = self.path(&url)?;
        let mut result = Url::from_file_path(root.join(relative)).ok()?;
        result.set_query(url.query());
        result.set_fragment(url.fragment());
        Some(result.into())
    }

    fn response(&self, request: Request<Vec<u8>>) -> Response<Cow<'static, [u8]>> {
        let Some((content_type, mut body)) = self.resource(&request) else {
            return error(StatusCode::NOT_FOUND);
        };
        if request.method() == Method::HEAD {
            body.clear();
        }
        let mut reply = Response::new(Cow::Owned(body));
        if let Ok(value) = content_type.parse() {
            reply.headers_mut().insert("content-type", value);
        }
        reply.headers_mut().insert(
            "referrer-policy",
            wry::http::HeaderValue::from_static("no-referrer"),
        );
        reply.headers_mut().insert(
            "cache-control",
            wry::http::HeaderValue::from_static("no-store"),
        );
        reply.headers_mut().insert(
            "x-content-type-options",
            wry::http::HeaderValue::from_static("nosniff"),
        );
        reply
    }

    fn resource(&self, request: &Request<Vec<u8>>) -> Option<(String, Vec<u8>)> {
        if request.method() != Method::GET && request.method() != Method::HEAD {
            return None;
        }
        let url = Url::parse(&request.uri().to_string()).ok()?;
        let (root, relative) = self.path(&url)?;
        let file = open_confined(&root, &relative)?;
        let mut bytes = Vec::new();
        file.take(MAX_RESOURCE + 1).read_to_end(&mut bytes).ok()?;
        if bytes.len() as u64 > MAX_RESOURCE {
            return None;
        }
        let mime = mime_guess::from_path(relative)
            .first_or_octet_stream()
            .to_string();
        Some((mime, bytes))
    }
}

fn answer_or_queue(
    sender: &mpsc::SyncSender<(Request<Vec<u8>>, RequestAsyncResponder)>,
    request: Request<Vec<u8>>,
    responder: RequestAsyncResponder,
) {
    if let Err(
        mpsc::TrySendError::Full((_, responder)) | mpsc::TrySendError::Disconnected((_, responder)),
    ) = sender.try_send((request, responder))
    {
        responder.respond(error(StatusCode::SERVICE_UNAVAILABLE));
    }
}

fn error(status: StatusCode) -> Response<Cow<'static, [u8]>> {
    let mut response = Response::new(Cow::Borrowed([].as_slice()));
    *response.status_mut() = status;
    response
}

fn file_origin(url: &Url) -> Option<&str> {
    if !url.username().is_empty() || url.password().is_some() || url.port().is_some() {
        return None;
    }
    let host = url.host_str()?;
    let id = match url.scheme() {
        FILE_SCHEME => host.strip_suffix(".localhost")?,
        "http" => host
            .strip_prefix(FILE_SCHEME)?
            .strip_prefix('.')?
            .strip_suffix(".localhost")?,
        _ => return None,
    };
    (id.len() == 32 && id.bytes().all(|value| value.is_ascii_hexdigit())).then_some(id)
}

fn normal(part: Component<'_>) -> bool {
    match part {
        Component::Normal(name) => !name.to_string_lossy().contains([':', '\0']),
        _ => false,
    }
}

/// Open every directory without following reparse points and hold it without
/// write/delete sharing until its child has been opened. Opening a reparse
/// point without following it also prevents a rename from turning the final
/// read into a read of a link target.
fn open_confined(root: &Path, relative: &Path) -> Option<File> {
    if !tern_preview::address::local_preview_path(root) || !relative.components().all(normal) {
        return None;
    }
    let mut path = PathBuf::new();
    let mut held = Vec::new();
    for part in root.components().chain(relative.parent()?.components()) {
        path.push(part.as_os_str());
        if matches!(part, Component::Prefix(_)) {
            continue;
        }
        let directory = OpenOptions::new()
            .access_mode(READ_ATTRIBUTES)
            .share_mode(SHARE_READ)
            .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
            .open(&path)
            .ok()?;
        let info = directory.metadata().ok()?;
        if !info.is_dir() || info.file_attributes() & REPARSE_POINT != 0 {
            return None;
        }
        held.push(directory);
    }
    path.push(relative.file_name()?);
    let file = OpenOptions::new()
        .read(true)
        .share_mode(SHARE_READ)
        .custom_flags(OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    let info = file.metadata().ok()?;
    (info.is_file() && info.file_attributes() & REPARSE_POINT == 0).then_some(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_origins_do_not_accept_alternate_authorities() {
        let id = "aabbccddaabbccddaabbccddaabbccdd";
        let good = Url::parse(&format!("http://tern-preview-file.{id}.localhost/safe")).unwrap();
        assert_eq!(file_origin(&good), Some(id));
        let wrong = Url::parse(&format!(
            "http://tern-preview-file.{id}.localhost.example/safe"
        ))
        .unwrap();
        assert_eq!(file_origin(&wrong), None);
        assert!(!normal(Component::Normal(std::ffi::OsStr::new(
            "index.html:alternate"
        ))));
    }
}
#[test]
fn granted_http_origin_serves_relative_assets_and_rejects_ungranted_hosts() {
    let site = tempfile::tempdir().unwrap();
    let path = site.path().join("index.html");
    std::fs::write(&path, "page").unwrap();
    std::fs::write(site.path().join("style.css"), "style").unwrap();
    let files = Files::default();
    let page = Url::parse(&files.grant(&path, site.path()).unwrap()).unwrap();
    assert_eq!(page.scheme(), "http");
    let root = page.host_str().unwrap();
    assert!(root.starts_with("tern-preview-file."));
    let asset = page.join("style.css").unwrap();
    assert_eq!(asset.origin(), page.origin());
    let request = |uri: &str| Request::get(uri).body(Vec::new()).unwrap();
    let from_wry = asset
        .as_str()
        .replace("http://tern-preview-file.", "tern-preview-file://");
    assert!(Files::private(asset.as_str()));
    assert!(!Files::private(&from_wry));
    assert_eq!(files.response(request(&from_wry)).body().as_ref(), b"style");
    let alien = "http://tern-preview-file.00000000000000000000000000000000.localhost/style.css";
    assert_eq!(
        files.response(request(alien)).status(),
        StatusCode::NOT_FOUND
    );
    assert!(files.address("file:///C:/style.css").is_none());
}
