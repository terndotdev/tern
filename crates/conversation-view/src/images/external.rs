//! A file for the desktop image viewer, whose association depends on its extension.

use std::io;
use std::path::Path;

use gpui_kit::{Image, ImageFormat};

fn matches_format(path: &Path, format: ImageFormat) -> bool {
    let Some(extension) = path.extension().and_then(|ext| ext.to_str()) else {
        return false;
    };
    extension.eq_ignore_ascii_case(format.extension())
        || (format == ImageFormat::Jpeg && extension.eq_ignore_ascii_case("jpeg"))
        || (format == ImageFormat::Tiff && extension.eq_ignore_ascii_case("tif"))
}

pub(super) fn open(
    local: Option<&Path>,
    name: &str,
    image: &Image,
    launch: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    if let Some(path) = local.filter(|path| matches_format(path, image.format)) {
        return launch(path);
    }

    // An attachment name or URL can have an unrelated extension. Never let
    // it choose a program to run, or a path outside our temporary directory.
    let directory = tempfile::Builder::new().prefix("tern-image-").tempdir()?;
    let name = Path::new(name)
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.contains(':') && matches_format(Path::new(name), image.format))
        .map_or_else(
            || format!("image.{}", image.format.extension()),
            str::to_owned,
        );
    let path = directory.path().join(name);
    std::fs::write(&path, &image.bytes)?;
    launch(&path)?;
    // Launching can return before the viewer reads the file.
    let _ = directory.keep();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_local_image_keeps_its_path_and_extension() {
        let path = Path::new("local folder/사진 1.JPEG");
        let image = Image::from_bytes(ImageFormat::Jpeg, vec![]);
        open(Some(path), "", &image, |file| {
            assert_eq!(file, path);
            Ok(())
        })
        .unwrap();
        assert!(matches_format(Path::new("sample.tif"), ImageFormat::Tiff));
    }

    #[test]
    fn the_viewer_can_read_a_temporary_image_after_handoff() {
        let image = Image::from_bytes(ImageFormat::Png, vec![1, 2, 3]);
        for (local, name, expected) in [
            (None, "../그림 1.png", "그림 1.png"),
            (None, "image.png.cmd", "image.png"),
            (None, "other:stream.png", "image.png"),
            (Some(Path::new("other.exe")), "other.exe", "image.png"),
        ] {
            let mut file = None;
            open(local, name, &image, |path| {
                assert_eq!(path.file_name().unwrap(), expected);
                file = Some(path.to_owned());
                Ok(())
            })
            .unwrap();
            let path = file.unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), image.bytes);
            std::fs::remove_file(&path).unwrap();
            std::fs::remove_dir(path.parent().unwrap()).unwrap();
        }
    }

    #[test]
    fn a_failed_handoff_removes_the_copy_and_reports_failure() {
        let image = Image::from_bytes(ImageFormat::Png, vec![1]);
        let mut file = None;
        let result = open(None, "shot.png", &image, |path| {
            file = Some(path.to_owned());
            Err(io::ErrorKind::NotFound.into())
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::NotFound);
        assert!(!file.unwrap().exists());
    }
}
