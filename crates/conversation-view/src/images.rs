//! Images in the conversation, wherever they show: a click opens the viewer
//! at the image, among the others of its message or group, and a right
//! click opens the image's menu, as Orca's image menus and upstream's
//! `MediaActions.tsx` offer it. The viewer and the menu read the image's
//! bytes here.

use std::cell::{Cell, Ref, RefCell, RefMut};
use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use crate::mermaid;
use crate::text::t;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::text::{
    InlineElement, InlineRenderContext, MarkdownNode, MarkdownParseContext, MarkdownPlugin,
    markdown_ast,
};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_conversation::image_viewer::{self as logic, Extent, ImageLocation, ImageMenuItem};
use tern_conversation::outbox::Handoff;
use tern_core::paths;
use tern_ui::Sends;
use tern_ui::copy_feedback::copy_from_menu;
use tern_ui::live_tooltip::LiveTooltip as _;
use tern_ui::look::{self, Lucide, Spinner};
use tern_ui::pictures::decode::{self, Fit, Head};
use tern_ui::pictures::{self, unreadable};
use tern_ui::textures::drop_image;

mod external;
mod known;

use known::Known;

/// The largest image read from the web or a file, so a huge one cannot
/// fill memory.
const READ_LIMIT: u64 = 64 * 1024 * 1024;

/// The longest a web image is waited for, so one that never comes, among a
/// README's many badges, does not hold a thread for good.
const WEB_TIME_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

/// Where an image's bytes are read from.
#[derive(Clone)]
pub enum Source {
    /// Bytes in hand, as an attachment in the composer.
    Image(Arc<Image>),
    /// A sent image, by its attachment id, or a file only the server has,
    /// by [`server_file_key`], as the conversation fetched it.
    Sent(SharedString),
    /// A file on this Mac.
    File(PathBuf),
    /// An image on the web.
    Web(SharedString),
    /// A Mermaid diagram, by its source, drawn in the colors of the theme.
    Diagram(SharedString),
}

/// An image the viewer can show and the menu acts on.
#[derive(Clone)]
pub struct ViewerItem {
    pub name: SharedString,
    pub source: Source,
    /// Where it is, for the menu's paths.
    pub location: Option<ImageLocation>,
}

impl ViewerItem {
    /// A file on this Mac.
    pub fn file(path: PathBuf) -> Self {
        let text = path.to_string_lossy().into_owned();
        Self {
            name: logic::file_name(&text, "image").into(),
            source: Source::File(path),
            location: Some(ImageLocation::File(text)),
        }
    }

    /// An image of the conversation at `src`, read from `folder` when
    /// relative: a file on this Mac or a web image. `None` for one that is
    /// neither, such as a file only the server has.
    pub fn at(src: &str, alt: &str, folder: Option<&str>) -> Option<Self> {
        let location = logic::locate(src, folder)?;
        let source = match &location {
            ImageLocation::File(path) if Path::new(path).is_file() => Source::File(path.into()),
            ImageLocation::File(_) => return None,
            ImageLocation::Web(url) => Source::Web(url.clone().into()),
        };
        // Upstream names an answer's image by its text, then its file.
        let name = if alt.trim().is_empty() {
            logic::file_name(src, "image")
        } else {
            alt.trim().to_owned()
        };
        Some(Self {
            name: name.into(),
            source,
            location: Some(location),
        })
    }

    /// A sent image, by its attachment id.
    pub fn sent(id: &SharedString, name: &SharedString) -> Self {
        Self {
            name: name.clone(),
            source: Source::Sent(id.clone()),
            location: None,
        }
    }

    /// A file only the server has, such as an image outside the thread's
    /// folder on a remote server, as the conversation fetches it.
    pub fn server_file(path: &str) -> Self {
        Self {
            name: logic::file_name(path, "image").into(),
            source: Source::Sent(server_file_key(path)),
            location: Some(ImageLocation::File(path.to_owned())),
        }
    }

    /// The Mermaid diagram `source` draws, under the name every one goes by.
    pub fn diagram(source: SharedString, cx: &App) -> Self {
        Self {
            name: t(cx).diagram.into(),
            source: Source::Diagram(source),
            location: None,
        }
    }

    /// Whether it is a diagram, which tern draws in the colors of the theme.
    pub(crate) fn is_diagram(&self) -> bool {
        matches!(self.source, Source::Diagram(_))
    }

    /// What to say when it cannot be shown.
    pub(crate) fn unavailable(&self, cx: &App) -> &'static str {
        if self.is_diagram() {
            t(cx).diagram_not_drawn
        } else {
            t(cx).image_unavailable
        }
    }

    /// The file on this Mac the image is, if it is one.
    pub fn local_file(&self) -> Option<&Path> {
        match &self.source {
            Source::File(path) => Some(path),
            _ => None,
        }
    }
}

/// The key a file only the server has is kept under among the images sent
/// messages carry, apart from any attachment id.
pub fn server_file_key(path: &str) -> SharedString {
    format!("media-file:{path}").into()
}

/// The images a click steps through, in order.
pub type Items = Rc<[ViewerItem]>;

