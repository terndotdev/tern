//! Where a file a link names opens in tern, and reading one from this Mac.
//!
//! The server reads a file as text only inside the thread's folder
//! (`projects.readFile`), but serves media anywhere on its machine through a
//! signed `media-file` asset URL, as upstream's `mediaFileReference` in
//! `upstream/packages/client-runtime/src/mediaReference.ts` and
//! `workspaceAssetResource` in `apps/web/src/components/files/filePreviewMode.ts`
//! choose. A file on this Mac needs neither: tern reads it here.

use std::io::Read;
use std::path::Path;

use tern_core::paths;
use tern_protocol::project::ReadFileFailure;

use crate::file_links::FileLink;

/// The most bytes of a file tern reads as text, as many as the server sends
/// before it cuts a file short (upstream's `PROJECT_READ_FILE_MAX_BYTES`).
pub const READ_MAX_BYTES: usize = 1024 * 1024;

/// What kind of media a file is, by its extension, as upstream's
/// `hostPreviewMimeTypeFromExtension` sorts the files the server serves as
/// media.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    /// A picture the image viewer draws.
    Image,
    /// A picture the image viewer cannot draw, such as HEIC or AVIF.
    OtherImage,
    Video,
    Audio,
    Pdf,
    Html,
}

/// The kind of media at `path`, or `None` for a file that is not media. SVG
/// is not media here: the file panel draws it from its text, with its source
/// a toggle away.
pub fn media_kind(path: &str) -> Option<MediaKind> {
    let extension = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff" => MediaKind::Image,
        "avif" | "heic" | "heif" | "ico" => MediaKind::OtherImage,
        "avi" | "m4v" | "mkv" | "mov" | "mp4" | "ogv" | "webm" => MediaKind::Video,
        "mp3" | "wav" | "ogg" | "oga" | "flac" | "aac" | "m4a" | "opus" | "aiff" | "weba" => {
            MediaKind::Audio
        }
        "pdf" => MediaKind::Pdf,
        "htm" | "html" => MediaKind::Html,
        _ => return None,
    })
}

/// Whether `path`, absolute, lies inside `folder`, the thread's folder, as
/// upstream's `mediaFileReference` decides.
pub fn inside(path: &str, folder: Option<&str>) -> bool {
    folder.is_some_and(|folder| paths::is_inside(path, folder))
}

/// How tern opens a file a link names, when the user opens files in tern.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opening {
    /// In the image viewer, read from this Mac.
    ViewerHere,
    /// In the image viewer, from the server's media URL.
    ViewerFromServer,
    /// In the app macOS opens it with: media tern cannot show itself.
    DefaultApp,
    /// In the browser, from the server's media URL.
    BrowserFromServer,
    /// As a page in a browser tab of the panel, read from this Mac.
    TabHere,
    /// As a page in a browser tab of the panel, from where the server
    /// serves it.
    TabFromServer,
    /// In the file panel, read from this Mac.
    PanelHere,
    /// In the file panel, read by the server.
    PanelFromServer,
}

/// How to open `file`, which a link names, from a thread working in
/// `folder`. `here` says whether the server runs on this Mac and the file is
/// there, so tern can read it itself, and `browser_tab` whether the panel has
/// a browser tab on this platform.
///
/// An HTML file shows as a page in a browser tab. Without one, or when the
/// link names a line, which only the source has, it shows its source in the
/// file panel, as a Markdown file does for a line. It never leaves tern.
///
/// Other media goes to the image viewer or its own app, from this Mac or from
/// the server's media URL, which takes a file anywhere on the server's
/// machine. Text goes to the file panel, as [`source_opening`] says.
pub fn opening(file: &FileLink, folder: Option<&str>, here: bool, browser_tab: bool) -> Opening {
    match media_kind(&file.path) {
        Some(MediaKind::Html) if browser_tab && file.line.is_none() => {
            if here {
                Opening::TabHere
            } else {
                Opening::TabFromServer
            }
        }
        _ => files_tab_opening(&file.path, folder, here),
    }
}

/// How a Files tab opens the file at `path`: as [`opening`] does, except
/// that an HTML file shows its source in the file panel, whose header opens
/// it in a browser tab.
pub fn files_tab_opening(path: &str, folder: Option<&str>, here: bool) -> Opening {
    match (media_kind(path), here) {
        (None | Some(MediaKind::Html), _) => source_opening(path, folder, here),
        (Some(MediaKind::Image), true) => Opening::ViewerHere,
        (Some(MediaKind::Image), false) => Opening::ViewerFromServer,
        (Some(_), true) => Opening::DefaultApp,
        (Some(_), false) => Opening::BrowserFromServer,
    }
}

/// Where the file panel reads the file at `path` from: the server reads it
/// inside the thread's folder, and tern reads it from this Mac outside it,
/// where the server will not. Outside the folder on a remote server, the
/// server is still asked, and its refusal is what the user sees.
pub fn source_opening(path: &str, folder: Option<&str>, here: bool) -> Opening {
    if here && !inside(path, folder) {
        Opening::PanelHere
    } else {
        Opening::PanelFromServer
    }
}

