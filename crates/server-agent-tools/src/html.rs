//! `html_preview`: a page an agent wrote, as it looks. This side reads and
//! checks the page and puts its images in it, so nothing it names points at a
//! file any more; the tern app draws it out of sight
//! ([`Operation::Render`]). The input and answer are upstream's `html`
//! toolkit's (`apps/server/src/mcp/toolkits/html`), which draws in a headless
//! Chrome.

mod scan;

use std::collections::HashMap;
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use tern_protocol::preview_automation::{ColorScheme, Operation, Rendered};
use tern_server_files::ServerPaths;

use super::{AgentTools, ToolResult, text};

const MIB: u64 = 1024 * 1024;
const MAX_IMAGE: u64 = 10 * MIB;
/// The most a page holds, with its images in it.
const MAX_PAGE: u64 = 25 * MIB;
/// In CSS pixels. Unless it says, a page is as wide as a reply is at most.
const MIN_WIDTH: u64 = 240;
const MAX_WIDTH: u64 = 1_600;
const WIDTH: u64 = 728;
const TIMEOUT: Duration = Duration::from_secs(20);

pub(crate) fn is_tool(name: &str) -> bool {
    name == "html_preview"
}

/// A page ready to be drawn.
#[derive(Debug, PartialEq)]
struct Prepared {
    html: String,
    /// The images it names that could not be put in it.
    missing: Vec<String>,
}

/// The files a thread's agent may have this server read for a page.
struct Files {
    /// The thread's folder, or none when it has full access.
    within: Option<PathBuf>,
    server: ServerPaths,
}

impl AgentTools<'_> {
    /// The tool's whole MCP result, with the picture beside what is said of it.
    pub(crate) async fn html(&self, input: &Value) -> Value {
        match self.html_preview(input).await {
            Ok(result) => result,
            Err(message) => super::tool_result(Err(message)),
        }
    }

    async fn html_preview(&self, input: &Value) -> ToolResult {
        let Some(thread) = self.caller.thread_id() else {
            return Err("Only a tern thread's agent can preview a page.".to_owned());
        };
        let shell = self.caller_shell(false).await?;
        let (html, path) = (input["html"].as_str(), input["path"].as_str());
        let files = Files {
            within: self.thread_folder(&shell).await?,
            server: self.paths.clone(),
        };
        let page = match (html, path) {
            (Some(html), None) => Ok(html.to_owned()),
            (None, Some(path)) => {
                if files.within.is_some() {
                    // Another thread's agent asks its user before it reads.
                    return Err(
                        "Pass html instead of path: only full-access threads may pass a path."
                            .to_owned(),
                    );
                }
                Err(path.to_owned())
            }
            _ => return Err("Pass exactly one of html or path.".to_owned()),
        };
        let prepared = tokio::task::spawn_blocking(move || {
            let html = page.or_else(|path| files.page(&path))?;
            prepare(&html, &files)
        })
        .await
        .map_err(|error| error.to_string())??;

        let width = input["width"]
            .as_u64()
            .unwrap_or(WIDTH)
            .clamp(MIN_WIDTH, MAX_WIDTH);
        let operation = Operation::Render {
            html: prepared.html,
            width: width as u32,
            color_scheme: match text(input, "appearance") {
                "light" => ColorScheme::Light,
                _ => ColorScheme::Dark,
            },
        };
        let answer = self
            .previews
            .request(thread, None, operation, TIMEOUT)
            .await?;
        let drawn =
            serde_json::from_value::<Rendered>(answer).map_err(|_| super::preview::malformed())?;
        let (png, screenshot) = super::preview::png(Some(drawn.screenshot))?;
        let mut said = json!({
            "width": width,
            "contentHeight": drawn.content_height,
            "capturedHeight": drawn.captured_height,
            "consoleMessages": drawn.console_messages,
            "screenshot": screenshot,
        });
        if !prepared.missing.is_empty() {
            said["missingImages"] = prepared.missing.into();
        }
        Ok(super::preview::with_picture(said, &png))
    }
}

