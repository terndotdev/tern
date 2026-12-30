//! A page an agent shows among tern's own content, as tall as the page is, as
//! upstream's `HtmlRenderFrame.tsx`. It stores nothing and stays on itself: a
//! link the reader clicks goes to what holds the frame.
//!
//! On macOS the window moves a web view through AppKit, a frame before the
//! content around it, which Metal shows. A page that scrolls with its
//! conversation would run ahead of it. So while a page moves, tern draws a
//! picture of it over it, which moves with the rest, and takes the picture
//! away once the page keeps still.

mod cover;
mod press;
mod strips;
pub mod viewer;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Theme as Look};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_preview::automation::{World, parse};
use tern_preview::host::{Edit, Frame, HostEvent, Still, WebView};
use tern_preview::page::{self, LIVE, Measured, News, ROOM, Room, Theme};
use tern_preview::wheel::SharedWheel;
use tern_ui::look::{self, Lucide};
use tokio::sync::{mpsc, oneshot};

use crate::host::{Host, INLINE_APPEARANCE, Shows};
use crate::panel::{PAGE_CONTEXT, PageCopy, PageCut, PagePaste, PageRedo, PageSelectAll, PageUndo};
use crate::placeholder::Placeholder;
use crate::text::t;
use cover::Cover;
use press::Press;
use strips::{Cut, Strips, Unseen};

/// The least a page is given, in CSS pixels, as upstream's.
const SHORTEST: f32 = 80.;
/// The most it is given. Past it the page scrolls in itself, which also stops
/// one that grows with its frame. Under it the page never scrolls up and down
/// in itself ([`page::scrolls`]).
#[cfg(not(any(target_os = "linux", windows)))]
const TALLEST: f32 = 20_000.;
#[cfg(any(target_os = "linux", windows))]
const TALLEST: f32 = crate::host::raster::MAX_SIZE as f32;
/// How far a line of the wheel goes, as GPUI's lists take it.
const LINE: Pixels = px(20.);
/// How long a page that was drawn waits for its web view to say it shows
/// before it shows anyway.
const PRESENTED: Duration = Duration::from_millis(200);
/// The tallest page pictured whole, in CSS pixels: a taller one would take
/// more memory than its picture is worth, so it keeps its web view.
const PICTURED: f32 = 4_000.;
/// How long a picture asked for waits, for the page to be laid out and drawn
/// whole, before it is given up.
const PICTURING: Duration = Duration::from_secs(3);
/// How long it waits to try again after a still that did not hold the page.
const AGAIN: Duration = Duration::from_millis(100);

/// What a frame tells what holds it.
#[derive(Debug, Clone, PartialEq)]
pub enum FrameEvent {
    /// The page as it shows now, [`PageFrame::take_picture`] asked for:
    /// nothing when the page is too tall to picture whole, is not laid out,
    /// or gave no picture.
    Pictured(Option<Picture>),
    /// The wheel turned this far over the page, which left it, down the page
    /// when negative.
    Wheel(Pixels),
    /// The page has another height now, [`PageFrame::page_height`].
    Resized,
    /// The reader clicked a link to this address.
    Open(String),
    /// The reader asked for the page over the whole window.
    Expand,
}

/// A picture of a page that was drawn whole, which stands in for the page
/// while it gets a web view again: [`PageFrame::picture`] takes it and
/// [`PageFrame::stands_in`] shows it.
#[derive(Clone)]
pub struct Picture {
    place: Bounds<Pixels>,
    strips: Strips,
    theme: Theme,
    /// Where [`Self::element`] drew it last, in the window.
    drawn: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Picture")
            .field("place", &self.place)
            .finish()
    }
}

impl PartialEq for Picture {
    fn eq(&self, other: &Self) -> bool {
        self.place == other.place && self.strips == other.strips && self.theme == other.theme
    }
}

impl Picture {
    /// How wide the page was, as laid out.
    pub fn width(&self) -> Pixels {
        self.place.size.width
    }

    /// How tall the page was, as laid out.
    pub fn height(&self) -> Pixels {
        self.place.size.height
    }

    /// Where a window drew it last, which is where it is now only when it is
    /// drawn in every frame, as the picture of a page in view has to be.
    pub fn drawn_at(&self) -> Option<Bounds<Pixels>> {
        self.drawn.get()
    }

    /// The colors it holds down the page, `every` CSS pixels from the middle of
    /// the first on, `across` of the way from its left to its right: red, green,
    /// blue and alpha, from the highest byte down.
    pub fn colors(&self, across: f32, every: f32) -> Vec<u32> {
        let (width, height) = self.strips.size();
        let x = ((width as f32 * across) as u32).min(width.saturating_sub(1));
        let step = every.max(1.) * height as f32 / f32::from(self.place.size.height).max(1.);
        (0..)
            .map(|at| ((at as f32 + 0.5) * step) as u32)
            .take_while(|y| *y < height)
            .filter_map(|y| self.strips.pixel(x, y))
            .map(|[blue, green, red, alpha]| u32::from_be_bytes([red, green, blue, alpha]))
            .collect()
    }

    /// How much memory it holds.
    pub fn bytes(&self) -> usize {
        self.strips.bytes()
    }

