//! GPUI paints a GTK4 snapshot in each tab and forwards its input to a private
//! Wayland seat. The GTK surface stays off the desktop on both GPUI backends.

mod access;
mod clipboard;
mod display;
mod files;
mod input;
mod isolation;
mod menu;
mod opening;
mod options;
mod page;
pub(crate) use page::PendingPage;
pub(crate) mod reset;
mod signals;
pub(super) mod storage;
mod zoom;

use super::Shows;

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use gpui_kit::{App, AppContext as _};
use gtk::glib;
use tern_preview::address::Target;
use tern_preview::automation::World;
use tern_preview::failure::Failure;
use tern_preview::find::{self, Find, Marks};
use tern_preview::host::{
    Answer, Detail, Edit, Frame, HostEvent, HostEvents, Pointer, Still, WebView,
};
use tern_preview::navigation::PAGE_URL;
use tern_preview::opening::From;
use tern_preview::wheel::SharedWheel;
use tern_protocol::preview_automation::Screenshot;
use webkit6::prelude::WebViewExt;

pub(crate) use page::{MAX_SIZE, Page};

/// The script worlds tern runs in, which a page's own scripts cannot see.
const TERN_WORLD: &str = "tern";
const FIND_WORLD: &str = "tern-preview-find";

thread_local! {
    static PUMP: RefCell<Weak<()>> = const { RefCell::new(Weak::new()) };
}