/// What follows when the server would not read a file as text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Read it from this Mac instead: the server keeps to the thread's
    /// folder, but the file is here.
    ReadHere,
    /// Say it could not open, and why.
    Notice(Why),
}

/// Why a file could not open, in words the user reads, as upstream's
/// `filePreviewReadErrorMessage` puts the server's reasons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// A remote server reads only inside the thread's folder.
    OutsideOnRemote,
    /// It is a folder or a special file.
    NotAFile,
    /// It holds binary data, not text.
    NotText,
    /// It is missing or cannot be read.
    Unreadable,
    /// A reason tern does not know: the server's message says it.
    Other,
}

/// What follows when the server refused to read `path` for `failure`.
/// `on_this_mac` says whether the server runs on this Mac.
pub fn refused(failure: Option<ReadFileFailure>, path: &str, on_this_mac: bool) -> Refused {
    use ReadFileFailure::*;
    match failure {
        Some(WorkspacePathOutsideRoot | ResolvedPathOutsideRoot)
            if on_this_mac && paths::is_absolute(path) =>
        {
            Refused::ReadHere
        }
        Some(WorkspacePathOutsideRoot | ResolvedPathOutsideRoot) if !on_this_mac => {
            Refused::Notice(Why::OutsideOnRemote)
        }
        Some(PathNotFile) => Refused::Notice(Why::NotAFile),
        Some(BinaryFile) => Refused::Notice(Why::NotText),
        Some(OperationFailed) => Refused::Notice(Why::Unreadable),
        _ => Refused::Notice(Why::Other),
    }
}

/// Why a file on this Mac could not be read as text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadError {
    /// It holds binary data, not text.
    Binary,
    /// The system could not read it, with its reason.
    Io(String),
}

/// A file read from this Mac: its text, and whether it was cut short at
/// [`READ_MAX_BYTES`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadHere {
    pub contents: String,
    pub truncated: bool,
}

/// Reads the file at `path` from this Mac as text, at most
/// [`READ_MAX_BYTES`] of it.
pub fn read_here(path: &Path) -> Result<ReadHere, ReadError> {
    let file = std::fs::File::open(path).map_err(|error| ReadError::Io(error.to_string()))?;
    let mut bytes = Vec::new();
    file.take(READ_MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| ReadError::Io(error.to_string()))?;
    text(bytes)
}

