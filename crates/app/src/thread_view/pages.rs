//! The pages agents show in the conversation (`html_render`): fetched with the
//! thread's other attachments, and shown as pictures, which tern draws and
//! which scroll with the conversation as the rest of it does. A web view out
//! of sight pictures the pages one after another (`tern_preview_view::frame`).
//! A page the reader reaches for gets a web view of its own, and gives it back
//! for a fresh picture once the reader has left it.

use std::cell::Cell;
use std::time::{Duration, Instant};

use tern_preview_view::frame::viewer::{PageViewer, ViewerEvent};
use tern_preview_view::frame::{FrameEvent, PageFrame, Picture};

use super::*;

/// How many pages keep a web view of their own at once. Each is a process of
/// its own.
const KEPT: usize = 3;
/// How much memory the pictures of the pages may hold, in bytes: about two
/// dozen pages of a screen each.
const PICTURES: usize = 256 << 20;
/// How many measured heights are remembered, as upstream's.
const REMEMBERED: usize = 200;
/// How long the conversation keeps still before it is at rest. A web view
/// that comes or goes holds up the frame it does so in, so while the reader
/// scrolls, none does.
const RESTS: Duration = Duration::from_millis(150);
/// How long the pointer rests on a page's picture before the page gets a web
/// view.
const REACHES: Duration = Duration::from_millis(300);
/// How long the reader is away from a page with a web view before the page
/// gives it back.
const LEAVES: Duration = Duration::from_secs(1);
/// How long the painter waits for a page to be drawn before it leaves the
/// page to a web view of its own.
const PAINTS: Duration = Duration::from_secs(5);

/// Shared with the rows, which read it as they draw.
#[derive(Default)]
pub(super) struct Pages {
    /// By the attachment that holds the page.
    loads: HashMap<SharedString, Load>,
    /// The pages with a web view of their own: those the reader reached for,
    /// and those too tall to picture. The one that got it last is last.
    frames: Vec<Live>,
    /// The web view that pictures the pages without a picture, one after
    /// another: those in view first, then those nearest to it.
    painter: Option<Painter>,
    /// The last picture of each page, the oldest first, which shows in the
    /// page's place.
    pictures: Vec<(SharedString, Picture)>,
    /// The pages that gave no picture, which show in a web view.
    unpictured: HashSet<SharedString>,
    /// How wide the rows draw a page, as they were laid out last. The painter
    /// lays its page out as wide.
    width: Rc<Cell<Option<Pixels>>>,
    /// How tall each page was last, so its row opens at that.
    heights: HashMap<SharedString, f32>,
    viewer: Option<(Entity<PageViewer>, Subscription, Option<FocusHandle>)>,
    /// Where the reader scrolled the conversation to last, and what waits for
    /// it to rest while it moves.
    scrolled: Option<ListOffset>,
    resting: Option<Task<()>>,
    /// The page whose picture the pointer is on, until it gets a web view.
    reaching: Option<(SharedString, Task<()>)>,
    /// Looks for the pages with a web view that the reader left.
    watching: Option<Task<()>>,
}

/// A page with a web view of its own.
struct Live {
    page: SharedString,
    frame: Entity<PageFrame>,
    _told: Subscription,
    /// Since when the reader is away from it.
    left: Option<Instant>,
    /// Whether it was asked for a picture to show in its place.
    picturing: bool,
    /// The picture that shows in its place from the next frame, drawn over
    /// the page for this one, so no frame shows neither.
    leaving: Option<Picture>,
}

/// The web view that pictures the pages, as wide as a page in the
/// conversation and out of sight: [`ThreadView::render_painter`].
struct Painter {
    frame: Entity<PageFrame>,
    _told: Subscription,
    /// The page it pictures now, and since when.
    page: Option<(SharedString, Instant)>,
}

enum Load {
    Loading,
    Failed,
    Ready(Rc<str>),
}

