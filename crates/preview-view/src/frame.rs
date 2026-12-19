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
pub mod viewer;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Theme as Look, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_preview::automation::{World, parse};
use tern_preview::host::{Edit, HostEvent, WebView};
use tern_preview::page::{self, LIVE, News, Theme};
use tern_ui::look::{self, Lucide};
use tokio::sync::{mpsc, oneshot};

use crate::host::{PAGE_APPEARANCE, Storage};
use crate::panel::{PAGE_CONTEXT, PageCopy, PageCut, PagePaste, PageRedo, PageSelectAll, PageUndo};
use crate::text::t;
use cover::Cover;

/// The least a page is given, in CSS pixels, as upstream's.
const SHORTEST: f32 = 80.;
/// The most it is given. Past it the page scrolls in itself, which also stops
/// one that grows with its frame.
#[cfg(not(target_os = "linux"))]
const TALLEST: f32 = 20_000.;
#[cfg(target_os = "linux")]
const TALLEST: f32 = crate::host::linux::MAX_SIZE as f32;
/// How long a page that was drawn waits for its web view to say it shows
/// before it shows anyway.
const PRESENTED: std::time::Duration = std::time::Duration::from_millis(200);
/// The tallest page pictured whole, in CSS pixels: a taller one would take
/// more memory than its picture is worth, so it keeps its web view.
const PICTURED: f32 = 4_000.;

/// What a frame tells what holds it.
#[derive(Debug, Clone, PartialEq)]
pub enum FrameEvent {
    /// The page as it shows now, [`PageFrame::take_picture`] asked for:
    /// nothing when the page is too tall to picture whole, is not laid out,
    /// or gave no picture.
    Pictured(Option<Picture>),
    /// The wheel turned this far over the page, down it when negative.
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
    image: Arc<RenderImage>,
    theme: Theme,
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
        self.place == other.place
            && Arc::ptr_eq(&self.image, &other.image)
            && self.theme == other.theme
    }
}

impl Picture {
    /// How wide the page was, as laid out.
    pub fn width(&self) -> Pixels {
        self.place.size.width
    }

    /// How much memory it holds.
    pub fn bytes(&self) -> usize {
        let size = self.image.size(0);
        size.width.0.max(0) as usize * size.height.0.max(0) as usize * 4
    }

    /// Whether it shows the page as tern's theme draws it now.
    pub fn fits(&self, cx: &App) -> bool {
        self.theme == theme(cx)
    }

    /// Whether it shows the page as wide as `width`.
    pub fn fits_width(&self, width: Pixels) -> bool {
        (self.place.size.width - width).abs() < px(0.5)
    }

    /// Draws it in the page's place, while the place is as wide as the page
    /// was.
    pub fn element(&self) -> impl IntoElement + use<> {
        let (place, image) = (self.place, self.image.clone());
        canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let place = place + bounds.origin;
                if (place.size.width - bounds.size.width).abs() < px(0.5) {
                    paint(place, image, window);
                }
            },
        )
        .absolute()
        .inset_0()
    }

    /// Lets go of it in the window's memory too.
    pub fn release(self, cx: &mut App) {
        cx.drop_image(self.image, None);
    }
}

enum State {
    Loading,
    Shown,
    /// Why the page shows no more, as a sentence.
    Failed(SharedString),
}

pub struct PageFrame {
    view: Rc<RefCell<Box<dyn WebView>>>,
    page: Option<NativeView>,
    #[cfg(target_os = "linux")]
    raster: Option<(
        crate::host::linux::Page,
        FocusHandle,
        Task<()>,
        [Subscription; 3],
    )>,
    html: Rc<str>,
    theme: Theme,
    state: State,
    /// How tall the page is, in CSS pixels: measured, or as it was said to be.
    height: f32,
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
    /// Takes a picture of the whole page, or waits to be laid out for it.
    picturing: Option<Task<()>>,
    wants_picture: bool,
    listening: Option<Task<()>>,
    _events: Task<()>,
    _theme: Subscription,
}

