//! The browser client shipped with own mode. The installed build is trusted
//! like the executable. Only the Vite manifest's assets and fixed entry files
//! are read at startup, with what the build compressed of them. HTTP requests look up URLs in
//! memory.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt::Display;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::{Method, Request, Response};
use serde::Deserialize;
use tern_server_paths::access;

use super::Body;
use super::compression::{self, Encoding};

/// `'wasm-unsafe-eval'` lets a page compile WebAssembly, and no script from text
/// (docs/web.md, "What the page may run").
const CSP: &str = "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; \
                   img-src 'self'; font-src 'self'; connect-src 'self'; \
                   worker-src 'self'; manifest-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
const NO_STORE: &str = "no-store";
const IMMUTABLE: &str = "public, max-age=31536000, immutable";
const NOT_INCLUDED: &str = "This tern-server build does not include the web client.\n";
const PUBLIC_FILES: [(&str, &str); 7] = [
    ("sw.js", "text/javascript; charset=utf-8"),
    ("service-worker.js", "text/javascript; charset=utf-8"),
    ("manifest.webmanifest", "application/manifest+json"),
    ("tern-192.png", "image/png"),
    ("tern-512.png", "image/png"),
    ("tern-maskable-512.png", "image/png"),
    // Only in a build with the desktop's rules, which no release is yet (docs/web.md, "In a
    // package").
    ("state.html", "text/html; charset=utf-8"),
];

#[derive(Default)]
pub(super) struct WebClient {
    files: HashMap<String, File>,
}

struct File {
    body: Bytes,
    /// The same as the build compressed it, the smallest first. Empty for what gains nothing.
    compressed: Vec<(Encoding, Bytes)>,
    content_type: &'static str,
    cache: &'static str,
}

#[derive(Deserialize)]
struct Chunk {
    file: String,
    #[serde(default)]
    css: Vec<String>,
    #[serde(default)]
    assets: Vec<String>,
}

impl WebClient {
    pub(super) fn discover() -> Self {
        if let Ok(exe) = std::env::current_exe()
            && let Some(root) = bundle_root(&exe)
            && let Some(client) = Self::load_build(&root)
        {
            return client;
        }

        if cfg!(debug_assertions) && !cfg!(test) {
            let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web");
            if let Some(client) = Self::load_build(&source) {
                return client;
            }
        }
        Self::default()
    }

    fn load_build(root: &Path) -> Option<Self> {
        match Self::load(root) {
            Ok(client) => Some(client),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => {
                tracing::warn!(%error, "could not load the web client build");
                None
            }
        }
    }

