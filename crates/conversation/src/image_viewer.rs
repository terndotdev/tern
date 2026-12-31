//! The image viewer that opens over the window: which images it steps
//! through, how it fits, zooms and pans an image, when a click closes it,
//! and what an image's right-click menu offers.
//!
//! Ported from `ExpandedImageDialog.tsx` and `ZoomableImage.tsx` in
//! `upstream/apps/web/src/components/chat`, and from `MediaActions.tsx` in
//! `upstream/apps/web/src/components/media`.

use crate::file_links;
use tern_core::paths;

/// The most an image zooms past its fitted size, upstream's `MAX_ZOOM`.
pub const MAX_ZOOM: f32 = 8.;
/// How far an arrow key pans a zoomed image.
pub const PAN_STEP: f32 = 40.;
/// How far a press on the image moves before it pans instead of clicking.
pub const DRAG_SLOP: f32 = 4.;
/// What `+` and `-` zoom by.
const KEY_ZOOM: f32 = 1.5;
/// How much a scroll zooms for each pixel it goes. A notch of a mouse's wheel
/// is three lines on Windows and Linux, about 78 pixels, and zooms by a
/// quarter. A swipe of two fingers over 200 pixels zooms almost to twice.
const SCROLL_ZOOM: f32 = 0.003;
/// The most pixels one scroll event zooms for, so a wheel set to scroll a page
/// a notch, or one spun fast, does not go from one end to the other at once.
const MOST_SCROLL: f32 = 120.;

/// A width and a height, in pixels.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Extent {
    pub width: f32,
    pub height: f32,
}

impl Extent {
    pub fn new(width: f32, height: f32) -> Self {
        Self { width, height }
    }
}

/// The images the viewer steps through, and the one it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gallery {
    len: usize,
    index: usize,
}

impl Gallery {
    /// `len` images with the one at `index` showing.
    pub fn new(len: usize, index: usize) -> Self {
        Self {
            len,
            index: index.min(len.saturating_sub(1)),
        }
    }

    pub fn index(&self) -> usize {
        self.index
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Whether there is more than one image to step through.
    pub fn steps(&self) -> bool {
        self.len > 1
    }

    /// Shows the next image, or the previous one, wrapping at either end as
    /// upstream's does.
    pub fn step(&mut self, forward: bool) {
        if !self.steps() {
            return;
        }
        self.index = if forward {
            (self.index + 1) % self.len
        } else {
            (self.index + self.len - 1) % self.len
        };
    }

    /// What follows the image's name: " (2/5)" with several images, and
    /// nothing with one.
    pub fn counter(&self) -> Option<String> {
        self.steps()
            .then(|| format!(" ({}/{})", self.index + 1, self.len))
    }
}

/// The most room an image takes in a window `window` big below its title
/// bar: 92% of the width less the arrows' gutters on a wide window, and 86%
/// of the height with at least 160px left for the caption and margins.
pub fn media_room(window: Extent) -> Extent {
    let gutters = if window.width >= 640. { 96. } else { 0. };
    Extent {
        width: (window.width * 0.92 - gutters).max(1.),
        height: (window.height * 0.86).min(window.height - 160.).max(1.),
    }
}

/// How the image on screen is fitted, zoomed and panned.
///
/// The image fits `room` at zoom 1, never larger than it is unless it is a
/// vector. Zoomed, it grows past its frame, which grows with it up to
/// `room` and then pans, as upstream's scrolling frame does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ZoomView {
    natural: Extent,
    room: Extent,
    vector: bool,
    zoom: f32,
    /// How far the frame has panned into the zoomed image, from its top
    /// left.
    scroll: (f32, f32),
}

impl ZoomView {
    /// An image `natural` big, fitted in `room`. `vector` lets it grow past
    /// its own size.
    pub fn new(natural: Extent, room: Extent, vector: bool) -> Self {
        Self {
            natural,
            room,
            vector,
            zoom: 1.,
            scroll: (0., 0.),
        }
    }