/// What the user asks of an image.
pub enum ImageAsk {
    /// To open the viewer over the window at `index` of `items`.
    View { items: Items, index: usize },
    /// To open the menu of the image at `index` of `items`.
    Menu {
        items: Items,
        index: usize,
        /// Whether it is the viewer's own image, which needs no View Larger.
        in_viewer: bool,
        position: Point<Pixels>,
    },
}

impl ImageAsk {
    /// To open the viewer at `item` alone.
    pub fn view(item: ViewerItem) -> Self {
        Self::View {
            items: Rc::from([item]),
            index: 0,
        }
    }
}

/// What the images of a conversation go by.
#[derive(Clone)]
pub struct Images {
    /// Who hears what the user asks of one.
    pub asks: Sends<ImageAsk>,
    /// Those that its messages carry.
    pub sent: SentImages,
}

impl Images {
    /// Those of a view that stands alone, where nothing opens.
    #[cfg(any(test, feature = "testing"))]
    pub fn alone(sent: SentImages) -> Self {
        let asks = Sends::unheard();
        Self { asks, sent }
    }
}

/// The view that the conversation's images show in.
pub trait ImageHost: Sized + 'static {
    fn images(&self) -> &Images;
}

/// An image a sent message carries, as fetched from the server.
#[derive(Clone)]
pub enum SentImage {
    Loading,
    /// The image and its width over its height.
    Ready(Arc<Image>, f32),
    Failed,
}

/// The images of sent messages, by attachment id, shared with the rows and the viewer.
#[derive(Clone, Default)]
pub struct SentImages {
    images: Rc<RefCell<HashMap<SharedString, SentImage>>>,
    /// The ids that viewers step through, each for as long as its viewer is there.
    viewed: Rc<RefCell<Vec<Weak<[SharedString]>>>>,
}

impl SentImages {
    pub fn new(images: HashMap<SharedString, SentImage>) -> Self {
        Self {
            images: Rc::new(RefCell::new(images)),
            viewed: Rc::default(),
        }
    }

    pub fn borrow(&self) -> Ref<'_, HashMap<SharedString, SentImage>> {
        self.images.borrow()
    }

    pub fn borrow_mut(&self) -> RefMut<'_, HashMap<SharedString, SentImage>> {
        self.images.borrow_mut()
    }

    /// Has the images of `ids` stay while what this gives is held.
    pub(crate) fn hold(&self, ids: impl Iterator<Item = SharedString>) -> Rc<[SharedString]> {
        let ids: Rc<[SharedString]> = ids.collect();
        self.viewed.borrow_mut().push(Rc::downgrade(&ids));
        ids
    }

    /// Lets go of all but those that `keeps` says and that a viewer steps through.
    pub fn retain(&self, keeps: impl Fn(&SharedString, &SentImage) -> bool) {
        let mut viewed = self.viewed.borrow_mut();
        viewed.retain(|ids| ids.strong_count() > 0);
        let viewed: Vec<_> = viewed.iter().filter_map(Weak::upgrade).collect();
        let is_viewed = |id: &SharedString| viewed.iter().any(|ids| ids.contains(id));
        let mut images = self.images.borrow_mut();
        images.retain(|id, image| keeps(id, image) || is_viewed(id));
    }
}

/// Lets the stored image of each of `handoffs` show the local preview it
/// stands for until its own bytes load.
pub fn hand_over(images: &SentImages, handoffs: Vec<Handoff>) {
    let mut images = images.borrow_mut();
    for handoff in handoffs {
        // One with no preview leaves the stored image to be fetched.
        let Some(local @ SentImage::Ready(..)) = images.remove(handoff.local.as_str()) else {
            continue;
        };
        let stored = SharedString::from(handoff.stored);
        if !matches!(images.get(&stored), Some(SentImage::Ready(..))) {
            images.insert(stored, local);
        }
    }
}

/// A sent image a row shows.
#[derive(Debug, Clone, PartialEq)]
pub struct SentImageRef {
    pub id: SharedString,
    pub name: SharedString,
}

/// An image the viewer read, with every pixel it has.
pub(crate) struct Loaded {
    pub pixels: Arc<RenderImage>,
    natural: Extent,
    /// Whether it is a vector, which draws sharp at any size.
    vector: bool,
}

impl Loaded {
    pub(crate) fn picture(&self) -> Picture {
        Picture {
            source: ImageSource::Render(self.pixels.clone()),
            natural: self.natural,
            vector: self.vector,
        }
    }
}

/// What the viewer draws an image from, with the size it has whole.
pub(crate) struct Picture {
    pub source: ImageSource,
    pub natural: Extent,
    pub vector: bool,
}

/// What `image` is, from its header.
fn head_of(image: &Image) -> Option<Head> {
    match image.format {
        ImageFormat::Svg => Some(Head::VECTOR),
        _ => decode::head(Cursor::new(&image.bytes)),
    }
}

fn is_vector(image: &Image) -> bool {
    image.format == ImageFormat::Svg
}

fn extent(size: gpui_kit::Size<f32>) -> Extent {
    Extent::new(size.width, size.height)
}