    fn load(root: &Path) -> io::Result<Self> {
        let dist = checked_dir(&checked_dir(root)?.join("dist"))?;
        let manifest_dir = checked_dir(&dist.join(".vite"))?;
        let manifest: HashMap<String, Chunk> =
            serde_json::from_slice(&read_file(&manifest_dir.join("manifest.json"))?)
                .map_err(io::Error::other)?;
        if !manifest.contains_key("index.html") {
            return Err(invalid_build("its manifest has no index.html"));
        }
        let assets = checked_dir(&dist.join("assets"))?;
        let mut files = HashMap::new();
        for chunk in manifest.into_values() {
            for path in [chunk.file]
                .into_iter()
                .chain(chunk.css)
                .chain(chunk.assets)
            {
                let (name, content_type) = path
                    .strip_prefix("assets/")
                    .and_then(|name| Some((name, asset_type(name)?)))
                    .ok_or_else(|| {
                        invalid_build(format_args!(
                            "its manifest names {path:?}, which is no kind of file tern-server serves"
                        ))
                    })?;
                let asset = assets.join(name);
                if let std::collections::hash_map::Entry::Vacant(entry) = files.entry(path) {
                    entry.insert(File::read(&asset, content_type, IMMUTABLE)?);
                }
            }
        }
        files.insert(
            "index.html".into(),
            File::read(
                &dist.join("index.html"),
                "text/html; charset=utf-8",
                NO_STORE,
            )?,
        );
        for (name, content_type) in PUBLIC_FILES {
            match File::read(&dist.join(name), content_type, NO_STORE) {
                Ok(file) => {
                    files.insert(name.into(), file);
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(Self { files })
    }

    pub(super) fn respond<B>(&self, request: &Request<B>) -> Option<Response<Body>> {
        // To a `HEAD` request hyper sends the headers of the same answer and no body.
        if !matches!(*request.method(), Method::GET | Method::HEAD) {
            return None;
        }
        let path = request.uri().path().strip_prefix('/')?;
        if path.is_empty() && self.files.is_empty() {
            return Some(
                File {
                    body: Bytes::from_static(NOT_INCLUDED.as_bytes()),
                    compressed: Vec::new(),
                    content_type: "text/plain; charset=utf-8",
                    cache: NO_STORE,
                }
                .response(request.headers()),
            );
        }
        let path = if path.is_empty() || is_navigation(path, request.headers()) {
            "index.html"
        } else {
            path
        };
        self.files
            .get(path)
            .map(|file| file.response(request.headers()))
    }
}

fn bundle_root(exe: &Path) -> Option<PathBuf> {
    let bin = exe.parent()?;
    Some(
        if cfg!(target_os = "macos") && bin.ends_with("Contents/MacOS") {
            checked_dir(&bin.parent()?.join("Resources"))
                .ok()?
                .join("web")
        } else {
            bin.join("web")
        },
    )
}

fn invalid_build(why: impl Display) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("invalid web client build: {why}"),
    )
}

fn checked_dir(dir: &Path) -> io::Result<PathBuf> {
    if !fs::symlink_metadata(dir)?.is_dir() {
        return Err(invalid_build(format_args!(
            "{} is not a folder",
            dir.display()
        )));
    }
    Ok(dir.to_path_buf())
}

fn read_file(path: &Path) -> io::Result<Bytes> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || access::names(&access::open(path)?)? != 1 {
        return Err(invalid_build(format_args!(
            "{} is not a file of its own",
            path.display()
        )));
    }
    fs::read(path).map(Bytes::from)
}

fn asset_type(name: &str) -> Option<&'static str> {
    let (stem, extension) = name.rsplit_once('.')?;
    let (label, hash) = stem.split_once('-')?;
    // Vite emits flat, content-hashed filenames under assets/. Validate the
    // path before joining it, even though it comes from the installed build.
    if label.is_empty() || hash.len() < 8 || !stem.bytes().all(asset_name_byte) {
        return None;
    }
    match extension {
        "js" | "mjs" => Some("text/javascript; charset=utf-8"),
        "css" => Some("text/css; charset=utf-8"),
        "svg" => Some("image/svg+xml"),
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "ico" => Some("image/x-icon"),
        "woff2" => Some("font/woff2"),
        "wasm" => Some("application/wasm"),
        _ => None,
    }
}

fn asset_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')
}

fn is_navigation(path: &str, headers: &HeaderMap) -> bool {
    let path = path.strip_suffix('/').unwrap_or(path);
    let first = path.split_once('/').map_or(path, |(first, _)| first);
    // Reserve existing server namespaces, including unregistered endpoints.
    !matches!(first, "" | "api" | "assets" | "oauth" | "ws" | "mcp")
        && path
            .split('/')
            .all(|part| !part.is_empty() && part.bytes().all(asset_name_byte))
        && headers
            .get_all(header::ACCEPT)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .any(|value| {
                let mut parts = value.split(';');
                parts
                    .next()
                    .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/html"))
                    && compression::wanted(parts)
            })
}