    /// The image's own size, which it was made with.
    pub fn natural(&self) -> Extent {
        self.natural
    }

    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    pub fn zoomed(&self) -> bool {
        self.zoom > 1.
    }

    pub fn scroll(&self) -> (f32, f32) {
        self.scroll
    }

    /// What the image is scaled by at zoom 1.
    fn fit(&self) -> f32 {
        let most = if self.vector { f32::INFINITY } else { 1. };
        most.min(self.room.width / self.natural.width.max(1.))
            .min(self.room.height / self.natural.height.max(1.))
    }

    /// The image's size as drawn.
    pub fn content(&self) -> Extent {
        let scale = self.fit() * self.zoom;
        Extent::new(self.natural.width * scale, self.natural.height * scale)
    }

    /// The frame the image shows in: the image, up to the room.
    pub fn frame(&self) -> Extent {
        let content = self.content();
        Extent::new(
            content.width.min(self.room.width),
            content.height.min(self.room.height),
        )
    }

    /// Fits the image to a new room, as when the window is resized, which
    /// zooms it back out, as upstream refits it.
    pub fn set_room(&mut self, room: Extent) {
        if room != self.room {
            self.room = room;
            self.zoom = 1.;
            self.scroll = (0., 0.);
        }
    }

    /// Zooms to `next`, between 1 and [`MAX_ZOOM`], keeping the point `at`
    /// of the frame, or its middle, over the same spot of the image. The
    /// frame stays centered in the window as it grows, so the point moves
    /// with its edge.
    pub fn zoom_to(&mut self, next: f32, at: Option<(f32, f32)>) -> bool {
        let mut next = next.clamp(1., MAX_ZOOM);
        // Rounding leaves a scroll back a hair over the fit, where a click
        // would seem to do nothing.
        if next < 1. + 1e-4 {
            next = 1.;
        }
        if next == self.zoom {
            return false;
        }
        let old = self.frame();
        let (x, y) = at.unwrap_or((old.width / 2., old.height / 2.));
        let anchor = (
            (self.scroll.0 + x) / self.zoom,
            (self.scroll.1 + y) / self.zoom,
        );
        self.zoom = next;
        let new = self.frame();
        let x = x + (new.width - old.width) / 2.;
        let y = y + (new.height - old.height) / 2.;
        self.scroll = (anchor.0 * next - x, anchor.1 * next - y);
        self.clamp_scroll();
        true
    }

    /// A click: zooms to twice the fit at `at`, or back to the fit.
    pub fn toggle(&mut self, at: Option<(f32, f32)>) -> bool {
        self.zoom_to(if self.zoomed() { 1. } else { 2. }, at)
    }

    /// `+`, by half again.
    pub fn zoom_in(&mut self) -> bool {
        self.zoom_to(self.zoom * KEY_ZOOM, None)
    }

    /// `-`, by a third.
    pub fn zoom_out(&mut self) -> bool {
        self.zoom_to(self.zoom / KEY_ZOOM, None)
    }

    /// `0`, back to the fit.
    pub fn reset(&mut self) -> bool {
        self.zoom_to(1., None)
    }

    /// A trackpad pinch by `delta`, where 0.1 is 10% larger, at `at`.
    pub fn pinch(&mut self, delta: f32, at: Option<(f32, f32)>) -> bool {
        self.zoom_to(self.zoom * (1. + delta), at)
    }

    /// A scroll by `across` and `up` pixels at `at`, of a wheel or of two
    /// fingers: up zooms in and down zooms out, unlike upstream's, which pans
    /// without Control. One that goes sideways more than up or down does
    /// nothing, so a swipe across does not zoom by what little it strays.
    pub fn scroll_zoom(&mut self, (across, up): (f32, f32), at: Option<(f32, f32)>) -> bool {
        if across.abs() > up.abs() {
            return false;
        }
        let up = up.clamp(-MOST_SCROLL, MOST_SCROLL);
        self.zoom_to(self.zoom * (up * SCROLL_ZOOM).exp(), at)
    }

