//! Preparing images and files to send with a message.
//!
//! The limits are upstream's, from `chatAttachment.ts`.

use std::sync::Arc;

use base64::Engine;
use tern_protocol::attachments::{Attachment, FileUpload, ImageUpload};

use tern_l10n::Locale;

/// The largest image a provider takes.
pub const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
/// The largest other file.
pub const MAX_FILE_BYTES: u64 = 50 * 1024 * 1024;
/// The most attachments in one message.
pub const MAX_ATTACHMENTS: usize = 100;
/// The most image bytes in one message.
pub const MAX_TOTAL_IMAGE_BYTES: u64 = 80 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AttachError {
    #[error("{0} is larger than 10 MiB, the most an image can be")]
    TooLarge(String),
    #[error("{0} is larger than 50 MiB")]
    FileTooLarge(String),
    #[error("{0} is empty")]
    Empty(String),
    #[error("{0} could not be read")]
    Unreadable(String),
    #[error("{0} is not an image type a provider takes; attach GIF, JPEG, PNG or WebP images")]
    Unsupported(String),
    #[error("a message takes up to 100 attachments")]
    TooMany,
    #[error("images can total up to 80 MiB per message")]
    TooMuch,
}

/// The image type a file name says, among those providers take.
fn image_type(name: &str) -> Option<&'static str> {
    match extension(name)?.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

/// The type a file name says for a file that is not such an image.
fn file_type(name: &str) -> &'static str {
    match extension(name).as_deref() {
        Some("pdf") => "application/pdf",
        Some("json") => "application/json",
        Some("csv") => "text/csv",
        Some("html" | "htm") => "text/html",
        Some("md" | "markdown") => "text/markdown",
        Some(
            "txt" | "log" | "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "swift" | "go" | "toml"
            | "yaml" | "yml" | "sh" | "c" | "h" | "cpp" | "css",
        ) => "text/plain",
        Some("zip") => "application/zip",
        Some("svg") => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

fn extension(name: &str) -> Option<String> {
    Some(name.rsplit_once('.')?.1.to_ascii_lowercase())
}

/// Whether a file named `name` is a photo no provider takes, which upstream
/// converts in the browser and tern turns away.
fn unsupported_image(name: &str) -> bool {
    matches!(extension(name).as_deref(), Some("heic" | "heif"))
}

/// Whether a file named `name` goes as an image, or would if a provider took
/// its type.
pub fn is_image(name: &str) -> bool {
    image_type(name).is_some() || unsupported_image(name)
}

/// The extension for an image of `mime_type`, such as a pasted one, among
/// those providers take.
pub fn image_extension(mime_type: &str) -> Option<&'static str> {
    match mime_type {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        _ => None,
    }
}

