//! The small windows a tab's page opens, such as a sign-in's, as upstream's
//! popups: each over tern with a [`PreviewPanel`] of its own, whose web view
//! can hear the page that opened it. They are the tab's: they close with it,
//! and stay while it is hidden or its page loads again.
//!
//! What it shows is not tern's to trust, and people type passwords there. So
//! tern draws its bar itself, out of the page's reach, with the address that
//! shows ([`Session::shown_address`]), and its title is the site.

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[cfg_attr(target_os = "linux", path = "popup/linux.rs")]
#[cfg_attr(target_os = "macos", path = "popup/mac.rs")]
#[cfg_attr(windows, path = "popup/windows.rs")]
mod system;

use std::time::Duration;

use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, Theme};
use tern_preview::automation::World;
use tern_preview::opening::{BLANK, NewWindow, site_and_rest, split_site, window_title};

use super::*;
use crate::host::Opened;

/// How large a window opens whose page does not say, and the least it can be.
const SIZE: (f32, f32) = (500., 640.);
const LEAST: (f32, f32) = (360., 320.);

/// How tall a title bar is, in points. On Linux each desktop draws its own, and
/// 40 holds those of GNOME and KDE.
const BAR: f32 = if cfg!(target_os = "linux") { 40. } else { 32. };

/// How much of it lies above the place GPUI is given for a window.
const ABOVE: f32 = if cfg!(windows) { 20. } else { 0. };

/// How far under that place GPUI then says that the window is. On Windows it
/// gives the place of the page.
const UNDER: f32 = if cfg!(windows) { BAR - ABOVE } else { 0. };

/// How long an empty window waits for a page. A sign-in may ask its server first.
const EMPTY: Duration = Duration::from_secs(30);

/// The most windows a tab has at once. WebKit lets one press open any number.
const MOST: usize = 4;

/// How long after it hides a window is removed. macOS watches the key window
/// for the Touch Bar, and tern aborts when it is gone too soon (#1062).
#[cfg(target_os = "macos")]
const RELEASE_DELAY: Duration = Duration::from_millis(100);

