//! The images in files and on the web, read once each for every view that
//! draws them: small in the conversation, and whole in a Markdown preview. An
//! image's size comes first, from its header alone, so a row has its height
//! before its pictures. Its pixels are decoded once an element that draws it
//! is laid out, and [`tern_ui::pictures`] holds them while it shows and as
//! long as there is room after.
//!
//! A file may be written again, as an agent writes its screenshots over each
//! other. So one that shows is looked at again as it comes into view and when
//! the rows change ([`look_again`]), and what it holds now takes its place. A
//! refresh of the Markdown that shows one looks at once ([`refresh_previews`]).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher as _};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use gpui_kit::{App, AppContext as _, Global, Image, SvgRenderer, Task, Window, size};
use tern_conversation::image_viewer::Extent;
use tern_ui::pictures::decode::{self, Fit, Head};
use tern_ui::pictures::{self, Decoded, Key, Picture};

use super::{SentImages, Source, ViewerItem};
use crate::fonts::Fonts;

#[cfg(test)]
mod tests;

/// The least time between two looks at a file, so rows that change many times
/// a second, as while an answer is written, do not read the disk each time.
const LOOKS: Duration = Duration::from_secs(1);
/// How much memory the bytes of the images fetched from the web may take.
/// They stay to be decoded again without the network.
const FETCHED: usize = 64 << 20;

/// How an image is drawn.
#[derive(Debug, Clone, Copy)]
pub(super) enum Form {
    /// Smaller than it is, in the conversation.
    Small,
    /// Whole, in a Markdown preview, which lays it out by its pixels and plays
    /// an animation.
    Whole,
}

impl Form {
    fn decode(self, image: &Image, asked: (u32, u32), svg: &SvgRenderer) -> Option<Decoded> {
        match self {
            Form::Small => {
                let most = size(asked.0 as f32, asked.1 as f32);
                decode::decoded(image, Fit::Inside(most), svg)
            }
            Form::Whole => decode::whole(image, svg).map(Decoded::new),
        }
    }
}

/// What is known of an image.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Known {
    /// Its size is being read.
    Measuring,
    Sized {
        natural: Extent,
        vector: bool,
    },
    Failed,
}

impl Known {
    fn sized(head: Head) -> Self {
        Known::Sized {
            natural: Extent::new(head.natural.width, head.natural.height),
            vector: head.vector,
        }
    }
}

/// Where an image is, hashed: a `data:` URL is as long as the image in it, and
/// would stay with what is known of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Place(u64);

impl Place {
    /// `None` for an image that is neither in a file nor on the web.
    fn of(item: &ViewerItem) -> Option<Self> {
        let mut hasher = DefaultHasher::new();
        match &item.source {
            Source::File(path) => ("file", path).hash(&mut hasher),
            Source::Web(url) => ("web", url).hash(&mut hasher),
            Source::Image(_) | Source::Sent(_) | Source::Diagram(_) => return None,
        }
        Some(Self(hasher.finish()))
    }
}

/// By where each image is.
#[derive(Default)]
struct Library(HashMap<Place, Entry>);

impl Global for Library {}

struct Entry {
    known: Known,
    /// What each form of it is held by.
    small: Key,
    whole: Key,
    /// The file it is in, and how that was when it was read.
    file: Option<(PathBuf, Option<Stamp>)>,
    look: Look,
}

/// The looks at a file. Not written as the rest of [`Library`] is, since a
/// view that draws an image would then count as changed with each.
#[derive(Default)]
struct Look {
    last: Cell<Option<Instant>>,
    next: RefCell<Option<Task<()>>>,
    /// Whether a refresh found no file, until one is there again. A Markdown
    /// preview then draws no image, as it does for a file that never was. The
    /// conversation goes on drawing what the file held when it was named.
    gone: Cell<bool>,
}

/// What tells that a file was written again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    modified: Option<SystemTime>,
    bytes: u64,
}

impl Stamp {
    fn new(metadata: &std::fs::Metadata) -> Self {
        Self {
            modified: metadata.modified().ok(),
            bytes: metadata.len(),
        }
    }

    fn of(path: &Path) -> Option<Self> {
        std::fs::metadata(path).ok().as_ref().map(Self::new)
    }
}

impl Entry {
    fn key(&self, form: Form) -> Key {
        match form {
            Form::Small => self.small,
            Form::Whole => self.whole,
        }
    }

