//! A page in a thread's folder, for a browser tab on another computer (`workspace-file` in
//! `assets/AssetAccess.ts`). The tab cannot read this computer's disk, so it gets a signed URL
//! that serves the page and what the page loads by relative URL.
//!
//! The signature covers the thread's folder and the page in it, and each request is checked
//! against that folder on its own (`docs/server.md`, "Pages of a thread on another computer").
//! The rules are those of a page the tab reads from its own disk (`tern_preview::automation`):
//! `..` and links are followed first, and what is outside the thread's folder is refused.

use std::path::{Component, Path, PathBuf, Prefix};

use serde_json::{Value, json};

use super::files::Opened;
use super::media;
use tern_server_files::{ServerPaths, node, open_resolved};

/// `PREVIEW_ASSET_EXTENSIONS`, less those of styles and scripts ([`type_of`]): what a page may
/// load beside them. A page cannot read the rest of the folder, such as its settings and data.
const LOADED: &[&str] = &[
    "htm", "html", "pdf", "avif", "gif", "ico", "jpeg", "jpg", "png", "svg", "webp", "m4v", "mp4",
    "ogv", "webm", "aac", "flac", "m4a", "mp3", "oga", "ogg", "opus", "wav", "otf", "ttf", "woff",
    "woff2",
];

/// Why a thread's file gets no URL.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// The thread, or a folder of its own, is not known here.
    NoFolder,
    /// The thread's folder cannot be read.
    FolderGone(String),
    Outside,
    Missing,
    Folder,
    /// It is there and cannot be looked at.
    Unreadable(String),
    /// A tab shows no such file as a page.
    NotAPage,
}

impl Refused {
    /// The error upstream's method answers with for it, and a `message` that says what to do.
    pub fn error(&self, resource: &Value, path: &str, folder: &str) -> Value {
        let (tag, message) = match self {
            Self::NoFolder => (
                "AssetWorkspaceContextNotFoundError",
                "This thread has no folder on its server's computer, so the preview browser opens no file for it. Show the page in the conversation instead: pass its HTML to html_preview, then call html_render.".to_owned(),
            ),
            Self::FolderGone(why) => (
                "AssetWorkspaceRootNormalizationError",
                format!("This thread's folder, {folder}, cannot be read: {why}."),
            ),
            Self::Outside => (
                "AssetWorkspacePathValidationError",
                format!(
                    "{path} is outside this thread's folder, {folder}. The preview browser opens an agent's file only inside that folder, where its page may load the files beside it. Copy the page into the folder."
                ),
            ),
            Self::Missing => (
                "AssetWorkspaceAssetNotFoundError",
                format!(
                    "{path} does not exist, or tern may not read it. Pass the absolute path of an HTML file inside this thread's folder, {folder}."
                ),
            ),
            Self::Folder => (
                "AssetWorkspaceAssetNotFoundError",
                format!(
                    "{path} is a folder. Pass the HTML file in it, such as {}.",
                    Path::new(path).join("index.html").display()
                ),
            ),
            Self::Unreadable(why) => (
                "AssetWorkspaceAssetInspectionError",
                format!("{path} cannot be read: {why}."),
            ),
            Self::NotAPage => (
                "AssetPreviewTypeValidationError",
                format!(
                    "{path} is not a page. From another computer, the preview browser opens an HTML or PDF file, or an image."
                ),
            ),
        };
        let mut error = json!({ "_tag": tag, "resource": resource, "message": message });
        match self {
            Self::FolderGone(_) | Self::Outside | Self::Unreadable(_) => {
                error["cause"] = json!({ "name": "Error", "message": message });
            }
            Self::Missing | Self::Folder => error["checkedPath"] = json!(path),
            Self::NoFolder | Self::NotAPage => {}
        }
        error
    }
}

/// A page in a thread's folder. Both paths have their links followed.
#[derive(Debug, PartialEq, Eq)]
pub struct Page {
    root: PathBuf,
    file: PathBuf,
}