    /// Whether it shows the page as tern's theme draws it now.
    pub fn fits(&self, cx: &App) -> bool {
        self.theme == theme(cx)
    }

    /// Whether it shows the page in a place of `size`: as wide as the page
    /// was laid out, and as tall as the page was.
    pub fn fits_size(&self, size: Size<Pixels>) -> bool {
        fits(self.place.size, size)
    }

    /// Draws it in the page's place, while the place is as large as the page
    /// was: a picture of the page at another height would leave the place
    /// blank below it, or run past it.
    pub fn element(&self) -> impl IntoElement + use<> {
        let (place, strips, drawn) = (self.place, self.strips.clone(), self.drawn.clone());
        canvas(
            |_, _, _| {},
            move |bounds, _, window, cx| {
                if fits(place.size, bounds.size) {
                    strips.paint(place + bounds.origin, Unseen::Stays, window, cx);
                    drawn.set(Some(place + bounds.origin));
                }
            },
        )
        .absolute()
        .inset_0()
    }
}

#[cfg(test)]
impl Picture {
    /// `image` as a picture of a page laid out as large as `size`, in the
    /// theme tern shows now.
    pub(crate) fn test(
        image: std::sync::Arc<RenderImage>,
        size: Size<Pixels>,
        cx: &mut App,
    ) -> Self {
        Self::of(Strips::whole(image, cx), size, cx)
    }

    /// A picture `width` pixels wide and `height` tall of a page laid out as
    /// large as `size`, cut as any page's is.
    pub(crate) fn cut(width: u32, height: u32, size: Size<Pixels>, cx: &mut App) -> Self {
        let still = tern_preview::host::Still {
            width,
            height,
            pixels: vec![0; (width * height * 4) as usize],
            part: Frame {
                x: 0.,
                y: 0.,
                width: size.width.into(),
                height: size.height.into(),
            },
        };
        let cut = Cut::new(still).expect("it holds pixels");
        Self::of(Strips::new(cut, cx), size, cx)
    }

    /// The pictures its strips are, from its top down.
    pub(crate) fn images(&self) -> &[std::sync::Arc<RenderImage>] {
        self.strips.images()
    }

    fn of(strips: Strips, size: Size<Pixels>, cx: &App) -> Self {
        Self {
            place: Bounds::new(Point::default(), size),
            strips,
            theme: theme(cx),
            drawn: Rc::default(),
        }
    }
}

enum State {
    Loading,
    Shown,
    /// Why the page shows no more, as a sentence.
    Failed {
        why: SharedString,
        retry: bool,
    },
}

pub struct PageFrame {
    view: Rc<RefCell<Box<dyn WebView>>>,
    page: Option<NativeView>,
    #[cfg(any(target_os = "linux", windows))]
    raster: Option<(
        crate::host::raster::Page,
        FocusHandle,
        Task<()>,
        [Subscription; 3],
    )>,
    html: Rc<str>,
    theme: Theme,
    state: State,
    /// How tall the page is, in CSS pixels: measured, or as it was said to be.
    height: f32,
    /// What the page measured last, which the frame takes once the page was
    /// measured as wide as the frame is ([`height_at`]).
    measured: Option<Measured>,
    /// Whether the page scrolls up and down in itself: it is taller than
    /// [`TALLEST`].
    scrolls: bool,
    /// Where the wheel over the page goes, while the page does not scroll in
    /// itself.
    wheel: SharedWheel,
    /// Whether the page's scripts ran, so it hears what the reader does.
    ready: bool,
    /// Whether the page's scripts are done drawing it ([`News::Settled`]).
    settled: bool,
    /// The press of the left button the window took for the page.
    press: Option<Press>,
    zoom: f32,
    /// Whether it offers the page over the whole window.
    expands: bool,
    over_page: bool,
    over_button: bool,
    cover: Cover,
    /// What shows in the page's place until it is drawn.
    stand_in: Option<Picture>,
    /// Shows the page once what it drew is on screen.
    showing: Vec<Task<()>>,
    /// Whether it only pictures pages, one after another, and never shows
    /// one: [`PageFrame::paints`].
    paints: bool,
    /// Where the page was laid out last.
    placed: Option<Bounds<Pixels>>,
    /// Takes a picture of the whole page, or waits to try again.
    picturing: Option<Task<()>>,
    /// Whether a picture waits for the page to be laid out as tall as it is.
    wants_picture: bool,
    /// Since when a picture was asked for, until it is given.
    picture_asked: Option<Instant>,
    listening: Option<Task<()>>,
    _events: Task<()>,
    _theme: Subscription,
}

impl EventEmitter<FrameEvent> for PageFrame {}

impl PageFrame {
    /// Shows `html` as `shows` says, `height` CSS pixels tall until it is
    /// measured.
    pub fn new(
        html: Rc<str>,
        height: f32,
        shows: Shows,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let (sender, events) = mpsc::unbounded_channel();
        let host = crate::host::open(window, cx, sender, shows);
        Self::over(host, events, html, height, window, cx)
    }

