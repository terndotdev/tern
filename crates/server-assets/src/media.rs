//! What kind of media a file is, as upstream's shared code sorts it: image extensions by type
//! (`imageMime.ts`), the types a preview serves by extension (`filePreview.ts`,
//! `mediaPreview.ts`, `video.ts`), SVG uploads (`image.ts`), and image sizes read from a
//! file's first bytes (`imageDimensions.ts`).

use std::collections::BTreeMap;
use std::sync::LazyLock;

use serde::Deserialize;

/// What Effect's MIME table answers, recorded by `scripts/record-own-baseline.ts`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Recorded {
    extension_by_type: BTreeMap<String, String>,
    bin_type: String,
}

static RECORDED: LazyLock<Recorded> = LazyLock::new(|| {
    #[expect(
        clippy::expect_used,
        reason = "the embedded JSON has an extensionByType object of string values and a string binType, matching Recorded"
    )]
    let recorded = serde_json::from_str(include_str!("baseline/image-extensions.json"))
        .expect("the recorded MIME table reads");
    recorded
});

/// `IMAGE_EXTENSION_BY_MIME_TYPE`.
const IMAGE_EXTENSION_BY_TYPE: &[(&str, &str)] = &[
    ("image/avif", ".avif"),
    ("image/bmp", ".bmp"),
    ("image/gif", ".gif"),
    ("image/heic", ".heic"),
    ("image/heif", ".heif"),
    ("image/jpeg", ".jpg"),
    ("image/jpg", ".jpg"),
    ("image/png", ".png"),
    ("image/svg+xml", ".svg"),
    ("image/tiff", ".tiff"),
    ("image/webp", ".webp"),
];

/// `MediaType.normalize`.
fn normalize_media_type(content_type: &str) -> String {
    let normalized = tern_server_wire::schema::js_trim(&content_type.to_lowercase()).to_owned();
    match normalized.find(';') {
        Some(at) => tern_server_wire::schema::js_trim(&normalized[..at]).to_owned(),
        None => normalized,
    }
}

/// `inferImageExtension`: the extension an image of `mime_type` is stored with.
pub fn infer_image_extension(mime_type: &str, file_name: Option<&str>) -> String {
    let key = mime_type.to_lowercase();
    if let Some((_, extension)) = IMAGE_EXTENSION_BY_TYPE
        .iter()
        .find(|(known, _)| *known == key)
    {
        return (*extension).to_owned();
    }
    // `Mime.getExtension` gives a type's first extension; only safe ones are kept, and the
    // recorded table holds just those.
    if let Some(extension) = RECORDED
        .extension_by_type
        .get(&normalize_media_type(mime_type))
    {
        return extension.clone();
    }
    let name = tern_server_wire::schema::js_trim(file_name.unwrap_or(""));
    let from_name = name
        .rfind('.')
        .map(|dot| &name[dot + 1..])
        .filter(|extension| {
            (1..=8).contains(&extension.len())
                && extension.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
        .map(|extension| format!(".{}", extension.to_ascii_lowercase()))
        .unwrap_or_default();
    if super::names::SAFE_IMAGE_EXTENSIONS.contains(&from_name.as_str()) {
        return from_name;
    }
    ".bin".to_owned()
}

/// `Mime.getType` for a stored attachment's path: only `.bin` reaches it, since every other
/// extension an attachment is stored with has a preview type.
pub fn stored_type(path: &str) -> Option<&'static str> {
    let recorded: &'static Recorded = &RECORDED;
    path.to_ascii_lowercase()
        .ends_with(".bin")
        .then_some(recorded.bin_type.as_str())
}

/// `GENERIC_MIME_TYPES`.
const GENERIC_TYPES: &[&str] = &[
    "application/octet-stream",
    "binary/octet-stream",
    "application/unknown",
    "video/mp2t",
    "video/vnd.dlna.mpeg-tts",
];

/// The first part of a MIME type, trimmed and lowercased (`split(";", 1)[0].trim()`).
fn essence(mime_type: &str) -> String {
    let first = mime_type.split(';').next().unwrap_or("");
    tern_server_wire::schema::js_trim(first).to_lowercase()
}

/// `isSvgAttachment`.
pub fn is_svg_attachment(name: &str, mime_type: &str) -> bool {
    let mime_type = essence(mime_type);
    mime_type == "image/svg+xml"
        || ((mime_type.is_empty() || GENERIC_TYPES.contains(&mime_type.as_str()))
            && name.to_ascii_lowercase().ends_with(".svg"))
}

const VIDEO_TYPE_BY_EXTENSION: &[(&str, &str)] = &[
    ("avi", "video/x-msvideo"),
    ("m4v", "video/mp4"),
    ("mkv", "video/x-matroska"),
    ("mov", "video/quicktime"),
    ("mp4", "video/mp4"),
    ("ogv", "video/ogg"),
    ("webm", "video/webm"),
];

/// `videoMimeType` for a name with no type.
fn video_type_by_name(name: &str) -> Option<&'static str> {
    let dot = name.rfind('.')?;
    let extension = name[dot + 1..].to_lowercase();
    VIDEO_TYPE_BY_EXTENSION
        .iter()
        .find(|(known, _)| *known == extension)
        .map(|(_, mime_type)| *mime_type)
}