impl Page {
    /// The page `asked` names for a thread that works in `folder`: an absolute path, one from
    /// `home`, or one from the folder.
    pub fn find(
        folder: &str,
        asked: &str,
        home: &str,
        server: &ServerPaths,
    ) -> Result<Self, Refused> {
        let folder = Path::new(folder);
        let asked = folder.join(node::expand_home(asked, home));
        let root = tern_server_files::canonicalize(folder)
            .map_err(|error| Refused::FolderGone(error.to_string()))?;
        if on_a_share(&asked) && !asked.starts_with(folder) {
            return Err(Refused::Outside);
        }
        let file = tern_server_files::canonicalize(&asked).map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => Refused::Missing,
            _ => Refused::Unreadable(error.to_string()),
        })?;
        if !file.starts_with(&root) || is_servers(&file, server) {
            return Err(Refused::Outside);
        }
        let metadata =
            std::fs::metadata(&file).map_err(|error| Refused::Unreadable(error.to_string()))?;
        if metadata.is_dir() {
            return Err(Refused::Folder);
        }
        let shown = type_of(&file).is_some_and(|mime_type| {
            matches!(mime_type, "text/html" | "application/pdf") || mime_type.starts_with("image/")
        });
        if !metadata.is_file() || !shown {
            return Err(Refused::NotAPage);
        }
        open_resolved(&file).map_err(|error| Refused::Unreadable(error.to_string()))?;
        Ok(Self { root, file })
    }

    /// The page a URL was signed for, by what [`Self::signed`] gave.
    pub fn of(root: &str, relative: &str) -> Self {
        let root = PathBuf::from(root);
        let file = root.join(relative);
        Self { root, file }
    }

    /// The thread's folder and the page's path in it, with `/` between its names on every OS.
    /// `None` when either is not text.
    pub fn signed(&self) -> Option<(&str, String)> {
        let names = self
            .file
            .strip_prefix(&self.root)
            .ok()?
            .iter()
            .map(std::ffi::OsStr::to_str)
            .collect::<Option<Vec<_>>>()?;
        Some((self.root.to_str()?, names.join("/")))
    }

    /// The file `relative` names from the thread's folder with its type, when the URL serves it.
    /// It is looked up again for each request, since a link may have changed after the URL was
    /// signed.
    pub fn open(
        &self,
        relative: &str,
        server: &ServerPaths,
    ) -> Option<(String, &'static str, Opened)> {
        let relative = Path::new(relative);
        // A browser takes `..` out before it asks. An absolute path would replace the folder, and
        // Windows would sign in to a share to look at one.
        if !relative
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        {
            return None;
        }
        let file = tern_server_files::canonicalize(self.root.join(relative)).ok()?;
        if !self.serves(&file) || is_servers(&file, server) {
            return None;
        }
        let mime_type = type_of(&file)?;
        let (opened, metadata) = open_resolved(&file).ok()?;
        let path = file.into_os_string().into_string().ok()?;
        Some((path, mime_type, Opened::new(opened, metadata).ok()?))
    }

    /// Whether `file`, with its links followed, is the page or one an HTML page may load: inside
    /// the thread's folder, and in no hidden folder but the page's own.
    fn serves(&self, file: &Path) -> bool {
        if file == self.file {
            return true;
        }
        if type_of(&self.file) != Some("text/html") || !file.starts_with(&self.root) {
            return false;
        }
        self.file
            .parent()
            .and_then(|beside| file.strip_prefix(beside).ok())
            .or_else(|| file.strip_prefix(&self.root).ok())
            .is_some_and(|path| {
                !path
                    .iter()
                    .any(|name| name.as_encoded_bytes().starts_with(b"."))
            })
    }
}

/// The type a page's file is served as, or `None` for one no page loads.
fn type_of(file: &Path) -> Option<&'static str> {
    let extension = file.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "css" => Some("text/css"),
        "js" | "mjs" => Some("text/javascript"),
        extension if LOADED.contains(&extension) => {
            media::host_preview_type(&format!(".{extension}"))
        }
        _ => None,
    }
}

/// Whether `file` is one of the server's own databases and secrets.
fn is_servers(file: &Path, server: &ServerPaths) -> bool {
    server.is_internal(&file.to_string_lossy())
}