    /// Shows `html` in the web view of `host`, which reports to `events`.
    pub(crate) fn over(
        host: Host,
        mut events: mpsc::UnboundedReceiver<HostEvent>,
        html: Rc<str>,
        height: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // Only a page tern draws itself follows the window.
        #[cfg(not(any(target_os = "linux", windows)))]
        let _ = window;
        let follow = cx.spawn(async move |this, cx| {
            while let Some(event) = events.recv().await {
                if this.update(cx, |this, cx| this.receive(event, cx)).is_err() {
                    break;
                }
            }
        });
        let this = Self {
            view: Rc::new(RefCell::new(host.web_view)),
            page: host.page,
            #[cfg(any(target_os = "linux", windows))]
            raster: host.raster.map(|raster| {
                let (page, damage, subscriptions) = raster.attach(window, cx);
                (page, cx.focus_handle(), damage, subscriptions)
            }),
            html,
            theme: theme(cx),
            state: State::Loading,
            height,
            measured: None,
            scrolls: false,
            wheel: SharedWheel::default(),
            ready: false,
            settled: false,
            press: None,
            zoom: 1.,
            expands: false,
            over_page: false,
            over_button: false,
            cover: Cover::default(),
            stand_in: None,
            showing: Vec::new(),
            paints: false,
            placed: None,
            picturing: None,
            wants_picture: false,
            picture_asked: None,
            listening: None,
            _events: follow,
            _theme: cx.observe_global::<Look>(Self::follow_theme),
        };
        this.paint_behind(cx);
        this
    }

    /// Offers the page over the whole window while the pointer is on it.
    pub fn expands(mut self) -> Self {
        self.expands = true;
        self
    }

    /// Only pictures the page, with [`FrameEvent::Pictured`], and never shows
    /// it: what shows in its place is the theme's background. It pictures the
    /// page once it is drawn, and again as its height changes and once it has
    /// settled ([`PageFrame::is_settled`]). [`PageFrame::paint`] gives it the
    /// next page.
    pub fn paints(mut self) -> Self {
        self.paints = true;
        self
    }

    /// Loads `html` in place of the page it had, `height` CSS pixels tall
    /// until it is measured, as a frame that [`PageFrame::paints`] does for
    /// each page in turn.
    pub fn paint(&mut self, html: Rc<str>, height: f32, cx: &mut Context<Self>) {
        self.html = html;
        self.height = height;
        self.picturing = None;
        self.wants_picture = false;
        self.picture_asked = None;
        self.load(cx);
    }

    /// Whether the pointer is on the page or its button, as the page last
    /// told.
    pub fn is_over(&self) -> bool {
        self.over_page || self.over_button
    }