    /// Pans to `scroll`, within the image, as a drag does.
    pub fn pan_to(&mut self, scroll: (f32, f32)) {
        self.scroll = scroll;
        self.clamp_scroll();
    }

    /// Whether the image is wider than its frame.
    fn pans_across(&self) -> bool {
        self.content().width > self.frame().width + 0.5
    }

    /// An arrow key pans a zoomed image. Left and Right only pan an image
    /// wider than its frame, so a tall one still steps through the images.
    pub fn pan_key(&mut self, arrow: Arrow) -> bool {
        if !self.zoomed() {
            return false;
        }
        let (dx, dy) = match arrow {
            Arrow::Left | Arrow::Right if !self.pans_across() => return false,
            Arrow::Left => (-PAN_STEP, 0.),
            Arrow::Right => (PAN_STEP, 0.),
            Arrow::Up => (0., -PAN_STEP),
            Arrow::Down => (0., PAN_STEP),
        };
        // At the image's edge the key is still the image's, not the gallery's.
        self.pan_to((self.scroll.0 + dx, self.scroll.1 + dy));
        true
    }

    fn clamp_scroll(&mut self) {
        let (content, frame) = (self.content(), self.frame());
        self.scroll = (
            self.scroll
                .0
                .clamp(0., (content.width - frame.width).max(0.)),
            self.scroll
                .1
                .clamp(0., (content.height - frame.height).max(0.)),
        );
    }
}

/// An arrow key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arrow {
    Left,
    Right,
    Up,
    Down,
}

/// What an arrow key does in the viewer: pans the zoomed image, else Left
/// and Right step through the images. Whether it did anything.
pub fn arrow(gallery: &mut Gallery, view: Option<&mut ZoomView>, arrow: Arrow) -> bool {
    if view.is_some_and(|view| view.pan_key(arrow)) {
        return true;
    }
    match arrow {
        Arrow::Left | Arrow::Right if gallery.steps() => {
            gallery.step(arrow == Arrow::Right);
            true
        }
        _ => false,
    }
}

/// Whether a click closes the viewer: only a press that starts and ends on
/// the empty area around the image, so a drag that ends there does not.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EmptyPress(bool);

impl EmptyPress {
    /// The button went down, on the empty area or not.
    pub fn press(&mut self, on_empty: bool) {
        self.0 = on_empty;
    }

    /// The button came up, on the empty area or not. Whether that closes.
    pub fn release(&mut self, on_empty: bool) -> bool {
        std::mem::take(&mut self.0) && on_empty
    }
}

/// Where an image comes from, when it is a file or a web page's image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageLocation {
    /// A file, absolute, on the machine the server runs on.
    File(String),
    /// An image on the web.
    Web(String),
}

impl ImageLocation {
    pub fn file(&self) -> Option<&str> {
        match self {
            ImageLocation::File(path) => Some(path),
            ImageLocation::Web(_) => None,
        }
    }
}

/// Where the image `src` of the conversation is: a web address, or a file,
/// read from `folder`, the thread's folder, when relative. `None` for
/// anything else, such as a data URL.
pub fn locate(src: &str, folder: Option<&str>) -> Option<ImageLocation> {
    let src = src.trim();
    let lower = src.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        return Some(ImageLocation::Web(src.to_owned()));
    }
    file_links::parse(src, folder).map(|link| ImageLocation::File(link.path))
}

/// The file name an image goes by, for its caption and the name it saves
/// as: the last part of its path or address, or `fallback`.
pub fn file_name(src: &str, fallback: &str) -> String {
    let path = src.split(['?', '#']).next().unwrap_or(src);
    let written;
    let path = if paths::is_windows(path) {
        written = path.replace('\\', "/");
        &written
    } else {
        path
    };
    // A web address's host is not a file name.
    let path = match path.split_once("://") {
        Some((_, rest)) => rest.split_once('/').map_or("", |(_, path)| path),
        None => path,
    };
    path.rsplit('/')
        .next()
        .filter(|name| name.contains('.'))
        .unwrap_or(fallback)
        .to_owned()
}

