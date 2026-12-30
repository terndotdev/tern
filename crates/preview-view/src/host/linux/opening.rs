//! The windows and tabs a page asks for. WebKit takes a web view that is related
//! to the page's own, which ties the two together: they hear each other and
//! share cookies.
// Taking back a reference WebKit leaves behind needs its raw pointer.
#![allow(unsafe_code)]

use std::rc::Rc;
use std::time::Instant;

use gpui_kit::{App, Window};
use gtk::glib::translate::from_glib_full;
use gtk::prelude::*;
use tern_preview::host::HostEvent;
use tern_preview::opening::{Asked, By, From, NewWindow, Opens};
use webkit6::{NavigationAction, NavigationType, WebView, prelude::*};

use super::super::{Host, Opened};
use super::LinuxWebView;
use super::display::Display;
use super::signals::State;

/// A window whose web view WebKit has, before it said how it should look.
pub(super) type Opening = (WebView, Opened);

/// GTK's number for the middle button.
const MIDDLE: u32 = 2;

pub(super) fn connect(view: &WebView, state: &Rc<State>) {
    let asked = state.clone();
    // The binding's own `connect_create` has no way to give none, which is how
    // WebKit is told that nothing opens.
    view.connect_local("create", false, move |values| {
        Some(create(&asked, values).to_value())
    });
    let closed = state.events.clone();
    view.connect_close(move |_| {
        let _ = closed.send(HostEvent::Closed);
    });
}

/// Opens what the page asked for, and gives WebKit the web view of a window.
fn create(state: &Rc<State>, values: &[gtk::glib::Value]) -> Option<gtk::Widget> {
    let [view, action] = values else { return None };
    let view = view.get::<WebView>().ok()?;
    let mut action = action.get::<NavigationAction>().ok()?;
    let uri = action.request().and_then(|request| request.uri());
    let uri = uri.unwrap_or_default();
    let event = match state.opens(&uri, &mut action) {
        Opens::Window => {
            let made = window(state, &view);
            let_go_once(&made);
            return Some(made.upcast());
        }
        Opens::Here => {
            view.load_uri(&uri);
            return None;
        }
        Opens::Nothing => return None,
        Opens::Tab { background } => HostEvent::NewTab {
            url: state.address(&uri),
            background,
        },
        Opens::Elsewhere => HostEvent::OpenElsewhere(uri.into()),
    };
    let _ = state.events.send(event);
    None
}

/// WebKit never lets go of the reference it gets for its answer: in C that is the
/// one a new widget starts with, which whoever shows it takes, but the binding has
/// taken that already. This drops it once WebKit has the answer. Without it a page
/// would live on after its window closed, unseen, and its opener would wait.
fn let_go_once(made: &WebView) {
    let left = made.as_ptr();
    gtk::glib::idle_add_local_once(move || {
        // SAFETY: `made` lives until now by the reference that is left, which
        // nothing else drops, and this runs on GTK's thread as its web views do.
        drop::<WebView>(unsafe { from_glib_full(left) });
    });
}

/// A web view for a window of `opener`, which the tab hears of once WebKit says
/// how large it should be.
fn window(opener: &Rc<State>, page: &WebView) -> WebView {
    let mut related = WebView::builder().related_view(page);
    // WebKitGTK leaves these to who makes the view. The scripts keep tern's
    // worlds there.
    if let Some(settings) = WebViewExt::settings(page) {
        related = related.settings(&settings);
    }
    if let Some(scripts) = page.user_content_manager() {
        related = related.user_content_manager(&scripts);
    }
    let view = related.build();
    let (events, received) = tokio::sync::mpsc::unbounded_channel();
    // It loads no file, and its page is told the addresses of those as a tab's.
    let state = State::connect(
        &view,
        opener.files.clone(),
        events,
        From::Window,
        opener.shows,
    );
    let shows = opener.shows;
    let made = view.clone();
    let attach = move |_: &mut Window, cx: &mut App| {
        let (web_view, raster) = LinuxWebView::draw(made, state, shows, Display::open()?, cx)?;
        Some(Host {
            raster: Some(raster),
            ..Host::over(Box::new(web_view))
        })
    };
    let opened = Opened::new(received, true, attach);
    opener.opening.replace(Some((view.clone(), opened)));
    let opener = Rc::downgrade(opener);
    view.connect_ready_to_show(move |view| {
        let Some(opener) = opener.upgrade() else {
            return;
        };
        let ready = opener
            .opening
            .borrow_mut()
            .take_if(|(opening, _)| opening == view);
        if let Some((_, opened)) = ready {
            let asked = view
                .window_properties()
                .map(|properties| properties.geometry());
            // WebKitGTK says 0 for a side the page did not ask for.
            let side = |side: i32| (side > 0).then_some(side as f32);
            let size = asked.map_or((None, None), |asked| {
                (side(asked.width()), side(asked.height()))
            });
            let window = NewWindow::new(size, opened);
            let _ = opener.events.send(HostEvent::Opened(Rc::new(window)));
        }
    });
    view
}

impl State {
    /// What becomes of `action`, by which the page asks for a window or a tab.
    fn opens(&self, uri: &str, action: &mut NavigationAction) -> Opens {
        let address = self.address(uri);
        Asked {
            url: &address,
            from: if self.stays.get() {
                From::AgentsPage
            } else {
                self.from
            },
            by: asked_by(action),
            // WebKit asks for none by itself, since the settings say that
            // scripts may not open windows.
            pressed: self.presses.pressed(Instant::now()),
            decision: self.decision(uri, true),
        }
        .opens()
    }

    /// Whether a click on a plain link asks for a tab of its own, with Ctrl or
    /// the middle button, and it opened. WebKit follows such a link in place
    /// unless it is told not to.
    pub(super) fn opens_a_tab(&self, uri: &str, action: &mut NavigationAction) -> bool {
        if !matches!(asked_by(action), By::Link { apart: true, .. }) {
            return false;
        }
        let Opens::Tab { background } = self.opens(uri, action) else {
            return false;
        };
        let url = self.address(uri);
        let _ = self.events.send(HostEvent::NewTab { url, background });
        true
    }
}

/// What on the page asks for `action`.
fn asked_by(action: &mut NavigationAction) -> By {
    match action.navigation_type() {
        NavigationType::FormSubmitted | NavigationType::FormResubmitted => By::Form,
        NavigationType::LinkClicked => {
            let keys = gtk::gdk::ModifierType::from_bits_truncate(action.modifiers());
            By::link(
                keys.contains(gtk::gdk::ModifierType::CONTROL_MASK),
                action.mouse_button() == MIDDLE,
                keys.contains(gtk::gdk::ModifierType::SHIFT_MASK),
            )
        }
        _ => By::Script,
    }
}