const IMAGE_TYPE_BY_EXTENSION: &[(&str, &str)] = &[
    (".avif", "image/avif"),
    (".bmp", "image/bmp"),
    (".heic", "image/heic"),
    (".heif", "image/heif"),
    (".gif", "image/gif"),
    (".ico", "image/x-icon"),
    (".jpeg", "image/jpeg"),
    (".jpg", "image/jpeg"),
    (".png", "image/png"),
    (".svg", "image/svg+xml"),
    (".tif", "image/tiff"),
    (".tiff", "image/tiff"),
    (".webp", "image/webp"),
];

const AUDIO_TYPE_BY_EXTENSION: &[(&str, &str)] = &[
    (".mp3", "audio/mpeg"),
    (".wav", "audio/wav"),
    (".ogg", "audio/ogg"),
    (".oga", "audio/ogg"),
    (".flac", "audio/flac"),
    (".aac", "audio/aac"),
    (".m4a", "audio/mp4"),
    (".opus", "audio/ogg"),
    (".aiff", "audio/aiff"),
    (".webm-audio", "audio/webm"),
    (".weba", "audio/webm"),
];

/// The browser documents, fonts, archives and office documents a preview serves.
const OTHER_TYPE_BY_EXTENSION: &[(&str, &str)] = &[
    (".htm", "text/html"),
    (".html", "text/html"),
    (".pdf", "application/pdf"),
    (".ttf", "font/ttf"),
    (".otf", "font/otf"),
    (".woff", "font/woff"),
    (".woff2", "font/woff2"),
    (".zip", "application/zip"),
    (".jar", "application/java-archive"),
    (".tar", "application/x-tar"),
    (".gz", "application/gzip"),
    (".tgz", "application/gzip"),
    (".sqlite", "application/vnd.sqlite3"),
    (".sqlite3", "application/vnd.sqlite3"),
    (".db", "application/vnd.sqlite3"),
    (
        ".docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    ),
    (
        ".xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ),
    (
        ".pptx",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    ),
    (".odt", "application/vnd.oasis.opendocument.text"),
    (".ods", "application/vnd.oasis.opendocument.spreadsheet"),
    (".odp", "application/vnd.oasis.opendocument.presentation"),
    (".rtf", "application/rtf"),
    (".epub", "application/epub+zip"),
    (".ipynb", "application/x-ipynb+json"),
];

fn lookup(table: &[(&str, &'static str)], key: &str) -> Option<&'static str> {
    table
        .iter()
        .find(|(known, _)| *known == key)
        .map(|(_, mime_type)| *mime_type)
}

/// `hostPreviewMimeTypeFromExtension`: the type a file with `extension` (`.png`) is served as,
/// or `None` for one no preview shows.
pub fn host_preview_type(extension: &str) -> Option<&'static str> {
    let rest = extension.strip_prefix('.')?;
    let simple = |allow_dash: bool| {
        !rest.is_empty()
            && rest
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || (allow_dash && byte == b'-'))
    };
    if !simple(true) {
        return None;
    }
    let lower = extension.to_ascii_lowercase();
    if simple(false) {
        // `mediaMimeTypeFromExtension`.
        if let Some(found) = lookup(IMAGE_TYPE_BY_EXTENSION, &lower)
            .or_else(|| video_type_by_name(&format!("media{extension}")))
        {
            return Some(found);
        }
    }
    lookup(AUDIO_TYPE_BY_EXTENSION, &lower).or_else(|| lookup(OTHER_TYPE_BY_EXTENSION, &lower))
}

/// `IMAGE_DIMENSIONS_HEADER_BYTES`.
pub const DIMENSIONS_HEADER_BYTES: usize = 256 * 1024;

/// `readImageDimensions`: the width and height a PNG, GIF, WebP or JPEG header gives, both at
/// least one.
pub fn image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let (width, height) = png(bytes)
        .or_else(|| gif(bytes))
        .or_else(|| webp(bytes))
        .or_else(|| jpeg(bytes))?;
    (width > 0 && height > 0).then_some((width, height))
}

fn be16(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from(u16::from_be_bytes([
        *bytes.get(at)?,
        *bytes.get(at + 1)?,
    ])))
}

fn le16(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from(u16::from_le_bytes([
        *bytes.get(at)?,
        *bytes.get(at + 1)?,
    ])))
}