impl Pages {
    pub(super) fn viewer(&self) -> Option<Entity<PageViewer>> {
        self.viewer.as_ref().map(|(viewer, ..)| viewer.clone())
    }

    fn live(&self, page: &str) -> Option<&Live> {
        self.frames.iter().find(|live| live.page.as_ref() == page)
    }

    /// The page's picture, where it shows the page in tern's theme now.
    fn picture(&self, page: &str, cx: &App) -> Option<&Picture> {
        (self.pictures.iter())
            .find(|(id, picture)| id.as_ref() == page && picture.fits(cx))
            .map(|(_, picture)| picture)
    }

    fn is_moving(&self) -> bool {
        self.resting.is_some()
    }
}

impl ThreadView {
    /// Asks for the pages of the rows that are not fetched yet, and lets go of
    /// those no row shows any more.
    pub(super) fn load_pages(&mut self, cx: &mut Context<Self>) {
        let shown: HashSet<SharedString> = self
            .rows
            .iter()
            .filter_map(|row| match row {
                Row::Page { attachment, .. } => Some(attachment.clone()),
                _ => None,
            })
            .collect();
        let pages = &mut self.pages;
        pages.loads.retain(|id, _| shown.contains(id));
        pages.frames.retain(|live| shown.contains(&live.page));
        pages.unpictured.retain(|id| shown.contains(id));
        if (pages.reaching.as_ref()).is_some_and(|(id, _)| !shown.contains(id)) {
            pages.reaching = None;
        }
        if shown.is_empty() {
            pages.painter = None;
        } else if let Some(painter) = &mut pages.painter
            && (painter.page.as_ref()).is_some_and(|(id, _)| !shown.contains(id))
        {
            painter.page = None;
        }
        let (pictures, gone) = std::mem::take(&mut pages.pictures)
            .into_iter()
            .partition(|(id, _)| shown.contains(id));
        pages.pictures = pictures;
        release(gone, cx);
        for id in shown {
            if !self.pages.loads.contains_key(&id) {
                self.load_page(id, cx);
            }
        }
    }

    fn load_page(&mut self, id: SharedString, cx: &mut Context<Self>) {
        cx.emit(ThreadViewEvent::LoadAttachment(id.to_string()));
        self.pages.loads.insert(id, Load::Loading);
        cx.notify();
    }

    /// Takes the bytes of a page, or why they did not load. Answers those of
    /// anything else back.
    pub(super) fn page_bytes(
        &mut self,
        id: &str,
        result: Result<Vec<u8>, String>,
        cx: &mut Context<Self>,
    ) -> Option<Result<Vec<u8>, String>> {
        let Some(load) = self.pages.loads.get_mut(id) else {
            return Some(result);
        };
        *load = match result {
            Ok(bytes) => Load::Ready(String::from_utf8_lossy(&bytes).into()),
            Err(_) => Load::Failed,
        };
        cx.notify();
        None
    }