/// `bytes` as an image GPUI draws, or `None` when they hold none.
fn image_of(bytes: Vec<u8>) -> Option<Arc<Image>> {
    let format = decode::head(Cursor::new(&bytes))?.format;
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

/// Reads the bytes of `item`'s image, off the UI thread when it must. `None`
/// while a sent image is still being fetched, which the caller asks again
/// for.
fn read(item: &ViewerItem, sent: &SentImages, cx: &App) -> Option<Task<Option<Arc<Image>>>> {
    let executor = cx.background_executor();
    Some(match &item.source {
        Source::Image(image) => Task::ready(Some(image.clone())),
        Source::Sent(id) => match sent.borrow().get(id) {
            Some(SentImage::Ready(image, _)) => Task::ready(Some(image.clone())),
            Some(SentImage::Failed) => Task::ready(None),
            Some(SentImage::Loading) | None => return None,
        },
        Source::File(path) => {
            let path = path.clone();
            executor.spawn(async move { read_file(&path).and_then(image_of) })
        }
        Source::Web(url) => {
            if let Some(image) = known::fetched(url, cx) {
                return Some(Task::ready(Some(image)));
            }
            let url = url.clone();
            // The bytes a `data:` URL carries are always at hand.
            if tern_conversation::html_images::is_data_url(&url) {
                return Some(executor.spawn(async move {
                    tern_conversation::html_images::data_url(&url).and_then(image_of)
                }));
            }
            let fetching = executor.spawn({
                let url = url.clone();
                async move { fetch(&url).and_then(image_of) }
            });
            cx.spawn(async move |cx| {
                let image = fetching.await?;
                cx.update(|cx| known::keep_fetched(&url, &image, cx));
                Some(image)
            })
        }
        Source::Diagram(source) => mermaid::image(source, cx),
    })
}

/// Reads `item`'s image for the viewer, off the UI thread when it must, with
/// every pixel it has. `None` while a sent image is still being fetched,
/// which the caller asks again for. The viewer lets go of it with
/// [`release`].
pub(crate) fn load(item: &ViewerItem, sent: &SentImages, cx: &App) -> Option<Task<Option<Loaded>>> {
    let (read, svg) = (read(item, sent, cx)?, cx.svg_renderer());
    Some(cx.background_executor().spawn(async move {
        let image = read.await?;
        let whole = decode::decoded(&image, Fit::Whole, &svg)?;
        Some(Loaded {
            pixels: whole.pixels,
            natural: extent(whole.natural),
            vector: is_vector(&image),
        })
    }))
}

/// What the conversation, the queue or the composer draws `item` from, for
/// the viewer to show in its place until it has read all of it, or when it
/// cannot.
pub(crate) fn stand_in(item: &ViewerItem, sent: &SentImages, cx: &App) -> Option<Picture> {
    let cover = |image: &Arc<Image>| (pictures::cover_key(image), is_vector(image));
    let (key, vector) = match &item.source {
        Source::Image(image) => cover(image),
        Source::Sent(id) => match sent.borrow().get(id)? {
            SentImage::Ready(image, _) => cover(image),
            SentImage::Loading | SentImage::Failed => return None,
        },
        Source::File(_) | Source::Web(_) => match known::get(item, cx)? {
            Known::Sized { vector, .. } => (known::small(item, cx)?.0, vector),
            Known::Measuring | Known::Failed => return None,
        },
        Source::Diagram(source) => (mermaid::key(source, &mermaid::palette(cx)), true),
    };
    let small = pictures::get(key, cx).decoded()?;
    Some(Picture {
        source: pictures::drawn_as_held(key),
        natural: extent(small.natural),
        vector,
    })
}

/// What the conversation draws `item` from now.
#[cfg(test)]
pub(crate) fn held_small(item: &ViewerItem, cx: &App) -> Option<Arc<RenderImage>> {
    known::small(item, cx)?.1.pixels
}

/// Lets go of `loaded`, which [`load`] read for a view that is done with it:
/// its pixels go from the windows' memory too.
pub(crate) fn release(loaded: Loaded, cx: &mut App) {
    drop_image(loaded.pixels, cx);
}

/// The bytes of the image file at `path`, at most [`READ_LIMIT`] of them.
/// The path can come from what a document says, so only a regular file is
/// opened: a device such as `/dev/zero` would never end, and a pipe would
/// hold the thread until something writes to it.
fn read_file(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    open_file(path)?
        .take(READ_LIMIT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= READ_LIMIT).then_some(bytes)
}

/// The image file at `path`, if it is a regular one of at most
/// [`READ_LIMIT`] bytes.
fn open_file(path: &Path) -> Option<std::fs::File> {
    let metadata = std::fs::metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > READ_LIMIT {
        return None;
    }
    std::fs::File::open(path).ok()
}

/// The bytes of a web image. ureq blocks, so it runs on a background
/// thread, and a server that stops answering frees that thread after
/// [`WEB_TIME_LIMIT`].
fn fetch(url: &str) -> Option<Vec<u8>> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(WEB_TIME_LIMIT))
        .build()
        .into();
    let mut response = agent.get(url).call().ok()?;
    response
        .body_mut()
        .with_config()
        .limit(READ_LIMIT)
        .read_to_vec()
        .ok()
}