fn u16_in(bytes: &[u8], at: usize, little: bool) -> Option<u32> {
    if little {
        le16(bytes, at)
    } else {
        be16(bytes, at)
    }
}

fn u32_in(bytes: &[u8], at: usize, little: bool) -> Option<u32> {
    let word: [u8; 4] = bytes.get(at..at + 4)?.try_into().ok()?;
    Some(if little {
        u32::from_le_bytes(word)
    } else {
        u32::from_be_bytes(word)
    })
}

fn png(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || bytes[..4] != [0x89, 0x50, 0x4e, 0x47] || &bytes[12..16] != b"IHDR" {
        return None;
    }
    Some((u32_in(bytes, 16, false)?, u32_in(bytes, 20, false)?))
}

fn gif(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 10 || &bytes[..4] != b"GIF8" {
        return None;
    }
    Some((le16(bytes, 6)?, le16(bytes, 8)?))
}

fn webp(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 16 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return None;
    }
    match &bytes[12..16] {
        b"VP8 " if bytes.len() >= 30 => {
            Some((le16(bytes, 26)? & 0x3fff, le16(bytes, 28)? & 0x3fff))
        }
        b"VP8L" if bytes.len() >= 25 => {
            let packed = u32_in(bytes, 21, true)?;
            Some(((packed & 0x3fff) + 1, ((packed >> 14) & 0x3fff) + 1))
        }
        b"VP8X" if bytes.len() >= 30 => {
            let three = |at: usize| {
                u32::from(bytes[at])
                    | (u32::from(bytes[at + 1]) << 8)
                    | (u32::from(bytes[at + 2]) << 16)
            };
            Some((three(24) + 1, three(27) + 1))
        }
        _ => None,
    }
}

fn jpeg(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xff || bytes[1] != 0xd8 {
        return None;
    }
    let mut offset = 2;
    let mut rotated = false;
    while offset + 9 <= bytes.len() {
        if bytes[offset] != 0xff {
            return None;
        }
        let marker = bytes[offset + 1];
        if marker == 0xff {
            offset += 1;
            continue;
        }
        if (0xc0..=0xcf).contains(&marker) && marker != 0xc4 && marker != 0xc8 && marker != 0xcc {
            let height = be16(bytes, offset + 5)?;
            let width = be16(bytes, offset + 7)?;
            return Some(if rotated {
                (height, width)
            } else {
                (width, height)
            });
        }
        if marker == 0xd9 || marker == 0xda {
            return None;
        }
        if marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            offset += 2;
            continue;
        }
        let length = be16(bytes, offset + 2)? as usize;
        if marker == 0xe1 && !rotated {
            rotated = exif_swaps_axes(bytes, offset + 4, offset + 2 + length);
        }
        offset += 2 + length;
    }
    None
}