/// The type of the image in `bytes`, from its first bytes, among those
/// providers take.
pub fn sniff_image(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// An attachment's size as the composer shows it: "332 KB", "1.2 MB".
///
/// Ported from `formatAttachmentSize` in
/// `upstream/packages/client-runtime/src/state/attachments.ts`.
pub fn format_size(bytes: u64, locale: Locale) -> String {
    if bytes == 0 {
        return match locale {
            Locale::English => "0 bytes".into(),
            Locale::Korean => "0바이트".into(),
        };
    }
    let kilobytes = bytes.div_ceil(1024).max(1);
    // The unit is picked after rounding, so 1023.5 KB reads "1.0 MB", not "1024 KB".
    if kilobytes >= 1024 {
        format!("{:.1} MB", bytes as f64 / (1024. * 1024.))
    } else {
        format!("{kilobytes} KB")
    }
}

/// What a file named `name` that holds `bytes` goes as: an image the provider
/// sees, or a file the agent reads. It is shared, as the composer, a draft and
/// a message on its way may each have it.
pub fn attach(name: &str, bytes: Vec<u8>) -> Result<Arc<Attachment>, AttachError> {
    encode(name, bytes).map(Arc::new)
}

fn encode(name: &str, bytes: Vec<u8>) -> Result<Attachment, AttachError> {
    if unsupported_image(name) {
        return Err(AttachError::Unsupported(name.to_owned()));
    }
    if image_type(name).is_some() {
        return image(name, &bytes).map(Attachment::Image);
    }
    let size = bytes.len() as u64;
    if size == 0 {
        return Err(AttachError::Empty(name.to_owned()));
    }
    if size > MAX_FILE_BYTES {
        return Err(AttachError::FileTooLarge(name.to_owned()));
    }
    Ok(Attachment::File(FileUpload {
        name: name.to_owned(),
        mime_type: file_type(name).to_owned(),
        bytes,
    }))
}

/// The upload for an image file named `name` that holds `bytes`.
fn image(name: &str, bytes: &[u8]) -> Result<ImageUpload, AttachError> {
    let mime_type = image_type(name).unwrap_or("image/png");
    let size = bytes.len() as u64;
    if size > MAX_IMAGE_BYTES {
        return Err(AttachError::TooLarge(name.to_owned()));
    }
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    Ok(ImageUpload {
        name: name.to_owned(),
        mime_type: mime_type.to_owned(),
        size_bytes: size,
        data_url: format!("data:{mime_type};base64,{data}"),
    })
}

/// Whether `next` can join what is already attached.
pub fn check_more<'a>(
    attached: impl IntoIterator<Item = &'a Attachment>,
    next: &'a Attachment,
) -> Result<(), AttachError> {
    let mut count = 0;
    let mut images = 0;
    for attachment in attached.into_iter().chain([next]) {
        count += 1;
        if matches!(attachment, Attachment::Image(_)) {
            images += attachment.size_bytes();
        }
    }
    // `next` is counted too.
    if count > MAX_ATTACHMENTS {
        return Err(AttachError::TooMany);
    }
    if images > MAX_TOTAL_IMAGE_BYTES {
        return Err(AttachError::TooMuch);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image_of(attachment: Attachment) -> ImageUpload {
        match attachment {
            Attachment::Image(image) => image,
            other => panic!("expected an image, got {other:?}"),
        }
    }

    #[test]
    fn encodes_an_image_as_a_data_url() {
        let upload = image_of(encode("Shot.PNG", b"abc".to_vec()).unwrap());
        assert_eq!(upload.mime_type, "image/png");
        assert_eq!(upload.size_bytes, 3);
        assert_eq!(upload.data_url, "data:image/png;base64,YWJj");
        let jpeg = image_of(encode("photo.jpeg", b"x".to_vec()).unwrap());
        assert_eq!(jpeg.mime_type, "image/jpeg");
    }

    #[test]
    fn any_other_file_goes_as_a_file() {
        let Ok(Attachment::File(notes)) = encode("notes.md", b"# hi".to_vec()) else {
            panic!("expected a file");
        };
        assert_eq!(notes.mime_type, "text/markdown");
        let Ok(Attachment::File(blob)) = encode("noextension", b"x".to_vec()) else {
            panic!("expected a file");
        };
        assert_eq!(blob.mime_type, "application/octet-stream");
    }

    #[test]
    fn refuses_what_is_too_big_or_empty() {
        let big = vec![0; MAX_IMAGE_BYTES as usize + 1];
        assert_eq!(
            encode("big.png", big),
            Err(AttachError::TooLarge("big.png".into()))
        );
        let huge = vec![0; MAX_FILE_BYTES as usize + 1];
        assert_eq!(
            encode("huge.zip", huge),
            Err(AttachError::FileTooLarge("huge.zip".into()))
        );
        assert_eq!(
            encode("empty.txt", Vec::new()),
            Err(AttachError::Empty("empty.txt".into()))
        );
    }

    #[test]
    fn photos_no_provider_takes_are_turned_away() {
        assert!(is_image("IMG_0001.HEIC"));
        assert_eq!(
            encode("IMG_0001.HEIC", b"x".to_vec()),
            Err(AttachError::Unsupported("IMG_0001.HEIC".into()))
        );
        // Other image types a provider cannot see still go, as files.
        assert!(!is_image("scan.tiff"));
        assert!(matches!(
            encode("scan.tiff", b"x".to_vec()),
            Ok(Attachment::File(_))
        ));
    }

    #[test]
    fn knows_an_image_by_its_first_bytes() {
        assert_eq!(sniff_image(b"\x89PNG\r\n\x1a\nrest"), Some("image/png"));
        assert_eq!(sniff_image(&[0xff, 0xd8, 0xff, 0xe0]), Some("image/jpeg"));
        assert_eq!(sniff_image(b"GIF89a..."), Some("image/gif"));
        assert_eq!(sniff_image(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(sniff_image(b"II*\0"), None);
        assert_eq!(image_extension("image/jpeg"), Some("jpg"));
        assert_eq!(image_extension("image/tiff"), None);
    }

    #[test]
    fn sizes_read_as_upstream_shows_them() {
        assert_eq!(format_size(0, Locale::English), "0 bytes");
        assert_eq!(format_size(0, Locale::Korean), "0바이트");
        assert_eq!(format_size(1, Locale::English), "1 KB");
        assert_eq!(format_size(339_968, Locale::English), "332 KB");
        assert_eq!(format_size(339_969, Locale::English), "333 KB");
        // Rounding up to 1024 KB reads as megabytes.
        assert_eq!(format_size(1024 * 1024 - 1, Locale::English), "1.0 MB");
        assert_eq!(format_size(1_258_291, Locale::Korean), "1.2 MB");
    }

    #[test]
    fn a_message_has_room_for_so_many_attachments() {
        let one = encode("a.png", b"x".to_vec()).unwrap();
        assert_eq!(check_more(&[], &one), Ok(()));
        let full = vec![one.clone(); MAX_ATTACHMENTS];
        assert_eq!(check_more(&full, &one), Err(AttachError::TooMany));

        let mut heavy = image_of(one.clone());
        heavy.size_bytes = MAX_IMAGE_BYTES;
        let eight = vec![Attachment::Image(heavy); 8];
        assert_eq!(check_more(&eight, &one), Err(AttachError::TooMuch));
        // Files do not count toward the image total.
        let file = encode("big.log", vec![0; 1024]).unwrap();
        assert_eq!(check_more(&eight[..7], &file), Ok(()));
    }
}