/// Whether a right click opened an image's menu, so the message around the
/// image leaves its own menu shut.
#[derive(Default)]
pub struct ImageMenuOpened(pub bool);

impl Global for ImageMenuOpened {}

/// `element`, an image among `items` at `index`: a click (a tap included)
/// opens the viewer at it, and a right click its menu.
pub fn viewable(
    element: Stateful<Div>,
    items: &Items,
    index: usize,
    asks: &Sends<ImageAsk>,
) -> Stateful<Div> {
    let (open_items, opens) = (items.clone(), asks.clone());
    let (menu_items, menus) = (items.clone(), asks.clone());
    element
        .cursor_pointer()
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            let items = open_items.clone();
            opens.send(ImageAsk::View { items, index }, cx);
        })
        .on_mouse_down(MouseButton::Right, move |event, _, cx| {
            cx.stop_propagation();
            cx.set_global(ImageMenuOpened(true));
            let menu = ImageAsk::Menu {
                items: menu_items.clone(),
                index,
                in_viewer: false,
                position: event.position,
            };
            menus.send(menu, cx);
        })
}

/// The menu of the image at `index` of `items`, with `groups` of its items.
pub(crate) fn image_menu(
    mut menu: PopupMenu,
    groups: &[Vec<ImageMenuItem>],
    items: &Items,
    index: usize,
    folder: Option<SharedString>,
    images: &Images,
    cx: &App,
) -> PopupMenu {
    let t = t(cx);
    for (at, group) in groups.iter().enumerate() {
        if at > 0 {
            menu = menu.separator();
        }
        for &action in group {
            let label = match action {
                ImageMenuItem::ViewLarger => t.image_view_larger,
                ImageMenuItem::CopyImage => t.image_copy,
                ImageMenuItem::SaveImage => t.image_save,
                ImageMenuItem::CopyPath => t.copy_path,
                ImageMenuItem::CopyRelativePath => t.copy_relative_path,
                ImageMenuItem::CopyImageAddress => t.image_copy_address,
                ImageMenuItem::RevealInFinder => t.reveal_in_finder,
                ImageMenuItem::OpenExternally => t.image_open_in_preview,
            };
            let (items, images, folder) = (items.clone(), images.clone(), folder.clone());
            menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                act(
                    action,
                    &items,
                    index,
                    folder.as_deref(),
                    &images,
                    window,
                    cx,
                )
            }));
        }
    }
    menu
}

/// Does what the menu's `action` says to the image at `index` of `items`.
fn act(
    action: ImageMenuItem,
    items: &Items,
    index: usize,
    folder: Option<&str>,
    images: &Images,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(item) = items.get(index).cloned() else {
        return;
    };
    let copy = |text, window: &mut Window, cx: &mut App| {
        copy_from_menu(ClipboardItem::new_string(text), window, cx);
    };
    let file = item.location.as_ref().and_then(ImageLocation::file);
    match action {
        ImageMenuItem::ViewLarger => {
            let items = items.clone();
            images.asks.send(ImageAsk::View { items, index }, cx);
        }
        ImageMenuItem::CopyPath => {
            if let Some(path) = file {
                copy(path.to_owned(), window, cx);
            }
        }
        ImageMenuItem::CopyRelativePath => {
            if let Some(relative) = file
                .zip(folder)
                .and_then(|(path, folder)| paths::relative(path, folder))
            {
                copy(relative, window, cx);
            }
        }
        ImageMenuItem::CopyImageAddress => {
            if let Some(ImageLocation::Web(url)) = &item.location {
                copy(url.clone(), window, cx);
            }
        }
        ImageMenuItem::RevealInFinder => {
            if let Some(path) = item.local_file() {
                cx.reveal_path(path);
            }
        }
        ImageMenuItem::CopyImage | ImageMenuItem::SaveImage | ImageMenuItem::OpenExternally => {
            let window = window.window_handle();
            let opening =
                (action == ImageMenuItem::OpenExternally).then_some(t(cx).image_open_failed);
            with_image(
                &item,
                &images.sent,
                window,
                opening,
                cx,
                move |item, image, cx| match action {
                    ImageMenuItem::CopyImage if item.is_diagram() => {
                        copy_diagram(item, image, window, cx)
                    }
                    ImageMenuItem::CopyImage => {
                        let _ = window.update(cx, |_, window, cx| {
                            copy_from_menu(image_clipboard_item(&image), window, cx);
                        });
                    }
                    ImageMenuItem::SaveImage => save_image(item, image, cx),
                    _ => open_externally(item, image, window, cx),
                },
            );
        }
    }
}

