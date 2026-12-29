//! The pages agents show in the conversation (`html_render`): fetched as its
//! other attachments are, and shown as pictures, which tern draws and which
//! scroll with the conversation as the rest of it does. A web view out of
//! sight pictures the pages one after another ([`crate::frame`]). A page the
//! reader reaches for gets a web view of its own, and gives it back for a
//! fresh picture once the reader has left it.
//!
//! The conversation's view holds the [`Pages`], says which of its rows show
//! one ([`Pages::set_rows`]) and draws each with [`Pages::render_page`].

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_ui::scroller::ScrollerState;

use crate::frame::viewer::{PageViewer, ViewerEvent};
use crate::frame::{FrameEvent, PageFrame, Picture};
use crate::host::Shows;
use crate::placeholder::Placeholder;
use crate::text::t;

#[cfg(test)]
mod tests;

/// How many pages keep a web view of their own at once. Each is a process of
/// its own.
const KEPT: usize = 3;
/// How much memory the pictures of the pages may hold, in bytes, those the
/// pages with a web view hold of themselves included: about a dozen pages of a
/// screen each. The GPU's memory holds only what is in view of them too, and
/// some of what was last ([`tern_ui::textures::Kept`]).
const PICTURES: usize = 128 << 20;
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
/// How long the painter waits for a page to settle before it leaves the page
/// to a web view of its own, which shows it as it comes.
const PAINTS: Duration = Duration::from_secs(5);

/// The view of the conversation the pages show in.
pub trait Host: Sized + 'static {
    /// The pages it holds.
    fn pages(&mut self) -> &mut Pages;

    /// Asks the server for the page the attachment `attachment` holds, whose
    /// bytes go to [`Pages::take_bytes`].
    fn fetch_page(attachment: String, cx: &mut Context<Self>);

    /// Takes the focus when a page over the whole window closes and nothing
    /// had the focus before it opened.
    fn take_focus(&mut self, window: &mut Window, cx: &mut Context<Self>);
}

/// A row of the conversation that shows a page.
#[derive(Debug, Clone, PartialEq)]
pub struct PageRow {
    /// Its place among all the rows of the conversation.
    pub at: usize,
    /// The attachment that holds the page.
    pub attachment: SharedString,
    pub title: SharedString,
    /// How tall the page is until it is measured.
    pub height: f32,
}

/// The pages of the conversation, which its view holds and its rows read as
/// they draw.
pub struct Pages {
    /// The list the pages' rows are in.
    scroller: Entity<ScrollerState>,
    rows: Vec<PageRow>,
    /// By the attachment that holds the page.
    loads: HashMap<SharedString, Load>,
    /// The pages with a web view of their own: those the reader reached for,
    /// and those too tall to picture. The one that got it last is last.
    frames: Vec<Live>,
    /// The web view that pictures the pages without a picture, one after
    /// another: those in view first, then those nearest to it.
    painter: Option<Painter>,
    /// The last picture of each page, which shows in the page's place.
    pictures: Vec<(SharedString, Picture)>,
    /// The pages pictured before they settled, whose scripts may have drawn
    /// more of them since. The painter pictures them again.
    unsettled: HashSet<SharedString>,
    /// The pages whose picture went as the pictures took too much. They are
    /// pictured again once they are in view, not before: one that takes more
    /// than there is room for would go again each time.
    crowded: HashSet<SharedString>,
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
/// conversation and out of sight: [`Pages::render_painter`].
struct Painter {
    frame: Entity<PageFrame>,
    _told: Subscription,
    /// Whether this web view can load another attachment without sharing storage.
    reusable: bool,
    /// The page it pictures now, and what ends that after [`PAINTS`].
    page: Option<(SharedString, Task<()>)>,
}

enum Load {
    Loading,
    Failed,
    Ready(Rc<str>),
}

impl Pages {
    /// No pages yet, for a conversation whose rows are in the list of
    /// `scroller`.
    pub fn new(scroller: Entity<ScrollerState>) -> Self {
        Self {
            scroller,
            rows: Vec::new(),
            loads: HashMap::new(),
            frames: Vec::new(),
            painter: None,
            pictures: Vec::new(),
            unsettled: HashSet::new(),
            crowded: HashSet::new(),
            unpictured: HashSet::new(),
            width: Rc::default(),
            heights: HashMap::new(),
            viewer: None,
            scrolled: None,
            resting: None,
            reaching: None,
            watching: None,
        }
    }

