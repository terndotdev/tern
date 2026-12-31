//! The asset and upload routes (`layerAssetRoute`, `layerAttachmentUploadRoute` and
//! `assetFileResponse` in `http.ts`), with the headers upstream's responses carry: the asset's
//! type and sandbox policy, caching, ranges, validators, and the CORS header every upstream
//! response has.
//!
//! Upstream compresses text responses of 1 KiB or more for a client that accepts it; own mode
//! sends them as they are, with the same `Vary`.

use std::sync::Arc;

use bytes::Bytes;
use http_body_util::{BodyExt, Empty, Full, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::header::{self, HeaderName, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use tokio::sync::mpsc;

use super::{ASSET_ROUTE, Assets, Resolved, Stored, UPLOAD_ROUTE, media};
use tern_server_wire::Body;

const SVG_CONTENT_SECURITY_POLICY: &str = "default-src 'none'; style-src 'unsafe-inline'; sandbox";
const HTML_CONTENT_SECURITY_POLICY: &str =
    "sandbox allow-scripts allow-forms allow-popups allow-downloads";
/// What a page's tab shows once the page's URL no longer works.
const EXPIRED_PAGE: &str = "This page's address worked for an hour, which has passed. Ask the agent to open the file again.";
const DOWNLOAD_CONTENT_SECURITY_POLICY: &str = "default-src 'none'; sandbox";
/// `browserApiCorsAllowedHeaders`.
const CORS_ALLOWED_HEADERS: &str = "authorization,b3,traceparent,content-type,dpop,x-tern-orchestration-protocol,x-t3-orchestration-protocol";

/// Whether own mode serves `path` here rather than as a missing route.
pub fn handles(path: &str) -> bool {
    path.starts_with(ASSET_ROUTE) || path.starts_with(UPLOAD_ROUTE)
}

/// Whether the session with this ID may still use what it was given. It is asked off the async
/// threads, since it reads the database.
pub type Live = Arc<dyn Fn(&str) -> bool + Send + Sync>;

pub async fn answer(request: Request<Incoming>, assets: Arc<Assets>, live: Live) -> Response<Body> {
    let path = request.uri().path().to_owned();
    let mut response = if request.method() == Method::OPTIONS {
        preflight()
    } else if let Some(rest) = path.strip_prefix(ASSET_ROUTE)
        && (request.method() == Method::GET || request.method() == Method::HEAD)
    {
        asset(&request, rest, assets, live).await
    } else if let Some(token) = path.strip_prefix(UPLOAD_ROUTE)
        && request.method() == Method::POST
    {
        upload(request, token.to_owned(), assets, live).await
    } else {
        empty(StatusCode::NOT_FOUND)
    };
    response.headers_mut().insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    response
}

fn empty(status: StatusCode) -> Response<Body> {
    let mut response = Response::new(Empty::new().map_err(|never| match never {}).boxed());
    *response.status_mut() = status;
    response
}

/// `HttpServerResponse.text`, with the `Vary` compression adds to text.
fn text(status: StatusCode, body: &str) -> Response<Body> {
    let mut response = Response::new(
        Full::new(Bytes::from(body.to_owned()))
            .map_err(|never| match never {})
            .boxed(),
    );
    *response.status_mut() = status;
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(body.len()));
    headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    response
}

fn preflight() -> Response<Body> {
    let mut response = empty(StatusCode::NO_CONTENT);
    let headers = response.headers_mut();
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_MAX_AGE,
        HeaderValue::from_static("600"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static(CORS_ALLOWED_HEADERS),
    );
    response
}

async fn upload(
    request: Request<Incoming>,
    token: String,
    assets: Arc<Assets>,
    live: Live,
) -> Response<Body> {
    if token.is_empty() {
        return text(StatusCode::NOT_FOUND, "Not Found");
    }
    let signed = assets.clone();
    let claims =
        tokio::task::spawn_blocking(move || signed.upload_claims(&token, |id| live(id))).await;
    let Ok(Some(claims)) = claims else {
        return text(StatusCode::NOT_FOUND, "Not Found");
    };
    if let Some(length) = request.headers().get(header::CONTENT_LENGTH) {
        let matches = length
            .to_str()
            .ok()
            .and_then(|length| length.trim().parse::<u64>().ok())
            == Some(claims.size_bytes);
        if !matches {
            return text(
                StatusCode::BAD_REQUEST,
                "Content-Length must match the upload size.",
            );
        }
    }
    match assets.store_upload(&claims, request.into_body()).await {
        Stored::Ok => empty(StatusCode::NO_CONTENT),
        Stored::Refused(status, detail) => text(
            StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            &detail,
        ),
    }
}

async fn asset(
    request: &Request<Incoming>,
    rest: &str,
    assets: Arc<Assets>,
    live: Live,
) -> Response<Body> {
    let Some(separator) = rest.find('/').filter(|at| *at > 0) else {
        return text(StatusCode::NOT_FOUND, "Not Found");
    };
    let (token, relative) = (
        rest[..separator].to_owned(),
        rest[separator + 1..].to_owned(),
    );
    let head = request.method() == Method::HEAD;
    let header_text = |name: HeaderName| {
        request
            .headers()
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    let range = (!head).then(|| header_text(header::RANGE)).flatten();
    let if_range = header_text(header::IF_RANGE);
    let resolved = tokio::task::spawn_blocking(move || {
        assets.resolve(&token, &relative, |session| live(session))
    })
    .await;
    let Ok(Some(resolved)) = resolved else {
        return text(StatusCode::NOT_FOUND, "Not Found");
    };
    let served = tokio::task::spawn_blocking(move || {
        file_response(resolved, range.as_deref(), if_range.as_deref(), head)
    })
    .await;
    match served {
        Ok(Ok(response)) => response,
        _ => text(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error"),
    }
}

/// `XML_DOCUMENT_MIME_TYPE_PATTERN`.
fn is_xml_document(mime_type: &str) -> bool {
    let lower = mime_type.to_ascii_lowercase();
    lower.ends_with("+xml")
        || lower
            .find("/xml")
            .is_some_and(|at| matches!(lower.as_bytes().get(at + 4), None | Some(b'-')))
}

/// `DOWNLOAD_MIME_TYPE_PATTERN`.
fn is_plain_mime_type(mime_type: &str) -> bool {
    let token = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_!#$&^.+-".contains(&byte))
    };
    mime_type
        .split_once('/')
        .is_some_and(|(kind, subtype)| token(kind) && token(subtype))
}

/// `isSafeDownloadMimeType`.
fn is_safe_download_type(mime_type: &str) -> bool {
    let trimmed = tern_server_wire::schema::js_trim(mime_type);
    is_plain_mime_type(mime_type)
        && !trimmed.eq_ignore_ascii_case("text/html")
        && !is_xml_document(trimmed)
}

/// `inlineAssetMimeType`.
fn inline_type(path: &str, claimed: Option<&str>) -> String {
    if let Some(claimed) = claimed {
        let claimed = tern_server_wire::schema::js_trim(claimed.split(';').next().unwrap_or(""))
            .to_lowercase();
        if is_plain_mime_type(&claimed) {
            return claimed;
        }
    }
    let base = path.rsplit('/').next().unwrap_or(path);
    let extension = base
        .rfind('.')
        .map(|at| &base[at..])
        .filter(|extension| extension.len() > 1 && !extension[1..].contains('\\'))
        .unwrap_or("");
    media::host_preview_type(extension)
        .or_else(|| media::stored_type(path))
        .unwrap_or("application/octet-stream")
        .to_owned()
}

/// `downloadContentDisposition`.
fn content_disposition(file_name: Option<&str>) -> String {
    let Some(file_name) = file_name else {
        return "attachment".to_owned();
    };
    let sanitized: String = file_name
        .chars()
        .map(|c| {
            if c.is_control() || c == '"' || c == '\\' {
                '_'
            } else {
                c
            }
        })
        .collect();
    // One `_` per UTF-16 unit outside printable ASCII.
    let ascii: String = sanitized
        .chars()
        .flat_map(|c| {
            if (' '..='~').contains(&c) {
                std::iter::repeat_n(c, 1)
            } else {
                std::iter::repeat_n('_', c.len_utf16())
            }
        })
        .collect();
    let mut header = format!("attachment; filename=\"{ascii}\"");
    if ascii != sanitized {
        let mut extended = String::new();
        for byte in sanitized.bytes() {
            if byte.is_ascii_alphanumeric() || b"-_.!~".contains(&byte) {
                extended.push(char::from(byte));
            } else {
                extended.push_str(&format!("%{byte:02X}"));
            }
        }
        header.push_str(&format!("; filename*=UTF-8''{extended}"));
    }
    header
}

/// `assetResponseHeaders`, in upstream's order.
fn asset_headers(
    path: &str,
    download: bool,
    file_name: Option<&str>,
    mime_type: Option<&str>,
) -> Vec<(&'static str, String)> {
    let mut headers = vec![
        ("cache-control", "private, max-age=3600".to_owned()),
        ("x-content-type-options", "nosniff".to_owned()),
    ];
    if download {
        headers.push(("content-disposition", content_disposition(file_name)));
        headers.push((
            "content-security-policy",
            DOWNLOAD_CONTENT_SECURITY_POLICY.to_owned(),
        ));
        let mime_type = mime_type
            .filter(|mime_type| is_safe_download_type(mime_type))
            .unwrap_or("application/octet-stream");
        headers.push(("content-type", mime_type.to_owned()));
        return headers;
    }
    let mime_type = inline_type(path, mime_type);
    if mime_type == "text/html" {
        headers.push(("content-type", "text/html; charset=utf-8".to_owned()));
        headers.push((
            "content-security-policy",
            HTML_CONTENT_SECURITY_POLICY.to_owned(),
        ));
        return headers;
    }
    let xml = is_xml_document(&mime_type);
    headers.push(("content-type", mime_type));
    if xml {
        headers.push((
            "content-security-policy",
            SVG_CONTENT_SECURITY_POLICY.to_owned(),
        ));
    }
    headers
}

enum ByteRange {
    Unsatisfiable,
    Range {
        offset: u64,
        length: u64,
        content_range: String,
    },
}

/// `assetByteRange`.
fn byte_range(header: &str, size: u64) -> Option<ByteRange> {
    let trimmed = tern_server_wire::schema::js_trim(header);
    let spec = trimmed
        .get(..6)
        .filter(|start| start.eq_ignore_ascii_case("bytes="))
        .map(|_| &trimmed[6..])?;
    let (first, last) = spec.split_once('-')?;
    let digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    if !digits(first) || !digits(last) || (first.is_empty() && last.is_empty()) {
        return None;
    }
    // Past `u128`, a number is far beyond any file.
    let parse = |part: &str| (!part.is_empty()).then(|| part.parse::<u128>().unwrap_or(u128::MAX));
    let (first, last) = (parse(first), parse(last));
    if let (Some(first), Some(last)) = (first, last)
        && last < first
    {
        return None;
    }
    let size = u128::from(size);
    if size == 0 || first.is_some_and(|first| first >= size) || (first.is_none() && last == Some(0))
    {
        return Some(ByteRange::Unsatisfiable);
    }
    let start = match (first, last) {
        (Some(first), _) => first,
        (None, Some(last)) if last >= size => 0,
        (None, Some(last)) => size - last,
        (None, None) => unreachable!("one bound is given"),
    };
    let end = match (first, last) {
        (Some(_), Some(last)) if last < size => last,
        _ => size - 1,
    };
    const SAFE: u128 = (1 << 53) - 1;
    if start > SAFE || end > SAFE {
        return Some(ByteRange::Unsatisfiable);
    }
    Some(ByteRange::Range {
        offset: start as u64,
        length: (end - start + 1) as u64,
        content_range: format!("bytes {start}-{end}/{size}"),
    })
}

/// `Date.prototype.toUTCString` of a time in milliseconds.
fn utc_string(milliseconds: i128) -> String {
    jiff::Timestamp::from_millisecond(milliseconds as i64)
        .map(|time| time.strftime("%a, %d %b %Y %H:%M:%S GMT").to_string())
        .unwrap_or_default()
}

/// Effect's `defaultCompressible`, for the `Vary` compression adds.
fn compressible(content_type: &str) -> bool {
    let essence = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    essence.starts_with("text/")
        || matches!(
            essence.as_str(),
            "application/json"
                | "application/javascript"
                | "application/xml"
                | "image/svg+xml"
                | "application/wasm"
        )
        || essence.ends_with("+json")
        || essence.ends_with("+xml")
}

fn build(
    status: StatusCode,
    headers: Vec<(&'static str, String)>,
    body: Body,
) -> std::io::Result<Response<Body>> {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    for (name, value) in headers {
        let value = HeaderValue::from_str(&value).map_err(std::io::Error::other)?;
        response
            .headers_mut()
            .insert(HeaderName::from_static(name), value);
    }
    Ok(response)
}

/// A file's bytes from `offset`, `length` of them, read off the async threads.
fn file_body(file: std::fs::File, offset: u64, length: u64) -> Body {
    let (sender, receiver) = mpsc::channel::<Bytes>(4);
    std::thread::spawn(move || {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = file;
        if file.seek(SeekFrom::Start(offset)).is_err() {
            return;
        }
        let mut left = length;
        let mut buffer = vec![0_u8; 64 * 1024];
        while left > 0 {
            let want = buffer
                .len()
                .min(usize::try_from(left).unwrap_or(usize::MAX));
            let Ok(read) = file.read(&mut buffer[..want]) else {
                return;
            };
            if read == 0
                || sender
                    .blocking_send(Bytes::copy_from_slice(&buffer[..read]))
                    .is_err()
            {
                return;
            }
            left -= read as u64;
        }
    });
    let stream = futures_util::stream::unfold(receiver, |mut receiver| async move {
        let chunk = receiver.recv().await?;
        Some((Ok::<_, hyper::Error>(Frame::data(chunk)), receiver))
    });
    StreamBody::new(stream).boxed()
}

fn empty_body() -> Body {
    Empty::new().map_err(|never| match never {}).boxed()
}

/// `assetFileResponse` for the assets own mode serves.
fn file_response(
    resolved: Resolved,
    range: Option<&str>,
    if_range: Option<&str>,
    head: bool,
) -> std::io::Result<Response<Body>> {
    match resolved {
        Resolved::ExpiredPage => Ok(text(StatusCode::GONE, EXPIRED_PAGE)),
        Resolved::Attachment {
            path,
            download,
            file_name,
            mime_type,
        } => {
            let mut headers =
                asset_headers(&path, download, file_name.as_deref(), mime_type.as_deref());
            let media_type = mime_type.as_deref().unwrap_or("");
            if media_type.to_ascii_lowercase().starts_with("audio/")
                || media_type.to_ascii_lowercase().starts_with("video/")
            {
                set(
                    &mut headers,
                    "cache-control",
                    "private, no-store".to_owned(),
                );
            }
            headers.push(("accept-ranges", "bytes".to_owned()));
            let file = std::fs::File::open(&path)?;
            let metadata = file.metadata()?;
            let size = metadata.len();
            let (mut status, mut offset, mut length) = (StatusCode::OK, 0, size);
            if let (Some(range), None) = (range, if_range) {
                match byte_range(range, size) {
                    Some(ByteRange::Unsatisfiable) => {
                        headers.push(("content-range", format!("bytes */{size}")));
                        return build(StatusCode::RANGE_NOT_SATISFIABLE, headers, empty_body());
                    }
                    Some(ByteRange::Range {
                        offset: from,
                        length: count,
                        content_range,
                    }) => {
                        status = StatusCode::PARTIAL_CONTENT;
                        (offset, length) = (from, count);
                        headers.push(("content-range", content_range));
                    }
                    None => {}
                }
            }
            // `HttpServerResponse.file`: a strong validator from the size and the time.
            let modified = crate::platform::modified_ns(&metadata).div_euclid(1_000_000);
            headers.push(("etag", format!("\"{size:x}-{modified:x}\"")));
            headers.push(("last-modified", utc_string(modified)));
            headers.push(("content-length", length.to_string()));
            let content_type = header_value(&headers, "content-type").unwrap_or_default();
            if status == StatusCode::OK && compressible(&content_type) {
                headers.push(("vary", "Accept-Encoding".to_owned()));
            }
            let body = if head {
                empty_body()
            } else {
                file_body(file, offset, length)
            };
            build(status, headers, body)
        }
        Resolved::Media {
            path,
            mime_type,
            download,
            changes,
            file,
        } => {
            let file_name = download.then(|| tern_server_files::node::basename(&path));
            let mut headers =
                asset_headers(&path, download, file_name.as_deref(), Some(&mime_type));
            if changes {
                set(
                    &mut headers,
                    "cache-control",
                    "private, no-cache".to_owned(),
                );
            }
            let lower = mime_type.to_ascii_lowercase();
            let is_media = lower.starts_with("audio/") || lower.starts_with("video/");
            if is_media {
                set(
                    &mut headers,
                    "cache-control",
                    "private, no-store".to_owned(),
                );
            }
            headers.push(("accept-ranges", "bytes".to_owned()));
            let size = file.size();
            let (mut status, mut offset, mut length) = (StatusCode::OK, 0, size);
            if let (Some(range), None) = (range, if_range) {
                match byte_range(range, size) {
                    Some(ByteRange::Unsatisfiable) => {
                        headers.push(("content-range", format!("bytes */{size}")));
                        return build(StatusCode::RANGE_NOT_SATISFIABLE, headers, empty_body());
                    }
                    Some(ByteRange::Range {
                        offset: from,
                        length: count,
                        content_range,
                    }) => {
                        status = StatusCode::PARTIAL_CONTENT;
                        (offset, length) = (from, count);
                        headers.push(("content-range", content_range));
                    }
                    None => {}
                }
            }
            headers.push(("content-length", length.to_string()));
            if !is_media {
                headers.push(("last-modified", utc_string(file.modified_ms())));
                headers.push(("etag", format!("W/\"{size:x}-{:x}\"", file.modified_ms())));
            }
            if head || length == 0 {
                return build(status, headers, empty_body());
            }
            let content_type = header_value(&headers, "content-type").unwrap_or_default();
            if status == StatusCode::OK && compressible(&content_type) {
                headers.push(("vary", "Accept-Encoding".to_owned()));
            }
            build(status, headers, file_body(file.into_file(), offset, length))
        }
    }
}

fn set(headers: &mut [(&'static str, String)], name: &str, value: String) {
    if let Some(entry) = headers.iter_mut().find(|(known, _)| *known == name) {
        entry.1 = value;
    }
}

fn header_value(headers: &[(&'static str, String)], name: &str) -> Option<String> {
    headers
        .iter()
        .find(|(known, _)| *known == name)
        .map(|(_, value)| value.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_download_names_its_file_safely() {
        assert_eq!(content_disposition(None), "attachment");
        assert_eq!(
            content_disposition(Some("a\"b.txt")),
            "attachment; filename=\"a_b.txt\""
        );
        assert_eq!(
            content_disposition(Some("보고서 (1).txt")),
            "attachment; filename=\"___ (1).txt\"; filename*=UTF-8''%EB%B3%B4%EA%B3%A0%EC%84%9C%20%281%29.txt"
        );
    }

    #[test]
    fn documents_render_sandboxed_and_downloads_never_render() {
        let html = asset_headers("/a/x.html", false, None, Some("text/html"));
        assert!(html.contains(&("content-type", "text/html; charset=utf-8".to_owned())));
        assert!(html.contains(&(
            "content-security-policy",
            HTML_CONTENT_SECURITY_POLICY.to_owned()
        )));
        let svg = asset_headers("/a/x.svg", false, None, None);
        assert!(svg.contains(&(
            "content-security-policy",
            SVG_CONTENT_SECURITY_POLICY.to_owned()
        )));
        let download = asset_headers("/a/x.html", true, Some("x.html"), Some("text/html"));
        assert!(download.contains(&("content-type", "application/octet-stream".to_owned())));
        let bin = asset_headers("/a/x.bin", false, None, None);
        assert!(bin.contains(&("content-type", "application/octet-stream".to_owned())));
    }

    #[test]
    fn a_page_of_a_thread_is_sandboxed_and_asked_for_again_on_reload() {
        let dir = tempfile::tempdir().unwrap();
        let header = |name: &str, mime_type: &str, header: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, "text").unwrap();
            let file = std::fs::File::open(&path).unwrap();
            let metadata = file.metadata().unwrap();
            let resolved = Resolved::Media {
                path: path.to_string_lossy().into_owned(),
                mime_type: mime_type.to_owned(),
                download: false,
                changes: true,
                file: Box::new(crate::files::Opened::new(file, metadata).unwrap()),
            };
            let response = file_response(resolved, None, None, false).unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            response.headers()[header].to_str().unwrap().to_owned()
        };
        let policy = header("a.html", "text/html", "content-security-policy");
        assert_eq!(policy, HTML_CONTENT_SECURITY_POLICY);
        for (name, mime_type) in [("a.html", "text/html"), ("a.css", "text/css")] {
            let kept = header(name, mime_type, "cache-control");
            assert_eq!(kept, "private, no-cache", "{name}");
        }
        assert_eq!(header("a.css", "text/css", "content-type"), "text/css");
    }

    #[test]
    fn ranges_are_read_as_upstream_reads_them() {
        let range = |header: &str| match byte_range(header, 73) {
            Some(ByteRange::Range { content_range, .. }) => content_range,
            Some(ByteRange::Unsatisfiable) => "unsatisfiable".to_owned(),
            None => "whole".to_owned(),
        };
        assert_eq!(range("bytes=0-9"), "bytes 0-9/73");
        assert_eq!(range("BYTES=70-"), "bytes 70-72/73");
        assert_eq!(range("bytes=-5"), "bytes 68-72/73");
        assert_eq!(range("bytes=-100"), "bytes 0-72/73");
        assert_eq!(range("bytes=0-1000"), "bytes 0-72/73");
        assert_eq!(range("bytes=100-"), "unsatisfiable");
        assert_eq!(range("bytes=-0"), "unsatisfiable");
        assert_eq!(range("bytes=5-1"), "whole");
        assert_eq!(range("bytes=1-2,4-5"), "whole");
    }

    #[test]
    fn times_read_as_javascript_writes_them() {
        assert_eq!(
            utc_string(1_796_220_310_123),
            "Wed, 02 Dec 2026 14:05:10 GMT"
        );
    }
}