/// Runs `then` with `item`'s image once it is read, or says in `window` that
/// it cannot be, such as a file deleted since the conversation drew it.
/// `opening` is what to say instead when the image was to be opened, which it
/// says of one still being fetched too.
fn with_image(
    item: &ViewerItem,
    sent: &SentImages,
    window: AnyWindowHandle,
    opening: Option<&'static str>,
    cx: &mut App,
    then: impl FnOnce(&ViewerItem, Arc<Image>, &mut App) + 'static,
) {
    let Some(task) = read(item, sent, cx) else {
        if let Some(failure) = opening {
            crate::desktop::show_failure(window, failure, cx);
        }
        return;
    };
    let item = item.clone();
    let failure = opening.unwrap_or(item.unavailable(cx));
    cx.spawn(async move |cx| {
        let image = task.await;
        cx.update(|cx| match image {
            Some(image) => then(&item, image, cx),
            None => crate::desktop::show_failure(window, failure, cx),
        });
    })
    .detach();
}

/// Copies `image`, the SVG of a diagram, as a PNG, since hardly an app pastes
/// an SVG. Drawing it takes a while, so it is done off the UI thread.
fn copy_diagram(item: &ViewerItem, image: Arc<Image>, window: AnyWindowHandle, cx: &mut App) {
    let (svg, failure) = (cx.svg_renderer(), item.unavailable(cx));
    let drawing = cx.background_spawn(async move { decode::png(&image, &svg) });
    cx.spawn(async move |cx| {
        let png = drawing.await;
        cx.update(|cx| match png {
            Some(png) => {
                let _ = window.update(cx, |_, window, cx| {
                    copy_from_menu(ClipboardItem::new_image(&png), window, cx);
                });
            }
            None => crate::desktop::show_failure(window, failure, cx),
        });
    })
    .detach();
}

/// Prepares the image for the pasteboard. Pasting takes PNG most widely,
/// so other bitmaps go as PNG, as upstream copies them.
fn image_clipboard_item(image: &Image) -> ClipboardItem {
    let image = match image.format {
        ImageFormat::Png | ImageFormat::Svg => Image::from_bytes(image.format, image.bytes.clone()),
        _ => match image::load_from_memory(&image.bytes)
            .ok()
            .and_then(|decoded| {
                let mut png = Vec::new();
                decoded
                    .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
                    .ok()?;
                Some(png)
            }) {
            Some(png) => Image::from_bytes(ImageFormat::Png, png),
            None => Image::from_bytes(image.format, image.bytes.clone()),
        },
    };
    ClipboardItem::new_image(&image)
}

/// The name `item` saves as: its file's name, or its own name with the
/// extension its format takes.
fn file_name_for(item: &ViewerItem, image: &Image) -> String {
    let name = match &item.location {
        Some(ImageLocation::File(path)) => logic::file_name(path, &item.name),
        Some(ImageLocation::Web(url)) => logic::file_name(url, &item.name),
        None => item.name.to_string(),
    };
    if Path::new(&name).extension().is_some() {
        name
    } else {
        format!("{name}.{}", image.format.extension())
    }
}

/// Asks where to save the image, in Downloads first, and writes it there.
fn save_image(item: &ViewerItem, image: Arc<Image>, cx: &mut App) {
    let home = tern_core::dirs::home().unwrap_or_default();
    let downloads = home.join("Downloads");
    let directory = if downloads.is_dir() { downloads } else { home };
    let name = file_name_for(item, &image);
    let chosen = cx.prompt_for_new_path(&directory, Some(&name));
    cx.background_executor()
        .spawn(async move {
            if let Ok(Ok(Some(path))) = chosen.await {
                // The save panel said where; a failure leaves nothing behind.
                let _ = std::fs::write(path, &image.bytes);
            }
        })
        .detach();
}

/// Gives the external viewer a file it can read after the launcher exits.
fn open_externally(item: &ViewerItem, image: Arc<Image>, window: AnyWindowHandle, cx: &mut App) {
    let path = item.local_file().map(Path::to_path_buf);
    let name = file_name_for(item, &image);
    let failure = t(cx).image_open_failed;
    crate::desktop::launch(window, failure, cx, move |runtime| {
        external::open(path.as_deref(), &name, &image, |path| {
            runtime.block_on(crate::desktop::open_image(path))
        })
    });
}

/// Where the viewer's image frame was last drawn, in window coordinates.
pub type FrameBounds = Rc<Cell<Bounds<Pixels>>>;

/// The name a paragraph of images alone parses under, which the
/// conversation draws as media rather than as text. Images in a paragraph
/// with text and in a table's cells are [`InlineMedia`]'s.
pub const MEDIA: &str = "tern-media";

/// An image of an answer, as written.
struct MarkdownImage {
    src: SharedString,
    alt: SharedString,
}

/// Takes a paragraph of images alone out of the Markdown, for
/// [`render_media`] to draw, as upstream's `ChatMarkdownMedia` draws a
/// standalone image.
pub fn parse_media(
    node: &markdown_ast::Node,
    parse: &MarkdownParseContext<'_>,
) -> Option<MarkdownNode> {
    let markdown_ast::Node::Paragraph(paragraph) = node else {
        return None;
    };
    if !tern_conversation::markdown::only_images(&paragraph.children) {
        return None;
    }
    let images: Vec<MarkdownImage> = paragraph
        .children
        .iter()
        .filter_map(|node| match node {
            markdown_ast::Node::Image(image) => Some(MarkdownImage {
                src: image.url.clone().into(),
                alt: image.alt.clone().into(),
            }),
            _ => None,
        })
        .collect();
    let alt = images
        .iter()
        .map(|image| image.alt.to_string())
        .collect::<Vec<_>>()
        .join(" ");
    Some(
        MarkdownNode::new(MEDIA, images)
            .text(alt)
            .markdown(parse.node_source(node).unwrap_or_default().to_owned()),
    )
}