    /// Whether the page has the keys.
    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        #[cfg(any(target_os = "linux", windows))]
        if let Some((_, focus, ..)) = &self.raster {
            return focus.is_focused(window);
        }
        (self.page.as_ref()).is_some_and(|page| page.focus_handle(cx).contains_focused(window, cx))
    }

    /// Hears that the reader scrolled what holds the page, which the page
    /// under the pointer does not stop.
    pub fn scrolled_past(&self) {
        self.wheel.borrow_mut().scrolled(Instant::now());
    }

    /// Why the page shows no more, if it does not.
    pub fn failure(&self) -> Option<&SharedString> {
        match &self.state {
            State::Failed { why, .. } => Some(why),
            _ => None,
        }
    }

    /// Whether the page shows.
    pub fn is_shown(&self) -> bool {
        matches!(self.state, State::Shown)
    }

    /// `placeholder` as it shows over the frame `this`: until the page does,
    /// or why it did not load. What holds the frame draws it, so it goes on as
    /// it was where a page gets a web view while it loads.
    pub fn placeholder(
        this: &Entity<Self>,
        placeholder: Placeholder,
        cx: &App,
    ) -> Option<Placeholder> {
        let frame = this.read(cx);
        match &frame.state {
            State::Shown => None,
            State::Loading => Some(placeholder.behind(frame.stand_in.clone())),
            State::Failed { why, retry } => {
                let reload = retry.then(|| {
                    let loads = this.clone();
                    Button::new(("page-reload", this.entity_id()))
                        .small()
                        .label(t(cx).reload)
                        .on_click(move |_, _, cx| loads.update(cx, |this, cx| this.load(cx)))
                });
                Some(placeholder.failed(why.clone(), reload))
            }
        }
    }

    /// Whether the page's scripts are done drawing it. A picture of the page
    /// from before may show it half drawn.
    pub fn is_settled(&self) -> bool {
        self.settled
    }

    /// Pictures the whole page as it shows now, once it is laid out as tall
    /// as it is, and tells with [`FrameEvent::Pictured`]: nothing when the
    /// page is too tall to picture whole, or no still held all of it within
    /// [`PICTURING`].
    pub fn take_picture(&mut self, cx: &mut Context<Self>) {
        self.picture_asked.get_or_insert_with(Instant::now);
        self.wants_picture = true;
        self.picturing = None;
        self.try_picture(cx);
    }

    fn try_picture(&mut self, cx: &mut Context<Self>) {
        let tall = self.tall();
        // A web view laid out shorter than the page holds only its top: wait
        // for the page's place to be as tall as the page.
        let Some(bounds) = self
            .placed
            .filter(|bounds| (bounds.size.height - px(tall * self.zoom)).abs() < px(0.5))
        else {
            return;
        };
        self.wants_picture = false;
        if tall > PICTURED || bounds.size.width <= px(0.) {
            self.pictured(None, cx);
            return;
        }
        let place = Bounds::new(
            point(px(0.), px(0.)),
            size(bounds.size.width, px(tall * self.zoom)),
        );
        let part = Frame {
            x: 0.,
            y: 0.,
            width: f32::from(bounds.size.width) / self.zoom,
            height: tall,
        };
        let still = self.still(part, cx);
        let theme = self.theme.clone();
        self.picturing = Some(cx.spawn(async move |this, cx| {
            let still = still.await;
            let _ = this.update(cx, |this, cx| {
                this.picturing = None;
                match still {
                    // Still the page's height and width once it came.
                    Some(still)
                        if this.tall() == tall
                            && this
                                .placed
                                .is_some_and(|placed| fits(placed.size, place.size)) =>
                    {
                        let picture = Picture {
                            place,
                            strips: Strips::new(still, cx),
                            theme,
                            drawn: Rc::default(),
                        };
                        this.pictured(Some(picture), cx);
                    }
                    _ => this.picture_again(cx),
                }
            });
        }));
    }

    /// Tries again a moment later for a picture that did not hold the whole
    /// page, until [`PICTURING`] is up.
    fn picture_again(&mut self, cx: &mut Context<Self>) {
        if self
            .picture_asked
            .is_none_or(|asked| asked.elapsed() >= PICTURING)
        {
            self.pictured(None, cx);
            return;
        }
        self.picturing = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(AGAIN).await;
            let _ = this.update(cx, |this, cx| {
                this.picturing = None;
                this.wants_picture = true;
                this.try_picture(cx);
            });
        }));
    }

    fn pictured(&mut self, picture: Option<Picture>, cx: &mut Context<Self>) {
        (self.picture_asked, self.wants_picture) = (None, false);
        cx.emit(FrameEvent::Pictured(picture));
    }

    /// Reads `part` of the page, as [`holds`] makes sure it holds that part
    /// of the page drawn at its height now: nothing when it does not.
    fn still(&self, part: Frame, cx: &App) -> impl Future<Output = Option<Cut>> + use<> {
        let (said, room) = oneshot::channel();
        let (answer, answered) = oneshot::channel();
        {
            let mut view = self.view.borrow_mut();
            // Asked one right after the other, so the page answers how it was
            // laid out as the still was taken.
            view.evaluate(ROOM, World::Tern, said);
            view.still(part, answer);
        }
        let tall = self.tall();
        let executor = cx.background_executor().clone();
        async move {
            let room = parse::<Room>(&room.await.ok()?.ok()?).ok()?;
            let still = answered.await.ok()?.ok()?;
            if !holds(part, &still, &room, tall) {
                return None;
            }
            // A tall page has tens of megabytes to copy, too many for a frame.
            executor.spawn(async move { Cut::new(still) }).await
        }
    }

    /// How tall the page is drawn, in CSS pixels.
    fn tall(&self) -> f32 {
        self.height.clamp(SHORTEST, TALLEST)
    }

    /// Shows `picture`, of this page as another web view drew it, in its
    /// place until the page is drawn.
    pub fn stands_in(mut self, picture: Picture) -> Self {
        self.stand_in = Some(picture);
        self
    }

    /// The last picture of the whole page as it was drawn: taken once it was
    /// drawn, each time it came to rest, and as it moved. Nothing when the
    /// last one held only the part of the page around the view, or before the
    /// page has settled.
    pub fn picture(&self) -> Option<Picture> {
        if !self.settled {
            return None;
        }
        let (place, strips) = self.cover.last()?;
        // Its place is the part a still held, which is all of the page only
        // where it starts at the top and is as tall as the page is now.
        let whole = place.origin.y.abs() < px(0.5)
            && (place.size.height - px(self.tall() * self.zoom)).abs() < px(0.5);
        if !whole {
            return None;
        }
        Some(Picture {
            place,
            strips,
            theme: self.theme.clone(),
            drawn: Rc::default(),
        })
    }

    /// How much memory the pictures it holds of its page take.
    pub fn bytes(&self) -> usize {
        let cover = (self.cover.last()).map_or(0, |(_, strips)| strips.bytes());
        cover + self.stand_in.as_ref().map_or(0, Picture::bytes)
    }

    /// How tall the page is, in CSS pixels.
    pub fn page_height(&self) -> f32 {
        self.height
    }

    /// Draws the page `zoom` times as large, wrapped to fit its width.
    pub fn set_zoom(&mut self, zoom: f32, cx: &mut Context<Self>) {
        self.zoom = zoom;
        cx.notify();
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        self.state = State::Loading;
        self.showing.clear();
        // The page loaded anew measures itself anew, and does not scroll.
        (self.measured, self.scrolls) = (None, false);
        (self.ready, self.settled) = (false, false);
        // What the page before it still had to say is not of this one.
        self.listening = None;
        self.wheel.borrow_mut().answers(false);
        let mut view = self.view.borrow_mut();
        view.share_wheel(Some(self.wheel.clone()));
        if INLINE_APPEARANCE {
            view.set_dark(self.theme.dark);
        }
        view.set_visible(true);
        view.load_page(&page::to_show(&self.html, &self.theme));
        cx.notify();
    }

    fn receive(&mut self, event: HostEvent, cx: &mut Context<Self>) {
        match event {
            HostEvent::Ready => self.load(cx),
            HostEvent::Committed => self.listen(cx),
            HostEvent::Wheel(by) => cx.emit(FrameEvent::Wheel(px(by))),
            // Nothing is in front of the reader to answer in.
            HostEvent::Dialog(_) => self.view.borrow_mut().answer_dialog(false, None),
            HostEvent::Question(question) => question.cancel(),
            // Dropped, which tells the page that nothing was picked.
            HostEvent::Files(_) => {}
            HostEvent::Failed { failure, .. } => self.fail(t(cx).failure(&failure), true, cx),
            HostEvent::Unavailable => self.fail(t(cx).unavailable.to_owned(), false, cx),
            HostEvent::WebView2Missing => self.fail(t(cx).webview2_missing.to_owned(), false, cx),
            HostEvent::Navigation(_)
            | HostEvent::NonGet
            | HostEvent::OpenElsewhere(_)
            | HostEvent::Found(_)
            // A page of an agent's opens neither window nor tab.
            | HostEvent::Opened(_)
            | HostEvent::NewTab { .. }
            | HostEvent::Closed
            | HostEvent::Focused => {}
        }
    }

    fn fail(&mut self, why: String, retry: bool, cx: &mut Context<Self>) {
        self.listening = None;
        self.showing.clear();
        self.press = None;
        // One that paints has nothing to picture.
        if self.paints {
            self.picturing = None;
            self.pictured(None, cx);
        }
        self.stand_in = None;
        self.state = State::Failed {
            why: why.into(),
            retry,
        };
        cx.notify();
    }

    /// Hears from the page for as long as it is the one that shows.
    fn listen(&mut self, cx: &mut Context<Self>) {
        let view = self.view.clone();
        self.listening = Some(cx.spawn(async move |this, cx| {
            loop {
                let (answer, answered) = oneshot::channel();
                view.borrow_mut().evaluate(LIVE, World::Tern, answer);
                let Ok(Ok(told)) = answered.await else {
                    break;
                };
                let Ok(news) = parse::<Vec<News>>(&told) else {
                    break;
                };
                let learned = this.update(cx, |this, cx| {
                    for news in news {
                        this.learn(news, cx);
                    }
                });
                if learned.is_err() {
                    break;
                }
            }
        }));
    }

    fn learn(&mut self, news: News, cx: &mut Context<Self>) {
        match news {
            News::Height(measured) => {
                self.measured = Some(measured);
                self.follow_height(cx);
            }
            News::Open(url) => {
                if let Some(url) = page::link(&url) {
                    cx.emit(FrameEvent::Open(url));
                }
            }
            News::Over(over) => self.over_page = over,
            News::Ready => {
                self.ready = true;
                self.wheel.borrow_mut().answers(true);
            }
            News::Settled => {
                self.settled = true;
                // The pictures so far may show the page half drawn: one that
                // paints takes another, and the one a page that shows covers
                // itself with is taken again.
                if self.paints {
                    (self.picturing, self.wants_picture) = (None, false);
                }
                self.cover.wanted = true;
                self.follow_height(cx);
            }
            News::Wheel(took) => {
                let left = self.wheel.borrow_mut().answered(took);
                if let Some(by) = left {
                    cx.emit(FrameEvent::Wheel(px(by as f32)));
                }
                // Nothing of the frame shows it.
                return;
            }
        }
        cx.notify();
    }

    /// Takes the height the page measured last, once it was measured as wide
    /// as the frame is laid out.
    fn follow_height(&mut self, cx: &mut Context<Self>) {
        let width = (self.placed).map(|placed| f32::from(placed.size.width) / self.zoom);
        let Some((measured, height)) =
            (self.measured).and_then(|measured| Some((measured, height_at(measured, width)?)))
        else {
            return;
        };
        if self.is_half_drawn(height) {
            return;
        }
        // The page is drawn: it shows itself once that is on screen.
        if matches!(self.state, State::Loading) && self.showing.is_empty() {
            self.show_when_presented(cx);
        }
        // A page too tall for its frame scrolls in itself, and needs the
        // wheel itself.
        let scrolls = measured.height > TALLEST;
        let mut view = self.view.borrow_mut();
        view.share_wheel((!scrolls).then(|| self.wheel.clone()));
        if scrolls != self.scrolls {
            self.scrolls = scrolls;
            let (answer, _) = oneshot::channel();
            view.evaluate(&page::scrolls(scrolls), World::Tern, answer);
        }
        drop(view);
        if height != self.height {
            self.height = height;
            cx.emit(FrameEvent::Resized);
        }
        cx.notify();
    }

    /// Whether a page `height` CSS pixels tall is still to be drawn by its
    /// scripts, going by the picture that stands in for it: that one shows it
    /// settled. Shown now, a diagram would go back to its source for a moment,
    /// and the rows below would move twice.
    fn is_half_drawn(&self, height: f32) -> bool {
        let (Some(picture), Some(placed)) = (&self.stand_in, self.placed) else {
            return false;
        };
        let fits = |height: f32| picture.fits_size(size(placed.size.width, px(height * self.zoom)));
        matches!(self.state, State::Loading) && !self.settled && fits(self.tall()) && !fits(height)
    }

    /// Shows the page in place of what stood in for it, once its web view
    /// shows what it drew, so no frame goes by with neither, or after
    /// [`PRESENTED`] when the web view does not say.
    fn show_when_presented(&mut self, cx: &mut Context<Self>) {
        let (answer, answered) = oneshot::channel();
        self.view.borrow_mut().presented(answer);
        let presented = cx.spawn(async move |this, cx| {
            let _ = answered.await;
            let _ = this.update(cx, |this, cx| this.show(cx));
        });
        let late = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PRESENTED).await;
            let _ = this.update(cx, |this, cx| this.show(cx));
        });
        self.showing = vec![presented, late];
    }

    fn show(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.state, State::Loading) || self.showing.is_empty() {
            return;
        }
        self.showing.clear();
        // A frame that paints keeps the page behind the background, and
        // pictures it now that it is on screen.
        if self.paints {
            self.take_picture(cx);
            return;
        }
        self.state = State::Shown;
        self.cover.wanted = true;
        self.stand_in = None;
        cx.notify();
    }

    fn follow_theme(&mut self, cx: &mut Context<Self>) {
        let theme = theme(cx);
        if theme == self.theme {
            return;
        }
        self.theme = theme;
        // Pictures in the other theme no longer show the page.
        self.cover.forget();
        self.picturing = None;
        self.stand_in = None;
        self.paint_behind(cx);
        // One that paints pictures its page again in the new theme.
        if self.paints && matches!(self.state, State::Loading) {
            self.load(cx);
            return;
        }
        let mut view = self.view.borrow_mut();
        if INLINE_APPEARANCE {
            view.set_dark(self.theme.dark);
        }
        let (answer, _) = oneshot::channel();
        view.evaluate(&page::restyle(&self.theme), World::Tern, answer);
    }

    /// Gives what shows where the page has not caught up the page's own color.
    fn paint_behind(&self, cx: &mut Context<Self>) {
        if let Some(page) = &self.page {
            page.set_background(cx.theme().background, cx);
        }
    }

    fn edit(&mut self, edit: Edit) {
        self.view.borrow_mut().edit(edit);
    }

    /// The page was laid out at `bounds`, of which `shows` is in view.
    fn placed(
        &mut self,
        bounds: Bounds<Pixels>,
        shows: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let size = (self.zoom != 1.).then(|| {
            let side = |side: Pixels| (f32::from(side) / self.zoom).round().max(1.) as u32;
            (side(bounds.size.width), side(bounds.size.height))
        });
        self.view.borrow_mut().set_viewport(size, self.zoom.into());
        let width = |bounds: Bounds<Pixels>| f32::from(bounds.size.width) / self.zoom;
        let wider = self
            .placed
            .is_none_or(|placed| width(placed) != width(bounds));
        self.placed = Some(bounds);
        // A page measured before it was laid out this wide may have been
        // measured as wide as this.
        if wider && self.measured.is_some() {
            cx.defer_in(window, |this, _, cx| this.follow_height(cx));
        }
        // Once the frame is drawn, so the web view is where it was laid out.
        if self.wants_picture && self.picturing.is_none() {
            cx.defer_in(window, |this, _, cx| {
                if this.wants_picture && this.picturing.is_none() {
                    this.try_picture(cx);
                }
            });
        }
        // Likewise once the page shows where it was pressed.
        if self.press.is_some() {
            cx.defer_in(window, |this, window, cx| this.hand_press(window, cx));
        }
        if self.page.is_some() && matches!(self.state, State::Shown) {
            self.follow_move(bounds, shows, window, cx);
        }
    }

    /// Keeps a press on the page until the page shows.
    fn press_early(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(placed) = self.placed {
            self.press(event.position - placed.origin, event, window, cx);
        }
    }

    /// Leaves the wheel over a page that does not show yet to what holds it.
    fn scroll_early(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(FrameEvent::Wheel(event.delta.pixel_delta(LINE).y));
        cx.stop_propagation();
    }

    fn render_page(&self) -> Option<AnyElement> {
        #[cfg(any(target_os = "linux", windows))]
        if let Some((page, focus, ..)) = &self.raster {
            #[cfg(windows)]
            if !self.paints {
                page.stream();
            }
            let view = self.view.clone();
            let place = move |frame| view.borrow_mut().set_frame(frame);
            return Some(page.element(place, focus.clone()));
        }
        self.page.clone().map(IntoElement::into_any_element)
    }
}