    /// Hears that the conversation may have scrolled. While the reader scrolls
    /// it, the pages show their pictures, and no web view comes or goes.
    pub(super) fn pages_scrolled(&mut self, cx: &mut Context<Self>) {
        let scroller = self.scroller.read(cx);
        let (at, follows) = (scroller.logical_scroll_top(), scroller.is_following_tail());
        let before = self.pages.scrolled.replace(at);
        // Following what the agent writes is not the reader scrolling.
        if before.is_none_or(|before| before == at) || follows {
            return;
        }
        self.pages.resting = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RESTS).await;
            let _ = this.update(cx, |this, cx| {
                this.pages.resting = None;
                cx.notify();
            });
        }));
    }

    /// Whether the pointer is on the row of `page`, as the window last saw it.
    fn pointer_on_page(&self, page: &str, window: &Window, cx: &App) -> bool {
        self.page_row(page)
            .and_then(|row| self.scroller.read(cx).item_bounds(row))
            .is_some_and(|bounds| bounds.contains(&window.mouse_position()))
    }

    /// The page the painter pictures, unless it is free for another: one
    /// that takes longer than [`PAINTS`] is left to a web view of its own.
    fn painting(&mut self) -> Option<&SharedString> {
        let painter = self.pages.painter.as_mut()?;
        if let Some((page, _)) = painter.page.take_if(|(_, since)| since.elapsed() > PAINTS) {
            self.pages.unpictured.insert(page);
        }
        let painter = self.pages.painter.as_ref()?;
        painter.page.as_ref().map(|(page, _)| page)
    }

    /// The pages without a picture that the painter can take, by their row
    /// and height: none while the conversation moves or the painter is busy.
    fn to_paint(&self, cx: &App) -> impl Iterator<Item = (usize, SharedString, f32)> {
        let pages = &self.pages;
        let busy = pages.is_moving()
            || (pages.painter.as_ref()).is_some_and(|painter| {
                (painter.page.as_ref()).is_some_and(|(_, since)| since.elapsed() <= PAINTS)
            });
        self.rows
            .iter()
            .enumerate()
            .filter(move |_| !busy)
            .filter_map(move |(at, row)| match row {
                Row::Page {
                    attachment, height, ..
                } if matches!(pages.loads.get(attachment), Some(Load::Ready(_)))
                    && pages.live(attachment).is_none()
                    && !pages.unpictured.contains(attachment)
                    && pages.picture(attachment, cx).is_none() =>
                {
                    let height = pages.heights.get(attachment).copied().unwrap_or(*height);
                    Some((at, attachment.clone(), height))
                }
                _ => None,
            })
    }

    /// Has the painter picture the next page without a picture: one in view,
    /// or else the one nearest to it while the pictures have room.
    fn paint_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let scroller = self.scroller.read(cx);
        let viewport = scroller.viewport();
        let here = scroller.reading_row().unwrap_or(self.rows.len());
        let bounds: Vec<_> = self
            .to_paint(cx)
            .map(|(at, page, height)| (scroller.item_bounds(at), at, page, height))
            .collect();
        let in_view = |bounds: &Option<Bounds<Pixels>>| {
            bounds.is_some_and(|bounds| bounds.intersects(&viewport))
        };
        let roomy = self
            .pages
            .pictures
            .iter()
            .map(|(_, p)| p.bytes())
            .sum::<usize>()
            < PICTURES / 4 * 3;
        let next = bounds
            .into_iter()
            .filter(|(bounds, ..)| roomy || in_view(bounds))
            .min_by_key(|(bounds, at, ..)| (!in_view(bounds), at.abs_diff(here)));
        if let Some((_, _, page, height)) = next {
            self.paint_page(page, height, window, cx);
        }
    }

    /// Has the painter picture `page`, once the conversation rests.
    fn paint_page(
        &mut self,
        page: SharedString,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pages.is_moving() || self.painting().is_some() || self.pages.live(&page).is_some() {
            return;
        }
        let Some(Load::Ready(html)) = self.pages.loads.get(&page) else {
            return;
        };
        let html = html.clone();
        let painting = Some((page, Instant::now()));
        match &mut self.pages.painter {
            Some(painter) => {
                painter.page = painting;
                painter
                    .frame
                    .update(cx, |frame, cx| frame.paint(html, height, cx));
            }
            None => {
                let frame = cx.new(|cx| PageFrame::new(html, height, window, cx).paints());
                let told = cx.subscribe(&frame, |this, _, event, cx| this.painted(event, cx));
                self.pages.painter = Some(Painter {
                    frame,
                    _told: told,
                    page: painting,
                });
            }
        }
        cx.notify();
    }

    fn painted(&mut self, event: &FrameEvent, cx: &mut Context<Self>) {
        let Some(painter) = &mut self.pages.painter else {
            return;
        };
        match event {
            FrameEvent::Pictured(picture) => {
                match (painter.page.take(), picture) {
                    (Some((page, _)), Some(picture)) => {
                        self.keep_picture(page, picture.clone(), cx)
                    }
                    (Some((page, _)), None) => {
                        // A picture of it from before, at another size, no
                        // longer stands in for it: it gets a web view.
                        if let Some(at) =
                            (self.pages.pictures.iter()).position(|(id, _)| *id == page)
                        {
                            self.pages.pictures.remove(at).1.release(cx);
                        }
                        self.pages.unpictured.insert(page);
                    }
                    (None, picture) => {
                        if let Some(picture) = picture {
                            picture.clone().release(cx);
                        }
                    }
                }
                cx.notify();
            }
            FrameEvent::Resized => {
                if let Some((page, _)) = painter.page.clone() {
                    let height = painter.frame.read(cx).page_height();
                    self.page_resized(&page, height, cx);
                }
            }
            FrameEvent::Wheel(by) => self
                .scroller
                .update(cx, |scroller, cx| scroller.scroll_by(-*by, cx)),
            FrameEvent::Open(_) | FrameEvent::Expand => {}
        }
    }

    /// The painter, laid out as a page in the conversation is, where its web
    /// view shows only a line a pixel tall at the top of the conversation,
    /// under the theme's background. It asks for the next page once a frame
    /// is drawn while it is free.
    pub(super) fn render_painter(&self, this: &Entity<Self>, cx: &App) -> Option<AnyElement> {
        // Until a row was laid out, the painter does not know how wide to be.
        let width = self.pages.width.get()?;
        let frame = (self.pages.painter.as_ref())
            .filter(|painter| painter.page.is_some())
            .map(|painter| painter.frame.clone());
        let asks = self.to_paint(cx).next().is_some().then(|| {
            let this = this.downgrade();
            canvas(
                move |_, window, cx| {
                    window.defer(cx, move |window, cx| {
                        // The view outlives its list, so this only fails while it closes.
                        let _ = this.update(cx, |this, cx| this.paint_next(window, cx));
                    });
                },
                |_, _, _, _| {},
            )
            .size_0()
        });
        if frame.is_none() && asks.is_none() {
            return None;
        }
        let page = frame.map(|frame| div().w(width).child(frame));
        Some(
            div()
                .id("page-painter")
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(px(1.))
                .overflow_hidden()
                .block_mouse_except_scroll()
                .children(page)
                .children(asks)
                .into_any_element(),
        )
    }

    /// Gives the page under the pointer a web view once the pointer rests on
    /// it and the conversation does.
    fn reach_page(
        &mut self,
        page: SharedString,
        height: f32,
        hovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !hovered {
            if (self.pages.reaching.as_ref()).is_some_and(|(id, _)| *id == page) {
                self.pages.reaching = None;
            }
            return;
        }
        let id = page.clone();
        let reaching = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(REACHES).await;
                let reached = this.update_in(cx, |this, window, cx| {
                    if this.pages.is_moving() {
                        return false;
                    }
                    if this.pointer_on_page(&id, window, cx) {
                        this.open_page(id.clone(), height, window, cx);
                    }
                    true
                });
                if !matches!(reached, Ok(false)) {
                    break;
                }
            }
            let _ = this.update(cx, |this, _| {
                if (this.pages.reaching.as_ref()).is_some_and(|(reaching, _)| *reaching == id) {
                    this.pages.reaching = None;
                }
            });
        });
        self.pages.reaching = Some((page, reaching));
    }

    /// Gives the page of `attachment` a web view of its own: the reader
    /// reached for it, or it gave no picture.
    fn open_page(
        &mut self,
        attachment: SharedString,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Load::Ready(html)) = self.pages.loads.get(&attachment) else {
            return;
        };
        if self.pages.live(&attachment).is_some() {
            return;
        }
        let html = html.clone();
        // The painter pictures it for nothing now.
        if let Some(painter) = &mut self.pages.painter
            && painter
                .page
                .as_ref()
                .is_some_and(|(page, _)| *page == attachment)
        {
            painter.page = None;
        }
        let height = self
            .pages
            .heights
            .get(&attachment)
            .copied()
            .unwrap_or(height);
        let picture = (self.pages.pictures.iter())
            .position(|(id, _)| *id == attachment)
            .map(|at| self.pages.pictures.remove(at).1);
        let picture = match picture {
            Some(picture) if !picture.fits(cx) => {
                picture.release(cx);
                None
            }
            picture => picture,
        };
        let frame = cx.new(|cx| {
            let frame = PageFrame::new(html, height, window, cx).expands();
            match picture {
                Some(picture) => frame.stands_in(picture),
                None => frame,
            }
        });
        let id = attachment.clone();
        let told = cx.subscribe_in(
            &frame,
            window,
            move |this, frame, event, window, cx| match event {
                FrameEvent::Wheel(by) => this
                    .scroller
                    .update(cx, |scroller, cx| scroller.scroll_by(-*by, cx)),
                FrameEvent::Resized => {
                    let height = frame.read(cx).page_height();
                    this.page_resized(&id, height, cx);
                }
                FrameEvent::Open(url) => cx.open_url(url),
                FrameEvent::Expand => this.expand_page(&id, window, cx),
                FrameEvent::Pictured(picture) => this.live_pictured(&id, picture.clone(), cx),
            },
        );
        self.pages.frames.push(Live {
            page: attachment,
            frame,
            _told: told,
            left: None,
            picturing: false,
            leaving: None,
        });
        self.make_room(cx);
        self.watch_pages(window, cx);
        cx.notify();
    }

    /// Lets the pages past [`KEPT`] farthest from the one that got a web view
    /// last, and out of view, give theirs back.
    fn make_room(&mut self, cx: &mut Context<Self>) {
        while let Some(newest) = self.pages.frames.len().checked_sub(1)
            && newest >= KEPT
        {
            let scroller = self.scroller.read(cx);
            let viewport = scroller.viewport();
            let kept = self.pages.frames[..newest].iter().map(|live| {
                let row = self.page_row(&live.page)?;
                let in_view = scroller
                    .item_bounds(row)
                    .is_some_and(|bounds| bounds.intersects(&viewport));
                Some((row, in_view))
            });
            let here = self.page_row(&self.pages.frames[newest].page);
            let Some(far) = to_make_room(kept, here) else {
                break;
            };
            let live = self.pages.frames.remove(far);
            if let Some(picture) = live.frame.read(cx).picture() {
                self.keep_picture(live.page, picture, cx);
            }
        }
    }

    /// Looks, while pages have a web view of their own, for those the reader
    /// left, which give it back for a picture.
    fn watch_pages(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pages.watching.is_some() {
            return;
        }
        self.pages.watching = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(LEAVES / 4).await;
                let watches = this.update_in(cx, |this, window, cx| this.leave_pages(window, cx));
                if !matches!(watches, Ok(true)) {
                    break;
                }
            }
        }));
    }

    /// Asks the pages the reader has been away from for [`LEAVES`] for a
    /// picture to show in their place. Whether any page has a web view still.
    fn leave_pages(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.pages.frames.is_empty() {
            self.pages.watching = None;
            return false;
        }
        let moving = self.pages.is_moving();
        for at in 0..self.pages.frames.len() {
            let live = &self.pages.frames[at];
            if live.leaving.is_some() || self.pages.unpictured.contains(&live.page) {
                continue;
            }
            let frame = live.frame.read(cx);
            // The page says where the pointer is once it moves on it; until
            // then, the window does.
            let here = frame.is_over()
                || frame.has_focus(window, cx)
                || !frame.is_shown()
                || self.pointer_on_page(&live.page, window, cx);
            let live = &mut self.pages.frames[at];
            if here {
                live.left = None;
                continue;
            }
            if live.picturing {
                continue;
            }
            let left = *live.left.get_or_insert_with(Instant::now);
            if !moving && left.elapsed() >= LEAVES {
                live.picturing = true;
                live.frame.update(cx, |frame, cx| frame.take_picture(cx));
            }
        }
        true
    }

    /// Takes the picture of a page with a web view that the reader left, to
    /// show in its place.
    fn live_pictured(&mut self, page: &str, picture: Option<Picture>, cx: &mut Context<Self>) {
        let Some(at) = self
            .pages
            .frames
            .iter()
            .position(|live| live.page.as_ref() == page)
        else {
            if let Some(picture) = picture {
                picture.release(cx);
            }
            return;
        };
        let live = &mut self.pages.frames[at];
        live.picturing = false;
        let Some(picture) = picture else {
            // Too tall to picture: it keeps its web view.
            self.pages.unpictured.insert(live.page.clone());
            return;
        };
        // The reader is still away: the picture shows in its place. Back on it
        // since, it keeps its web view, and the picture is kept for later.
        if live.left.is_some() {
            live.leaving = Some(picture.clone());
        }
        let page = live.page.clone();
        self.keep_picture(page, picture, cx);
        cx.notify();
    }

    /// Lets the web view of a page go, once its picture was drawn over it.
    fn let_page_go(&mut self, page: &str, cx: &mut Context<Self>) {
        self.pages
            .frames
            .retain(|live| live.page.as_ref() != page || live.leaving.is_none());
        cx.notify();
    }

    /// Keeps `picture` of a page that let its web view go, and lets the
    /// oldest go past [`PICTURES`].
    fn keep_picture(&mut self, page: SharedString, picture: Picture, cx: &mut App) {
        let pictures = &mut self.pages.pictures;
        let before = pictures.iter().position(|(id, _)| *id == page);
        let mut gone: Vec<_> = before.map(|at| pictures.remove(at)).into_iter().collect();
        pictures.push((page, picture));
        let mut bytes: usize = pictures.iter().map(|(_, picture)| picture.bytes()).sum();
        while bytes > PICTURES && pictures.len() > 1 {
            let (id, oldest) = pictures.remove(0);
            bytes -= oldest.bytes();
            gone.push((id, oldest));
        }
        release(gone, cx);
    }

    fn page_row(&self, page: &str) -> Option<usize> {
        self.rows.iter().position(
            |row| matches!(row, Row::Page { attachment, .. } if attachment.as_ref() == page),
        )
    }

    fn page_resized(&mut self, id: &SharedString, height: f32, cx: &mut Context<Self>) {
        let heights = &mut self.pages.heights;
        if heights.len() >= REMEMBERED && !heights.contains_key(id) {
            heights.clear();
        }
        heights.insert(id.clone(), height);
        if let Some(row) = self.page_row(id) {
            self.scroller.update(cx, |scroller, cx| {
                scroller.remeasure_items(row..row + 1, cx)
            });
        }
        cx.notify();
    }

    fn expand_page(&mut self, page: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Load::Ready(html)) = self.pages.loads.get(page) else {
            return;
        };
        let Some((title, height)) = self.rows.iter().find_map(|row| match row {
            Row::Page {
                attachment,
                title,
                height,
                ..
            } if attachment.as_ref() == page => Some((title.clone(), *height)),
            _ => None,
        }) else {
            return;
        };
        let (html, restore) = (html.clone(), window.focused(cx));
        let height = self.pages.heights.get(page).copied().unwrap_or(height);
        let viewer = cx.new(|cx| PageViewer::new(html, title, height, window, cx));
        viewer.focus_handle(cx).focus(window, cx);
        let told = cx.subscribe_in(&viewer, window, |this, _, event, window, cx| match event {
            ViewerEvent::Close => this.close_page(window, cx),
            ViewerEvent::Open(url) => cx.open_url(url),
        });
        self.pages.viewer = Some((viewer, told, restore));
        cx.notify();
    }

    /// Puts the viewer away, and the focus back where it was.
    fn close_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((_, _, restore)) = self.pages.viewer.take() {
            match restore {
                Some(focus) => focus.focus(window, cx),
                None => self.focus_composer(window, cx),
            }
        }
        cx.notify();
    }

    /// The row of a page: its picture, its web view, or the room it will
    /// take until it has either.
    pub(super) fn render_page(
        &self,
        attachment: &SharedString,
        title: &SharedString,
        height: f32,
        this: &Entity<Self>,
        cx: &App,
    ) -> AnyElement {
        let row = div().w_full().px_1();
        if let Some(live) = self.pages.live(attachment) {
            let Some(picture) = &live.leaving else {
                return row.child(live.frame.clone()).into_any_element();
            };
            // The picture is drawn over the page this frame, and the web view
            // goes before the next.
            let (this, page) = (this.downgrade(), attachment.clone());
            let goes = canvas(
                move |_, window, _| {
                    window.on_next_frame(move |_, cx| {
                        // The view outlives its list, so this only fails while it closes.
                        let _ = this.update(cx, |this, cx| this.let_page_go(&page, cx));
                    })
                },
                |_, _, _, _| {},
            )
            .size_0();
            let page = div()
                .relative()
                .child(live.frame.clone())
                .child(picture.element())
                .child(goes);
            return row.child(page).into_any_element();
        }
        let height = self
            .pages
            .heights
            .get(attachment)
            .copied()
            .unwrap_or(height);
        let room = v_flex()
            .w_full()
            .h(px(height))
            .items_center()
            .justify_center()
            .gap_2();
        let room = match self.pages.loads.get(attachment) {
            Some(Load::Ready(_)) => {
                if let Some(picture) = self.pages.picture(attachment, cx) {
                    return self.render_picture(attachment, picture, height, this);
                }
                // A page that gives no picture gets a web view of its own once
                // its row is drawn and the conversation rests, as a web view
                // joins the window. The others wait for the painter.
                let opens = self.pages.unpictured.contains(attachment) && !self.pages.is_moving();
                let (this, page) = (this.downgrade(), attachment.clone());
                room.when(opens, |room| {
                    room.child(
                        canvas(
                            move |_, window, cx| {
                                window.defer(cx, move |window, cx| {
                                    // The view outlives its list, so this only fails while it closes.
                                    let _ = this.update(cx, |this, cx| {
                                        this.open_page(page, height, window, cx)
                                    });
                                });
                            },
                            |_, _, _, _| {},
                        )
                        .size_0(),
                    )
                })
            }
            Some(Load::Failed) => {
                let (this, id) = (this.downgrade(), attachment.clone());
                room.text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(
                        conversation_text::t(cx)
                            .page_failed
                            .replace("{title}", title),
                    )
                    .child(
                        Button::new(SharedString::from(format!("page-again-{attachment}")))
                            .small()
                            .label(conversation_text::t(cx).page_again)
                            .on_click(move |_, _, cx| {
                                let _ = this.update(cx, |this, cx| this.load_page(id.clone(), cx));
                            }),
                    )
            }
            Some(Load::Loading) | None => room,
        };
        let measure = self.measure(&this.downgrade(), |_, _, _| {});
        row.child(room.relative().child(measure)).into_any_element()
    }

    /// Notes how wide the row draws its page, and has the view drawn again
    /// when that changed, so the painter lays its pages out as wide. Gives the
    /// page's place to `then` too.
    fn measure<F: Fn(gpui_kit::Size<Pixels>, &mut Window, &mut App) + 'static>(
        &self,
        this: &WeakEntity<Self>,
        then: F,
    ) -> impl IntoElement + use<F> {
        let (width, this) = (self.pages.width.clone(), this.clone());
        canvas(
            move |bounds, window, cx| {
                let now = bounds.size.width;
                if width.replace(Some(now)) != Some(now) {
                    let this = this.clone();
                    window.defer(cx, move |_, cx| {
                        // The view outlives its list, so this only fails while it closes.
                        let _ = this.update(cx, |_, cx| cx.notify());
                    });
                }
                then(bounds.size, window, cx);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }

    /// A page's picture, which scrolls as the rest of the conversation does,
    /// until the pointer rests on it or clicks it. One of another width or
    /// height than the row's is drawn again, and shows nothing until then.
    fn render_picture(
        &self,
        attachment: &SharedString,
        picture: &Picture,
        height: f32,
        this: &Entity<Self>,
    ) -> AnyElement {
        let this = this.downgrade();
        let (fits, page) = (picture.clone(), attachment.clone());
        let redraw = {
            let painter = this.clone();
            self.measure(&this, move |place, window, cx| {
                if fits.fits_size(place) {
                    return;
                }
                let (this, page) = (painter.clone(), page.clone());
                window.defer(cx, move |window, cx| {
                    // The view outlives its list, so this only fails while it closes.
                    let _ = this.update(cx, |this, cx| this.paint_page(page, height, window, cx));
                });
            })
        };
        let (hover, click) = (this.clone(), this);
        let (on, at) = (attachment.clone(), attachment.clone());
        div()
            .id(SharedString::from(format!("page-picture-{attachment}")))
            .w_full()
            .px_1()
            .on_hover(move |hovered, window, cx| {
                let _ = hover.update(cx, |this, cx| {
                    this.reach_page(on.clone(), height, *hovered, window, cx)
                });
            })
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                let _ = click.update(cx, |this, cx| {
                    this.open_page(at.clone(), height, window, cx)
                });
            })
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(height))
                    .child(redraw)
                    .child(picture.element()),
            )
            .into_any_element()
    }
}