/// What [`render_media`] and [`InlineMedia`] need of the conversation.
#[derive(Clone)]
pub struct MediaContext {
    /// The message, which names its images' elements.
    pub message: SharedString,
    /// The answer's whole text, whose images a click steps through.
    pub text: SharedString,
    pub folder: Option<SharedString>,
    pub asks: Sends<ImageAsk>,
}

/// The images of `node`, each at most 30rem a side with its own shape, as
/// upstream bounds an answer's media, in a row that wraps.
pub fn render_media(
    context: &MediaContext,
    node: &MarkdownNode,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let Some(images) = node.data::<Vec<MarkdownImage>>() else {
        return div().into_any_element();
    };
    let start = node.source_range().map_or(0, |range| range.start);
    let most = f32::from(rems(30.).to_pixels(window.rem_size()));
    let muted = cx.theme().muted_foreground;
    let cells: Vec<AnyElement> = images
        .iter()
        .enumerate()
        .map(|(at, image)| {
            let id = SharedString::from(format!("media-{}-{start}-{at}", context.text.len()));
            let Some(item) = ViewerItem::at(&image.src, &image.alt, context.folder.as_deref())
            else {
                return unavailable(id, &image.alt, muted).into_any_element();
            };
            if known::measure(&item, cx).is_none() {
                return unavailable(id, &image.alt, muted).into_any_element();
            }
            match thumbnail(id.clone(), &item, Extent::new(most, most), cx) {
                Some(cell) => {
                    let place = Place::Paragraph { start, at };
                    media_viewable(cell, item, context, place).into_any_element()
                }
                None => unavailable(id, &image.alt, muted).into_any_element(),
            }
        })
        .collect();
    h_flex()
        .flex_wrap()
        .gap_2()
        .children(cells)
        .into_any_element()
}

/// The size an image shows at by what is `known` of it, at most `most`: one in
/// its own shape, a vector as a square, and the spinner's box while it is read.
fn shown_size(known: Option<Known>, most: Extent) -> Extent {
    match known {
        Some(Known::Sized { vector: true, .. }) => {
            let side = (most.height / 2.).min(most.width);
            Extent::new(side, side)
        }
        Some(Known::Sized { natural, .. }) => {
            let scale = 1_f32
                .min(most.width / natural.width.max(1.))
                .min(most.height / natural.height.max(1.));
            Extent::new(natural.width * scale, natural.height * scale)
        }
        _ => {
            let width = (most.height / 2.).min(most.width);
            Extent::new(width, width * 2. / 3.)
        }
    }
}

/// `item` as a thumbnail at most `most` big in its own shape, with
/// upstream's frame for media (`rounded-lg border border-border/40`) and a
/// spinner in it while it is read. `None` once it could not be read. Its
/// size is what [`preload`] started reading, and its pixels are decoded for
/// its place once it is laid out ([`known::draw_small`]).
pub fn thumbnail(
    id: SharedString,
    item: &ViewerItem,
    most: Extent,
    cx: &App,
) -> Option<Stateful<Div>> {
    let theme = cx.theme();
    let (border, muted, radius) = (theme.border, theme.muted_foreground, px(look::RADIUS_LG));
    let known = known::get(item, cx);
    let size = shown_size(known, most);
    let (picture, reading) = match known {
        Some(Known::Sized { .. }) => {
            // The frame's border takes a point off each side, and all there
            // is of an image a point or two across.
            let place = Extent::new((size.width - 2.).max(1.), (size.height - 2.).max(1.));
            let shown = item.clone();
            let picture = img(ImageSource::Custom(Arc::new(move |window, cx| {
                known::draw_small(&shown, place, window, cx).source()
            })))
            .debug_selector(|| "thumbnail-picture".into())
            .size_full()
            // Left to itself, the image's own shape would set its height, a
            // fraction of a point off, and blur it.
            .aspect_ratio(place.width / place.height)
            .rounded(radius)
            .object_fit(ObjectFit::Contain);
            let small = known::small(item, cx).and_then(|(_, small)| small.pixels);
            (Some(picture), small.is_none())
        }
        Some(Known::Failed) => return None,
        _ => (None, true),
    };
    let spinner = reading.then(|| {
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .child(Spinner::new().small().color(muted))
    });
    // Upstream's media tooltip: where the image is, or its name.
    let tooltip: SharedString = match &item.location {
        Some(ImageLocation::File(path)) => path.clone().into(),
        Some(ImageLocation::Web(url)) => url.clone().into(),
        None => item.name.clone(),
    };
    Some(
        div()
            .id(id)
            .relative()
            .flex_none()
            .w(px(size.width))
            .h(px(size.height))
            .overflow_hidden()
            .rounded(radius)
            .border_1()
            .border_color(border.opacity(0.4))
            .children(picture)
            .children(spinner)
            .live_tooltip(tooltip),
    )
}