impl EventEmitter<FrameEvent> for PageFrame {}

impl PageFrame {
    /// Shows `html`, `height` CSS pixels tall until it is measured.
    pub fn new(html: Rc<str>, height: f32, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (sender, mut events) = mpsc::unbounded_channel();
        let host = crate::host::open(window, cx, sender, Storage::None);
        let follow = cx.spawn(async move |this, cx| {
            while let Some(event) = events.recv().await {
                if this.update(cx, |this, cx| this.receive(event, cx)).is_err() {
                    break;
                }
            }
        });
        // The picture a page moves under goes with it.
        cx.on_release(|this, cx| {
            this.cover.release(cx);
            if let Some(picture) = this.stand_in.take() {
                picture.release(cx);
            }
        })
        .detach();
        let this = Self {
            view: Rc::new(RefCell::new(host.web_view)),
            page: host.page,
            #[cfg(target_os = "linux")]
            raster: host.raster.map(|raster| {
                let (page, damage, subscriptions) = raster.attach(window, cx);
                (page, cx.focus_handle(), damage, subscriptions)
            }),
            html,
            theme: theme(cx),
            state: State::Loading,
            height,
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

    /// Only pictures the page once it is drawn, with [`FrameEvent::Pictured`],
    /// and never shows it: what shows in its place is the theme's background.
    /// [`PageFrame::paint`] gives it the next page.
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
        self.listening = None;
        self.picturing = None;
        self.wants_picture = false;
        self.load(cx);
    }

    /// Whether the pointer is on the page or its button, as the page last
    /// told.
    pub fn is_over(&self) -> bool {
        self.over_page || self.over_button
    }

    /// Whether the page has the keys.
    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        #[cfg(target_os = "linux")]
        if let Some((_, focus, ..)) = &self.raster {
            return focus.is_focused(window);
        }
        (self.page.as_ref()).is_some_and(|page| page.focus_handle(cx).contains_focused(window, cx))
    }

    /// Whether the page shows.
    pub fn is_shown(&self) -> bool {
        matches!(self.state, State::Shown)
    }

    /// Pictures the whole page as it shows now, once it is laid out, and
    /// tells with [`FrameEvent::Pictured`].
    pub fn take_picture(&mut self, cx: &mut Context<Self>) {
        let Some(bounds) = self.placed else {
            self.wants_picture = true;
            return;
        };
        self.wants_picture = false;
        let height = self.height * self.zoom;
        if self.height > PICTURED || bounds.size.width <= px(0.) {
            cx.emit(FrameEvent::Pictured(None));
            return;
        }
        let place = Bounds::new(point(px(0.), px(0.)), size(bounds.size.width, px(height)));
        let (answer, answered) = oneshot::channel();
        self.view.borrow_mut().still(
            tern_preview::host::Frame {
                x: 0.,
                y: 0.,
                width: f32::from(bounds.size.width) / self.zoom,
                height: self.height,
            },
            answer,
        );
        let theme = self.theme.clone();
        self.picturing = Some(cx.spawn(async move |this, cx| {
            let image = answered
                .await
                .ok()
                .and_then(Result::ok)
                .and_then(cover::image);
            let _ = this.update(cx, |this, cx| {
                this.picturing = None;
                let picture = image.map(|image| Picture {
                    place,
                    image,
                    theme,
                });
                cx.emit(FrameEvent::Pictured(picture));
            });
        }));
    }

    /// Shows `picture`, of this page as another web view drew it, in its
    /// place until the page is drawn.
    pub fn stands_in(mut self, picture: Picture) -> Self {
        self.stand_in = Some(picture);
        self
    }

