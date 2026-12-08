//! Which workspace files preview as images, ported from `isWorkspaceImagePreviewPath` in
//! `packages/shared/src/mediaPreview.ts`.

/// `WORKSPACE_IMAGE_PREVIEW_EXTENSIONS`.
pub const WORKSPACE_IMAGE_PREVIEW_EXTENSIONS: &[&str] = &[
    ".avif", ".bmp", ".gif", ".ico", ".heic", ".heif", ".jpeg", ".jpg", ".png", ".svg", ".tif",
    ".tiff", ".webp",
];

/// `isWorkspaceImagePreviewPath`: whether the literal path ends in an image extension, in any
/// case.
pub fn is_workspace_image_preview_path(path: &str) -> bool {
    let literal_path = path.to_lowercase();
    WORKSPACE_IMAGE_PREVIEW_EXTENSIONS
        .iter()
        .any(|extension| literal_path.ends_with(extension))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_image_extensions_in_any_case_and_nothing_else() {
        for path in ["/repo/a.PNG", "shot.jpeg", "icon.Svg", "/x/y.tiff"] {
            assert!(is_workspace_image_preview_path(path), "{path}");
        }
        for path in ["/repo/a.png.txt", "notes.md", "png", "/repo/movie.mp4"] {
            assert!(!is_workspace_image_preview_path(path), "{path}");
        }
    }
}
