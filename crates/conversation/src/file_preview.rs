//! Which files the file panel shows as a picture, as upstream's
//! `isWorkspaceImagePreviewPath` decides, and how big it rasterizes one.
//!
//! The panel gets a file as text from the server, so of upstream's image
//! extensions only SVG, which is text, can be drawn from what it gets.

use std::path::Path;

/// The most bytes of an SVG the panel draws, as many as the server sends
/// before it cuts a file short (upstream's `PROJECT_READ_FILE_MAX_BYTES`).
pub const MAX_PICTURE_BYTES: usize = 1024 * 1024;

/// The longest side, in pixels, the panel rasterizes a picture at. A
/// larger one is drawn smaller, so a huge canvas does not take hundreds of
/// megabytes.
pub const MAX_RASTER_SIDE: f32 = 4096.;

/// How many pixels a picture's point takes, so it stays sharp on Retina
/// screens.
const RASTER_SCALE: f32 = 2.;

/// The room left around a picture on each side, upstream's `p-4`.
pub const FIT_MARGIN: f32 = 16.;

/// How the panel first shows a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preview {
    /// As its text: it is not a picture.
    Source,
    /// As a picture, with its text a toggle away.
    Picture,
    /// As its text, though it is a picture, saying why.
    Unavailable(Unavailable),
}

/// Why a picture shows as its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unavailable {
    /// The server sent only its start.
    CutShort,
    /// It is more than [`MAX_PICTURE_BYTES`].
    TooLarge,
    /// Its text is not a picture that can be drawn.
    Broken,
}

/// Whether the file at `path` is a picture the panel can draw from its
/// text.
pub fn is_picture(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("svg"))
}

/// Whether the file at `path` is markdown the panel can show rendered, as
/// upstream's `isMarkdownPreviewFile` decides.
pub fn is_markdown(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            ["md", "mdx", "markdown", "mdown", "mkd"]
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

/// `markdown` with a leading YAML front matter block blanked, as upstream's
/// `maskMarkdownFrontmatter`, so the preview skips it instead of drawing a
/// rule and a heading. Its characters become spaces and its line breaks
/// stay.
pub fn mask_front_matter(markdown: &str) -> String {
    let body = markdown.strip_prefix('\u{feff}').unwrap_or(markdown);
    let skipped = markdown.len() - body.len();
    let Some(end) = front_matter_end(body) else {
        return markdown.to_owned();
    };
    let (block, rest) = markdown.split_at(skipped + end);
    let blanked: String = block
        .chars()
        .map(|character| match character {
            '\r' | '\n' => character,
            _ => ' ',
        })
        .collect();
    blanked + rest
}

/// Where a front matter block at the start of `text` ends: an opening
/// `---` line, then a `---` or `...` line, each with only spaces or tabs
/// after it.
fn front_matter_end(text: &str) -> Option<usize> {
    let mut lines = text.split_inclusive('\n');
    let first = lines.next()?;
    if !first.ends_with('\n')
        || first
            .trim_end_matches(['\r', '\n'])
            .trim_end_matches([' ', '\t'])
            != "---"
    {
        return None;
    }
    let mut at = first.len();
    for line in lines {
        let content = line.trim_end_matches(['\r', '\n']);
        let marker = content.trim_end_matches([' ', '\t']);
        if marker == "---" || marker == "..." {
            return Some(at + content.len());
        }
        at += line.len();
    }
    None
}

/// How the panel first shows the file at `path`, `len` bytes long as read,
/// and cut short by the server when `truncated`.
pub fn preview(path: &str, len: usize, truncated: bool) -> Preview {
    if !is_picture(path) {
        Preview::Source
    } else if truncated {
        Preview::Unavailable(Unavailable::CutShort)
    } else if len > MAX_PICTURE_BYTES {
        Preview::Unavailable(Unavailable::TooLarge)
    } else {
        Preview::Picture
    }
}

/// The pixels a picture `natural` points big is rasterized at: twice its
/// size, with the longest side at most [`MAX_RASTER_SIDE`], and never
/// zero. `None` when its size is not a real size.
pub fn raster_size(natural: (f32, f32)) -> Option<(u32, u32)> {
    let (width, height) = natural;
    if !(width.is_finite() && height.is_finite() && width > 0. && height > 0.) {
        return None;
    }
    let scale = RASTER_SCALE.min(MAX_RASTER_SIDE / width.max(height));
    let side = |length: f32| ((length * scale).round() as u32).max(1);
    Some((side(width), side(height)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_svg_files_are_pictures() {
        assert!(is_picture("assets/logo.svg"));
        assert!(is_picture("/tmp/ICON.SVG"));
        assert!(!is_picture("logo.png"));
        assert!(!is_picture("logo.svgz"));
        assert!(!is_picture("svg"));
        assert!(!is_picture("notes.svg.md"));
    }

    #[test]
    fn a_picture_shows_as_text_when_it_cannot_be_drawn_whole() {
        assert_eq!(preview("main.rs", 10, false), Preview::Source);
        assert_eq!(preview("main.rs", 10, true), Preview::Source);
        assert_eq!(preview("logo.svg", 10, false), Preview::Picture);
        assert_eq!(
            preview("logo.svg", MAX_PICTURE_BYTES, false),
            Preview::Picture
        );
        assert_eq!(
            preview("logo.svg", 10, true),
            Preview::Unavailable(Unavailable::CutShort)
        );
        assert_eq!(
            preview("logo.svg", MAX_PICTURE_BYTES + 1, false),
            Preview::Unavailable(Unavailable::TooLarge)
        );
    }

    #[test]
    fn markdown_files_are_known_by_extension() {
        assert!(is_markdown("README.md"));
        assert!(is_markdown("docs/Guide.MARKDOWN"));
        assert!(is_markdown("page.mdx"));
        assert!(!is_markdown("notes.txt"));
        assert!(!is_markdown("md"));
    }

    #[test]
    fn front_matter_is_blanked_and_keeps_its_lines() {
        let text = "---\ntitle: A\n---\n# Body\n";
        assert_eq!(mask_front_matter(text), "   \n        \n   \n# Body\n");
        assert_eq!(
            mask_front_matter("---\r\na: 1\r\n...\nrest"),
            "   \r\n    \r\n   \nrest"
        );
        // Only at the very start, and only once closed.
        assert_eq!(
            mask_front_matter("# T\n---\na\n---\n"),
            "# T\n---\na\n---\n"
        );
        assert_eq!(
            mask_front_matter("---\nnever closed\n"),
            "---\nnever closed\n"
        );
    }

    #[test]
    fn a_picture_rasterizes_at_twice_its_size_up_to_the_cap() {
        assert_eq!(raster_size((24., 16.)), Some((48, 32)));
        assert_eq!(raster_size((10_000., 5_000.)), Some((4096, 2048)));
        assert_eq!(raster_size((5_000., 0.1)), Some((4096, 1)));
        assert_eq!(raster_size((0., 10.)), None);
        assert_eq!(raster_size((f32::NAN, 10.)), None);
        assert_eq!(raster_size((f32::INFINITY, 10.)), None);
    }
}
