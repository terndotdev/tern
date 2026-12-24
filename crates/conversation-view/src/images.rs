//! Images in the conversation, wherever they show: a click opens the viewer
//! at the image, among the others of its message or group, and a right
//! click opens the image's menu, as Orca's image menus and upstream's
//! `MediaActions.tsx` offer it. The viewer and the menu read the image's
//! bytes here.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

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
use tern_ui::copy_feedback::copy_from_menu;
use tern_ui::look::{self, Lucide, Spinner};
use tern_ui::textures::drop_image;

mod decode;
mod thumbnails;

use decode::Head;
use thumbnails::Thumbnail;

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

/// The view the conversation's images show in: it opens the viewer and an
/// image's menu over itself, and holds the images sent messages carry.
pub trait ImageHost: Sized + 'static {
    /// Opens the viewer over the window at `index` of `items`.
    fn open_viewer(
        &mut self,
        items: Items,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    );

    /// Opens the menu of the image at `index` of `items` at `position`.
    /// `in_viewer` is for the viewer's own image, which needs no View
    /// Larger.
    fn open_image_menu(
        &mut self,
        items: Items,
        index: usize,
        in_viewer: bool,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    );

    /// The images sent messages carry, as fetched.
    fn sent_images(&self) -> &SentImages;
}

/// An image a sent message carries, as fetched from the server.
#[derive(Clone)]
pub enum SentImage {
    Loading,
    /// The image and its width over its height.
    Ready(Arc<Image>, f32),
    Failed,
}

/// The images of sent messages, by attachment id, shared with the rows.
pub type SentImages = Rc<RefCell<HashMap<SharedString, SentImage>>>;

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

/// An image read whole, with its size.
#[derive(Clone)]
pub struct Loaded {
    pub image: Arc<Image>,
    pub natural: Extent,
    /// Whether it is a vector, which draws sharp at any size.
    pub vector: bool,
    /// Its pixels, decoded off the UI thread with its bytes for a file or a
    /// web image, so it draws on the frame it is ready. GPUI decodes `image`
    /// itself on the frame that first draws it and asks the view it was
    /// drawn in for another frame, which an image inside a text view can
    /// wait on until something else draws the window.
    pub pixels: Option<Arc<RenderImage>>,
}

impl Loaded {
    /// `image` with its size, read from its header, or `None` when it is no
    /// image GPUI draws.
    fn measured(image: Arc<Image>) -> Option<Self> {
        let head = match image.format {
            ImageFormat::Svg => Head::VECTOR,
            _ => decode::head(Cursor::new(&image.bytes))?,
        };
        Some(Self {
            image,
            natural: head.natural,
            vector: head.vector,
            pixels: None,
        })
    }

    /// What the viewer draws: its pixels once decoded.
    pub(crate) fn picture(&self) -> Picture {
        Picture {
            source: match &self.pixels {
                Some(pixels) => ImageSource::Render(pixels.clone()),
                None => ImageSource::Image(self.image.clone()),
            },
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
            let fetched = thumbnails::bytes(item, cx).or_else(|| match cached(item, cx) {
                Some(MediaState::Ready(loaded)) => Some(loaded.image),
                _ => None,
            });
            if let Some(image) = fetched {
                return Some(Task::ready(Some(image)));
            }
            let url = url.to_string();
            executor.spawn(async move { fetch(&url).and_then(image_of) })
        }
    })
}

/// Reads `item`'s image for the viewer, off the UI thread when it must, with
/// every pixel it has. `None` while a sent image is still being fetched,
/// which the caller asks again for. The viewer lets go of it with
/// [`release`].
pub(crate) fn load(item: &ViewerItem, sent: &SentImages, cx: &App) -> Option<Task<Option<Loaded>>> {
    if let Some(MediaState::Ready(loaded)) = cached(item, cx) {
        return Some(Task::ready(Some(loaded)));
    }
    let read = read(item, sent, cx)?;
    // GPUI decodes those the thread view holds, once for every view.
    let decodes = matches!(item.source, Source::File(_) | Source::Web(_));
    let svg = cx.svg_renderer();
    Some(cx.background_executor().spawn(async move {
        let mut loaded = Loaded::measured(read.await?)?;
        if decodes {
            loaded.pixels = Some(decode::pixels(&loaded.image, None, &svg)?);
        }
        Some(loaded)
    }))
}

/// What the conversation draws `item` from, for the viewer to show in its
/// place until it has read all of it, or when it cannot.
pub(crate) fn stand_in(item: &ViewerItem, cx: &App) -> Option<Picture> {
    let Some(Thumbnail::Ready(small)) = thumbnails::get(item, cx) else {
        return None;
    };
    Some(Picture {
        source: ImageSource::Render(small.pixels?),
        natural: small.natural,
        vector: small.vector,
    })
}

