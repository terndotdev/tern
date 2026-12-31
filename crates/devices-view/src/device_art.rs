//! A simulator's look, read at run time from the Xcode on this Mac: the
//! outline of each screen from its device type, and the frame around it from
//! the DeviceKit chrome Xcode installed. Nothing of Apple's is copied into
//! tern; it reads the PDFs where Xcode keeps them and draws them with
//! CoreGraphics.
//!
//! The frame is drawn once per size, turn and setting into one picture that
//! lies over the video: the bezel and buttons, with the screen's outline cut
//! out of it. The video under it is still drawn as it is decoded, so its
//! path stays zero-copy.
//!
//! CoreGraphics is a C API, so this module needs `unsafe`. Every block states
//! what it relies on.
#![allow(unsafe_code)]

use std::f64::consts::FRAC_PI_2;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::SystemTime;

use gpui_kit::RenderImage;
use objc2_core_foundation::{CFRetained, CFURL, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBlendMode, CGColorSpace, CGContext, CGImageAlphaInfo,
    CGImageByteOrderInfo, CGPDFBox, CGPDFDocument, CGPDFPage,
};
use tern_devices::device::{ScreenShape, device_type_bundle, screen_shapes};
use tern_devices::device_frame::{
    Chrome, ChromeArt, FrameLayout, PROFILE_FACE_INSET, Rect, ShapeProfile, chrome,
};

pub mod cache;

/// What tern knows of how a simulator looks.
#[derive(Debug, Clone, Default)]
pub struct DeviceArt {
    pub shapes: Vec<ScreenShape>,
    /// Where its device type keeps the screens' outlines.
    pub resources: Option<PathBuf>,
    /// The chromes its screens name that this Mac has.
    pub chromes: Vec<Arc<LoadedChrome>>,
    /// The files that say all this, and when each was last changed.
    files: Vec<(PathBuf, Option<SystemTime>)>,
}

impl DeviceArt {
    /// The chrome `identifier`, when this Mac has it.
    pub fn chrome(&self, identifier: &str) -> Option<&Arc<LoadedChrome>> {
        self.chromes
            .iter()
            .find(|loaded| loaded.chrome.identifier == identifier)
    }

    /// The PDF that is `shape`'s exact outline.
    pub fn mask(&self, shape: &ScreenShape) -> Option<PathBuf> {
        let path = self
            .resources
            .as_ref()?
            .join(format!("{}.pdf", shape.mask.as_deref()?));
        path.is_file().then_some(path)
    }

    /// What was read of a device whose screens are `shapes`.
    #[cfg(test)]
    pub(crate) fn of_shapes(shapes: Vec<ScreenShape>) -> Self {
        Self {
            shapes,
            ..Self::default()
        }
    }

    /// Whether reading it again would give the same: it has all that the
    /// device's screens name, and Xcode has not changed the files it is from.
    /// What was missing can be there since, as Xcode installs its frames only
    /// once it is opened.
    fn is_current(&self) -> bool {
        let mut chromes = self
            .shapes
            .iter()
            .filter_map(|shape| shape.chrome.as_deref());
        !self.shapes.is_empty()
            && chromes.all(|identifier| self.chrome(identifier).is_some())
            && self
                .files
                .iter()
                .all(|(path, changed)| *changed == last_changed(path))
    }
}