/// The app's name for the desktop, by which it groups tern's windows.
#[cfg(target_os = "linux")]
pub struct LinuxAppId(pub &'static str);

#[cfg(target_os = "linux")]
impl Global for LinuxAppId {}

/// The windows that are open, of every tab, in the order they opened.
#[derive(Default)]
struct Open(Vec<AnyWindowHandle>);

impl Global for Open {}

/// One of the windows a tab has.
pub(super) struct Popup {
    /// Its number in the tab.
    number: u64,
    panel: Entity<PreviewPanel>,
    window: AnyWindowHandle,
    _events: Subscription,
}

/// What the panel in such a window keeps: what closes it when it stays empty,
/// and what follows the theme and the window's size.
pub(super) type Inside = (Task<()>, [Subscription; 2]);

impl PreviewPanel {
    /// The windows the page opened, with the number each has in this tab.
    pub fn popups(&self) -> impl DoubleEndedIterator<Item = (u64, &Entity<PreviewPanel>)> {
        self.popups.iter().map(|popup| (popup.number, &popup.panel))
    }

    /// The windows of [`Self::popups`].
    pub fn popup_windows(&self) -> impl Iterator<Item = AnyWindowHandle> {
        self.popups.iter().map(|popup| popup.window)
    }

    pub(super) fn open_popup(
        &mut self,
        asked: &NewWindow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // One dropped here goes away, and the page finds its window closed.
        if self.popups.len() >= MOST {
            self.address_error = Some(t(cx).too_many_windows.into());
            return;
        }
        let Some(opened) = asked.take::<Opened>() else {
            return;
        };
        self.last_popup += 1;
        let number = self.last_popup;
        let shows = opened.shows;
        // Who pressed types in it next. One who looks at something else, or
        // whose agent pressed, keeps the keys.
        let focus = shows && self.idle.selected && !self.agent_presses(cx);
        let opener = cx.weak_entity();
        #[cfg(any(target_os = "macos", windows))]
        let over = window_handle(window).filter(|_| shows);
        let place = place(asked.size, window, cx);
        let options = WindowOptions {
            #[cfg(target_os = "linux")]
            app_id: cx.try_global::<LinuxAppId>().map(|id| id.0.to_owned()),
            window_bounds: Some(WindowBounds::Windowed(place)),
            display_id: window.display(cx).map(|display| display.id()),
            titlebar: Some(TitlebarOptions {
                title: Some(BLANK.into()),
                ..Default::default()
            }),
            // On macOS a floating one would cover other apps (`keep_over`).
            kind: if cfg!(target_os = "linux") {
                WindowKind::Floating
            } else {
                WindowKind::Normal
            },
            focus,
            show: shows,
            is_minimizable: false,
            window_min_size: Some(size(px(LEAST.0), px(LEAST.1))),
            ..Default::default()
        };
        let life = self.life.clone();
        let made = gpui_kit::open_window(options, cx, |window, cx| {
            #[cfg(any(target_os = "macos", windows))]
            system::keep_over(window, over);
            #[cfg(target_os = "linux")]
            system::put(window, place.origin);
            window.on_window_should_close(cx, move |_, cx| {
                // The page goes first: its web view is drawn in this window.
                // This only fails once the tab closed.
                let _ = opener.update(cx, |opener, cx| opener.take_popup(number, cx).is_some());
                true
            });
            let (host, events) = opened.attach(window, cx);
            cx.new(|cx| Self::in_popup(life, host, events, focus, window, cx))
        });
        let Ok((opened, panel)) = made else {
            // The web view went with it, so the page finds its window closed.
            self.address_error = Some(t(cx).window_failed.into());
            return;
        };
        let events = cx.subscribe(&panel, move |this, _, event, cx| match event {
            PreviewPanelEvent::Renamed => cx.emit(PreviewPanelEvent::Popups),
            PreviewPanelEvent::Closed => {
                this.close_popup(number, cx);
            }
            // It opens neither.
            PreviewPanelEvent::Popups
            | PreviewPanelEvent::NewTab { .. }
            | PreviewPanelEvent::InProfile { .. } => {}
        });
        cx.default_global::<Open>().0.push(opened);
        self.popups.push(Popup {
            number,
            panel,
            window: opened,
            _events: events,
        });
        // A new window has the keys there, whatever `focus` says.
        #[cfg(target_os = "linux")]
        if !focus && window.is_window_active() {
            window.activate_window();
        }
        cx.emit(PreviewPanelEvent::Popups);
    }

    fn in_popup(
        life: Rc<Life>,
        host: crate::host::Host,
        events: tokio::sync::mpsc::UnboundedReceiver<HostEvent>,
        focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let empty = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(EMPTY).await;
            // A page can write in the window it opened instead of loading one.
            let written = this.update(cx, |this, _| {
                let mut session = this.session.borrow_mut();
                session.is_empty_window().then(|| {
                    let script = "return String(Boolean(document.body?.hasChildNodes()))";
                    session.evaluate(script, World::Tern)
                })
            });
            let Ok(Some(written)) = written else {
                return;
            };
            if !matches!(written.await, Ok(Ok(written)) if written == "true") {
                let _ = this.update(cx, |this, cx| {
                    if this.session.borrow().is_empty_window() {
                        cx.emit(PreviewPanelEvent::Closed);
                    }
                });
            }
        });
        let theme = cx.observe_global_in::<Theme>(window, |_, _window, cx| {
            #[cfg(any(target_os = "macos", windows))]
            system::set_dark(_window, cx.theme().is_dark());
            cx.notify();
        });
        #[cfg(any(target_os = "macos", windows))]
        system::set_dark(window, cx.theme().is_dark());
        let mut width = window.viewport_size().width;
        // It hears of every step of a window that is dragged, too.
        let sized = cx.observe_window_bounds(window, move |this, window, _| {
            let now = window.viewport_size().width;
            if std::mem::replace(&mut width, now) != now {
                this.name_popup(window);
            }
        });
        #[cfg(target_os = "linux")]
        let raster = host.raster;
        let mut panel = Self::build(
            life,
            host.web_view,
            host.page,
            events,
            Some((empty, [theme, sized])),
            window,
            cx,
        );
        #[cfg(target_os = "linux")]
        panel.attach_raster(raster, window, cx);
        panel.set_shown(true, cx);
        if focus {
            panel.focus_page(window, cx);
        }
        panel
    }

    /// Whether this is the page of a window rather than of a tab.
    pub(super) fn is_popup(&self) -> bool {
        self.inside.is_some()
    }

    /// Closes the window `number`, if it is there still. Says whether it was.
    pub fn close_popup(&mut self, number: u64, cx: &mut Context<Self>) -> bool {
        let popup = self.take_popup(number, cx);
        popup.map(|popup| popup.remove(cx)).is_some()
    }

    /// Lets go of the window `number`, which may be closing by itself.
    fn take_popup(&mut self, number: u64, cx: &mut Context<Self>) -> Option<Popup> {
        let at = self
            .popups
            .iter()
            .position(|popup| popup.number == number)?;
        let popup = self.popups.remove(at);
        popup.leave(cx);
        self.schedule_discard(cx);
        cx.emit(PreviewPanelEvent::Popups);
        Some(popup)
    }

    /// Closes all of them, as the tab does.
    pub(super) fn close_popups(&mut self, cx: &mut App) {
        for popup in self.popups.drain(..) {
            popup.leave(cx);
            popup.remove(cx);
        }
    }

    /// Lets the web view go, which tells the page that opened it, and draws
    /// nothing until the window is gone.
    fn put_out(&mut self, cx: &mut Context<Self>) {
        self.set_shown(false, cx);
        self.idle.stop();
        self.discard(None, cx);
    }

    /// Names the window after the site that shows, in as many letters as its
    /// title bar has room for beside the buttons of any system. A wide window
    /// gets no more, since letters as wide as `m` would not fit.
    pub(super) fn name_popup(&self, window: &mut Window) {
        let session = self.session.borrow();
        let width = f32::from(window.viewport_size().width);
        let room = ((width - 190.) / 7.5).clamp(20., 36.) as usize;
        window.set_window_title(&window_title(session.shown_address(), room));
    }

    /// The window's bar: the site, then as much of the rest of the address as
    /// there is room for. A site too long loses its middle, as in the title.
    pub(super) fn render_popup_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let session = self.session.borrow();
        let address = session.shown_address();
        let (site, rest) = site_and_rest(address);
        let (start, end) = split_site(&site, 24);
        let (start, end) = (start.to_owned(), end.to_owned());
        let icon = if address.starts_with("https://") && session.failure().is_none() {
            Lucide::Lock
        } else {
            Lucide::Globe
        };
        let theme = cx.theme();
        let bar = look::panel_header(cx)
            .relative()
            .gap_2()
            .bg(theme.background)
            .text_sm()
            .child(
                Icon::new(icon)
                    .small()
                    .flex_none()
                    .text_color(theme.muted_foreground),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .text_color(theme.foreground)
                    .child(div().min_w_0().truncate().text_right().child(start))
                    .child(
                        div()
                            .flex_shrink_0()
                            .max_w_full()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis_start()
                            .child(end),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme.muted_foreground)
                            .child(rest),
                    ),
            )
            .children(chrome::progress(session.navigation(), cx));
        v_flex()
            .flex_none()
            .child(bar)
            .children(self.render_address_error(cx))
            .into_any_element()
    }
}