/// `exifOrientationSwapsAxes`. Where upstream's `DataView` would read past the bytes and throw,
/// this reads no rotation.
fn exif_swaps_axes(bytes: &[u8], start: usize, end: usize) -> bool {
    let end = end.min(bytes.len());
    if end < start + 14 || bytes.get(start..start + 4) != Some(b"Exif") {
        return false;
    }
    let tiff = start + 6;
    let little = bytes[tiff] == 0x49 && bytes[tiff + 1] == 0x49;
    if !little && !(bytes[tiff] == 0x4d && bytes[tiff + 1] == 0x4d) {
        return false;
    }
    let Some(ifd) = u32_in(bytes, tiff + 4, little).map(|at| tiff + at as usize) else {
        return false;
    };
    if ifd + 2 > end {
        return false;
    }
    let Some(entries) = u16_in(bytes, ifd, little) else {
        return false;
    };
    for index in 0..entries as usize {
        let entry = ifd + 2 + index * 12;
        if entry + 12 > end {
            return false;
        }
        if u16_in(bytes, entry, little) == Some(0x0112) {
            return u16_in(bytes, entry + 8, little).is_some_and(|value| (5..=8).contains(&value));
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_image_is_stored_with_the_extension_its_type_names() {
        assert_eq!(infer_image_extension("image/png", Some("a.jpg")), ".png");
        assert_eq!(infer_image_extension("IMAGE/JPEG", None), ".jpg");
        assert_eq!(infer_image_extension("image/tiff", None), ".tiff");
    }

    #[test]
    fn a_normalized_recorded_type_takes_precedence_over_the_filename() {
        assert_eq!(
            infer_image_extension(" ImAgE/PnG \t; q=1", Some("pic.jpg")),
            ".png"
        );
    }

    #[test]
    fn a_missing_recorded_type_falls_back_to_the_filename_or_bin() {
        assert_eq!(
            infer_image_extension("image/x-unknown", Some(" pic.ICO ")),
            ".ico"
        );
        assert_eq!(
            infer_image_extension("image/x-unknown", Some("pic.exe")),
            ".bin"
        );
        assert_eq!(
            infer_image_extension(" image/tiff; q=1", Some("pic.ICO")),
            ".ico"
        );
        assert_eq!(infer_image_extension("", None), ".bin");
    }

    #[test]
    fn only_bin_paths_use_the_recorded_stored_type() {
        assert_eq!(stored_type("/a/x.bin"), Some("application/octet-stream"));
        assert_eq!(stored_type("/a/x.BIN"), Some("application/octet-stream"));
        assert_eq!(stored_type("/a/x.png"), None);
        assert_eq!(stored_type("/a/x"), None);
    }

    #[test]
    fn previews_serve_media_documents_and_fonts_by_extension() {
        assert_eq!(host_preview_type(".PNG"), Some("image/png"));
        assert_eq!(host_preview_type(".mov"), Some("video/quicktime"));
        assert_eq!(host_preview_type(".webm-audio"), Some("audio/webm"));
        assert_eq!(host_preview_type(".pdf"), Some("application/pdf"));
        assert_eq!(host_preview_type(".txt"), None);
        assert_eq!(host_preview_type("png"), None);
    }

    #[test]
    fn an_svg_upload_is_named_as_one() {
        assert!(is_svg_attachment("draw", "image/svg+xml; charset=utf-8"));
        assert!(is_svg_attachment("draw.SVG", "application/octet-stream"));
        assert!(!is_svg_attachment("draw.svg", "text/plain"));
    }

    #[test]
    fn sizes_come_from_the_header() {
        let mut png = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13];
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&3_u32.to_be_bytes());
        png.extend_from_slice(&2_u32.to_be_bytes());
        assert_eq!(image_dimensions(&png), Some((3, 2)));
        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&[5, 0, 7, 0]);
        assert_eq!(image_dimensions(&gif), Some((5, 7)));
        // A JPEG frame header after an APP0 segment.
        let jpeg = [
            0xff, 0xd8, 0xff, 0xe0, 0, 4, 0, 0, 0xff, 0xc0, 0, 11, 8, 0, 20, 0, 30, 3, 0, 0,
        ];
        assert_eq!(image_dimensions(&jpeg), Some((30, 20)));
        assert_eq!(image_dimensions(b"not an image at all"), None);
    }
}