/// An item of an image's right-click menu, as Orca's image menus and
/// upstream's media actions offer them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageMenuItem {
    /// Opens the viewer at the image.
    ViewLarger,
    /// The image itself, to paste as an image.
    CopyImage,
    /// Asks where to save the image.
    SaveImage,
    CopyPath,
    /// The path from the thread's folder.
    CopyRelativePath,
    /// A web image's address.
    CopyImageAddress,
    RevealInFinder,
    /// In the desktop image viewer.
    OpenExternally,
}

/// What an image's menu is built from.
#[derive(Debug, Clone, Copy, Default)]
pub struct ImageFacts<'a> {
    /// Whether the menu is the viewer's, which needs no View Larger.
    pub in_viewer: bool,
    pub location: Option<&'a ImageLocation>,
    /// The thread's folder.
    pub folder: Option<&'a str>,
    /// Whether the image's file is on this Mac, where Finder can show it.
    pub file_here: bool,
}

/// The items of an image's menu, in groups a separator apart. Items that
/// cannot apply are left out: paths for an image with no file, and Finder
/// for a file not on this Mac.
pub fn menu_items(facts: ImageFacts<'_>) -> Vec<Vec<ImageMenuItem>> {
    use ImageMenuItem::*;
    let mut groups = Vec::new();
    if !facts.in_viewer {
        groups.push(vec![ViewLarger]);
    }
    groups.push(vec![CopyImage, SaveImage]);
    let mut addresses = Vec::new();
    match facts.location {
        Some(ImageLocation::File(path)) => {
            addresses.push(CopyPath);
            if facts
                .folder
                .is_some_and(|folder| paths::relative(path, folder).is_some())
            {
                addresses.push(CopyRelativePath);
            }
        }
        Some(ImageLocation::Web(_)) => addresses.push(CopyImageAddress),
        None => {}
    }
    if !addresses.is_empty() {
        groups.push(addresses);
    }
    let mut open = Vec::new();
    if facts.file_here && matches!(facts.location, Some(ImageLocation::File(_))) {
        open.push(RevealInFinder);
    }
    open.push(OpenExternally);
    groups.push(open);
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gallery_wraps_both_ways_and_counts_only_several_images() {
        let mut gallery = Gallery::new(3, 0);
        gallery.step(false);
        assert_eq!(gallery.index(), 2);
        assert_eq!(gallery.counter().as_deref(), Some(" (3/3)"));
        gallery.step(true);
        assert_eq!(gallery.index(), 0);

        let mut one = Gallery::new(1, 0);
        one.step(true);
        assert_eq!(one.index(), 0);
        assert_eq!(one.counter(), None);
        assert_eq!(Gallery::new(2, 9).index(), 1);
    }

    #[test]
    fn an_image_fits_its_room_without_growing_past_its_size() {
        let room = Extent::new(800., 600.);
        let small = ZoomView::new(Extent::new(200., 100.), room, false);
        assert_eq!(small.content(), Extent::new(200., 100.));
        let tall = ZoomView::new(Extent::new(1000., 3000.), room, false);
        assert_eq!(tall.content(), Extent::new(200., 600.));
        // A vector has no size of its own to keep.
        let vector = ZoomView::new(Extent::new(20., 10.), room, true);
        assert_eq!(vector.content(), Extent::new(800., 400.));
    }

    #[test]
    fn the_room_leaves_gutters_for_the_arrows_and_space_for_the_caption() {
        assert_eq!(
            media_room(Extent::new(1000., 1000.)),
            Extent::new(824., 840.)
        );
        assert_eq!(media_room(Extent::new(500., 400.)).height, 240.);
        assert_eq!(media_room(Extent::new(500., 400.)).width, 460.);
    }

    #[test]
    fn zooming_keeps_the_point_under_the_pointer() {
        let mut view = ZoomView::new(Extent::new(800., 600.), Extent::new(400., 300.), false);
        // A spot of the image under the pointer, as a share of the image.
        let spot = |view: &ZoomView, at: (f32, f32)| {
            let content = view.content();
            (
                (view.scroll().0 + at.0) / content.width,
                (view.scroll().1 + at.1) / content.height,
            )
        };
        let at = (100., 60.);
        let before = spot(&view, at);
        assert!(view.zoom_to(3., Some(at)));
        let after = spot(&view, at);
        assert!((before.0 - after.0).abs() < 1e-4 && (before.1 - after.1).abs() < 1e-4);
    }

    #[test]
    fn zoom_stays_between_the_fit_and_eight_times_it() {
        let mut view = ZoomView::new(Extent::new(800., 600.), Extent::new(400., 300.), false);
        assert!(!view.zoom_out());
        view.zoom_to(100., None);
        assert_eq!(view.zoom(), MAX_ZOOM);
        assert!(view.reset());
        assert_eq!(view.scroll(), (0., 0.));
    }

    #[test]
    fn a_zoomed_frame_grows_to_its_room_before_it_pans() {
        let mut view = ZoomView::new(Extent::new(400., 200.), Extent::new(600., 600.), false);
        view.toggle(None);
        assert_eq!(view.frame(), Extent::new(600., 400.));
        view.pan_to((1000., 1000.));
        assert_eq!(view.scroll(), (200., 0.));
        assert!(view.toggle(None));
        assert_eq!(view.frame(), Extent::new(400., 200.));
        view.pan_to((10., 10.));
        assert_eq!(view.scroll(), (0., 0.));
    }

    #[test]
    fn a_notch_of_the_wheel_zooms_by_a_step_whatever_it_is_set_to_scroll() {
        let zoomed = |up: f32| {
            let mut view = ZoomView::new(Extent::new(800., 600.), Extent::new(400., 300.), false);
            view.scroll_zoom((0., up), None);
            view.zoom()
        };
        // Three lines, as Windows and Linux have it at first.
        let notch = zoomed(78.);
        assert!((1.2..1.3).contains(&notch), "{notch}");
        // A page a notch, which Windows gives as billions of lines.
        let page = zoomed(1e11);
        assert!((notch..1.5).contains(&page), "{page}");
        // The small steps of a trackpad add up smoothly.
        assert!((1.0..1.02).contains(&zoomed(5.)));
    }

    #[test]
    fn a_scroll_back_undoes_a_scroll() {
        let mut view = ZoomView::new(Extent::new(800., 600.), Extent::new(400., 300.), false);
        let at = Some((100., 60.));
        assert!(view.scroll_zoom((0., 78.), at));
        assert!(view.scroll_zoom((0., 78.), at));
        assert!(view.scroll_zoom((0., -78.), at));
        assert!(view.scroll_zoom((0., -78.), at));
        // All the way, so the next click zooms in.
        assert!(!view.zoomed());
    }

    #[test]
    fn a_scroll_sideways_does_not_zoom() {
        let mut view = ZoomView::new(Extent::new(800., 600.), Extent::new(400., 300.), false);
        view.zoom_in();
        let before = view;
        for scroll in [(78., 0.), (-40., 3.), (40., -39.), (0., 0.)] {
            assert!(!view.scroll_zoom(scroll, Some((10., 10.))), "{scroll:?}");
            assert_eq!(view, before, "{scroll:?}");
        }
    }

    #[test]
    fn resizing_the_window_refits_the_image() {
        let mut view = ZoomView::new(Extent::new(800., 600.), Extent::new(400., 300.), false);
        view.zoom_in();
        view.set_room(Extent::new(400., 300.));
        assert!(view.zoomed());
        view.set_room(Extent::new(500., 300.));
        assert!(!view.zoomed());
    }

    #[test]
    fn arrows_pan_a_zoomed_image_and_otherwise_step_through_the_images() {
        let mut gallery = Gallery::new(2, 0);
        let mut view = ZoomView::new(Extent::new(800., 600.), Extent::new(400., 300.), false);
        assert!(arrow(&mut gallery, Some(&mut view), Arrow::Right));
        assert_eq!(gallery.index(), 1);
        view.zoom_in();
        let before = view.scroll().0;
        assert!(arrow(&mut gallery, Some(&mut view), Arrow::Right));
        assert_eq!(gallery.index(), 1);
        assert_eq!(view.scroll().0, before + PAN_STEP);
        // Up and Down only pan.
        let mut flat = ZoomView::new(Extent::new(800., 600.), Extent::new(400., 300.), false);
        assert!(!arrow(&mut gallery, Some(&mut flat), Arrow::Up));

        // A tall image zoomed into a frame as wide as it still steps.
        let mut tall = ZoomView::new(Extent::new(100., 1000.), Extent::new(400., 300.), false);
        tall.zoom_in();
        assert!(arrow(&mut gallery, Some(&mut tall), Arrow::Left));
        assert_eq!(gallery.index(), 0);
    }

    #[test]
    fn only_a_press_that_starts_and_ends_on_the_empty_area_closes() {
        let mut press = EmptyPress::default();
        press.press(true);
        assert!(press.release(true));
        press.press(false);
        assert!(!press.release(true));
        press.press(true);
        assert!(!press.release(false));
        // A release with no press of its own does nothing.
        assert!(!press.release(true));
    }

    #[test]
    fn sources_are_web_addresses_or_files_from_the_thread_s_folder() {
        assert_eq!(
            locate("https://example.com/a.png", Some("/w")),
            Some(ImageLocation::Web("https://example.com/a.png".into()))
        );
        assert_eq!(
            locate("shots/a.png", Some("/w/p")),
            Some(ImageLocation::File("/w/p/shots/a.png".into()))
        );
        assert_eq!(
            locate("file:///tmp/a%20b.png", None),
            Some(ImageLocation::File("/tmp/a b.png".into()))
        );
        assert_eq!(locate("data:image/png;base64,AAAA", None), None);
    }

    #[test]
    fn an_image_is_named_by_the_last_part_of_its_address() {
        assert_eq!(file_name("https://x.dev/a/b.png?s=2", "image"), "b.png");
        assert_eq!(file_name("/w/shot.jpg", "image"), "shot.jpg");
        assert_eq!(file_name("https://x.dev/", "image"), "image");
    }

    #[test]
    fn the_menu_offers_only_what_applies_to_the_image() {
        use ImageMenuItem::*;
        let file = ImageLocation::File("/w/p/a.png".into());
        let here = menu_items(ImageFacts {
            in_viewer: false,
            location: Some(&file),
            folder: Some("/w/p"),
            file_here: true,
        });
        assert_eq!(
            here,
            vec![
                vec![ViewLarger],
                vec![CopyImage, SaveImage],
                vec![CopyPath, CopyRelativePath],
                vec![RevealInFinder, OpenExternally],
            ]
        );

        // The viewer is already open, and the file is on another computer.
        let elsewhere = menu_items(ImageFacts {
            in_viewer: true,
            location: Some(&file),
            folder: Some("/other"),
            file_here: false,
        });
        assert_eq!(
            elsewhere,
            vec![
                vec![CopyImage, SaveImage],
                vec![CopyPath],
                vec![OpenExternally]
            ]
        );

        let web = ImageLocation::Web("https://x.dev/a.png".into());
        let web = menu_items(ImageFacts {
            location: Some(&web),
            file_here: true,
            ..ImageFacts::default()
        });
        assert!(web.concat().contains(&CopyImageAddress));
        assert!(!web.concat().contains(&RevealInFinder));

        // A sent image has no path at all.
        let sent = menu_items(ImageFacts::default());
        assert!(!sent.concat().contains(&CopyPath));
        assert!(sent.concat().contains(&CopyImage));
    }
}