/// An image that cannot be shown: a muted mark and its text.
fn unavailable(id: SharedString, alt: &SharedString, muted: Hsla) -> Stateful<Div> {
    h_flex()
        .id(id)
        .gap_1p5()
        .text_xs()
        .text_color(muted)
        .child(Icon::new(Lucide::ImageOff).size_3p5())
        .when(!alt.is_empty(), |this| this.child(alt.clone()))
}

/// The name images in a paragraph with text or in a table's cell parse
/// under, which the conversation draws as it draws media.
pub const INLINE_MEDIA: &str = "tern-inline-media";

/// Draws an answer's images in a paragraph with text or in a table's cell as
/// [`render_media`] draws those of a paragraph of images alone, as upstream
/// draws every Markdown image with one `MarkdownImage`: read by tern, a
/// spinner while it is read, the image-off mark when it cannot be shown, and
/// a click that opens the viewer. The text view decides which of them start
/// a line. Each is at most 30rem a side and narrows to the room its line or
/// its table's column leaves it.
pub struct InlineMedia {
    context: MediaContext,
}

impl InlineMedia {
    pub fn new(context: MediaContext) -> Self {
        Self { context }
    }
}

impl MarkdownPlugin for InlineMedia {
    fn name(&self) -> &str {
        INLINE_MEDIA
    }

    fn parse(
        &self,
        node: &markdown_ast::Node,
        _: &MarkdownParseContext<'_>,
    ) -> Option<MarkdownNode> {
        let markdown_ast::Node::Image(image) = node else {
            return None;
        };
        if !tern_conversation::markdown::drawn_inline(&image.url) {
            return None;
        }
        // A copy of the text takes the image's words, or its file's name.
        let text = if image.alt.trim().is_empty() {
            logic::file_name(&image.url, "image")
        } else {
            image.alt.clone()
        };
        let image = MarkdownImage {
            src: image.url.clone().into(),
            alt: image.alt.clone().into(),
        };
        Some(MarkdownNode::new(INLINE_MEDIA, image).text(text))
    }