impl Files {
    /// The page at `path`: a file that is one, by its name and by what it holds,
    /// under no second name.
    fn page(&self, path: &str) -> Result<String, String> {
        let unreadable = || {
            format!(
                "{path} is not a readable HTML document. Pass an absolute path to a regular .html file that starts with <!doctype html> or <html>, or pass html instead."
            )
        };
        let real = self.real(Path::new(path)).ok_or_else(unreadable)?;
        let named = real.extension().is_some_and(|extension| {
            ["html", "htm"]
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        });
        if !named {
            return Err(unreadable());
        }
        let (file, metadata) = open(&real).ok_or_else(unreadable)?;
        // Any file could have an .html name through a second link to it.
        if metadata.nlink() != 1 {
            return Err(unreadable());
        }
        let mut bytes = Vec::new();
        file.take(MAX_PAGE + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| unreadable())?;
        if bytes.len() as u64 > MAX_PAGE {
            return Err(format!(
                "{path} is {}; a page must be at most {}.",
                mib(metadata.len()),
                mib(MAX_PAGE)
            ));
        }
        let html = String::from_utf8_lossy(&bytes).into_owned();
        let start = html.trim_start_matches('\u{feff}').trim_start();
        let starts = ["<!doctype html", "<html"].iter().any(|opening| {
            start
                .get(..opening.len())
                .is_some_and(|found| found.eq_ignore_ascii_case(opening))
                && start[opening.len()..]
                    .starts_with(|next: char| next.is_whitespace() || next == '>')
        });
        starts.then_some(html).ok_or_else(unreadable)
    }

    /// The image a page names `path`, or none for what is no image this agent
    /// may have read. It is not told which.
    fn image(&self, path: &str) -> Result<Option<Vec<u8>>, String> {
        // As it is written first, since a file's name may hold a `%`.
        let decoded = url::Url::parse(&format!("file://{path}"))
            .ok()
            .and_then(|url| url.to_file_path().ok());
        let opened = std::iter::once(PathBuf::from(path))
            .chain(decoded)
            .find_map(|path| open(&self.real(&path)?));
        let Some((file, metadata)) = opened else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        if file.take(MAX_IMAGE + 1).read_to_end(&mut bytes).is_err() || !scan::is_image(&bytes) {
            return Ok(None);
        }
        if bytes.len() as u64 > MAX_IMAGE {
            return Err(format!(
                "{path} is {}; each local image must be at most {}.",
                mib(metadata.len()),
                mib(MAX_IMAGE)
            ));
        }
        Ok(Some(bytes))
    }

    /// `path` with its links followed, when this agent may have it read.
    fn real(&self, path: &Path) -> Option<PathBuf> {
        if !path.is_absolute() {
            return None;
        }
        let real = std::fs::canonicalize(path).ok()?;
        let inside = match &self.within {
            Some(folder) => real.starts_with(std::fs::canonicalize(folder).ok()?),
            None => true,
        };
        (inside && !self.server.is_internal(real.to_str()?)).then_some(real)
    }
}

/// The regular file at `real`, not one a link put there since, and without
/// waiting on a pipe.
fn open(real: &Path) -> Option<(std::fs::File, std::fs::Metadata)> {
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits() as i32)
        .open(real)
        .ok()?;
    let metadata = file.metadata().ok()?;
    // A folder on the way may have become a link as well.
    let still = std::fs::canonicalize(real).is_ok_and(|now| now == real);
    (metadata.is_file() && still).then_some((file, metadata))
}

/// Checks `html` and puts the images it names by path in it.
fn prepare(html: &str, files: &Files) -> Result<Prepared, String> {
    if let Some(found) = scan::viewport_height(html) {
        return Err(format!(
            "The page uses a viewport height unit ({found}). The frame grows to fit the page, so a size that follows the viewport makes it grow again and again. Let content set the height, or use fixed pixel heights."
        ));
    }
    let images = scan::local_images(html);
    let mut inlined: HashMap<&str, Option<String>> = HashMap::new();
    let mut missing = Vec::new();
    let mut page = String::with_capacity(html.len());
    let mut at = 0;
    for image in &images {
        let path = image.path.as_str();
        if !inlined.contains_key(path) {
            let data = files.image(path)?.map(|bytes| {
                let mime = scan::mime(path).unwrap_or("application/octet-stream");
                format!("data:{mime};base64,{}", STANDARD.encode(bytes))
            });
            if data.is_none() {
                missing.push(path.to_owned());
            }
            inlined.insert(path, data);
        }
        if let Some(Some(data)) = inlined.get(path) {
            page.push_str(&html[at..image.at.start]);
            page.push_str(data);
            at = image.at.end;
        }
        fits(page.len() + html.len() - at)?;
    }
    page.push_str(&html[at..]);
    fits(page.len())?;
    Ok(Prepared {
        html: page,
        missing,
    })
}