impl Popup {
    /// Lets its page go, and its place to the next window.
    fn leave(&self, cx: &mut App) {
        let open = &mut cx.default_global::<Open>().0;
        open.retain(|window| *window != self.window);
        self.panel.update(cx, |panel, cx| panel.put_out(cx));
    }

    fn remove(self, cx: &mut App) {
        #[cfg(target_os = "macos")]
        let _ = self.window.update(cx, |_, window, _| system::hide(window));
        cx.spawn(async move |cx| {
            #[cfg(target_os = "macos")]
            cx.background_executor().timer(RELEASE_DELAY).await;
            // The person may have closed it meanwhile.
            let _ = self
                .window
                .update(cx, |_, window, _| window.remove_window());
        })
        .detach();
    }
}

#[cfg(any(target_os = "macos", windows))]
fn window_handle(window: &Window) -> Option<raw_window_handle::RawWindowHandle> {
    let handle = raw_window_handle::HasWindowHandle::window_handle(window).ok()?;
    Some(handle.as_raw())
}

/// The place GPUI is given for a window to be where `window` is.
fn standing(window: &Window) -> Point<Pixels> {
    #[cfg(target_os = "linux")]
    if let Some(at) = system::standing(window) {
        return at;
    }
    window.bounds().origin - point(px(0.), px(UNDER))
}