    /// The page over the whole window, while the reader has one there.
    pub fn viewer(&self) -> Option<Entity<PageViewer>> {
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

    /// The picture that shows in the place of `page`: none while it shows a web
    /// view of its own, or a placeholder.
    pub fn shown_picture(&self, page: &str, cx: &App) -> Option<&Picture> {
        let row = self.row(page).filter(|_| self.live(page).is_none())?;
        let place = size(self.width.get()?, px(self.height(page, row.height)));
        (self.picture(page, cx)).filter(|picture| picture.fits_size(place))
    }

    /// Why [`Self::shown_picture`] has none for `page`, for a log.
    pub fn picture_waits_for(&self, page: &str, cx: &App) -> String {
        match (self.loads.get(page), self.live(page)) {
            (Some(Load::Failed), _) => "it did not load".into(),
            (Some(Load::Loading) | None, _) => "it is still loading".into(),
            (_, Some(live)) => match live.frame.read(cx).failure() {
                Some(why) => format!("its web view failed: {why}"),
                None => "it has a web view of its own".into(),
            },
            _ if self.painting().is_some_and(|painting| painting == page) => {
                "it is being drawn".into()
            }
            _ => "it waits to be drawn, or its picture does not fit".into(),
        }
    }

    /// Whether every page shows its picture as it settled.
    pub fn are_pictured(&self, cx: &App) -> bool {
        self.painting().is_none()
            && self.unsettled.is_empty()
            && (self.rows.iter()).all(|row| self.shown_picture(&row.attachment, cx).is_some())
    }

    fn is_moving(&self) -> bool {
        self.resting.is_some()
    }

    fn row(&self, page: &str) -> Option<&PageRow> {
        (self.rows.iter()).find(|row| row.attachment.as_ref() == page)
    }

    /// How tall the page was last, or `height` while it was not measured.
    fn height(&self, page: &str, height: f32) -> f32 {
        self.heights.get(page).copied().unwrap_or(height)
    }

    /// Takes the rows that show a page, in their order: asks for the pages
    /// that are not fetched yet, and lets go of those no row shows any more.
    pub fn set_rows<V: Host>(&mut self, rows: Vec<PageRow>, cx: &mut Context<V>) {
        self.rows = rows;
        let shown: HashSet<SharedString> = (self.rows.iter())
            .map(|row| row.attachment.clone())
            .collect();
        self.loads.retain(|id, _| shown.contains(id));
        self.frames.retain(|live| shown.contains(&live.page));
        self.unpictured.retain(|id| shown.contains(id));
        self.pictures.retain(|(id, _)| shown.contains(id));
        self.unsettled.retain(|id| shown.contains(id));
        self.crowded.retain(|id| shown.contains(id));
        if (self.reaching.as_ref()).is_some_and(|(id, _)| !shown.contains(id)) {
            self.reaching = None;
        }
        if shown.is_empty() {
            self.painter = None;
        } else if let Some(painter) = &mut self.painter
            && (painter.page.as_ref()).is_some_and(|(id, _)| !shown.contains(id))
        {
            painter.page = None;
        }
        for id in shown {
            if !self.loads.contains_key(&id) {
                self.load_page(id, cx);
            }
        }
    }

    fn load_page<V: Host>(&mut self, id: SharedString, cx: &mut Context<V>) {
        V::fetch_page(id.to_string(), cx);
        self.loads.insert(id, Load::Loading);
        cx.notify();
    }

    /// Takes the bytes of a page, or why they did not load. Answers those of
    /// anything else back.
    pub fn take_bytes<V: Host>(
        &mut self,
        id: &str,
        result: Result<Vec<u8>, String>,
        cx: &mut Context<V>,
    ) -> Option<Result<Vec<u8>, String>> {
        let Some(load) = self.loads.get_mut(id) else {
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
    pub fn scrolled<V: Host>(&mut self, cx: &mut Context<V>) {
        let scroller = self.scroller.read(cx);
        let (at, follows) = (scroller.logical_scroll_top(), scroller.is_following_tail());
        let before = self.scrolled.replace(at);
        // Following what the agent writes is not the reader scrolling.
        if before.is_none_or(|before| before == at) || follows {
            return;
        }
        for live in &self.frames {
            live.frame.read(cx).scrolled_past();
        }
        self.resting = Some(cx.spawn(async move |view, cx| {
            cx.background_executor().timer(RESTS).await;
            let _ = view.update(cx, |view, cx| {
                view.pages().resting = None;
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

    /// The page the painter pictures, unless it is free for another.
    fn painting(&self) -> Option<&SharedString> {
        let painter = self.painter.as_ref()?;
        painter.page.as_ref().map(|(page, _)| page)
    }

    /// Leaves the page the painter is on to a web view of its own. A picture
    /// of it from before, at another size or half drawn, no longer stands in
    /// for it.
    fn give_up_painting(&mut self) {
        let painting = self
            .painter
            .as_mut()
            .and_then(|painter| painter.page.take());
        if let Some((page, _)) = painting {
            self.pictures.retain(|(id, _)| *id != page);
            self.unsettled.remove(&page);
            self.unpictured.insert(page);
        }
    }

    /// Whether the painter only waits for a page that shows its picture
    /// already to settle.
    fn is_waiting(&self, cx: &App) -> bool {
        self.painting()
            .is_some_and(|page| self.unsettled.contains(page) && self.picture(page, cx).is_some())
    }

    /// The pages the painter can take, by their row and height: those without
    /// a picture and those pictured before they settled. None while the
    /// conversation moves or the painter is busy. While it waits for a page to
    /// settle, only the pages in view without a picture, which show nothing.
    fn to_paint(&self, cx: &App) -> impl Iterator<Item = (usize, SharedString, f32)> {
        let waiting = self.is_waiting(cx);
        let busy = self.is_moving() || self.painting().is_some() && !waiting;
        self.rows
            .iter()
            .filter(move |row| {
                let page = &row.attachment;
                let pictured = self.picture(page, cx).is_some();
                !busy
                    && matches!(self.loads.get(page), Some(Load::Ready(_)))
                    && self.live(page).is_none()
                    && !self.unpictured.contains(page)
                    && match waiting {
                        true => !pictured && self.in_view(page, cx),
                        false => !pictured || self.unsettled.contains(page),
                    }
            })
            .map(|row| {
                let height = self.height(&row.attachment, row.height);
                (row.at, row.attachment.clone(), height)
            })
    }

    /// Has the painter picture the next page: one in view, or else the one
    /// nearest to it while the pictures have room. Those without a picture go
    /// ahead of those pictured before they settled.
    fn paint_next<V: Host>(&mut self, window: &mut Window, cx: &mut Context<V>) {
        let scroller = self.scroller.read(cx);
        let here = scroller.reading_row().unwrap_or(scroller.item_count());
        let roomy = self.bytes(cx) < PICTURES / 4 * 3;
        let next = self
            .to_paint(cx)
            .map(|(at, page, height)| (self.in_view(&page, cx), at, page, height))
            .filter(|(in_view, _, page, _)| *in_view || roomy && !self.crowded.contains(page))
            .min_by_key(|(in_view, at, page, _)| {
                let pictured = self.picture(page, cx).is_some();
                (!in_view, pictured, at.abs_diff(here))
            });
        if let Some((_, _, page, height)) = next {
            // The page it waits for keeps its picture, and its turn comes again.
            if let Some(painter) = &mut self.painter {
                painter.page = None;
            }
            self.paint_page(page, height, window, cx);
        }
    }

    /// Has the painter picture `page`, once the conversation rests.
    fn paint_page<V: Host>(
        &mut self,
        page: SharedString,
        height: f32,
        window: &mut Window,
        cx: &mut Context<V>,
    ) {
        if self.is_moving() || self.painting().is_some() || self.live(&page).is_some() {
            return;
        }
        let Some(Load::Ready(html)) = self.loads.get(&page) else {
            return;
        };
        let html = html.clone();
        let late = cx.spawn(async move |view, cx| {
            cx.background_executor().timer(PAINTS).await;
            let _ = view.update(cx, |view, cx| {
                view.pages().give_up_painting();
                cx.notify();
            });
        });
        let painting = Some((page, late));
        if self
            .painter
            .as_ref()
            .is_some_and(|painter| !painter.reusable)
        {
            self.painter = None;
        }
        match &mut self.painter {
            Some(painter) => {
                painter.page = painting;
                painter
                    .frame
                    .update(cx, |frame, cx| frame.paint(html, height, cx));
            }
            None => {
                let frame = cx.new(|cx| {
                    PageFrame::new(html, height, Shows::Conversation, window, cx).paints()
                });
                let told = cx.subscribe(&frame, |view: &mut V, _, event, cx| {
                    view.pages().painted(event, cx)
                });
                self.painter = Some(Painter {
                    frame,
                    _told: told,
                    reusable: crate::host::REUSE_PAINTER,
                    page: painting,
                });
            }
        }
        cx.notify();
    }

    fn painted<V: Host>(&mut self, event: &FrameEvent, cx: &mut Context<V>) {
        let Some(painter) = &mut self.painter else {
            return;
        };
        let page = painter.page.as_ref().map(|(page, _)| page.clone());
        match (event, page) {
            (FrameEvent::Pictured(Some(picture)), Some(page)) => {
                // Until the page has settled its scripts may still draw it: the
                // picture shows meanwhile, and the painter waits for another.
                let settled = painter.frame.read(cx).is_settled();
                if settled {
                    painter.page = None;
                }
                self.keep_picture(page.clone(), picture.clone(), cx);
                if !settled {
                    self.unsettled.insert(page);
                }
                cx.notify();
            }
            (FrameEvent::Pictured(None), Some(_)) => {
                self.give_up_painting();
                cx.notify();
            }
            (FrameEvent::Resized, Some(page)) => {
                let height = painter.frame.read(cx).page_height();
                self.page_resized(&page, height, cx);
            }
            (FrameEvent::Wheel(by), _) => self
                .scroller
                .update(cx, |scroller, cx| scroller.scroll_by(-*by, cx)),
            _ => {}
        }
    }

    /// The painter, laid out as a page in the conversation is, where its web
    /// view shows only a line a pixel tall at the top of the conversation,
    /// under the theme's background. It asks for the next page once a frame
    /// is drawn while there is one it can take.
    pub fn render_painter<V: Host>(&self, view: &Entity<V>, cx: &App) -> Option<AnyElement> {
        // Until a row was laid out, the painter does not know how wide to be.
        let width = self.width.get()?;
        let frame = (self.painter.as_ref())
            .filter(|painter| painter.page.is_some())
            .map(|painter| painter.frame.clone());
        let asks = self.to_paint(cx).next().is_some().then(|| {
            let view = view.downgrade();
            canvas(
                move |_, window, cx| {
                    window.defer(cx, move |window, cx| {
                        // The view outlives its list, so this only fails while it closes.
                        let _ = view.update(cx, |view, cx| view.pages().paint_next(window, cx));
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
    fn reach_page<V: Host>(
        &mut self,
        page: SharedString,
        height: f32,
        hovered: bool,
        window: &mut Window,
        cx: &mut Context<V>,
    ) {
        if !hovered {
            if (self.reaching.as_ref()).is_some_and(|(id, _)| *id == page) {
                self.reaching = None;
            }
            return;
        }
        let id = page.clone();
        let reaching = cx.spawn_in(window, async move |view, cx| {
            loop {
                cx.background_executor().timer(REACHES).await;
                let reached = view.update_in(cx, |view, window, cx| {
                    let pages = view.pages();
                    if pages.is_moving() {
                        return false;
                    }
                    if pages.pointer_on_page(&id, window, cx) {
                        pages.open_page(id.clone(), height, window, cx);
                    }
                    true
                });
                if !matches!(reached, Ok(false)) {
                    break;
                }
            }
            let _ = view.update(cx, |view, _| {
                let pages = view.pages();
                if (pages.reaching.as_ref()).is_some_and(|(reaching, _)| *reaching == id) {
                    pages.reaching = None;
                }
            });
        });
        self.reaching = Some((page, reaching));
    }

    /// Gives the page of `attachment` a web view of its own: the reader
    /// reached for it, or it gave no picture.
    fn open_page<V: Host>(
        &mut self,
        attachment: SharedString,
        height: f32,
        window: &mut Window,
        cx: &mut Context<V>,
    ) {
        let Some(Load::Ready(html)) = self.loads.get(&attachment) else {
            return;
        };
        if self.live(&attachment).is_some() {
            return;
        }
        let html = html.clone();
        // The painter pictures it for nothing now.
        if let Some(painter) = &mut self.painter
            && painter
                .page
                .as_ref()
                .is_some_and(|(page, _)| *page == attachment)
        {
            painter.page = None;
        }
        let height = self.height(&attachment, height);
        let picture = (self.pictures.iter())
            .position(|(id, _)| *id == attachment)
            .map(|at| self.pictures.remove(at).1)
            .filter(|picture| picture.fits(cx));
        let frame = cx.new(|cx| {
            let frame = PageFrame::new(html, height, Shows::Conversation, window, cx).expands();
            match picture {
                Some(picture) => frame.stands_in(picture),
                None => frame,
            }
        });
        let id = attachment.clone();
        let told = cx.subscribe_in(
            &frame,
            window,
            move |view: &mut V, frame, event, window, cx| {
                let pages = view.pages();
                match event {
                    FrameEvent::Wheel(by) => pages
                        .scroller
                        .update(cx, |scroller, cx| scroller.scroll_by(-*by, cx)),
                    FrameEvent::Resized => {
                        let height = frame.read(cx).page_height();
                        pages.page_resized(&id, height, cx);
                    }
                    FrameEvent::Open(url) => cx.open_url(url),
                    FrameEvent::Expand => pages.expand_page(&id, window, cx),
                    FrameEvent::Pictured(picture) => pages.live_pictured(&id, picture.clone(), cx),
                }
            },
        );
        self.frames.push(Live {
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
    fn make_room<V: Host>(&mut self, cx: &mut Context<V>) {
        while let Some(newest) = self.frames.len().checked_sub(1)
            && newest >= KEPT
        {
            let kept = (self.frames[..newest].iter()).map(|live| self.place(&live.page, cx));
            let here = self.page_row(&self.frames[newest].page);
            let Some(far) = to_make_room(kept, here) else {
                break;
            };
            let live = self.frames.remove(far);
            if let Some(picture) = live.frame.read(cx).picture() {
                self.keep_picture(live.page, picture, cx);
            }
        }
    }

    /// Looks, while pages have a web view of their own, for those the reader
    /// left, which give it back for a picture.
    fn watch_pages<V: Host>(&mut self, window: &mut Window, cx: &mut Context<V>) {
        if self.watching.is_some() {
            return;
        }
        self.watching = Some(cx.spawn_in(window, async move |view, cx| {
            loop {
                cx.background_executor().timer(LEAVES / 4).await;
                let watches =
                    view.update_in(cx, |view, window, cx| view.pages().leave_pages(window, cx));
                if !matches!(watches, Ok(true)) {
                    break;
                }
            }
        }));
    }

    /// Asks the pages the reader has been away from for [`LEAVES`] for a
    /// picture to show in their place. Whether any page has a web view still.
    fn leave_pages<V: Host>(&mut self, window: &mut Window, cx: &mut Context<V>) -> bool {
        self.let_unseen_go(cx);
        if self.frames.is_empty() {
            self.watching = None;
            return false;
        }
        let moving = self.is_moving();
        for at in 0..self.frames.len() {
            let live = &self.frames[at];
            if live.leaving.is_some() || self.unpictured.contains(&live.page) {
                continue;
            }
            let frame = live.frame.read(cx);
            // The page says where the pointer is once it moves on it; until
            // then, the window does. One that has not settled would be
            // pictured half drawn.
            let here = frame.is_over()
                || frame.is_pressed()
                || frame.has_focus(window, cx)
                || !frame.is_shown()
                || !frame.is_settled()
                || self.pointer_on_page(&live.page, window, cx);
            let live = &mut self.frames[at];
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
    fn live_pictured<V: Host>(
        &mut self,
        page: &str,
        picture: Option<Picture>,
        cx: &mut Context<V>,
    ) {
        let Some(at) = self
            .frames
            .iter()
            .position(|live| live.page.as_ref() == page)
        else {
            return;
        };
        let live = &mut self.frames[at];
        live.picturing = false;
        let Some(picture) = picture else {
            // Too tall to picture: it keeps its web view.
            self.unpictured.insert(live.page.clone());
            return;
        };
        // The reader is still away: the picture shows in its place. Back on it
        // since, it keeps its web view, and the picture is kept for later.
        if live.left.is_some() {
            live.leaving = Some(picture.clone());
        }
        let page = live.page.clone();
        self.let_unseen_go(cx);
        self.keep_picture(page, picture, cx);
        cx.notify();
    }

    /// Lets the web views go of the pages out of view that a picture shows in
    /// the place of, once the conversation rests. No frame draws the picture
    /// of one of those over it first, and nobody sees neither.
    fn let_unseen_go(&mut self, cx: &App) {
        if self.is_moving() {
            return;
        }
        let gone: Vec<_> = (self.frames.iter())
            .filter(|live| live.leaving.is_some())
            .filter(|live| !self.in_view(&live.page, cx))
            .map(|live| live.page.clone())
            .collect();
        self.frames.retain(|live| !gone.contains(&live.page));
    }

    /// Lets the web view of a page go, once its picture was drawn over it.
    fn let_page_go<V: Host>(&mut self, page: &str, cx: &mut Context<V>) {
        self.frames
            .retain(|live| live.page.as_ref() != page || live.leaving.is_none());
        cx.notify();
    }

    /// Keeps `picture` of a page that had settled. Past [`PICTURES`], those of
    /// the pages farthest from the reader go. Those in view stay whatever they
    /// take: each would be pictured again at once.
    fn keep_picture(&mut self, page: SharedString, picture: Picture, cx: &App) {
        self.pictures.retain(|(id, _)| *id != page);
        self.unsettled.remove(&page);
        self.crowded.remove(&page);
        self.pictures.push((page, picture));
        let scroller = self.scroller.read(cx);
        let here = scroller.reading_row().unwrap_or(scroller.item_count());
        while self.bytes(cx) > PICTURES {
            let kept = (self.pictures.iter()).map(|(page, _)| self.place(page, cx));
            let Some(far) = to_make_room(kept, Some(here)) else {
                break;
            };
            let (page, _) = self.pictures.remove(far);
            self.crowded.insert(page);
        }
    }

    /// How much memory the pictures of the pages take.
    fn bytes(&self, cx: &App) -> usize {
        let pictures = self.pictures.iter().map(|(_, picture)| picture.bytes());
        let frames = self.frames.iter().map(|live| live.frame.read(cx).bytes());
        pictures.chain(frames).sum()
    }

    /// The row of the page, and whether it is in view.
    fn place(&self, page: &str, cx: &App) -> Option<(usize, bool)> {
        Some((self.page_row(page)?, self.in_view(page, cx)))
    }

    /// Whether any of the page's row is in view, as the list was laid out last.
    fn in_view(&self, page: &str, cx: &App) -> bool {
        let scroller = self.scroller.read(cx);
        self.page_row(page)
            .and_then(|row| scroller.item_bounds(row))
            .is_some_and(|bounds| bounds.intersects(&scroller.viewport()))
    }

    /// Where the page shows among the rows of the conversation.
    fn page_row(&self, page: &str) -> Option<usize> {
        self.row(page).map(|row| row.at)
    }

    fn page_resized<V: Host>(&mut self, id: &SharedString, height: f32, cx: &mut Context<V>) {
        let heights = &mut self.heights;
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

    fn expand_page<V: Host>(&mut self, page: &str, window: &mut Window, cx: &mut Context<V>) {
        let Some(Load::Ready(html)) = self.loads.get(page) else {
            return;
        };
        let Some(row) = self.row(page) else {
            return;
        };
        let (title, height) = (row.title.clone(), self.height(page, row.height));
        let (html, restore) = (html.clone(), window.focused(cx));
        let viewer = cx.new(|cx| PageViewer::new(html, title, height, window, cx));
        viewer.focus_handle(cx).focus(window, cx);
        let told = cx.subscribe_in(
            &viewer,
            window,
            |view: &mut V, _, event, window, cx| match event {
                ViewerEvent::Close => close_page(view, window, cx),
                ViewerEvent::Open(url) => cx.open_url(url),
            },
        );
        self.viewer = Some((viewer, told, restore));
        cx.notify();
    }

    /// The row of a page: its picture, its web view, or the room it will
    /// take until it has either, which says that the page is on its way.
    pub fn render_page<V: Host>(
        &self,
        attachment: &SharedString,
        height: f32,
        view: &Entity<V>,
        cx: &App,
    ) -> AnyElement {
        let row = div().w_full();
        let placeholder = Placeholder::new(format!("page-placeholder-{attachment}")).outlined();
        if let Some(live) = self.live(attachment) {
            let Some(picture) = &live.leaving else {
                let waits = PageFrame::placeholder(&live.frame, placeholder, cx);
                let page = div().relative().child(live.frame.clone()).children(waits);
                return row.child(page).into_any_element();
            };
            // The picture is drawn over the page this frame, and the web view
            // goes before the next.
            let (view, page) = (view.downgrade(), attachment.clone());
            let goes = canvas(
                move |_, window, _| {
                    window.on_next_frame(move |_, cx| {
                        // The view outlives its list, so this only fails while it closes.
                        let _ = view.update(cx, |view, cx| view.pages().let_page_go(&page, cx));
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
        let height = self.height(attachment, height);
        let room = div().relative().w_full().h(px(height));
        let room = match self.loads.get(attachment) {
            Some(Load::Ready(_)) => {
                if let Some(picture) = self.picture(attachment, cx) {
                    return self.render_picture(attachment, picture, height, placeholder, view);
                }
                // A page that gives no picture gets a web view of its own once
                // its row is drawn and the conversation rests, as a web view
                // joins the window. The others wait for the painter.
                let opens = self.unpictured.contains(attachment) && !self.is_moving();
                let (view, page) = (view.downgrade(), attachment.clone());
                room.child(placeholder).when(opens, |room| {
                    room.child(
                        canvas(
                            move |_, window, cx| {
                                window.defer(cx, move |window, cx| {
                                    // The view outlives its list, so this only fails while it closes.
                                    let _ = view.update(cx, |view, cx| {
                                        view.pages().open_page(page, height, window, cx)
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
                let (view, id) = (view.downgrade(), attachment.clone());
                let again = Button::new(SharedString::from(format!("page-again-{attachment}")))
                    .small()
                    .label(t(cx).page_again)
                    .on_click(move |_, _, cx| {
                        let _ = view.update(cx, |view, cx| view.pages().load_page(id.clone(), cx));
                    });
                room.child(placeholder.failed(t(cx).page_failed, again))
            }
            Some(Load::Loading) | None => room.child(placeholder),
        };
        let measure = self.measure(&view.downgrade(), |_, _, _| {});
        row.child(room.child(measure)).into_any_element()
    }

    /// Notes how wide the row draws its page, and has the view drawn again
    /// when that changed, so the painter lays its pages out as wide. Gives the
    /// page's place to `then` too.
    fn measure<V: Host, F: Fn(Bounds<Pixels>, &mut Window, &mut App) + 'static>(
        &self,
        view: &WeakEntity<V>,
        then: F,
    ) -> impl IntoElement + use<V, F> {
        let (width, view) = (self.width.clone(), view.clone());
        canvas(
            move |bounds, window, cx| {
                let now = bounds.size.width;
                if width.replace(Some(now)) != Some(now) {
                    let view = view.clone();
                    window.defer(cx, move |_, cx| {
                        // The view outlives its list, so this only fails while it closes.
                        let _ = view.update(cx, |_, cx| cx.notify());
                    });
                }
                then(bounds, window, cx);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }

    /// A page's picture, which scrolls as the rest of the conversation does,
    /// until the pointer rests on it or clicks it. One of another width or
    /// height than the row's is drawn again, and shows `placeholder` until
    /// then.
    fn render_picture<V: Host>(
        &self,
        attachment: &SharedString,
        picture: &Picture,
        height: f32,
        placeholder: Placeholder,
        view: &Entity<V>,
    ) -> AnyElement {
        let view = view.downgrade();
        let (fits, page) = (picture.clone(), attachment.clone());
        let origin = Rc::new(Cell::new(Point::default()));
        let placed = origin.clone();
        let redraw = {
            let painter = view.clone();
            self.measure(&view, move |place, window, cx| {
                placed.set(place.origin);
                if fits.fits_size(place.size) {
                    return;
                }
                let (view, page) = (painter.clone(), page.clone());
                window.defer(cx, move |window, cx| {
                    // The view outlives its list, so this only fails while it closes.
                    let _ = view.update(cx, |view, cx| {
                        view.pages().paint_page(page, height, window, cx)
                    });
                });
            })
        };
        let (hover, click) = (view.clone(), view);
        let (on, at) = (attachment.clone(), attachment.clone());
        let page = div()
            .id(SharedString::from(format!("page-picture-{attachment}")))
            .w_full()
            .on_hover(move |hovered, window, cx| {
                let _ = hover.update(cx, |view, cx| {
                    view.pages()
                        .reach_page(on.clone(), height, *hovered, window, cx)
                });
            })
            .on_mouse_down(MouseButton::Left, move |event, window, cx| {
                let on_page = event.position - origin.get();
                let _ = click.update(cx, |view, cx| {
                    let pages = view.pages();
                    pages.open_page(at.clone(), height, window, cx);
                    // The page takes the press the reader made on its picture.
                    if let Some(live) = pages.live(&at) {
                        live.frame
                            .update(cx, |frame, cx| frame.press(on_page, event, window, cx));
                    }
                });
            })
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(height))
                    .child(redraw)
                    .child(picture.element()),
            );
        // Beside the page, where the row of a page that loads has it too, so
        // it goes on as it was from one to the other.
        let waits = div()
            .absolute()
            .inset_0()
            .child(placeholder.behind(Some(picture.clone())));
        div()
            .relative()
            .w_full()
            .child(page)
            .child(waits)
            .into_any_element()
    }
}

/// Puts the viewer of `view` away, and the focus back where it was.
fn close_page<V: Host>(view: &mut V, window: &mut Window, cx: &mut Context<V>) {
    if let Some((_, _, restore)) = view.pages().viewer.take() {
        match restore {
            Some(focus) => focus.focus(window, cx),
            None => view.take_focus(window, cx),
        }
    }
    cx.notify();
}

/// Which of the pages with a web view, or with a picture, each at its row and
/// whether it is in view, makes room for the one at `here`: the one farthest
/// from it of those not in view, so the pages around where the reader is keep
/// theirs. A page with no row any more goes first.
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