/// Lets go of `loaded`, which [`load`] read of `item` for a view that is done
/// with it: its pixels go from the windows' memory too. Those a Markdown
/// preview draws too stay, and so does an image without pixels of its own,
/// which GPUI decodes and keeps for every view that draws it.
pub(crate) fn release(item: &ViewerItem, loaded: Loaded, cx: &mut App) {
    let Some(pixels) = loaded.pixels else {
        return;
    };
    let kept = match cached(item, cx) {
        Some(MediaState::Ready(kept)) => kept.pixels,
        _ => None,
    };
    if !kept.is_some_and(|kept| Arc::ptr_eq(&kept, &pixels)) {
        drop_image(pixels, cx);
    }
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
pub fn viewable<V: ImageHost>(
    element: Stateful<Div>,
    items: &Items,
    index: usize,
    view: &WeakEntity<V>,
) -> Stateful<Div> {
    let (open_items, open_view) = (items.clone(), view.clone());
    let (menu_items, menu_view) = (items.clone(), view.clone());
    element
        .cursor_pointer()
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            let items = open_items.clone();
            // The view outlives its rows, so the update only fails while it closes.
            let _ = open_view.update(cx, |view, cx| view.open_viewer(items, index, window, cx));
        })
        .on_mouse_down(MouseButton::Right, move |event, window, cx| {
            cx.stop_propagation();
            cx.set_global(ImageMenuOpened(true));
            let items = menu_items.clone();
            let position = event.position;
            let _ = menu_view.update(cx, |view, cx| {
                view.open_image_menu(items, index, false, position, window, cx)
            });
        })
}

/// The menu of the image at `index` of `items`, with `groups` of its items.
pub fn image_menu<V: ImageHost>(
    mut menu: PopupMenu,
    groups: &[Vec<ImageMenuItem>],
    items: &Items,
    index: usize,
    folder: Option<SharedString>,
    view: &WeakEntity<V>,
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
            let (items, view, folder) = (items.clone(), view.clone(), folder.clone());
            menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                act(action, &items, index, folder.as_deref(), &view, window, cx)
            }));
        }
    }
    menu
}