impl File {
    fn read(path: &Path, content_type: &'static str, cache: &'static str) -> io::Result<Self> {
        let body = read_file(path)?;
        let mut compressed = Vec::new();
        for encoding in Encoding::BY_SIZE {
            let mut beside = OsString::from(path);
            beside.push(encoding.suffix());
            match read_file(Path::new(&beside)) {
                Ok(body) => compressed.push((encoding, body)),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(Self {
            body,
            compressed,
            content_type,
            cache,
        })
    }

    /// The whole file in the smallest form `asked` takes, also when it asks for a range: no file
    /// is so large that a part of it helps, and a server may leave ranges out (RFC 9110, 14.2).
    fn response(&self, asked: &HeaderMap) -> Response<Body> {
        let compressed = self
            .compressed
            .iter()
            .find(|(encoding, _)| encoding.accepted(asked));
        let body = compressed.map_or(&self.body, |(_, body)| body);
        let mut response = Response::new(
            Full::new(body.clone())
                .map_err(|never| match never {})
                .boxed(),
        );
        let headers = response.headers_mut();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static(self.content_type),
        );
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(self.cache));
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(CSP),
        );
        headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("none"));
        if let Some((encoding, _)) = compressed {
            headers.insert(
                header::CONTENT_ENCODING,
                HeaderValue::from_static(encoding.name()),
            );
        }
        if !self.compressed.is_empty() {
            // A cache between the two keeps each form for the clients that take it.
            headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
        }
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyper::StatusCode;
    use tern_server_paths::testing::link;

    const SCRIPT: &str = "assets/index-abcd1234.js";
    const PAGE: &str = "<title>tern</title>";

    fn build(root: &Path) -> io::Result<()> {
        let dist = root.join("dist");
        fs::create_dir_all(dist.join("assets"))?;
        fs::create_dir_all(dist.join(".vite"))?;
        fs::write(dist.join("index.html"), PAGE)?;
        fs::write(dist.join(SCRIPT), "console.log('tern');")?;
        fs::write(dist.join("sw.js"), "// worker")?;
        fs::write(dist.join("manifest.webmanifest"), "{}")?;
        fs::write(dist.join("tern-192.png"), "icon fixture")?;
        fs::write(dist.join("tern-maskable-512.png"), "icon fixture")?;
        fs::write(dist.join("extra.png"), "not public")?;
        fs::write(
            dist.join(".vite/manifest.json"),
            format!(r#"{{"index.html":{{"file":"{SCRIPT}"}}}}"#),
        )
    }

    fn navigation(path: &str) -> Request<()> {
        Request::builder()
            .uri(path)
            .header(header::ACCEPT, "text/html,application/xhtml+xml,*/*;q=0.8")
            .header(header::HOST, "untrusted.example")
            .body(())
            .unwrap()
    }

    #[tokio::test]
    async fn serves_entry_and_navigation_with_fixed_security_headers() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        build(dir.path())?;
        let client = WebClient::load(dir.path())?;
        for path in ["/", "/index.html", "/projects/example/thread?from=link"] {
            let response = client.respond(&navigation(path)).unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                response.headers()[header::CONTENT_TYPE],
                "text/html; charset=utf-8"
            );
            assert_eq!(response.headers()[header::CONTENT_SECURITY_POLICY], CSP);
            assert_eq!(
                response.headers()[header::X_CONTENT_TYPE_OPTIONS],
                "nosniff"
            );
            assert_eq!(response.headers()[header::CACHE_CONTROL], NO_STORE);
            assert_eq!(
                response
                    .into_body()
                    .collect()
                    .await
                    .unwrap()
                    .to_bytes()
                    .as_ref(),
                PAGE.as_bytes()
            );
        }
        let response = client
            .respond(&navigation(&format!("/{SCRIPT}?v=1")))
            .unwrap();
        assert_eq!(response.headers()[header::CACHE_CONTROL], IMMUTABLE);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/javascript; charset=utf-8"
        );
        let worker = client.respond(&navigation("/sw.js")).unwrap();
        assert_eq!(worker.headers()[header::CACHE_CONTROL], NO_STORE);
        for (path, mime) in [
            ("/manifest.webmanifest", "application/manifest+json"),
            ("/tern-192.png", "image/png"),
            ("/tern-maskable-512.png", "image/png"),
        ] {
            let response = client.respond(&navigation(path)).unwrap();
            assert_eq!(response.headers()[header::CACHE_CONTROL], NO_STORE);
            assert_eq!(response.headers()[header::CONTENT_TYPE], mime);
            assert_eq!(response.headers()[header::CONTENT_SECURITY_POLICY], CSP);
        }
        assert!(client.respond(&navigation("/extra.png")).is_none());
        Ok(())
    }

    async fn body(response: Response<Body>) -> Bytes {
        response.into_body().collect().await.unwrap().to_bytes()
    }

    #[tokio::test]
    async fn a_file_goes_out_in_the_smallest_form_the_client_takes() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        build(dir.path())?;
        let dist = dir.path().join("dist");
        fs::write(dist.join(format!("{SCRIPT}.br")), "as brotli")?;
        fs::write(dist.join(format!("{SCRIPT}.gz")), "as gzip")?;
        let client = WebClient::load(dir.path())?;
        let plain = "console.log('tern');";
        for (accepts, encoding, expected) in [
            (Some("gzip, deflate, br, zstd"), Some("br"), "as brotli"),
            (Some("gzip, deflate"), Some("gzip"), "as gzip"),
            (Some("br;q=0, gzip"), Some("gzip"), "as gzip"),
            (Some("identity"), None, plain),
            (None, None, plain),
        ] {
            for method in [Method::GET, Method::HEAD] {
                let mut request = Request::builder()
                    .method(method)
                    .uri(format!("/{SCRIPT}"))
                    .header(header::RANGE, "bytes=0-3");
                if let Some(accepts) = accepts {
                    request = request.header(header::ACCEPT_ENCODING, accepts);
                }
                let response = client.respond(&request.body(()).unwrap()).unwrap();
                // A range gets the whole file, which the status and the header say.
                assert_eq!(response.status(), StatusCode::OK);
                let headers = response.headers();
                assert_eq!(headers[header::ACCEPT_RANGES], "none");
                assert_eq!(headers[header::VARY], "Accept-Encoding");
                assert_eq!(
                    headers
                        .get(header::CONTENT_ENCODING)
                        .map(|value| value.to_str().unwrap()),
                    encoding,
                    "{accepts:?}"
                );
                assert_eq!(
                    headers[header::CONTENT_TYPE],
                    "text/javascript; charset=utf-8"
                );
                assert_eq!(body(response).await, expected);
            }
        }
        // What the build did not compress is the same for all, and the compressed files have no
        // address of their own.
        let mut icon = navigation("/tern-192.png");
        icon.headers_mut()
            .insert(header::ACCEPT_ENCODING, HeaderValue::from_static("br"));
        let icon = client.respond(&icon).unwrap();
        assert!(!icon.headers().contains_key(header::CONTENT_ENCODING));
        assert!(!icon.headers().contains_key(header::VARY));
        assert!(
            client
                .respond(&navigation(&format!("/{SCRIPT}.br")))
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn a_module_is_served_as_one_and_may_be_compiled() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        build(dir.path())?;
        let dist = dir.path().join("dist");
        let module = "assets/tern_web_bg-Ab-_1234.wasm";
        fs::write(dist.join(module), "\0asm")?;
        fs::write(
            dist.join(".vite/manifest.json"),
            format!(r#"{{"index.html":{{"file":"{SCRIPT}","assets":["{module}"]}}}}"#),
        )?;
        let client = WebClient::load(dir.path())?;
        let response = client.respond(&navigation(&format!("/{module}"))).unwrap();
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/wasm");
        let page = client.respond(&navigation("/")).unwrap();
        let policy = page.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap();
        let scripts = policy
            .split(';')
            .find(|directive| directive.trim().starts_with("script-src"));
        assert_eq!(scripts, Some(" script-src 'self' 'wasm-unsafe-eval'"));
        Ok(())
    }

    #[test]
    fn a_build_with_an_unknown_file_is_refused_by_its_name() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        build(dir.path())?;
        let unknown = "assets/notes-abcd1234.txt";
        fs::write(dir.path().join("dist").join(unknown), "notes")?;
        fs::write(
            dir.path().join("dist/.vite/manifest.json"),
            format!(r#"{{"index.html":{{"file":"{SCRIPT}","assets":["{unknown}"]}}}}"#),
        )?;
        let error = WebClient::load(dir.path()).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(error.to_string().contains(unknown), "{error}");
        Ok(())
    }

    #[tokio::test]
    async fn absent_build_only_answers_root() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let client = WebClient::load_build(dir.path()).unwrap_or_default();
        let response = client.respond(&navigation("/")).unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/plain; charset=utf-8"
        );
        assert_eq!(
            response
                .into_body()
                .collect()
                .await
                .unwrap()
                .to_bytes()
                .as_ref(),
            NOT_INCLUDED.as_bytes()
        );
        assert!(client.respond(&navigation("/projects/example")).is_none());
        assert!(
            client
                .respond(&navigation("/assets/missing-aabbccdd.js"))
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn unknown_assets_and_server_routes_do_not_navigate() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        build(dir.path())?;
        fs::write(dir.path().join("dist/assets/extra-aabbccdd.js"), "fixture")?;
        let client = WebClient::load(dir.path())?;
        for path in [
            "/assets",
            "/assets/missing-aabbccdd.js",
            "/assets/extra-aabbccdd.js",
            "/assets/unknown",
            "/missing.css",
            "/.vite/manifest.json",
            "/.well-known/tern/environment",
            "/.well-known/t3/environment",
            "/api/orchestration/threads/id/history",
            "/api/missing",
            "/oauth/token",
            "/ws",
            "/mcp",
            "/assets/../index.html",
            "/%2e%2e/private",
            "/%2fprivate",
        ] {
            assert!(client.respond(&navigation(path)).is_none(), "{path}");
        }
        let mut fetch = navigation("/projects");
        fetch
            .headers_mut()
            .insert(header::ACCEPT, HeaderValue::from_static("application/json"));
        assert!(client.respond(&fetch).is_none());
        let mut post = navigation("/");
        *post.method_mut() = Method::POST;
        assert!(client.respond(&post).is_none());
        Ok(())
    }

    #[test]
    fn manifest_cannot_reference_files_outside_flat_assets() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        build(dir.path())?;
        let manifest = dir.path().join("dist/.vite/manifest.json");
        for path in ["assets/../entry-12345678.js", "assets/key-12345678.pem"] {
            fs::write(
                &manifest,
                format!(r#"{{"index.html":{{"file":"{path}"}}}}"#),
            )?;
            assert!(WebClient::load(dir.path()).is_err());
        }
        Ok(())
    }

    /// Refused for the link, not for a file that is missing.
    fn rejects(root: &Path) -> bool {
        WebClient::load(root).is_err_and(|error| error.kind() == io::ErrorKind::InvalidData)
    }

    #[test]
    fn build_rejects_linked_directories_and_a_file_with_another_name() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("web");
        build(&root)?;
        let private = dir.path().join("private");
        fs::write(&private, "private fixture")?;
        let script = root.join("dist").join(SCRIPT);
        fs::remove_file(&script)?;
        fs::hard_link(&private, &script)?;
        assert!(rejects(&root));
        fs::remove_file(&private)?;
        assert!(WebClient::load(&root).is_ok());

        let alias = dir.path().join("alias");
        link(&root, &alias)?;
        assert!(rejects(&alias));
        let dist = root.join("dist");
        let assets = dist.join("assets");
        let outside_assets = dir.path().join("assets");
        fs::rename(&assets, &outside_assets)?;
        link(&outside_assets, &assets)?;
        assert!(rejects(&root));
        Ok(())
    }

    #[test]
    fn build_rejects_a_linked_file() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("web");
        build(&root)?;
        let script = root.join("dist").join(SCRIPT);
        let moved = dir.path().join("script.js");
        fs::rename(&script, &moved)?;
        link(&moved, &script)?;
        assert!(rejects(&root));
        Ok(())
    }
}