    fn render_inline(
        &self,
        node: &MarkdownNode,
        inline: &InlineRenderContext,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<InlineElement> {
        let image = node.data::<MarkdownImage>()?;
        let offset = node.source_range()?.start;
        let element = inline_media(&self.context, image, offset, inline.rem_size(), window, cx);
        Some(InlineElement::new(element))
    }
}

/// How wide each image among text or in a table's cell can draw, by window,
/// message and where the image starts, as the frame before laid it out.
#[derive(Default)]
struct InlineRooms(HashMap<(WindowId, SharedString, usize), f32>);

impl Global for InlineRooms {}

/// The image at `offset` of an answer, as [`InlineMedia`] draws it.
///
/// A text view lays an element in its lines out at the size the element
/// gives, which cannot follow the width of its line or column. So the image
/// takes the width it would have with room enough, which the table's
/// columns are shared out by, and draws narrower in it when the room it was
/// last given, the edge its cell or the text view cuts it at, is less. A
/// change in that room draws the window again. Its width never comes from
/// the room, so a column that grows gives a narrowed image room to grow.
fn inline_media(
    context: &MediaContext,
    image: &MarkdownImage,
    offset: usize,
    rem: Pixels,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let id = SharedString::from(format!("inline-media-{}-{offset}", context.message));
    let muted = cx.theme().muted_foreground;
    let Some(item) = ViewerItem::at(&image.src, &image.alt, context.folder.as_deref()) else {
        return unavailable(id, &image.alt, muted).into_any_element();
    };
    if known::measure(&item, cx).is_none() {
        return unavailable(id, &image.alt, muted).into_any_element();
    }
    let most = f32::from(rems(30.).to_pixels(rem));
    let key = (
        window.window_handle().window_id(),
        context.message.clone(),
        offset,
    );
    let room = cx
        .try_global::<InlineRooms>()
        .and_then(|rooms| rooms.0.get(&key).copied());
    let width = shown_size(known::get(&item, cx), Extent::new(most, most)).width;
    let fit = Extent::new(room.map_or(most, |room| room.min(most)), most);
    let Some(cell) = thumbnail(id.clone(), &item, fit, cx) else {
        return unavailable(id, &image.alt, muted).into_any_element();
    };
    // A table's cell is `px_3` in from its edge; the image keeps clear of it.
    let gap = rems(0.75).to_pixels(rem);
    let measure = canvas(
        move |bounds, window, cx| {
            let edge = window.content_mask().bounds.right();
            if edge <= bounds.left() {
                return;
            }
            let room = f32::from(edge - bounds.left() - gap).max(f32::from(gap));
            let rooms = &mut cx.default_global::<InlineRooms>().0;
            if rooms
                .get(&key)
                .is_none_or(|last| (last - room).abs() >= 0.5)
            {
                rooms.insert(key.clone(), room);
                // A window asked to draw again while it draws does not, so
                // the ask waits for the frame to end.
                cx.spawn(async |cx| cx.update(|cx| cx.refresh_windows()))
                    .detach();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();
    div()
        .relative()
        .flex_none()
        .w(px(width))
        .child(media_viewable(
            cell,
            item,
            context,
            Place::Inline { offset },
        ))
        .child(measure)
        .into_any_element()
}

/// Where an image is in an answer's text.
#[derive(Clone, Copy)]
enum Place {
    /// The image `at` of the paragraph of images at `start`.
    Paragraph { start: usize, at: usize },
    /// The image that starts at `offset`, among text or in a table's cell.
    Inline { offset: usize },
}

/// `cell`, `item` at `place` in an answer: a click opens the viewer among
/// the answer's images, as upstream's gallery of a message, and a right
/// click the image's menu. A click on an image in a link is left to the
/// link, as upstream leaves it.
fn media_viewable(
    cell: Stateful<Div>,
    item: ViewerItem,
    context: &MediaContext,
    place: Place,
) -> Stateful<Div> {
    let (open, menu) = (context.clone(), context.clone());
    cell.cursor_pointer()
        .on_click(move |_, _, cx| {
            let Some((items, index)) = media_gallery(&open, place) else {
                return;
            };
            cx.stop_propagation();
            open.asks.send(ImageAsk::View { items, index }, cx);
        })
        .on_mouse_down(MouseButton::Right, move |event, _, cx| {
            cx.stop_propagation();
            cx.set_global(ImageMenuOpened(true));
            // An image the viewer does not step to has a menu of its own.
            let (items, index) =
                media_gallery(&menu, place).unwrap_or_else(|| (Rc::from([item.clone()]), 0));
            let ask = ImageAsk::Menu {
                items,
                index,
                in_viewer: false,
                position: event.position,
            };
            menu.asks.send(ask, cx);
        })
}

/// The answer's images that can be shown, and where among them is the
/// image at `place`. `None` for an image the viewer does not step to, as
/// one in a link.
fn media_gallery(context: &MediaContext, place: Place) -> Option<(Items, usize)> {
    let folder = context.folder.as_deref();
    let images = tern_conversation::markdown::answer_images(&context.text);
    let target = match place {
        // A paragraph of images starts where its first image does.
        Place::Paragraph { start, at } => {
            images.iter().position(|image| image.offset >= start)? + at
        }
        Place::Inline { offset } => images.iter().position(|image| image.offset == offset)?,
    };
    let mut index = None;
    let mut items = Vec::new();
    for (position, image) in images.iter().enumerate() {
        let Some(item) = ViewerItem::at(&image.src, &image.alt, folder) else {
            continue;
        };
        if position == target {
            index = Some(items.len());
        }
        items.push(item);
    }
    Some((items.into(), index?))
}

/// What a Markdown preview draws its image `src` from, so its images read
/// as the conversation's do, where the text view would fetch them over a
/// network it does not have: a web image fetched by tern, a file read from
/// `folder` when relative, the Markdown file's folder, and the bytes of a
/// `data:` URL. Files are read only when `local` says the Markdown is on
/// this Mac. Each is read once, off the UI thread, and the window draws
/// again when it is; one that cannot be read draws nothing.
pub fn markdown_image(src: &str, folder: Option<&str>, local: bool) -> ImageSource {
    let src = src.trim();
    let source = if tern_conversation::html_images::is_data_url(src) {
        Some(Source::Web(src.to_owned().into()))
    } else {
        match logic::locate(src, folder) {
            Some(ImageLocation::Web(url)) => Some(Source::Web(url.into())),
            Some(ImageLocation::File(path)) if local => Some(Source::File(path.into())),
            _ => None,
        }
    };
    let Some(source) = source else {
        return ImageSource::Custom(Arc::new(|_, _| Some(Err(unreadable()))));
    };
    let item = ViewerItem {
        name: "image".into(),
        source,
        location: None,
    };
    ImageSource::Custom(Arc::new(move |window, cx| {
        known::draw_whole(&item, window, cx).source()
    }))
}

/// Starts reading how large `item` is for its thumbnail, unless it was. None
/// of its pixels are decoded before a row that shows it is laid out.
pub fn preload(item: &ViewerItem, cx: &mut App) {
    known::measure(item, cx);
}

/// Looks again at the files whose images show, for another image written over
/// them. Call it when the conversation's rows change.
pub fn look_again(cx: &App) {
    known::look_again(cx);
}

/// Reads the images beside the Markdown previews again, as one is refreshed:
/// another image written over one shows in its place, and one that is gone
/// goes.
pub fn refresh_previews(cx: &App) {
    known::refresh_previews(cx);
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::read_file;

    #[test]
    fn only_a_regular_file_is_read_as_an_image() {
        let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert!(read_file(&crate_dir.join("Cargo.toml")).is_some());
        assert_eq!(read_file(crate_dir), None);
        assert_eq!(read_file(&crate_dir.join("missing.png")), None);
        // A device that never ends is refused before it is opened.
        #[cfg(unix)]
        assert_eq!(read_file(Path::new("/dev/zero")), None);
    }
}