/// Does what the menu's `action` says to the image at `index` of `items`.
fn act<V: ImageHost>(
    action: ImageMenuItem,
    items: &Items,
    index: usize,
    folder: Option<&str>,
    view: &WeakEntity<V>,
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
            // The view outlives its menus.
            let _ = view.update(cx, |view, cx| view.open_viewer(items, index, window, cx));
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
                view,
                window,
                opening,
                cx,
                move |item, image, cx| match action {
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
fn with_image<V: ImageHost>(
    item: &ViewerItem,
    view: &WeakEntity<V>,
    window: AnyWindowHandle,
    opening: Option<&'static str>,
    cx: &mut App,
    then: impl FnOnce(&ViewerItem, Arc<Image>, &mut App) + 'static,
) {
    let Some(sent) = view
        .upgrade()
        .map(|view| view.read(cx).sent_images().clone())
    else {
        return;
    };
    let Some(task) = read(item, &sent, cx) else {
        if let Some(failure) = opening {
            crate::desktop::show_failure(window, failure, cx);
        }
        return;
    };
    let item = item.clone();
    let failure = opening.unwrap_or(t(cx).image_unavailable);
    cx.spawn(async move |cx| {
        let image = task.await;
        cx.update(|cx| match image {
            Some(image) => then(&item, image, cx),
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
        if let Some(path) = path {
            return runtime.block_on(crate::desktop::open_image(&path));
        }
        let directory = tempfile::Builder::new().prefix("tern-image-").tempdir()?;
        let name = Path::new(&name).file_name().map_or_else(
            || format!("image.{}", image.format.extension()).into(),
            |name| name.to_os_string(),
        );
        let path = directory.path().join(name);
        std::fs::write(&path, &image.bytes)?;
        runtime.block_on(crate::desktop::open_image(&path))?;
        let _ = directory.keep();
        Ok(())
    });
}

/// Where the viewer's image frame was last drawn, in window coordinates.
pub type FrameBounds = Rc<Cell<Bounds<Pixels>>>;

/// The name images on lines of their own parse under, which the
/// conversation draws as media rather than as text. Images among text and
/// in a table's cells are [`InlineMedia`]'s.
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
pub struct MediaContext<V> {
    /// The message, which names its images' elements.
    pub message: SharedString,
    /// The answer's whole text, whose images a click steps through.
    pub text: SharedString,
    pub folder: Option<SharedString>,
    pub view: WeakEntity<V>,
}

impl<V> Clone for MediaContext<V> {
    fn clone(&self) -> Self {
        Self {
            message: self.message.clone(),
            text: self.text.clone(),
            folder: self.folder.clone(),
            view: self.view.clone(),
        }
    }
}

/// The images of `node`, each at most 30rem a side with its own shape, as
/// upstream bounds an answer's media, in a row that wraps.
pub fn render_media<V: ImageHost>(
    context: &MediaContext<V>,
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
            if thumbnails::measure(&item, cx).is_none() {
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

/// The size `state` shows at, at most `most`: an image in its own shape, a
/// vector as a square, and the spinner's box while it is read.
fn shown_size(state: Option<&Thumbnail>, most: Extent) -> Extent {
    match state {
        Some(Thumbnail::Ready(small)) if small.vector => {
            let side = (most.height / 2.).min(most.width);
            Extent::new(side, side)
        }
        Some(Thumbnail::Ready(small)) => {
            let scale = 1_f32
                .min(most.width / small.natural.width.max(1.))
                .min(most.height / small.natural.height.max(1.));
            Extent::new(small.natural.width * scale, small.natural.height * scale)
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
/// its place once it is laid out ([`thumbnails::pixels`]).
pub fn thumbnail(
    id: SharedString,
    item: &ViewerItem,
    most: Extent,
    cx: &App,
) -> Option<Stateful<Div>> {
    let theme = cx.theme();
    let (border, muted, radius) = (theme.border, theme.muted_foreground, px(look::RADIUS_LG));
    let state = thumbnails::get(item, cx);
    let size = shown_size(state.as_ref(), most);
    let (picture, reading) = match state {
        Some(Thumbnail::Ready(small)) => {
            // The frame's border takes a point off each side, and all there
            // is of an image a point or two across.
            let place = Extent::new((size.width - 2.).max(1.), (size.height - 2.).max(1.));
            let item = item.clone();
            let picture = img(ImageSource::Custom(Arc::new(move |window, cx| {
                thumbnails::pixels(&item, place, window, cx).map(Ok)
            })))
            .debug_selector(|| "thumbnail-picture".into())
            .size_full()
            // Left to itself, the image's own shape would set its height, a
            // fraction of a point off, and blur it.
            .aspect_ratio(place.width / place.height)
            .rounded(radius)
            .object_fit(ObjectFit::Contain);
            (Some(picture), small.pixels.is_none())
        }
        Some(Thumbnail::Failed) => return None,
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
            .tooltip(move |window, cx| {
                gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx)
            }),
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

/// The name images among text or in a table's cell parse under, which the
/// conversation draws as it draws media.
pub const INLINE_MEDIA: &str = "tern-inline-media";

/// Draws an answer's images that stand among text or in a table's cell as
/// [`render_media`] draws those on lines of their own, as upstream draws
/// every Markdown image with one `MarkdownImage`: read by tern, a spinner
/// while it is read, the image-off mark when it cannot be shown, and a click
/// that opens the viewer. Each is at most 30rem a side and narrows to the
/// room its line or its table's column leaves it.
pub struct InlineMedia<V> {
    context: MediaContext<V>,
}

impl<V> InlineMedia<V> {
    pub fn new(context: MediaContext<V>) -> Self {
        Self { context }
    }
}

impl<V: ImageHost> MarkdownPlugin for InlineMedia<V> {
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
fn inline_media<V: ImageHost>(
    context: &MediaContext<V>,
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
    if thumbnails::measure(&item, cx).is_none() {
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
    let width = shown_size(thumbnails::get(&item, cx).as_ref(), Extent::new(most, most)).width;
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
fn media_viewable<V: ImageHost>(
    cell: Stateful<Div>,
    item: ViewerItem,
    context: &MediaContext<V>,
    place: Place,
) -> Stateful<Div> {
    let (open, menu) = (context.clone(), context.clone());
    cell.cursor_pointer()
        .on_click(move |_, window, cx| {
            let Some((items, index)) = media_gallery(&open, place) else {
                return;
            };
            cx.stop_propagation();
            // The view outlives its rows, so the update only fails while it closes.
            let _ = open
                .view
                .update(cx, |view, cx| view.open_viewer(items, index, window, cx));
        })
        .on_mouse_down(MouseButton::Right, move |event, window, cx| {
            cx.stop_propagation();
            cx.set_global(ImageMenuOpened(true));
            // An image the viewer does not step to has a menu of its own.
            let (items, index) =
                media_gallery(&menu, place).unwrap_or_else(|| (Rc::from([item.clone()]), 0));
            let position = event.position;
            let _ = menu.view.update(cx, |view, cx| {
                view.open_image_menu(items, index, false, position, window, cx)
            });
        })
}

/// The answer's images that can be shown, and where among them is the
/// image at `place`. `None` for an image the viewer does not step to, as
/// one in a link.
fn media_gallery<V>(context: &MediaContext<V>, place: Place) -> Option<(Items, usize)> {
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

/// How far reading an image for a Markdown preview has come.
#[derive(Clone)]
enum MediaState {
    Loading,
    Ready(Loaded),
    Failed,
}

/// The images Markdown previews show, by where each is, read whole and once
/// for every frame that draws them.
#[derive(Default)]
struct MediaCache(HashMap<String, MediaState>);

impl Global for MediaCache {}

fn cache_key(source: &Source) -> Option<String> {
    match source {
        Source::File(path) => Some(path.to_string_lossy().into_owned()),
        Source::Web(url) => Some(url.to_string()),
        Source::Image(_) | Source::Sent(_) => None,
    }
}

/// How far reading `item` for a Markdown preview has come, if it was
/// started.
fn cached(item: &ViewerItem, cx: &App) -> Option<MediaState> {
    cx.try_global::<MediaCache>()?
        .0
        .get(&cache_key(&item.source)?)
        .cloned()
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
    if src
        .get(..5)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
    {
        let key = src.to_owned();
        return ImageSource::Custom(Arc::new(move |window, cx| {
            let state = cx
                .default_global::<MediaCache>()
                .0
                .entry(key.clone())
                .or_insert_with(|| {
                    tern_conversation::html_images::data_url(&key)
                        .and_then(image_of)
                        .and_then(Loaded::measured)
                        .map_or(MediaState::Failed, MediaState::Ready)
                })
                .clone();
            render_state(state, window, cx)
        }));
    }
    let source = match logic::locate(src, folder) {
        Some(ImageLocation::Web(url)) => Some(Source::Web(url.into())),
        Some(ImageLocation::File(path)) if local => Some(Source::File(path.into())),
        _ => None,
    };
    let Some(source) = source else {
        return ImageSource::Custom(Arc::new(|_, _| Some(Err(unreadable()))));
    };
    let item = ViewerItem {
        name: logic::file_name(src, "image").into(),
        source,
        location: None,
    };
    ImageSource::Custom(Arc::new(move |window, cx| {
        let state = media_state(&item, cx)?;
        render_state(state, window, cx)
    }))
}

/// An image as GPUI draws it once read: `None` while it is read.
fn render_state(
    state: MediaState,
    window: &mut Window,
    cx: &mut App,
) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
    match state {
        MediaState::Loading => None,
        MediaState::Ready(loaded) => match loaded.pixels {
            Some(pixels) => Some(Ok(pixels)),
            None => loaded.image.use_render_image(window, cx).map(Ok),
        },
        MediaState::Failed => Some(Err(unreadable())),
    }
}

fn unreadable() -> ImageCacheError {
    ImageCacheError::Asset("the image could not be read".into())
}

/// Starts reading how large `item` is for its thumbnail, unless it was. None
/// of its pixels are decoded before a row that shows it is laid out.
pub fn preload(item: &ViewerItem, cx: &mut App) {
    thumbnails::measure(item, cx);
}

/// How far reading `item` for a Markdown preview has come, starting it the
/// first time. The window draws again once it is read.
fn media_state(item: &ViewerItem, cx: &mut App) -> Option<MediaState> {
    let key = cache_key(&item.source)?;
    if let Some(state) = cx.default_global::<MediaCache>().0.get(&key) {
        return Some(state.clone());
    }
    cx.default_global::<MediaCache>()
        .0
        .insert(key.clone(), MediaState::Loading);
    let empty: SentImages = Rc::default();
    let (read, svg) = (read(item, &empty, cx)?, cx.svg_renderer());
    let task = cx.background_spawn(async move {
        let mut loaded = Loaded::measured(read.await?)?;
        loaded.pixels = Some(decode::whole(&loaded.image, &svg)?);
        Some(loaded)
    });
    cx.spawn(async move |cx| {
        let state = match task.await {
            Some(loaded) => MediaState::Ready(loaded),
            None => MediaState::Failed,
        };
        cx.update(|cx| {
            cx.default_global::<MediaCache>().0.insert(key, state);
            cx.refresh_windows();
        });
    })
    .detach();
    Some(MediaState::Loading)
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