    /// The last picture of the whole page as it was drawn: taken once it was
    /// drawn, each time it came to rest, and as it moved. Nothing when the
    /// last one held only the part of the page around the view.
    pub fn picture(&self) -> Option<Picture> {
        let (place, image) = self.cover.last()?;
        let whole =
            place.origin.y <= px(0.) && place.size.height >= px(self.height * self.zoom) - px(0.5);
        if !whole {
            return None;
        }
        Some(Picture {
            place,
            image,
            theme: self.theme.clone(),
        })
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
        let mut view = self.view.borrow_mut();
        if PAGE_APPEARANCE {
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
            HostEvent::Failed { failure, .. } => self.fail(t(cx).failure(&failure), cx),
            HostEvent::Unavailable => self.fail(t(cx).unavailable.to_owned(), cx),
            HostEvent::Navigation(_)
            | HostEvent::OpenElsewhere(_)
            | HostEvent::Found(_)
            | HostEvent::Focused => {}
        }
    }

    fn fail(&mut self, why: String, cx: &mut Context<Self>) {
        self.listening = None;
        self.showing.clear();
        // One that paints has nothing to picture.
        if self.paints {
            self.picturing = None;
            self.wants_picture = false;
            cx.emit(FrameEvent::Pictured(None));
        }
        if let Some(picture) = self.stand_in.take() {
            picture.release(cx);
        }
        self.state = State::Failed(why.into());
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
            News::Height(height) => {
                // The page is drawn: it shows itself once that is on screen.
                if matches!(self.state, State::Loading) && self.showing.is_empty() {
                    self.show_when_presented(cx);
                }
                self.height = height.clamp(SHORTEST, TALLEST);
                // A page too tall for its frame needs the wheel itself.
                self.view.borrow_mut().share_wheel(height <= TALLEST);
                cx.emit(FrameEvent::Resized);
            }
            News::Open(url) => {
                if let Some(url) = page::link(&url) {
                    cx.emit(FrameEvent::Open(url));
                }
            }
            News::Over(over) => self.over_page = over,
        }
        cx.notify();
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
        if let Some(picture) = self.stand_in.take() {
            picture.release(cx);
        }
        cx.notify();
    }

    fn follow_theme(&mut self, cx: &mut Context<Self>) {
        let theme = theme(cx);
        if theme == self.theme {
            return;
        }
        self.theme = theme;
        // Pictures in the other theme no longer show the page.
        self.cover.release(cx);
        self.picturing = None;
        if let Some(picture) = self.stand_in.take() {
            picture.release(cx);
        }
        self.paint_behind(cx);
        // One that paints pictures its page again in the new theme.
        if self.paints && matches!(self.state, State::Loading) {
            self.load(cx);
            return;
        }
        let mut view = self.view.borrow_mut();
        if PAGE_APPEARANCE {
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
        self.placed = Some(bounds);
        if self.wants_picture {
            self.take_picture(cx);
        }
        if self.page.is_some() && matches!(self.state, State::Shown) {
            self.follow_move(bounds, shows, window, cx);
        }
    }

    fn render_page(&self) -> Option<AnyElement> {
        #[cfg(target_os = "linux")]
        if let Some((page, focus, ..)) = &self.raster {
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
        let frame = div()
            .relative()
            .w_full()
            .h(px(self.height.clamp(SHORTEST, TALLEST) * self.zoom));
        if let State::Failed(why) = &self.state {
            let reload = Button::new("page-reload")
                .small()
                .label(t(cx).reload)
                .on_click(cx.listener(|this, _, _, cx| this.load(cx)));
            return frame.child(
                v_flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .text_xs()
                    .text_color(look.muted_foreground)
                    .child(why.clone())
                    .child(reload),
            );
        }
        let this = cx.weak_entity();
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
                    move |bounds, _, window, _| {
                        if let Some((place, image)) = cover {
                            paint(place + bounds.origin, image, window);
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
            // A web view is white until its page comes: the page's picture
            // stands in for it, where there is one of its width.
            .when(matches!(self.state, State::Loading), |this| {
                this.child(div().absolute().inset_0().bg(look.background))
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

fn paint(place: Bounds<Pixels>, image: Arc<RenderImage>, window: &mut Window) {
    // A picture that cannot be drawn leaves the page itself.
    let _ = window.paint_image(place, place, Corners::default(), image, 0, false);
}
