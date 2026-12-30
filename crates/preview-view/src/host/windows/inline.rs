//! A page outside the tab strip. The HWND stays hidden, even while its
//! controller is drawing. Showing the HWND would put it over the conversation.
//! Hiding the controller as well would stall screenshots and input.
mod input;
mod pixels;

use std::borrow::Cow;
use std::cell::{Cell, OnceCell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::{Arc, Mutex};

use gpui_kit::{App, BackgroundExecutor};
use tern_preview::host::{Frame, HostEvent, HostEvents};
use tern_preview::navigation::PAGE_URL;
use tern_preview::wheel::SharedWheel;
use tokio::sync::mpsc;
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use windows::core::Interface as _;
use wry::{WebViewBuilderExtWindows as _, WebViewExtWindows as _};

use super::super::{Shows, Storage};
use super::scripts;
pub(crate) use pixels::{Page, PendingPage};

/// Keep the full-resolution image within the texture limit at 2x. Taller
/// documents scroll inside the frame, as on WebKitGTK.
pub(crate) const MAX_SIZE: i32 = 4096;

type Native = OnceCell<gpui_webview::WebView>;

#[derive(Clone, Default)]
struct Document(Arc<Mutex<Vec<u8>>>);

impl Document {
    fn response(
        &self,
        request: wry::http::Request<Vec<u8>>,
    ) -> wry::http::Response<Cow<'static, [u8]>> {
        // Wry converts http://tern-page.localhost/... back to the custom
        // scheme. Never serve the attachment to another host or path.
        let mut response = wry::http::Response::new(Cow::Owned(Vec::new()));
        *response.status_mut() = wry::http::StatusCode::NOT_FOUND;
        if request.method() == wry::http::Method::GET
            && request.uri() == "tern-page://localhost/page.html"
            && let Ok(body) = self.0.lock()
            && !body.is_empty()
        {
            *response.status_mut() = wry::http::StatusCode::OK;
            *response.body_mut() = Cow::Owned(body.clone());
            response.headers_mut().insert(
                "content-type",
                wry::http::HeaderValue::from_static("text/html; charset=utf-8"),
            );
            response.headers_mut().insert(
                "cache-control",
                wry::http::HeaderValue::from_static("no-store"),
            );
        }
        response
    }
}

pub(super) struct Surface {
    native: Weak<Native>,
    events: HostEvents,
    document: Document,
    profile: String,
    frame: Cell<Frame>,
    visible: Cell<bool>,
    window_visible: Cell<bool>,
    scale: Cell<f64>,
    pub(super) wheel: RefCell<Option<SharedWheel>>,
    executor: BackgroundExecutor,
    frames: Option<mpsc::Sender<pixels::Update>>,
    stream: Cell<bool>,
    pressed: Cell<bool>,
}

impl Surface {
    pub(super) fn new(
        shows: Shows,
        native: &Rc<Native>,
        events: HostEvents,
        cx: &App,
    ) -> (Option<Rc<Self>>, Option<PendingPage>) {
        if matches!(shows.storage(), Storage::Shared(_)) {
            return (None, None);
        }
        let (send, receive) = mpsc::channel(2);
        let live = shows != Shows::Unseen;
        let surface = Rc::new(Self {
            native: Rc::downgrade(native),
            events,
            document: Document::default(),
            profile: uuid::Uuid::new_v4().simple().to_string(),
            frame: Cell::default(),
            visible: Cell::default(),
            window_visible: Cell::new(true),
            scale: Cell::new(1.),
            wheel: RefCell::default(),
            executor: cx.background_executor().clone(),
            frames: live.then_some(send),
            stream: Cell::default(),
            pressed: Cell::default(),
        });
        let pending = live.then(|| PendingPage::new(Rc::downgrade(&surface), receive));
        (Some(surface), pending)
    }