    /// What is known of it. Its header can be fine and its pixels broken.
    fn known(&self, cx: &App) -> Known {
        let broken = [self.small, self.whole]
            .iter()
            .any(|key| pictures::get(*key, cx).failed);
        if broken { Known::Failed } else { self.known }
    }
}

fn entry(at: Place, cx: &App) -> Option<&Entry> {
    cx.try_global::<Library>()?.0.get(&at)
}

/// What is known of `item`, if it was read.
pub(super) fn get(item: &ViewerItem, cx: &App) -> Option<Known> {
    Some(entry(Place::of(item)?, cx)?.known(cx))
}

/// What the conversation draws `item` from, and by what key it is held.
pub(super) fn small(item: &ViewerItem, cx: &App) -> Option<(Key, Picture)> {
    let key = entry(Place::of(item)?, cx)?.small;
    Some((key, pictures::get(key, cx)))
}

/// What is known of `item`, reading its size the first time. The windows draw
/// again once that is there. `None` for an image that is neither in a file nor
/// on the web.
pub(super) fn measure(item: &ViewerItem, cx: &mut App) -> Option<Known> {
    let at = Place::of(item)?;
    if let Some(entry) = entry(at, cx) {
        let known = entry.known(cx);
        if known == Known::Failed || entry.look.gone.get() {
            look(at, entry, cx);
        }
        return Some(known);
    }
    let file = match &item.source {
        Source::File(path) => Some(path.clone()),
        _ => None,
    };
    let entry = Entry {
        known: Known::Measuring,
        small: Key::new("small", at),
        whole: Key::new("whole", at),
        file: file.clone().map(|path| (path, None)),
        look: Look::default(),
    };
    cx.default_global::<Library>().0.insert(at, entry);
    let measured: Task<(Option<Stamp>, Option<Head>)> = match file {
        Some(path) => cx.background_spawn(async move {
            let Some(file) = super::open_file(&path) else {
                return (Stamp::of(&path), None);
            };
            let stamp = file.metadata().ok().as_ref().map(Stamp::new);
            (stamp, decode::head(BufReader::new(file)))
        }),
        None => {
            let read = read(item, cx);
            cx.background_spawn(async move {
                let image = read.await;
                let head = image.and_then(|image| super::head_of(&image));
                (None, head)
            })
        }
    };
    cx.spawn(async move |cx| {
        let (stamp, head) = measured.await;
        cx.update(|cx| {
            let now = cx.background_executor().now();
            if let Some(entry) = cx.default_global::<Library>().0.get_mut(&at) {
                entry.known = head.map_or(Known::Failed, Known::sized);
                if let Some((_, seen)) = &mut entry.file {
                    *seen = stamp;
                }
                entry.look.last.set(Some(now));
            }
            cx.refresh_windows();
        });
    })
    .detach();
    Some(Known::Measuring)
}

/// `item` for the element being drawn, whose place is `place` big, once its
/// size is known: the pixels there are, while more are decoded if the place
/// shows more.
pub(super) fn draw_small(
    item: &ViewerItem,
    place: Extent,
    window: &mut Window,
    cx: &mut App,
) -> Picture {
    let Some(Known::Sized { natural, vector }) = get(item, cx) else {
        return Picture::default();
    };
    let scale = window.scale_factor();
    let place = size(place.width * scale, place.height * scale);
    // A vector has as many pixels as the place.
    let natural = if vector {
        place
    } else {
        size(natural.width, natural.height)
    };
    let asked = decode::fitted(natural, place);
    draw(item, Form::Small, asked, window, cx)
}

/// `item` with all its pixels, for the element of a Markdown preview being
/// drawn.
pub(super) fn draw_whole(item: &ViewerItem, window: &mut Window, cx: &mut App) -> Picture {
    let known = measure(item, cx);
    let gone = Place::of(item)
        .and_then(|at| entry(at, cx))
        .is_some_and(|entry| entry.look.gone.get());
    match known.filter(|_| !gone) {
        Some(Known::Sized { .. }) => draw(item, Form::Whole, pictures::ALL, window, cx),
        Some(Known::Measuring) => Picture::default(),
        Some(Known::Failed) | None => Picture {
            failed: true,
            ..Picture::default()
        },
    }
}