/// Where a window opens for which the page asked for `asked`, a page's own
/// width and height.
fn place(asked: (Option<f32>, Option<f32>), window: &Window, cx: &mut App) -> Bounds<Pixels> {
    let display = window.display(cx);
    let id = display.as_ref().map(|display| display.id());
    let open = cx.default_global::<Open>().0.clone();
    let last = open.iter().rev().find_map(|open| {
        let found = |_, window: &mut Window, cx: &mut App| {
            // Another screen may count from a corner of its own.
            let same = window.display(cx).map(|display| display.id()) == id;
            same.then(|| standing(window))
        };
        open.update(cx, found).ok()?
    });
    let (over, screen) = (window.bounds(), display.map(|it| it.visible_bounds()));
    #[cfg(target_os = "linux")]
    let (over, screen) =
        system::around(window).map_or((over, screen), |(over, screen)| (over, Some(screen)));
    place_on(asked, over, screen, last)
}

/// Right and down of the `last` window that is open by as much as a title bar is
/// tall, so that its bar and close button show. In the middle of tern's when
/// there is none or no room for that. All of it is on the screen.
fn place_on(
    (width, height): (Option<f32>, Option<f32>),
    over: Bounds<Pixels>,
    screen: Option<Bounds<Pixels>>,
    last: Option<Point<Pixels>>,
) -> Bounds<Pixels> {
    let side = |asked: Option<f32>, usual: f32, least: f32| {
        // Some pages ask for no size by asking for one of nothing.
        px(asked.filter(|side| *side >= 1.).unwrap_or(usual).max(least))
    };
    let bar = px(look::PANEL_HEADER_HEIGHT);
    let wanted = size(
        side(width, SIZE.0, LEAST.0),
        side(height, SIZE.1, LEAST.1) + bar,
    );
    let Some(screen) = screen else {
        return Bounds::centered_at(over.center(), wanted);
    };
    let (above, below) = (px(ABOVE), px(BAR - ABOVE));
    let fits = wanted.min(&size(screen.size.width, screen.size.height - above - below));
    let first = screen.origin + point(px(0.), above);
    let end = screen.bottom_right() - point(fits.width, fits.height + below);
    let next = last.map(|at| at + point(px(BAR), px(BAR)));
    let next = next.filter(|at| *at == at.max(&first).min(&end));
    let next = next.unwrap_or_else(|| {
        let whole = size(fits.width, fits.height + above + below);
        let middle = Bounds::centered_at(over.center(), whole).origin;
        (middle + point(px(0.), above)).min(&end).max(&first)
    });
    Bounds::new(next, fits)
}

#[cfg(test)]
mod tests;
