//! The browser client shipped with own mode. The installed build is trusted
//! like the executable. Only the Vite manifest's assets and fixed entry files
//! are read at startup. HTTP requests look up URLs in memory.

use std::collections::HashMap;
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

const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
                   img-src 'self'; font-src 'self'; connect-src 'self'; \
                   worker-src 'self'; manifest-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
const NO_STORE: &str = "no-store";
const IMMUTABLE: &str = "public, max-age=31536000, immutable";
const NOT_INCLUDED: &str = "This tern-server build does not include the web client.\n";
const PUBLIC_FILES: [(&str, &str); 6] = [
    ("sw.js", "text/javascript; charset=utf-8"),
    ("service-worker.js", "text/javascript; charset=utf-8"),
    ("manifest.webmanifest", "application/manifest+json"),
    ("tern-192.png", "image/png"),
    ("tern-512.png", "image/png"),
    ("tern-maskable-512.png", "image/png"),
];

#[derive(Default)]
pub(super) struct WebClient {
    files: HashMap<String, File>,
}

struct File {
    body: Bytes,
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
            return Err(invalid_build());
        }
        let assets = checked_dir(&dist.join("assets"))?;
        let mut files = HashMap::new();
        for chunk in manifest.into_values() {
            for path in [chunk.file]
                .into_iter()
                .chain(chunk.css)
                .chain(chunk.assets)
            {
                let name = path.strip_prefix("assets/").ok_or_else(invalid_build)?;
                let content_type = asset_type(name).ok_or_else(invalid_build)?;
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
        if request.method() != Method::GET {
            return None;
        }
        let path = request.uri().path().strip_prefix('/')?;
        if path.is_empty() && self.files.is_empty() {
            return Some(
                File {
                    body: Bytes::from_static(NOT_INCLUDED.as_bytes()),
                    content_type: "text/plain; charset=utf-8",
                    cache: NO_STORE,
                }
                .response(),
            );
        }
        let path = if path.is_empty() || is_navigation(path, request.headers()) {
            "index.html"
        } else {
            path
        };
        self.files.get(path).map(File::response)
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

fn invalid_build() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid web client build")
}

fn checked_dir(dir: &Path) -> io::Result<PathBuf> {
    if !fs::symlink_metadata(dir)?.is_dir() {
        return Err(invalid_build());
    }
    Ok(dir.to_path_buf())
}

fn read_file(path: &Path) -> io::Result<Bytes> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() {
        return Err(invalid_build());
    }
    if access::names(&access::open(path)?)? != 1 {
        return Err(invalid_build());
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
                    && parts.all(|param| {
                        param.trim().strip_prefix("q=").is_none_or(|quality| {
                            quality.parse::<f32>().is_ok_and(|quality| quality > 0.0)
                        })
                    })
            })
}

impl File {
    fn read(path: &Path, content_type: &'static str, cache: &'static str) -> io::Result<Self> {
        Ok(Self {
            body: read_file(path)?,
            content_type,
            cache,
        })
    }

    fn response(&self) -> Response<Body> {
        let mut response = Response::new(
            Full::new(self.body.clone())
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