fn last_changed(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

/// A chrome read from its bundle, with the size of each picture it needs.
#[derive(Debug)]
pub struct LoadedChrome {
    pub chrome: Chrome,
    pub resources: PathBuf,
    /// The size of each button's picture, in the order of its buttons.
    pub buttons: Vec<(f32, f32)>,
}

impl PartialEq for LoadedChrome {
    fn eq(&self, other: &Self) -> bool {
        self.resources == other.resources && self.chrome == other.chrome
    }
}

impl LoadedChrome {
    /// A `width` by `height` point screen in this chrome's frame.
    pub fn layout(&self, width: f32, height: f32) -> FrameLayout {
        let buttons: Vec<_> = self
            .chrome
            .buttons
            .iter()
            .zip(&self.buttons)
            .map(|(button, (width, height))| (button, *width, *height))
            .collect();
        FrameLayout::framed(self.chrome.bezel, width, height, &buttons)
    }

    fn pdf(&self, name: &str) -> PathBuf {
        self.resources.join(format!("{name}.pdf"))
    }
}

/// Reads how simulator `udid` looks from the Xcode with `developer_dir`. A
/// device on another machine, or one whose Xcode is not found, has nothing
/// here. Runs programs and reads files, so call it off the UI thread.
pub fn load(udid: &str, developer_dir: Option<&Path>) -> DeviceArt {
    let json = |program: &str, args: &[&str]| -> Option<serde_json::Value> {
        let mut command = Command::new(program);
        command.args(args);
        if let Some(dir) = developer_dir {
            command.env("DEVELOPER_DIR", dir);
        }
        let output = command.output().ok()?;
        output
            .status
            .success()
            .then(|| serde_json::from_slice(&output.stdout).ok())?
    };
    let Some(simctl) = json("xcrun", &["simctl", "list", "-j", "devices", "devicetypes"]) else {
        return DeviceArt::default();
    };
    let Some(bundle) = device_type_bundle(&simctl, udid) else {
        return DeviceArt::default();
    };
    let resources = PathBuf::from(bundle).join("Contents/Resources");
    let mut files = Vec::new();
    // Dated before it is read, so a change meanwhile is noticed later.
    let mut date = |path: &Path| files.push((path.to_owned(), last_changed(path)));
    let mut plist = |name: &str| {
        let path = resources.join(format!("{name}.plist"));
        date(&path);
        json(
            "plutil",
            &["-convert", "json", "-o", "-", &path.to_string_lossy()],
        )
    };
    let profile = plist("profile").unwrap_or_default();
    let shapes = plist("capabilities")
        .map(|capabilities| screen_shapes(&capabilities, &profile))
        .unwrap_or_default();
    let mut chromes: Vec<Arc<LoadedChrome>> = Vec::new();
    if let Some(developer_dir) = developer_dir {
        for identifier in shapes.iter().filter_map(|shape| shape.chrome.as_deref()) {
            if chromes
                .iter()
                .any(|loaded| loaded.chrome.identifier == identifier)
            {
                continue;
            }
            if let Some(loaded) = load_chrome(developer_dir, identifier, &mut date) {
                chromes.push(Arc::new(loaded));
            }
        }
    }
    DeviceArt {
        shapes,
        resources: Some(resources),
        chromes,
        files,
    }
}

/// Reads the chrome `identifier`, and has `date` note the file it is from.
fn load_chrome(
    developer_dir: &Path,
    identifier: &str,
    date: &mut impl FnMut(&Path),
) -> Option<LoadedChrome> {
    let resources = crate::xcode::chrome_resources(developer_dir, identifier)?;
    let path = resources.join("chrome.json");
    date(&path);
    let text = std::fs::read(path).ok()?;
    let chrome = chrome(&serde_json::from_slice(&text).ok()?)?;
    let pdf_size = |name: &str| {
        let page = page(&resources.join(format!("{name}.pdf")))?;
        let size = CGPDFPage::box_rect(Some(&page), CGPDFBox::MediaBox).size;
        Some((size.width as f32, size.height as f32))
    };
    // The art must be there to draw; a button whose picture is missing is
    // left out.
    match &chrome.art {
        ChromeArt::Composite(name) => pdf_size(name)?,
        ChromeArt::Pieces(names) => pdf_size(&names[0])?,
    };
    let buttons = chrome
        .buttons
        .iter()
        .map(|button| pdf_size(&button.image).unwrap_or_default())
        .collect();
    Some(LoadedChrome {
        chrome,
        resources,
        buttons,
    })
}

fn page(path: &Path) -> Option<CFRetained<CGPDFPage>> {
    let url = CFURL::from_file_path(path)?;
    let document = CGPDFDocument::with_url(Some(&url))?;
    CGPDFDocument::page(Some(&document), 1)
}

/// What the frame is drawn from.
#[derive(Debug, Clone, PartialEq)]
pub enum Art {
    /// No frame: only the panel's color outside the screen's outline.
    Bare,
    Chrome(Arc<LoadedChrome>),
    /// The body upstream draws for a device it has no model of, when this
    /// Mac has no chrome for it.
    Profile(ProfileArt),
}

/// A [`ShapeProfile`]'s body, in the layout's unit.
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileArt {
    /// The radius of the body's outer corners.
    pub body_radius: f32,
    /// How far the glass face stops short of the body's edge, and the
    /// radius of its corners.
    pub face_inset: f32,
    pub face_radius: f32,
    /// The body's and the buttons' metal, and the face's glass: red, green,
    /// blue and alpha.
    pub metal: [f32; 4],
    pub glass: [f32; 4],
}

impl ProfileArt {
    /// `profile`'s body around a `width` by `height` screen, in its unit.
    pub fn new(
        profile: &ShapeProfile,
        width: f32,
        height: f32,
        metal: [f32; 4],
        glass: [f32; 4],
    ) -> Self {
        let unit = ShapeProfile::unit(width, height);
        Self {
            body_radius: profile.outer_radius() * unit,
            face_inset: PROFILE_FACE_INSET * unit,
            face_radius: profile.face_radius() * unit,
            metal,
            glass,
        }
    }
}

/// Everything one picture of a frame depends on. A new picture is drawn only
/// when it changes.
#[derive(Debug, Clone, PartialEq)]
pub struct Overlay {
    /// The frame as the screen is built, before it turns.
    pub layout: FrameLayout,
    /// How far it turns clockwise: 0, 90, -90 or 180.
    pub degrees: i32,
    pub art: Art,
    /// The PDF of the screen's exact outline.
    pub mask: Option<PathBuf>,
    /// The screen's corner radii in the layout's unit, clockwise from the top
    /// left, for when there is no outline.
    pub radii: [f32; 4],
    /// The panel's color, red, green, blue and alpha, which fills the
    /// screen's corners outside its outline and outside the device's body.
    pub background: [f32; 4],
    /// The size of the picture in pixels, turned.
    pub width: u32,
    pub height: u32,
}

/// Draws `overlay`, or `None` when CoreGraphics cannot.
pub fn render(overlay: &Overlay) -> Option<Arc<RenderImage>> {
    let (width, height) = (overlay.width as usize, overlay.height as usize);
    if width == 0 || height == 0 || overlay.layout.width <= 0. {
        return None;
    }
    let mut pixels = vec![0u8; width * height * 4];
    let space = CGColorSpace::new_device_rgb()?;
    // Bytes in memory are blue, green, red, alpha, as GPUI's images are.
    let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
    // SAFETY: `pixels` holds `height` rows of `width * 4` bytes and outlives
    // the context, which is dropped at the end of this function.
    let context = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr() as *mut c_void,
            width,
            height,
            8,
            width * 4,
            Some(&space),
            info,
        )
    }?;
    let c = Some(&*context);
    // From here on, y runs down as in GPUI.
    CGContext::translate_ctm(c, 0., height as CGFloat);
    CGContext::scale_ctm(c, 1., -1.);
    let layout = &overlay.layout;
    let (w, h) = (layout.width as CGFloat, layout.height as CGFloat);
    let turned = matches!(overlay.degrees, 90 | -90);
    let scale = width as CGFloat / if turned { h } else { w };
    match overlay.degrees {
        90 => {
            CGContext::translate_ctm(c, h * scale, 0.);
            CGContext::rotate_ctm(c, FRAC_PI_2);
        }
        -90 => {
            CGContext::translate_ctm(c, 0., w * scale);
            CGContext::rotate_ctm(c, -FRAC_PI_2);
        }
        180 => {
            CGContext::translate_ctm(c, w * scale, h * scale);
            CGContext::rotate_ctm(c, 2. * FRAC_PI_2);
        }
        _ => {}
    }
    CGContext::scale_ctm(c, scale, scale);
    draw_frame(&context, overlay);
    cut_screen(&context, overlay);
    drop(context);
    // GPUI blends straight alpha.
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let alpha = u32::from(pixel[3]);
        if alpha != 0 && alpha != 255 {
            for channel in &mut pixel[..3] {
                *channel = ((u32::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    let buffer = image::ImageBuffer::from_raw(width as u32, height as u32, pixels)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
}

fn cg_rect(rect: Rect) -> CGRect {
    CGRect::new(
        CGPoint::new(rect.x as CGFloat, rect.y as CGFloat),
        CGSize::new(rect.width as CGFloat, rect.height as CGFloat),
    )
}

/// Draws the bezel and buttons, in the layout's unit with y down.
fn draw_frame(context: &CGContext, overlay: &Overlay) {
    let c = Some(context);
    let layout = &overlay.layout;
    // The screen's rectangle reaches past its rounded outline, and past the
    // round outer corners of a bezel as thin as the iPhone's.
    let [red, green, blue, alpha] = overlay.background.map(CGFloat::from);
    CGContext::set_rgb_fill_color(c, red, green, blue, alpha);
    // A point wider, so the video's edge does not peek past it.
    let screen = layout.screen;
    let cover = Rect::new(
        screen.x - 1.,
        screen.y - 1.,
        screen.width + 2.,
        screen.height + 2.,
    );
    CGContext::fill_rect(c, cg_rect(cover));
    match &overlay.art {
        Art::Bare => {}
        Art::Profile(art) => draw_profile(context, layout, art),
        Art::Chrome(loaded) => {
            let buttons = || {
                loaded
                    .chrome
                    .buttons
                    .iter()
                    .zip(&layout.buttons)
                    .filter_map(|(button, rect)| Some((button, (*rect)?)))
            };
            for (button, rect) in buttons().filter(|(button, _)| !button.on_top) {
                draw_pdf(context, &loaded.pdf(&button.image), None, rect);
            }
            match &loaded.chrome.art {
                ChromeArt::Composite(name) => draw_sliced(
                    context,
                    &loaded.pdf(name),
                    loaded.chrome.corner_radius,
                    layout.body,
                ),
                ChromeArt::Pieces(names) => draw_pieces(context, loaded, names, layout.body),
            }
            for (button, rect) in buttons().filter(|(button, _)| button.on_top) {
                draw_pdf(context, &loaded.pdf(&button.image), None, rect);
            }
        }
    }
}

/// Draws a profile's body: its buttons, its metal edge, and its glass face.
fn draw_profile(context: &CGContext, layout: &FrameLayout, art: &ProfileArt) {
    let c = Some(context);
    let fill = |[red, green, blue, alpha]: [f32; 4]| {
        CGContext::set_rgb_fill_color(
            c,
            red as CGFloat,
            green as CGFloat,
            blue as CGFloat,
            alpha as CGFloat,
        );
        CGContext::fill_path(c);
    };
    for button in layout.buttons.iter().flatten() {
        let radius = button.width.min(button.height) / 2.;
        rounded_rect(context, *button, [radius; 4]);
        fill(art.metal);
    }
    let body = layout.body;
    rounded_rect(context, body, [art.body_radius; 4]);
    fill(art.metal);
    let inset = art.face_inset;
    let face = Rect::new(
        body.x + inset,
        body.y + inset,
        body.width - 2. * inset,
        body.height - 2. * inset,
    );
    rounded_rect(context, face, [art.face_radius; 4]);
    fill(art.glass);
}

/// Clears the screen's outline out of the frame, so the video shows there.
fn cut_screen(context: &CGContext, overlay: &Overlay) {
    let c = Some(context);
    let screen = overlay.layout.screen;
    CGContext::set_blend_mode(c, CGBlendMode::DestinationOut);
    if let Some(mask) = &overlay.mask
        && draw_pdf(context, mask, None, screen)
    {
        return;
    }
    rounded_rect(context, screen, overlay.radii);
    CGContext::set_rgb_fill_color(c, 0., 0., 0., 1.);
    CGContext::fill_path(c);
}

/// Adds a rectangle with corners `radii` round, clockwise from the top left,
/// as the context's path.
fn rounded_rect(context: &CGContext, rect: Rect, radii: [f32; 4]) {
    let c = Some(context);
    let limit = rect.width.min(rect.height) / 2.;
    let [top_left, top_right, bottom_right, bottom_left] =
        radii.map(|radius| radius.clamp(0., limit) as CGFloat);
    let (left, top) = (rect.x as CGFloat, rect.y as CGFloat);
    let (right, bottom) = (rect.right() as CGFloat, rect.bottom() as CGFloat);
    CGContext::begin_path(c);
    CGContext::move_to_point(c, left + top_left, top);
    CGContext::add_arc_to_point(c, right, top, right, bottom, top_right);
    CGContext::add_arc_to_point(c, right, bottom, left, bottom, bottom_right);
    CGContext::add_arc_to_point(c, left, bottom, left, top, bottom_left);
    CGContext::add_arc_to_point(c, left, top, right, top, top_left);
    CGContext::close_path(c);
}

/// Draws the part `from` of the PDF at `path`, its whole page when `None`,
/// into `to`, with y down. Says whether there was a page to draw.
fn draw_pdf(context: &CGContext, path: &Path, from: Option<Rect>, to: Rect) -> bool {
    let Some(page) = page(path) else {
        return false;
    };
    draw_page(context, &page, from, to);
    true
}

fn draw_page(context: &CGContext, page: &CGPDFPage, from: Option<Rect>, to: Rect) {
    let c = Some(context);
    let media = CGPDFPage::box_rect(Some(page), CGPDFBox::MediaBox);
    let (page_width, page_height) = (media.size.width as f32, media.size.height as f32);
    let from = from.unwrap_or(Rect::new(0., 0., page_width, page_height));
    if from.width <= 0. || from.height <= 0. || to.width <= 0. || to.height <= 0. {
        return;
    }
    CGContext::save_g_state(c);
    CGContext::clip_to_rect(c, cg_rect(to));
    CGContext::translate_ctm(c, to.x as CGFloat, to.y as CGFloat);
    CGContext::scale_ctm(
        c,
        (to.width / from.width) as CGFloat,
        (to.height / from.height) as CGFloat,
    );
    CGContext::translate_ctm(c, -from.x as CGFloat, -from.y as CGFloat);
    // A PDF page's y runs up from its bottom.
    CGContext::translate_ctm(c, 0., page_height as CGFloat);
    CGContext::scale_ctm(c, 1., -1.);
    CGContext::translate_ctm(c, -media.origin.x, -media.origin.y);
    CGContext::draw_pdf_page(c, Some(page));
    CGContext::restore_g_state(c);
}

/// Draws a picture of the whole device into `body`. When `body` has the
/// picture's proportions, as it has for the screen the chrome was made for,
/// the picture is scaled whole. Otherwise it is cut into nine: corners
/// `corner` wide at their size, and the edges and middle stretched to fit.
fn draw_sliced(context: &CGContext, path: &Path, corner: f32, body: Rect) {
    let Some(page) = page(path) else {
        return;
    };
    let media = CGPDFPage::box_rect(Some(&page), CGPDFBox::MediaBox);
    let (width, height) = (media.size.width as f32, media.size.height as f32);
    let (across, down) = (body.width / width, body.height / height);
    if (across - down).abs() <= 0.02 * across.min(down) {
        draw_page(context, &page, None, body);
        return;
    }
    let cap = corner
        .max(1.)
        .min(width / 2.)
        .min(height / 2.)
        .min(body.width / 2.)
        .min(body.height / 2.);
    let source = [0., cap, width - cap, width];
    let target = [0., cap, body.width - cap, body.width];
    let source_y = [0., cap, height - cap, height];
    let target_y = [0., cap, body.height - cap, body.height];
    // The middle and edges first, each reaching a point under its
    // neighbours, and the corners over them, so no seam shows between cuts.
    let mut cells: Vec<(usize, usize)> = (0..3)
        .flat_map(|row| (0..3).map(move |column| (row, column)))
        .collect();
    cells.sort_by_key(|(row, column)| (*row != 1) as u8 + (*column != 1) as u8);
    for (row, column) in cells {
        let corner = row != 1 && column != 1;
        let reach = if corner { 0. } else { 1. };
        let grow = |start: f32, end: f32, low: bool, high: bool| {
            (
                start - if low { reach } else { 0. },
                end + if high { reach } else { 0. },
            )
        };
        let (left, right) = (column > 0, column < 2);
        let (top, bottom) = (row > 0, row < 2);
        let (x0, x1) = grow(source[column], source[column + 1], left, right);
        let (y0, y1) = grow(source_y[row], source_y[row + 1], top, bottom);
        let (u0, u1) = grow(target[column], target[column + 1], left, right);
        let (v0, v1) = grow(target_y[row], target_y[row + 1], top, bottom);
        let from = Rect::new(x0, y0, x1 - x0, y1 - y0);
        let to = Rect::new(body.x + u0, body.y + v0, u1 - u0, v1 - v0);
        draw_page(context, &page, Some(from), to);
    }
}

/// Draws a device from separate corners and edges, clockwise from the top
/// left corner, into `body`.
fn draw_pieces(context: &CGContext, loaded: &LoadedChrome, names: &[String; 8], body: Rect) {
    let pages: Vec<Option<CFRetained<CGPDFPage>>> =
        names.iter().map(|name| page(&loaded.pdf(name))).collect();
    let size = |index: usize| {
        pages[index].as_ref().map_or((0., 0.), |page| {
            let media = CGPDFPage::box_rect(Some(page), CGPDFBox::MediaBox);
            (media.size.width as f32, media.size.height as f32)
        })
    };
    let (top_left, top_right, bottom_right, bottom_left) = (size(0), size(2), size(4), size(6));
    let pieces = [
        Rect::new(body.x, body.y, top_left.0, top_left.1),
        Rect::new(
            body.x + top_left.0,
            body.y,
            body.width - top_left.0 - top_right.0,
            size(1).1,
        ),
        Rect::new(body.right() - top_right.0, body.y, top_right.0, top_right.1),
        Rect::new(
            body.right() - size(3).0,
            body.y + top_right.1,
            size(3).0,
            body.height - top_right.1 - bottom_right.1,
        ),
        Rect::new(
            body.right() - bottom_right.0,
            body.bottom() - bottom_right.1,
            bottom_right.0,
            bottom_right.1,
        ),
        Rect::new(
            body.x + bottom_left.0,
            body.bottom() - size(5).1,
            body.width - bottom_left.0 - bottom_right.0,
            size(5).1,
        ),
        Rect::new(
            body.x,
            body.bottom() - bottom_left.1,
            bottom_left.0,
            bottom_left.1,
        ),
        Rect::new(
            body.x,
            body.y + top_left.1,
            size(7).0,
            body.height - top_left.1 - bottom_left.1,
        ),
    ];
    // The middle lies under the screen, but a rounder screen than the
    // corners shows it.
    let c = Some(context);
    CGContext::set_rgb_fill_color(c, 0., 0., 0., 1.);
    CGContext::fill_rect(
        c,
        cg_rect(Rect::new(
            body.x + size(7).0,
            body.y + size(1).1,
            body.width - size(7).0 - size(3).0,
            body.height - size(1).1 - size(5).1,
        )),
    );
    // Edges first, reaching a point under the corners, so no seam shows.
    for index in [1, 3, 5, 7, 0, 2, 4, 6] {
        let Some(page) = &pages[index] else {
            continue;
        };
        let to = pieces[index];
        let to = match index {
            1 | 5 => Rect::new(to.x - 1., to.y, to.width + 2., to.height),
            3 | 7 => Rect::new(to.x, to.y - 1., to.width, to.height + 2.),
            _ => to,
        };
        draw_page(context, page, None, to);
    }
}