/// `bytes` as text, cut at [`READ_MAX_BYTES`], as upstream's
/// `decodeFilePreviewText` decodes it: a NUL byte means binary, and a
/// character the cut splits is dropped.
fn text(mut bytes: Vec<u8>) -> Result<ReadHere, ReadError> {
    let truncated = bytes.len() > READ_MAX_BYTES;
    bytes.truncate(READ_MAX_BYTES);
    if bytes.contains(&0) {
        return Err(ReadError::Binary);
    }
    let contents = match String::from_utf8(bytes) {
        Ok(contents) => contents,
        // The cut split the last character: drop it.
        Err(error) if error.utf8_error().error_len().is_none() => {
            let valid = error.utf8_error().valid_up_to();
            let mut bytes = error.into_bytes();
            bytes.truncate(valid);
            String::from_utf8_lossy(&bytes).into_owned()
        }
        // Text that is not UTF-8 shows with what cannot be read replaced.
        Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
    };
    Ok(ReadHere {
        contents,
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_is_sorted_by_extension() {
        assert_eq!(media_kind("/a/shot.PNG"), Some(MediaKind::Image));
        assert_eq!(media_kind("/a/photo.heic"), Some(MediaKind::OtherImage));
        assert_eq!(media_kind("/a/clip.mov"), Some(MediaKind::Video));
        assert_eq!(media_kind("/a/voice.m4a"), Some(MediaKind::Audio));
        assert_eq!(media_kind("/a/report.pdf"), Some(MediaKind::Pdf));
        assert_eq!(media_kind("/a/index.html"), Some(MediaKind::Html));
        assert_eq!(media_kind("/a/logo.svg"), None);
        assert_eq!(media_kind("/a/main.rs"), None);
        assert_eq!(media_kind("/a/png"), None);
    }

    #[test]
    fn a_path_is_inside_a_folder_only_below_it() {
        let folder = Some("/work/app");
        assert!(inside("/work/app/src/main.rs", folder));
        assert!(inside("/work/app/./src/../README.md", folder));
        assert!(inside("/work/app/x", Some("/work/app/")));
        assert!(!inside("/work/app", folder));
        assert!(!inside("/work/app-other/x", folder));
        assert!(!inside("/work/app/../other/x", folder));
        assert!(!inside("/Volumes/tmp/shot.png", folder));
        assert!(!inside("/work/app/x", None));
        assert!(!inside("src/x", folder));
    }

    /// How a link to `path` opens from `/work/app` where the panel has a
    /// browser tab.
    fn linked(path: &str, here: bool) -> Opening {
        opening(&link(path, None), Some("/work/app"), here, true)
    }

    fn link(path: &str, line: Option<u32>) -> FileLink {
        FileLink {
            path: path.into(),
            line,
        }
    }

    #[test]
    fn a_link_to_an_html_file_stays_in_tern() {
        let folder = Some("/work/app");
        let page = "/work/app/site/index.html";
        let elsewhere = "/Volumes/tmp/report.HTM";
        for path in [page, elsewhere] {
            assert_eq!(linked(path, true), Opening::TabHere, "{path}");
            assert_eq!(linked(path, false), Opening::TabFromServer, "{path}");
        }
        // Without a browser tab its source shows, as for a line of it.
        for (line, browser_tab) in [(None, false), (Some(12), true), (Some(12), false)] {
            for (path, here, expected) in [
                (page, true, Opening::PanelFromServer),
                (page, false, Opening::PanelFromServer),
                (elsewhere, true, Opening::PanelHere),
                (elsewhere, false, Opening::PanelFromServer),
            ] {
                assert_eq!(
                    opening(&link(path, line), folder, here, browser_tab),
                    expected,
                    "{path} {line:?} {here} {browser_tab}"
                );
            }
        }
    }

    #[test]
    fn a_files_tab_shows_an_html_file_in_the_panel() {
        let folder = Some("/work/app");
        let page = "/work/app/site/index.html";
        let elsewhere = "/Volumes/tmp/report.htm";
        // A Files tab reads its source, from the server inside the folder
        // and from this Mac outside it.
        assert_eq!(
            files_tab_opening(page, folder, true),
            Opening::PanelFromServer
        );
        assert_eq!(
            files_tab_opening(page, folder, false),
            Opening::PanelFromServer
        );
        assert_eq!(
            files_tab_opening(elsewhere, folder, true),
            Opening::PanelHere
        );
        // Other files open from a Files tab as from a link.
        for (path, here) in [
            ("/work/app/a.png", true),
            ("/work/app/a.png", false),
            ("/work/app/clip.mp4", true),
            ("/work/app/report.pdf", false),
            ("/work/app/main.rs", true),
        ] {
            assert_eq!(
                files_tab_opening(path, folder, here),
                linked(path, here),
                "{path}"
            );
        }
    }

    #[test]
    fn media_opens_from_this_mac_or_the_server() {
        let outside = "/Volumes/tmp/scratchpad/shots/x.png";
        assert_eq!(linked(outside, true), Opening::ViewerHere);
        assert_eq!(linked(outside, false), Opening::ViewerFromServer);
        assert_eq!(linked("/work/app/a.png", false), Opening::ViewerFromServer);
        assert_eq!(linked("/tmp/clip.mp4", true), Opening::DefaultApp);
        assert_eq!(linked("/tmp/report.pdf", false), Opening::BrowserFromServer);
        assert_eq!(linked("/tmp/photo.heic", true), Opening::DefaultApp);
    }

    #[test]
    fn text_outside_the_folder_is_read_here_when_it_can_be() {
        assert_eq!(linked("/tmp/notes.txt", true), Opening::PanelHere);
        assert_eq!(linked("/tmp/notes.txt", false), Opening::PanelFromServer);
        assert_eq!(
            linked("/work/app/src/main.rs", true),
            Opening::PanelFromServer
        );
        assert_eq!(linked("/tmp/logo.svg", true), Opening::PanelHere);
        assert_eq!(
            opening(&link("/tmp/notes.txt", None), None, true, true),
            Opening::PanelHere
        );
    }

    #[test]
    fn a_file_the_server_keeps_out_is_read_here_or_explained() {
        use ReadFileFailure::*;
        let path = "/tmp/notes.txt";
        let outside = Some(WorkspacePathOutsideRoot);
        assert_eq!(refused(outside, path, true), Refused::ReadHere);
        assert_eq!(
            refused(Some(ResolvedPathOutsideRoot), path, true),
            Refused::ReadHere
        );
        assert_eq!(
            refused(outside, path, false),
            Refused::Notice(Why::OutsideOnRemote)
        );
        assert_eq!(
            refused(outside, "notes.txt", true),
            Refused::Notice(Why::Other)
        );
        assert_eq!(
            refused(Some(OperationFailed), path, true),
            Refused::Notice(Why::Unreadable)
        );
        assert_eq!(
            refused(Some(BinaryFile), path, false),
            Refused::Notice(Why::NotText)
        );
        assert_eq!(
            refused(Some(PathNotFile), path, false),
            Refused::Notice(Why::NotAFile)
        );
        assert_eq!(refused(None, path, false), Refused::Notice(Why::Other));
    }

    #[test]
    fn text_read_here_is_cut_short_and_binary_is_refused() {
        assert_eq!(
            text(b"hello".to_vec()),
            Ok(ReadHere {
                contents: "hello".into(),
                truncated: false
            })
        );
        assert_eq!(text(b"a\0b".to_vec()), Err(ReadError::Binary));

        let mut long = vec![b'a'; READ_MAX_BYTES - 1];
        long.extend("é".as_bytes());
        let read = text(long).unwrap();
        assert!(read.truncated);
        assert_eq!(read.contents.len(), READ_MAX_BYTES - 1);
    }
}