/// GTK and GPUI have separate event loops. Dispatch a bounded batch on the
/// UI thread, once for all tabs. After the last view drops WebKit still
/// needs GTK turns to release the page and shut down its web process.
/// A new tab during that grace period reuses the same pump.
fn gtk_pump(cx: &mut App) -> Option<Rc<()>> {
    PUMP.with(|pump| {
        if let Some(running) = pump.borrow().upgrade() {
            return Some(running);
        }
        gtk::init().ok()?;
        clipboard::init();
        let context = glib::MainContext::default();
        let running = Rc::new(());
        let users = running.clone();
        cx.spawn(async move |cx| {
            let mut idle = None;
            loop {
                for _ in 0..32 {
                    if !context.iteration(false) {
                        break;
                    }
                }
                if Rc::strong_count(&users) > 1 {
                    idle = None;
                } else if idle.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(1)
                {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
            }
        })
        .detach();
        *pump.borrow_mut() = Rc::downgrade(&running);
        Some(running)
    })
}

pub(super) fn clear(
    id: super::Profile,
    data: super::BrowserData,
    cx: &mut App,
) -> Option<gpui_kit::Task<bool>> {
    if data == super::BrowserData::Remove {
        storage::release(id);
        return Some(cx.background_spawn(async move { storage::remove(id) }));
    }
    let pump = gtk_pump(cx)?;
    let session = storage::session(super::Storage::Shared(id))?;
    let manager = session.website_data_manager()?;
    let (done, result) = tokio::sync::oneshot::channel();
    manager.clear(
        storage::types(data),
        glib::TimeSpan::from_seconds(0),
        None::<&gtk::gio::Cancellable>,
        move |outcome| {
            let _ = done.send(outcome.is_ok());
        },
    );
    Some(cx.spawn(async move |_| {
        let _pump = pump;
        result.await.unwrap_or(false)
    }))
}

pub(super) struct LinuxWebView {
    surface: Rc<page::Surface>,
    state: Rc<signals::State>,
    shows: Shows,
    _pump: Rc<()>,
}

impl LinuxWebView {
    pub(super) fn open(
        cx: &mut App,
        events: HostEvents,
        shows: Shows,
    ) -> Option<(Self, PendingPage)> {
        // GTK starts with it. A web view made with no display crashes.
        let _pump = gtk_pump(cx)?;
        let display = display::Display::open()?;
        let context = webkit6::WebContext::new();
        reset::reap_private();
        let network = storage::session(shows.storage())?;
        let files = files::Files::register(&context)?;
        let view = webkit6::WebView::builder()
            .web_context(&context)
            .network_session(&network)
            .build();
        isolation::attach(&view)?;
        let settings = WebViewExt::settings(&view)?;
        settings.set_hardware_acceleration_policy(webkit6::HardwareAccelerationPolicy::Never);
        settings.set_allow_file_access_from_file_urls(false);
        settings.set_allow_universal_access_from_file_urls(false);
        // WebKitGTK starts with it off, and then a page opens windows and tabs
        // only after a press.
        settings.set_javascript_can_open_windows_automatically(false);
        // WebKit drops a world nothing holds, with all that its scripts left in
        // the page. A script registered for it holds it as long as the view.
        let scripts = view.user_content_manager()?;
        for world in [TERN_WORLD, FIND_WORLD] {
            scripts.add_script(&webkit6::UserScript::for_world(
                "0",
                webkit6::UserContentInjectedFrames::TopFrame,
                webkit6::UserScriptInjectionTime::Start,
                world,
                &[],
                &[],
            ));
        }
        let state = signals::State::connect(&view, files, events, From::Tab, shows);
        Self::draw(view, state, shows, display, cx)
    }

    /// Draws `view` for the window, and says that it can take calls.
    fn draw(
        view: webkit6::WebView,
        state: Rc<signals::State>,
        shows: Shows,
        display: display::Display,
        cx: &mut App,
    ) -> Option<(Self, PendingPage)> {
        let pump = gtk_pump(cx)?;
        let (damage, invalidated) = tokio::sync::mpsc::channel(1);
        let presses = state.presses.clone();
        let surface = Rc::new(page::Surface::new(view, display, damage, shows, presses));
        if matches!(shows, Shows::Tab(_)) {
            menu::Menu::connect(&surface, state.clone());
        } else {
            surface.view.connect_context_menu(|_, _, _| true);
        }
        let page = PendingPage::new(Rc::downgrade(&surface), invalidated);
        let _ = state.events.send(HostEvent::Ready);
        Some((
            Self {
                surface,
                state,
                shows,
                _pump: pump,
            },
            page,
        ))
    }
}

impl WebView for LinuxWebView {
    fn set_frame(&mut self, frame: Frame) {
        self.surface.resize(frame);
    }

    fn set_visible(&mut self, visible: bool) {
        self.surface.show(visible);
    }

    fn set_dark(&mut self, dark: bool) {
        self.surface.set_dark(dark);
    }

    fn load(&mut self, target: &Target) {
        self.state.stays.set(false);
        let uri = match target {
            Target::Web(url)
                if url::Url::parse(url)
                    .is_ok_and(|url| matches!(url.scheme(), "http" | "https")) =>
            {
                Some(url.clone())
            }
            Target::File { path, root } => self.state.files.grant(path, root),
            _ => None,
        };
        if let Some(uri) = uri {
            self.surface.view.load_uri(&uri);
        } else {
            let _ = self.state.events.send(HostEvent::Failed {
                url: target.address(),
                failure: match target {
                    Target::File { .. } => Failure::FileMissing,
                    Target::Web(_) => Failure::Other("Invalid browser address.".into()),
                },
            });
        }
    }

    fn load_page(&mut self, html: &str) {
        self.state.stays.set(true);
        self.surface.view.load_html(html, Some(PAGE_URL));
    }

    fn go_back(&mut self) {
        self.surface.view.go_back();
    }

    fn go_forward(&mut self) {
        self.surface.view.go_forward();
    }

    fn reload(&mut self) {
        self.surface.view.reload();
    }

    fn stop(&mut self) {
        self.surface.view.stop_loading();
    }

    fn find(&mut self, find: &Find, marks: &Marks) {
        let ticket = self.state.next_find();
        let state = Rc::downgrade(&self.state);
        self.surface.view.evaluate_javascript(
            &find::script(find, marks),
            Some(FIND_WORLD),
            None,
            gtk::gio::Cancellable::NONE,
            move |value| {
                if let Some(state) = state.upgrade()
                    && state.find_ticket.get() == ticket
                {
                    let found = value.ok().and_then(|value| find::parse(&value.to_string()));
                    let _ = state.events.send(HostEvent::Found(found));
                }
            },
        );
    }

    fn set_viewport(&mut self, size: Option<(u32, u32)>, scale: f64) {
        // WebKitGTK applies the desktop text DPI as an additional zoom.
        // Only an explicit CSS viewport needs to cancel it. Leave pages
        // that fill their tab at the user's preferred scale.
        let scale = if size.is_some() && matches!(self.shows, Shows::Tab(_)) {
            let dpi = gtk::Settings::default().map_or(-1, |settings| settings.gtk_xft_dpi());
            css_scale(scale, dpi)
        } else {
            scale
        };
        self.surface.set_viewport_scale(scale);
    }

    fn share_wheel(&mut self, wheel: Option<SharedWheel>) {
        let events = self.state.events.clone();
        *self.surface.wheel.borrow_mut() = wheel.map(|wheel| (wheel, events));
    }

    fn point(&mut self, pointer: Pointer) {
        input::point(&self.surface, pointer);
    }

    fn evaluate(&mut self, script: &str, world: World, answer: Answer<String>) {
        let frame_world = match world {
            World::Tern | World::Touch | World::Press => Some(TERN_WORLD),
            World::Page => None,
        };
        let presses = self.state.presses.clone();
        let counts = presses.starts(world, Instant::now());
        self.surface.view.call_async_javascript_function(
            script,
            None,
            frame_world,
            None,
            gtk::gio::Cancellable::NONE,
            move |value| {
                if counts {
                    presses.ended(Instant::now());
                }
                let _ = answer.send(match value {
                    Ok(value) if value.is_string() => Ok(value.to_string()),
                    Ok(_) => Err("The page answered nothing.".to_owned()),
                    Err(error) => Err(error.message().to_owned()),
                });
            },
        );
    }

    fn picture(&mut self, detail: Detail, answer: Answer<Screenshot>) {
        self.surface.view.snapshot(
            webkit6::SnapshotRegion::Visible,
            webkit6::SnapshotOptions::NONE,
            gtk::gio::Cancellable::NONE,
            move |taken| {
                let _ = answer.send(match taken {
                    Ok(texture) => page::png(&texture, detail)
                        .ok_or_else(|| "The picture could not be read.".to_owned()),
                    Err(error) => Err(error.message().to_owned()),
                });
            },
        );
    }

    fn still(&mut self, part: Frame, answer: Answer<Still>) {
        let _ = answer.send(
            self.surface
                .still(part)
                .ok_or_else(|| "The page gave no picture.".to_owned()),
        );
    }

    fn answer_dialog(&mut self, accept: bool, text: Option<&str>) {
        self.state.answer_dialog(accept, text);
    }

    fn focus(&mut self) {
        self.surface.focus(true);
    }

    fn blur(&mut self) {
        self.surface.focus(false);
    }

    fn edit(&mut self, edit: Edit) {
        self.surface.view.execute_editing_command(match edit {
            Edit::Undo => "Undo",
            Edit::Redo => "Redo",
            // The private GTK seat can delete text before GPUI receives it.
            // A lost offer on Wayland would leave the user with no copy.
            Edit::Cut if self.surface.clipboard.is_some() => return,
            Edit::Cut => "Cut",
            Edit::Copy => "Copy",
            Edit::Paste => "Paste",
            Edit::SelectAll => "SelectAll",
        });
    }
}

/// GTK reports DPI in units of 1/1024, or -1 if unset.
fn css_scale(scale: f64, dpi: i32) -> f64 {
    if dpi > 0 {
        scale * (96. * 1024.) / f64::from(dpi)
    } else {
        scale
    }
}

#[cfg(test)]
mod viewport_tests {
    use super::css_scale;
    #[test]
    fn an_explicit_viewport_compensates_for_gtk_text_dpi() {
        assert_eq!(css_scale(1., -1), 1.);
        assert_eq!(css_scale(1., 96 * 1024), 1.);
        assert_eq!(css_scale(1., 120 * 1024), 0.8);
        assert_eq!(css_scale(0.5, 192 * 1024), 0.25);
    }
}