fn draw(
    item: &ViewerItem,
    form: Form,
    asked: (u32, u32),
    window: &mut Window,
    cx: &mut App,
) -> Picture {
    let Some((at, key)) = Place::of(item).and_then(|at| Some((at, entry(at, cx)?.key(form))))
    else {
        return Picture::default();
    };
    let came = !key.is_drawn(cx);
    let picture = pictures::draw(key, asked, window, cx, |cx| {
        let (read, svg, fonts) = (read(item, cx), cx.svg_renderer(), Fonts::new(cx));
        cx.background_spawn(async move {
            let image = read.await?;
            fonts.ready_for(&image).await;
            form.decode(&image, asked, &svg)
        })
    });
    if came && let Some(entry) = entry(at, cx) {
        look(at, entry, cx);
    }
    picture
}

/// Looks again at the files whose images show, or could not be read, for
/// another image written over them, or one that is there now. Call it when the
/// conversation's rows change.
pub(super) fn look_again(cx: &App) {
    let Some(library) = cx.try_global::<Library>() else {
        return;
    };
    for (at, entry) in &library.0 {
        let shows = entry.small.is_drawn(cx) || entry.whole.is_drawn(cx);
        if shows || entry.known(cx) == Known::Failed {
            look(*at, entry, cx);
        }
    }
}

/// Looks at once at the files whose images a Markdown preview holds, or that
/// could not be read, as the user refreshed the Markdown.
pub(super) fn refresh_previews(cx: &App) {
    let Some(library) = cx.try_global::<Library>() else {
        return;
    };
    for (at, entry) in &library.0 {
        if pictures::asked(entry.whole, cx).is_some() || entry.known(cx) == Known::Failed {
            look_after(Duration::ZERO, true, *at, entry, cx);
        }
    }
}

/// Looks at the file the image `at` its place is in, now or once [`LOOKS`] is
/// up since the last time, unless a look is on its way.
fn look(at: Place, entry: &Entry, cx: &App) {
    if entry.look.next.borrow().is_some() {
        return;
    }
    let now = cx.background_executor().now();
    let wait = entry.look.last.get().map_or(Duration::ZERO, |last| {
        LOOKS.saturating_sub(now.saturating_duration_since(last))
    });
    look_after(wait, false, at, entry, cx);
}

/// Looks at the file the image `at` its place is in after `wait`, in place of
/// any look on its way. A `refresh` lets go of the image of a file that is
/// gone.
fn look_after(wait: Duration, refresh: bool, at: Place, entry: &Entry, cx: &App) {
    let Some((path, _)) = &entry.file else {
        return;
    };
    let executor = cx.background_executor().clone();
    let path = path.clone();
    let look = cx.spawn(async move |cx| {
        executor.timer(wait).await;
        let mut broken = None;
        loop {
            let held = cx.update(|cx| Held::now(at, broken, cx));
            let path = path.clone();
            match executor.spawn(async move { held.read(&path) }).await {
                Seen::Same => {
                    cx.update(|cx| set_gone(at, false, cx));
                    break;
                }
                Seen::Gone => {
                    if refresh {
                        cx.update(|cx| set_gone(at, true, cx));
                    }
                    break;
                }
                Seen::Another(another) => {
                    cx.update(|cx| another.take(at, cx));
                    break;
                }
                Seen::Writing(stamp) => {
                    broken = stamp;
                    executor.timer(LOOKS).await;
                }
            }
        }
        cx.update(|cx| {
            if let Some(entry) = self::entry(at, cx) {
                entry.look.last.set(Some(executor.now()));
                // This is the task running; let it finish.
                if let Some(task) = entry.look.next.take() {
                    task.detach();
                }
            }
        });
    });
    *entry.look.next.borrow_mut() = Some(look);
}

/// Notes whether the file the image `at` its place is in is gone.
fn set_gone(at: Place, gone: bool, cx: &mut App) {
    if entry(at, cx).is_some_and(|entry| entry.look.gone.replace(gone) != gone) {
        cx.refresh_windows();
    }
}

/// What is held of a file's image as it is looked at again.
struct Held {
    seen: Option<Stamp>,
    /// How the file was when it held no image.
    broken: Option<Stamp>,
    /// The pixels asked for of each form of it.
    small: Option<(u32, u32)>,
    whole: Option<(u32, u32)>,
    svg: SvgRenderer,
}