    pub(super) fn register<'a>(&self, builder: wry::WebViewBuilder<'a>) -> wry::WebViewBuilder<'a> {
        let document = self.document.clone();
        builder
            .with_incognito(true)
            .with_profile_name(self.profile.clone())
            .with_custom_protocol("tern-page".into(), move |_, request| {
                document.response(request)
            })
    }

    pub(super) fn prepare(&self, page: &ICoreWebView2) -> windows::core::Result<()> {
        // Wry can fall back to a regular profile on old runtimes. Do not
        // navigate unless the controller really is private.
        // SAFETY: The page and its profile are live on this UI thread.
        unsafe {
            let mut private = Default::default();
            let profile = page.cast::<ICoreWebView2_13>()?.Profile()?;
            profile.IsInPrivateModeEnabled(&mut private)?;
            let mut name = Default::default();
            profile.ProfileName(&mut name)?;
            let name = webview2_com::CoTaskMemPWSTR::from(name).to_string();
            if !private.as_bool() || !name.eq_ignore_ascii_case(&self.profile) {
                return Err(windows::core::Error::from(
                    windows::Win32::Foundation::E_ACCESSDENIED,
                ));
            }
            page.Settings()?.SetAreDefaultContextMenusEnabled(false)?;
        }
        if let Some(sender) = self.frames.clone() {
            pixels::listen(page, sender)?;
        }
        Ok(())
    }

    pub(super) fn start(&self, page: &ICoreWebView2) {
        // Do not let an attachment load until file selection is disabled.
        let events = self.events.clone();
        scripts::call(
            page,
            "Page.setInterceptFileChooserDialog",
            serde_json::json!({ "enabled": true, "cancel": true }),
            move |result| {
                let _ = events.send(if result.is_ok() {
                    HostEvent::Ready
                } else {
                    HostEvent::Unavailable
                });
            },
        );
    }

    fn page(&self) -> Option<ICoreWebView2> {
        Some(self.native.upgrade()?.get()?.raw().webview())
    }

    fn fail(&self) {
        let _ = self.events.send(HostEvent::Unavailable);
    }

    pub(super) fn place(&self, frame: Frame, visible: bool) {
        let previous = self.frame.replace(frame);
        let Some(parent) = self.native.upgrade() else {
            return;
        };
        let Some(view) = parent.get() else { return };
        let shown = visible && self.window_visible.get() && !frame.is_empty();
        if !shown {
            self.cancel_press();
        }
        let changed = self.visible.replace(shown) != shown;
        if shown && (changed || previous.width != frame.width || previous.height != frame.height) {
            let bounds = wry::Rect {
                position: wry::dpi::LogicalPosition::new(0, 0).into(),
                size: wry::dpi::LogicalSize::new(frame.width, frame.height).into(),
            };
            if view.raw().set_bounds(bounds).is_err() {
                self.fail();
                return;
            }
        }
        // SAFETY: Only this view's UI thread controls its controller. Do
        // not call Wry set_visible(true), which shows the child as well.
        if changed && unsafe { view.raw().controller().SetIsVisible(shown) }.is_err() {
            self.fail();
        }
    }

    pub(super) fn zoom(&self, scale: f64) {
        if let Some(parent) = self.native.upgrade()
            && let Some(view) = parent.get()
            && self.scale.replace(scale) != scale
            && view.set_zoom(scale).is_err()
        {
            self.fail();
        }
    }

    pub(super) fn load(&self, html: &str) {
        let Some(parent) = self.native.upgrade() else {
            return;
        };
        let Some(view) = parent.get() else {
            self.fail();
            return;
        };
        let Ok(mut doc) = self.document.0.lock() else {
            self.fail();
            return;
        };
        *doc = html.as_bytes().to_vec();
        drop(doc);
        if view.raw().load_url(PAGE_URL).is_err() {
            self.fail();
        }
    }

    pub(super) fn set_dark(&self, dark: bool) {
        if let Some(page) = self.page() {
            let scheme = if dark {
                COREWEBVIEW2_PREFERRED_COLOR_SCHEME_DARK
            } else {
                COREWEBVIEW2_PREFERRED_COLOR_SCHEME_LIGHT
            };
            // SAFETY: Only this private controller uses the profile.
            let result = unsafe {
                page.cast::<ICoreWebView2_13>()
                    .and_then(|p| p.Profile())
                    .and_then(|p| p.SetPreferredColorScheme(scheme))
            };
            if result.is_err() {
                self.fail();
            }
        }
    }

    pub(super) fn close(&self) {
        // SAFETY: Only the unique profile made for this controller is
        // deleted. Older runtimes discard InPrivate state on close.
        unsafe {
            if let Some(page) = self.page()
                && let Ok(profile) = page.cast::<ICoreWebView2_13>().and_then(|p| p.Profile())
                && let Ok(disposable) = profile.cast::<ICoreWebView2Profile8>()
            {
                let _ = disposable.Delete();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wry::http::{Request, StatusCode};

    #[test]
    fn only_the_exact_page_gets_the_attachment() {
        let document = Document::default();
        let page = "tern-page://localhost/page.html";
        let read = |uri: &str| document.response(Request::get(uri).body(Vec::new()).unwrap());
        assert_eq!(read(page).status(), StatusCode::NOT_FOUND);
        *document.0.lock().unwrap() = b"attachment".to_vec();
        let loaded = read(page);
        assert_eq!(loaded.status(), StatusCode::OK);
        assert_eq!(loaded.headers()["cache-control"], "no-store");
        assert_eq!(loaded.body().as_ref(), b"attachment");
        for other in [
            "tern-page://localhost/page.html?x",
            "tern-page://localhost/index.html",
            "tern-page://localhost.example/page.html",
            "tern-page://other.localhost/page.html",
            "file://localhost/page.html",
        ] {
            assert_eq!(read(other).status(), StatusCode::NOT_FOUND);
        }
        let post = Request::post(page).body(Vec::new()).unwrap();
        assert_eq!(document.response(post).status(), StatusCode::NOT_FOUND);
    }
}