fn release(pictures: Vec<(SharedString, Picture)>, cx: &mut App) {
    for (_, picture) in pictures {
        picture.release(cx);
    }
}

/// Which of the pages with a web view, each at its row and whether it is near
/// the view, makes room for the one at `here`: the one farthest from it of
/// those not near, so the pages around where the reader is keep theirs. A
/// page with no row any more goes first.
fn to_make_room(
    kept: impl IntoIterator<Item = Option<(usize, bool)>>,
    here: Option<usize>,
) -> Option<usize> {
    kept.into_iter()
        .enumerate()
        .filter_map(|(at, page)| match page {
            None => Some((at, usize::MAX)),
            Some((_, true)) => None,
            Some((row, false)) => Some((at, here.map_or(0, |here| here.abs_diff(row)))),
        })
        .max_by_key(|&(_, away)| away)
        .map(|(at, _)| at)
}

#[cfg(test)]
mod tests {
    use super::to_make_room;

    #[test]
    fn the_page_farthest_out_of_view_makes_room() {
        // Coming to row 10 from below: the page far below goes, not the one
        // just below the view.
        let kept = [
            Some((12, false)),
            Some((40, false)),
            Some((11, true)),
            Some((9, false)),
        ];
        assert_eq!(to_make_room(kept, Some(10)), Some(1));
        // Coming to row 40 from above: the page far above goes.
        let kept = [Some((2, false)), Some((30, false)), Some((41, true))];
        assert_eq!(to_make_room(kept, Some(40)), Some(0));
    }

    #[test]
    fn pages_near_the_view_keep_their_web_view() {
        let kept = [Some((3, true)), Some((4, true))];
        assert_eq!(to_make_room(kept, Some(5)), None);
    }

    #[test]
    fn a_page_no_row_shows_goes_first() {
        let kept = [Some((90, false)), None, Some((1, false))];
        assert_eq!(to_make_room(kept, Some(50)), Some(1));
    }
}