/// tern's theme on screen, for a page.
fn theme(cx: &App) -> Theme {
    let dark = cx.theme().is_dark();
    Theme {
        dark,
        variables: tern_ui::theme::page_variables(dark, cx),
    }
}

impl Render for PageFrame {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.theme();
        let frame = div().relative().w_full().h(px(self.tall() * self.zoom));
        if matches!(self.state, State::Failed { .. }) {
            return frame;
        }
        let (this, pressed) = (cx.weak_entity(), self.is_pressed());
        let frame_of = this.clone();
        let cover = self.cover.picture();
        let expand = self.expands && (self.over_page || self.over_button);
        frame
            .key_context(PAGE_CONTEXT)
            .on_action(cx.listener(|this, _: &PageUndo, _, _| this.edit(Edit::Undo)))
            .on_action(cx.listener(|this, _: &PageRedo, _, _| this.edit(Edit::Redo)))
            .on_action(cx.listener(|this, _: &PageCut, _, _| this.edit(Edit::Cut)))
            .on_action(cx.listener(|this, _: &PageCopy, _, _| this.edit(Edit::Copy)))
            .on_action(cx.listener(|this, _: &PagePaste, _, _| this.edit(Edit::Paste)))
            .on_action(cx.listener(|this, _: &PageSelectAll, _, _| this.edit(Edit::SelectAll)))
            .children(self.render_page())
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let shows = bounds.intersect(&window.content_mask().bounds);
                        // The frame outlives what it draws.
                        let _ = this.update(cx, |this, cx| this.placed(bounds, shows, window, cx));
                    },
                    move |bounds, _, window, cx| {
                        if let Some((place, strips)) = cover {
                            strips.paint(place + bounds.origin, Unseen::Goes, window, cx);
                        }
                        if pressed {
                            Self::follow_press(&frame_of, window);
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
            // A web view is white until its page comes: the page's picture
            // stands in for it, where there is one of its width.
            // Until then the page hears nothing: the wheel is what holds the
            // page's, and a press waits for the page.
            .when(matches!(self.state, State::Loading), |this| {
                let behind = div().absolute().inset_0().bg(look.background);
                let behind = if self.paints {
                    behind
                } else {
                    behind
                        .occlude()
                        .on_mouse_down(MouseButton::Left, cx.listener(Self::press_early))
                        .on_scroll(cx.listener(Self::scroll_early))
                };
                this.child(behind)
                    .children(self.stand_in.as_ref().map(Picture::element))
            })
            .when(expand, |this| {
                this.child(
                    div()
                        .id("page-expand-place")
                        .absolute()
                        .top_2()
                        .right_2()
                        .rounded(look.radius)
                        .border_1()
                        .border_color(look.border)
                        .bg(look.popover)
                        .shadow_sm()
                        .on_hover(cx.listener(|this, over, _, cx| {
                            this.over_button = *over;
                            cx.notify();
                        }))
                        .child(
                            look::icon_button(
                                "page-expand",
                                Lucide::Maximize2,
                                t(cx).page_full_screen,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                (this.over_page, this.over_button) = (false, false);
                                cx.emit(FrameEvent::Expand);
                                cx.notify();
                            })),
                        ),
                )
            })
    }
}