/// A path on a Windows share or device. Windows signs in to a share's host with the user's
/// credentials to look at one, so only the thread's own folder may be there.
fn on_a_share(path: &Path) -> bool {
    matches!(
        path.components().next(),
        Some(Component::Prefix(prefix))
            if matches!(
                prefix.kind(),
                Prefix::UNC(..) | Prefix::VerbatimUNC(..) | Prefix::DeviceNS(_)
            )
    )
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::sync::Arc;

    use super::*;
    use crate::{ASSET_ROUTE, Assets, Failure, Resolved};

    /// A thread's folder with a site in it, and files beside the folder.
    struct Site {
        _dir: tempfile::TempDir,
        base: PathBuf,
        folder: PathBuf,
        assets: Arc<Assets>,
    }

    fn site() -> Site {
        let dir = tempfile::tempdir().unwrap();
        let base = tern_server_files::canonicalize(dir.path()).unwrap();
        let folder = base.join("my project");
        for (path, text) in [
            (
                "my project/site/index.html",
                "<link rel=stylesheet href=css/a%20b.css>",
            ),
            ("my project/site/css/a b.css", "p {}"),
            ("my project/shared/logo.svg", "<svg/>"),
            ("my project/shared/app.js", "app()"),
            ("my project/data.json", "{}"),
            ("my project/.env", "SECRET=1"),
            ("my project/.git/hook.js", "secret()"),
            ("my project/.drafts/a/index.html", "draft"),
            ("my project/.drafts/a/a.css", "p {}"),
            ("my project/.drafts/b.css", "p {}"),
            ("private.html", "secret"),
            ("private.js", "secret()"),
        ] {
            let path = base.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let state = base.join("server/userdata");
        std::fs::create_dir_all(&state).unwrap();
        let assets = Assets::new(&base.join("server"), &state);
        Site {
            _dir: dir,
            base,
            folder,
            assets,
        }
    }

    impl Site {
        fn text(path: &Path) -> String {
            path.to_str().unwrap().to_owned()
        }

        /// The token and the path in the folder of the URL a thread gets for `path`.
        fn url(&self, path: &str) -> Result<(String, String), Value> {
            let input =
                json!({ "resource": { "_tag": "workspace-file", "threadId": "t", "path": path } });
            let folder = Self::text(&self.folder);
            let answer = self.assets.create_url(Some(&input), None, |thread| {
                assert_eq!(thread, "t");
                Some(folder)
            });
            match answer {
                Ok(answer) => {
                    let url = answer["relativeUrl"].as_str().unwrap();
                    let (token, path) = url[ASSET_ROUTE.len()..].split_once('/').unwrap();
                    Ok((token.to_owned(), path.to_owned()))
                }
                Err(Failure::Error(error)) => Err(error),
                Err(Failure::Defect(why)) => panic!("{why}"),
            }
        }

        fn refusal(&self, path: &Path) -> (String, String) {
            let error = self.url(&Self::text(path)).unwrap_err();
            let field = |name: &str| error[name].as_str().unwrap().to_owned();
            (field("_tag"), field("message"))
        }

        /// The text and type a request below `token` gets.
        fn get(&self, token: &str, path: &str) -> Option<(String, String)> {
            let Resolved::Media {
                mime_type,
                changes: true,
                download: false,
                file,
                ..
            } = self.assets.resolve(token, path, |_| false)?
            else {
                panic!("{path} is served as another kind");
            };
            let mut text = String::new();
            file.into_file().read_to_string(&mut text).unwrap();
            Some((text, mime_type))
        }

        fn serves(&self, token: &str, path: &str) -> bool {
            self.get(token, path).is_some()
        }
    }

    #[test]
    fn a_page_is_served_with_what_it_loads_by_relative_url() {
        let site = site();
        let page = site.folder.join("site/index.html");
        let (token, path) = site.url(&Site::text(&page)).unwrap();
        // The path in the URL is the page's in the folder, so a relative URL keeps the signature.
        assert_eq!(path, "site/index.html");
        let (text, mime_type) = site.get(&token, &path).unwrap();
        assert!(text.contains("stylesheet"));
        assert_eq!(mime_type, "text/html");
        let loads = |path: &str| site.get(&token, path).map(|(_, mime_type)| mime_type);
        assert_eq!(loads("site/css/a%20b.css").as_deref(), Some("text/css"));
        // `../shared/logo.svg`, once the browser has made it a URL.
        assert_eq!(loads("shared/logo.svg").as_deref(), Some("image/svg+xml"));
        assert_eq!(loads("shared/app.js").as_deref(), Some("text/javascript"));
        // The page changes and is served as it is now, by the same URL.
        std::fs::write(&page, "new").unwrap();
        assert_eq!(site.get(&token, &path).unwrap().0, "new");
        // A path from the folder, and `..` that comes back into it, name the page too.
        let around = site.folder.join("site/css/../index.html");
        for asked in ["site/index.html".to_owned(), Site::text(&around)] {
            assert_eq!(site.url(&asked).unwrap().1, "site/index.html");
        }
    }

    #[test]
    fn a_file_the_thread_may_not_show_gets_no_url_and_is_told_why() {
        let site = site();
        let (tag, why) = site.refusal(&site.base.join("private.html"));
        assert_eq!(tag, "AssetWorkspacePathValidationError");
        assert!(why.contains("outside this thread's folder"), "{why}");
        assert!(why.contains(&Site::text(&site.folder)), "{why}");
        let up = site.folder.join("site/../../private.html");
        assert_eq!(site.refusal(&up).0, "AssetWorkspacePathValidationError");
        let (tag, why) = site.refusal(&site.folder.join("site"));
        assert_eq!(tag, "AssetWorkspaceAssetNotFoundError");
        assert!(why.contains("is a folder"), "{why}");
        assert!(site.refusal(&site.folder).1.contains("is a folder"));
        let (tag, why) = site.refusal(&site.folder.join("nope.html"));
        assert_eq!(tag, "AssetWorkspaceAssetNotFoundError");
        assert!(why.contains("does not exist"), "{why}");
        for other in ["data.json", ".env", "shared/app.js"] {
            let (tag, _) = site.refusal(&site.folder.join(other));
            assert_eq!(tag, "AssetPreviewTypeValidationError", "{other}");
        }
        // A thread with no folder here, and one whose folder is gone.
        let ask = |folder: Option<String>| {
            let input = json!({ "resource": { "_tag": "workspace-file", "threadId": "t", "path": "a.html" } });
            match site.assets.create_url(Some(&input), None, |_| folder) {
                Err(Failure::Error(error)) => error["_tag"].as_str().unwrap().to_owned(),
                _ => panic!("a thread without a folder got a URL"),
            }
        };
        assert_eq!(ask(None), "AssetWorkspaceContextNotFoundError");
        let gone = Site::text(&site.base.join("gone"));
        assert_eq!(ask(Some(gone)), "AssetWorkspaceRootNormalizationError");
    }

    #[test]
    fn a_page_loads_nothing_else_from_the_computer() {
        let site = site();
        let page = site.folder.join("site/index.html");
        let (token, _) = site.url(&Site::text(&page)).unwrap();
        let private = Site::text(&site.base.join("private.js"));
        for refused in [
            // `..` a client sent without taking it out, plain and encoded.
            "../private.js",
            "%2e%2e/private.js",
            "site%2F..%2F..%2F..%2Fprivate.js",
            &crate::encode_uri_component(&private),
            &format!("/{private}"),
            // Hidden files and folders, and types no page loads.
            ".env",
            ".git/hook.js",
            ".drafts/a/a.css",
            "data.json",
            "site",
            "",
            "nope.css",
            "%E0%A4%A",
        ] {
            assert!(!site.serves(&token, refused), "{refused}");
        }
        // Another server's signature, and one that signs other claims.
        let (payload, signature) = token.split_once('.').unwrap();
        assert!(!self::site().serves(&token, "site/index.html"));
        assert!(!site.serves(&format!("{payload}x.{signature}"), "site/index.html"));
    }

    #[test]
    fn a_page_left_open_too_long_says_so() {
        let site = site();
        let (token, path) = site.url("site/index.html").unwrap();
        let (payload, _) = token.split_once('.').unwrap();
        let mut claims = crate::decode_claims(payload).unwrap();
        claims.insert("expiresAt".into(), json!(1));
        let payload = crate::encode_claims(&claims, None);
        let signature = site.assets.signer.sign(&payload).unwrap();
        let expired = site
            .assets
            .resolve(&format!("{payload}.{signature}"), &path, |_| false);
        assert!(matches!(expired, Some(Resolved::ExpiredPage)));
        // An address this server never signed says nothing.
        assert!(
            site.assets
                .resolve(&format!("{payload}.AAAA"), &path, |_| false)
                .is_none()
        );
    }

    #[test]
    fn a_hidden_folder_is_open_to_the_page_in_it() {
        let site = site();
        let page = site.folder.join(".drafts/a/index.html");
        let (token, path) = site.url(&Site::text(&page)).unwrap();
        assert_eq!(path, ".drafts/a/index.html");
        assert!(site.serves(&token, &path));
        assert!(site.serves(&token, ".drafts/a/a.css"));
        assert!(site.serves(&token, "shared/app.js"));
        assert!(!site.serves(&token, ".drafts/b.css"));
        assert!(!site.serves(&token, ".git/hook.js"));
    }

    #[test]
    fn an_image_is_served_alone() {
        let site = site();
        let image = site.folder.join("shared/logo.svg");
        let (token, path) = site.url(&Site::text(&image)).unwrap();
        assert!(site.serves(&token, &path));
        assert!(!site.serves(&token, "shared/app.js"));
    }

    #[test]
    fn links_are_followed_before_the_folder_is_checked() {
        // Not a second name, which Windows may give a file instead of a link.
        use tern_server_files::links::make_lasting as symlink;
        let site = site();
        let inside = site.folder.join("site");
        symlink(&site.base.join("private.html"), &inside.join("leak.html")).unwrap();
        symlink(&site.base, &inside.join("up")).unwrap();
        for leak in ["leak.html", "up/private.html"] {
            let (tag, _) = site.refusal(&inside.join(leak));
            assert_eq!(tag, "AssetWorkspacePathValidationError", "{leak}");
        }
        let (token, _) = site.url(&Site::text(&inside.join("index.html"))).unwrap();
        symlink(&site.folder.join(".git"), &inside.join("git")).unwrap();
        for leak in ["site/leak.html", "site/up/private.js", "site/git/hook.js"] {
            assert!(!site.serves(&token, leak), "{leak}");
        }
        // A link that stays in the folder is the file it names, and so is the page's address.
        symlink(&inside.join("index.html"), &site.folder.join("start.html")).unwrap();
        let start = Site::text(&site.folder.join("start.html"));
        assert_eq!(site.url(&start).unwrap().1, "site/index.html");
        // The folder itself may be named through a link.
        symlink(&site.folder, &site.base.join("link")).unwrap();
        let linked = site.base.join("link/site/index.html");
        assert_eq!(site.url(&Site::text(&linked)).unwrap().1, "site/index.html");
        // A page that became a link out of the folder is served no more.
        std::fs::remove_file(inside.join("index.html")).unwrap();
        symlink(&site.base.join("private.html"), &inside.join("index.html")).unwrap();
        assert!(!site.serves(&token, "site/index.html"));
    }

    // Looking at the share would have Windows sign in to its host.
    #[cfg(windows)]
    #[test]
    fn a_share_is_outside_the_folder() {
        let site = site();
        let share = Path::new(r"\\tern-test.invalid\share\index.html");
        let (tag, _) = site.refusal(share);
        assert_eq!(tag, "AssetWorkspacePathValidationError");
        let (token, _) = site.url("site/index.html").unwrap();
        assert!(!site.serves(&token, "%5C%5Ctern-test.invalid%5Cshare%5Ca.js"));
    }
}
