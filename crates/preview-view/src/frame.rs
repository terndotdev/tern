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

/// What a frame tells what holds it.
#[derive(Debug, Clone, PartialEq)]
pub enum FrameEvent {
    /// The wheel turned this far over the page, down it when negative.
    Wheel(Pixels),
    /// The page has another height now, [`PageFrame::page_height`].
    Resized,
    /// The reader clicked a link to this address.
    Open(String),
    /// The reader asked for the page over the whole window.
    Expand,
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
        cx.on_release(|this, cx| this.cover.release(cx)).detach();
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
                self.state = State::Shown;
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

    fn follow_theme(&mut self, cx: &mut Context<Self>) {
        let theme = theme(cx);
        if theme == self.theme {
            return;
        }
        self.theme = theme;
        self.paint_behind(cx);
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
            // A web view is white until its page comes.
            .when(matches!(self.state, State::Loading), |this| {
                this.child(div().absolute().inset_0().bg(look.background))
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