/// The height a frame laid out `width` CSS pixels wide takes from what its
/// page `measured`, as tall as the page within [`SHORTEST`] and [`TALLEST`]:
/// none until the frame is laid out, or for a page measured at another width.
/// A web view lays its page out at a size of its own until the window places
/// it, and does not place one out of sight, so the page measures itself first
/// at a width the frame does not have: a page that stacks its columns in the
/// frame's width measures shorter there.
fn height_at(measured: Measured, width: Option<f32>) -> Option<f32> {
    // The page lays itself out in whole pixels, the frame in fractions of one.
    const NEAR: f32 = 1.;
    ((measured.width - width?).abs() <= NEAR).then(|| measured.height.clamp(SHORTEST, TALLEST))
}

/// Whether a picture laid out at `place` is as large as `size`.
fn fits(place: Size<Pixels>, size: Size<Pixels>) -> bool {
    (place.width - size.width).abs() < px(0.5) && (place.height - size.height).abs() < px(0.5)
}

/// Whether a still asked for `part` of a page `tall` CSS pixels tall holds
/// that part as the page is drawn: the web view gave all of it, had the page
/// laid out over all of it as it was taken (`room`), as wide as the part, at
/// that height, with its images in. A still taken before the web view caught
/// up with the page's height holds the page down to where the web view ended,
/// and is blank below. One taken before it caught up with the frame's width
/// holds the page as laid out at another width, cut to this one.
fn holds(part: Frame, still: &Still, room: &Room, tall: f32) -> bool {
    // The page measures itself in whole pixels, rounded up from where it
    // lays itself out, in fractions of one.
    const NEAR: f32 = 1.;
    let near = |a: f32, b: f32| (a - b).abs() <= NEAR;
    let given = still.part;
    near(given.x, part.x)
        && near(given.y, part.y)
        && near(given.width, part.width)
        && near(given.height, part.height)
        && near(part.x + part.width, room.width)
        && part.y + part.height <= room.height + NEAR
        && near(room.page.clamp(SHORTEST, TALLEST), tall)
        && room.drawn
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{Picture, SHORTEST, TALLEST, fits, height_at, holds};
    use gpui_kit::{RenderImage, TestAppContext, px, size};
    use tern_preview::host::{Frame, Still};
    use tern_preview::page::{Measured, Room};

    fn measured(height: f32, width: f32) -> Measured {
        Measured { height, width }
    }

    #[test]
    fn a_frame_grows_to_the_height_measured_at_its_width_each_time() {
        // Said to be 1,900 tall: the page is 2,489 at the frame's 692.
        assert_eq!(height_at(measured(2_489., 692.), Some(692.)), Some(2_489.));
        // A <details> opened under it, which makes it taller again.
        assert_eq!(height_at(measured(2_980., 692.), Some(692.)), Some(2_980.));
        // The frame's width in fractions of a pixel, the page's in whole ones.
        assert_eq!(height_at(measured(1_895., 692.), Some(691.5)), Some(1_895.));
    }

    #[test]
    fn a_height_measured_at_another_width_than_the_frames_is_not_taken() {
        // Measured at the 1,280 points a web view starts at, before the window
        // placed it, where the page's columns sit side by side.
        assert_eq!(height_at(measured(1_097., 1_280.), Some(692.)), None);
        // Measured before the frame was laid out.
        assert_eq!(height_at(measured(1_895., 692.), None), None);
    }

    #[test]
    fn a_measured_height_is_held_between_the_least_and_the_most_a_page_is_given() {
        assert_eq!(height_at(measured(12., 692.), Some(692.)), Some(SHORTEST));
        assert_eq!(
            height_at(measured(90_000., 692.), Some(692.)),
            Some(TALLEST)
        );
    }

    const WHOLE: Frame = Frame {
        x: 0.,
        y: 0.,
        width: 700.,
        height: 1_221.,
    };

    fn still(part: Frame) -> Still {
        Still {
            width: 1,
            height: 1,
            pixels: vec![0; 4],
            part,
        }
    }

    fn room(height: f32, page: f32) -> Room {
        Room {
            width: 700.,
            height,
            page,
            drawn: true,
        }
    }

    #[test]
    fn a_still_holds_the_page_once_the_web_view_lays_it_out_whole() {
        // Laid out as tall as the page, which measures a fraction over.
        assert!(holds(WHOLE, &still(WHOLE), &room(1_221., 1_222.), 1_221.));
    }

    #[test]
    fn a_still_taken_before_the_web_view_caught_up_holds_no_page() {
        // The page said it is 1,221 pixels tall while its web view was still
        // laid out at the 400 its row was given: WebKit drew only the top.
        assert!(!holds(WHOLE, &still(WHOLE), &room(400., 1_221.), 1_221.));
        // The web view itself gave only the part it laid out.
        let top = Frame {
            height: 80.,
            ..WHOLE
        };
        assert!(!holds(WHOLE, &still(top), &room(1_221., 1_221.), 1_221.));
    }

    #[test]
    fn a_still_of_a_page_of_another_height_or_with_images_to_come_holds_no_page() {
        // The page is taller now than the frame was told.
        assert!(!holds(WHOLE, &still(WHOLE), &room(1_221., 1_800.), 1_221.));
        let loading = Room {
            drawn: false,
            ..room(1_221., 1_221.)
        };
        assert!(!holds(WHOLE, &still(WHOLE), &loading, 1_221.));
    }

    #[test]
    fn a_still_of_the_page_laid_out_at_another_width_holds_no_page() {
        // The web view still had the page at the 1,280 points it starts at,
        // where its columns sit side by side and it is as tall as the frame.
        let wide = Room {
            width: 1_280.,
            ..room(1_221., 1_221.)
        };
        assert!(!holds(WHOLE, &still(WHOLE), &wide, 1_221.));
    }

    #[test]
    fn a_short_page_is_held_at_the_least_a_page_is_given() {
        let part = Frame {
            height: 80.,
            ..WHOLE
        };
        assert!(holds(part, &still(part), &room(80., 25.), 80.));
    }

    /// #1136: a page showed its top, and nothing below it.
    #[gpui_kit::test]
    fn the_colors_of_a_picture_tell_a_page_cut_off_from_a_whole_one(cx: &mut TestAppContext) {
        // Two pixels to a point, and a page 40 points tall: red over blue, left of
        // a white half. The pixels are blue, green, red and alpha.
        let page = |blue: [u8; 4]| {
            let pixels = image::RgbaImage::from_fn(20, 80, |x, y| {
                image::Rgba(match (x < 10, y < 40) {
                    (true, true) => [0, 0, 255, 255],
                    (true, false) => blue,
                    (false, _) => [255, 255, 255, 255],
                })
            });
            Arc::new(RenderImage::new(vec![image::Frame::new(pixels)]))
        };
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            let place = size(px(10.), px(40.));
            let whole = Picture::test(page([255, 0, 0, 255]), place, cx);
            let (red, blue) = (0xff0000ff, 0x0000ffff);
            assert_eq!(whole.colors(0.25, 10.), [red, red, blue, blue]);
            assert_eq!(whole.colors(0.75, 10.), [0xffffffff; 4]);
            let cut = Picture::test(page([0; 4]), place, cx);
            assert_eq!(cut.colors(0.25, 10.), [red, red, 0, 0]);
        });
    }

    #[test]
    fn a_picture_draws_only_in_a_place_as_large_as_the_page_was() {
        let picture = size(px(700.), px(1_221.));
        assert!(fits(picture, size(px(700.), px(1_221.))));
        // A row given another height, or another width.
        assert!(!fits(picture, size(px(700.), px(400.))));
        assert!(!fits(picture, size(px(640.), px(1_221.))));
    }
}