/// What a look at a file came to.
enum Seen {
    /// It is as it was.
    Same,
    /// It is gone. What was read of it stays, unless a refresh looked.
    Gone,
    Another(Another),
    /// It holds no whole image, as while it is written, and how it was then,
    /// unless it changed as it was read.
    Writing(Option<Stamp>),
}

/// What a file written again holds.
struct Another {
    stamp: Stamp,
    head: Head,
    small: Option<Decoded>,
    whole: Option<Decoded>,
}

impl Held {
    fn now(at: Place, broken: Option<Stamp>, cx: &App) -> Self {
        let entry = entry(at, cx);
        let asked = |form| pictures::asked(entry?.key(form), cx);
        Self {
            seen: entry
                .and_then(|entry| entry.file.as_ref())
                .and_then(|(_, seen)| *seen),
            broken,
            small: asked(Form::Small),
            whole: asked(Form::Whole),
            svg: cx.svg_renderer(),
        }
    }

    fn read(self, path: &Path) -> Seen {
        let Some(stamp) = Stamp::of(path) else {
            return Seen::Gone;
        };
        if self.seen == Some(stamp) || self.broken == Some(stamp) {
            return Seen::Same;
        }
        let another = self.decode(path, stamp);
        if Stamp::of(path) != Some(stamp) {
            return Seen::Writing(None);
        }
        another.map_or(Seen::Writing(Some(stamp)), Seen::Another)
    }

    /// The image the file holds, in the forms held, all of which must decode.
    fn decode(&self, path: &Path, stamp: Stamp) -> Option<Another> {
        let image = super::image_of(super::read_file(path)?)?;
        let head = super::head_of(&image)?;
        let form = |form: Form, asked: Option<(u32, u32)>| match asked {
            Some(asked) => form.decode(&image, asked, &self.svg).map(Some),
            None => Some(None),
        };
        Some(Another {
            stamp,
            head,
            small: form(Form::Small, self.small)?,
            whole: form(Form::Whole, self.whole)?,
        })
    }
}

impl Another {
    /// Takes the place of the image that was `at` its place, its size too.
    fn take(self, at: Place, cx: &mut App) {
        let Some(entry) = cx.default_global::<Library>().0.get_mut(&at) else {
            return;
        };
        entry.known = Known::sized(self.head);
        entry.look.gone.set(false);
        if let Some((_, seen)) = &mut entry.file {
            *seen = Some(self.stamp);
        }
        let (small, whole) = (entry.small, entry.whole);
        pictures::replace(small, self.small, cx);
        pictures::replace(whole, self.whole, cx);
        cx.refresh_windows();
    }
}

/// Reads the bytes of `item`, which is in a file or on the web.
fn read(item: &ViewerItem, cx: &App) -> Task<Option<Arc<Image>>> {
    let none: SentImages = Rc::default();
    super::read(item, &none, cx).unwrap_or(Task::ready(None))
}

/// The bytes of the images fetched from the web, by address, the one used
/// last at the end.
#[derive(Default)]
struct Fetched(RefCell<VecDeque<(String, Arc<Image>)>>);

impl Global for Fetched {}

/// The image at `url`, if it was fetched and its bytes are still here.
pub(super) fn fetched(url: &str, cx: &App) -> Option<Arc<Image>> {
    let mut fetched = cx.try_global::<Fetched>()?.0.borrow_mut();
    let at = fetched.iter().position(|(of, _)| of == url)?;
    let last = fetched.remove(at)?;
    let image = last.1.clone();
    fetched.push_back(last);
    Some(image)
}

/// Keeps the bytes of the image at `url`, and lets go of those used longest
/// ago past [`FETCHED`].
pub(super) fn keep_fetched(url: &str, image: &Arc<Image>, cx: &mut App) {
    let fetched = cx.default_global::<Fetched>().0.get_mut();
    fetched.retain(|(of, _)| of != url);
    fetched.push_back((url.to_owned(), image.clone()));
    let mut bytes: usize = fetched.iter().map(|(_, image)| image.bytes.len()).sum();
    while bytes > FETCHED && fetched.len() > 1 {
        if let Some((_, oldest)) = fetched.pop_front() {
            bytes -= oldest.bytes.len();
        }
    }
}