fn fits(bytes: usize) -> Result<(), String> {
    let bytes = bytes as u64;
    if bytes <= MAX_PAGE {
        return Ok(());
    }
    Err(format!(
        "With its images in it the page is at least {}; the limit is {}. Use smaller images.",
        mib(bytes),
        mib(MAX_PAGE)
    ))
}

fn mib(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / MIB as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Place {
        _base: tempfile::TempDir,
        root: PathBuf,
        folder: PathBuf,
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nimage";

    fn place() -> Place {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().canonicalize().unwrap();
        let folder = root.join("project");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(root.join("state/secrets")).unwrap();
        Place {
            _base: base,
            root,
            folder,
        }
    }

    impl Place {
        fn files(&self, full: bool) -> Files {
            Files {
                within: (!full).then(|| self.folder.clone()),
                server: ServerPaths::own(&self.root, &self.root.join("state")),
            }
        }

        fn write(&self, path: &str, bytes: &[u8]) -> String {
            let path = self.root.join(path);
            std::fs::write(&path, bytes).unwrap();
            path.to_string_lossy().into_owned()
        }
    }

    #[test]
    fn a_page_gets_only_the_images_its_thread_may_read() {
        let place = place();
        let cat = place.write("project/a cat.png", PNG);
        let outside = place.write("outside.png", PNG);
        let key = place.write("project/key.png", b"-----BEGIN PRIVATE KEY-----");
        let internal = place.write("state/secrets/x.png", PNG);
        let link = place.folder.join("link.png");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let link = link.to_string_lossy();
        let page = |path: &str| format!("<img src=\"{path}\">");
        let got = |path: &str, full: bool| {
            let prepared = prepare(&page(path), &place.files(full)).unwrap();
            let inlined = prepared.html
                == format!(
                    "<img src=\"data:image/png;base64,{}\">",
                    STANDARD.encode(PNG)
                );
            let missing = prepared.missing == [path] && prepared.html == page(path);
            assert!(inlined != missing, "{prepared:?}");
            inlined
        };
        assert!(got(&cat, false));
        assert!(got(&cat.replace(' ', "%20"), false));
        assert!(!got(&outside, false));
        assert!(!got(&link, false));
        assert!(got(&outside, true));
        assert!(got(&link, true));
        for full in [false, true] {
            assert!(!got(&key, full));
            assert!(!got(&internal, full));
        }
    }

    #[test]
    fn a_page_is_read_only_from_a_file_that_is_one() {
        let place = place();
        let files = place.files(true);
        let page = place.write("project/page.html", b"\n<!DOCTYPE html><p>a");
        assert_eq!(files.page(&page).unwrap(), "\n<!DOCTYPE html><p>a");

        let secret = place.write("project/.env", b"<html>");
        let refused = [
            place.write("project/env.html", b"TOKEN=1"),
            place.write("project/tag.html", b"<htmlx>"),
            place.write("state/secrets/page.html", b"<html>"),
            secret.clone(),
            "page.html".to_owned(),
            place.folder.to_string_lossy().into_owned(),
        ];
        for path in refused {
            assert!(files.page(&path).is_err(), "{path}");
        }
        let link = place.folder.join("soft.html");
        std::os::unix::fs::symlink(&secret, &link).unwrap();
        assert!(files.page(&link.to_string_lossy()).is_err());
        std::fs::hard_link(&page, place.folder.join("hard.html")).unwrap();
        assert!(files.page(&page).is_err());
    }

    #[test]
    fn a_page_stays_within_its_size_however_often_it_names_an_image() {
        let place = place();
        let files = place.files(false);
        let mut big = PNG.to_vec();
        big.resize(9 * MIB as usize, 0);
        let big = place.write("project/big.png", &big);
        let image = format!("<img src=\"{big}\">");
        assert!(prepare(&image.repeat(2), &files).is_ok());
        assert!(prepare(&image.repeat(3), &files).is_err());

        let mut huge = PNG.to_vec();
        huge.resize(MAX_IMAGE as usize + 1, 0);
        let huge = place.write("project/huge.png", &huge);
        assert!(prepare(&format!("<img src='{huge}'>"), &files).is_err());
        assert!(prepare("<p style=\"height:100vh\">", &files).is_err());
    }
}
