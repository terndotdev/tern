//! Changing a hidden WebView2 child's bounds can expose a never-shown
//! document or leave a previously shown one at the first of several
//! sizes. Use page metrics while hidden. Only place the native child
//! once the page is back at its own size.

use std::cell::{Cell, OnceCell};
use std::rc::Rc;

use serde_json::json;
use tern_preview::host::Frame;
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;
use wry::WebViewExtWindows as _;

use super::scripts;

type Size = Option<(u32, u32)>;
type View = Rc<OnceCell<gpui_webview::WebView>>;

#[derive(Clone, Copy, Default, PartialEq)]
enum Status {
    #[default]
    Ready,
    Pending,
    Retrying,
    Failed,
}

#[derive(Default)]
pub(super) struct Viewport {
    visible: Cell<bool>,
    waiting: Cell<Option<Frame>>,
    focus: Cell<bool>,
    size: Cell<Size>,
    original: Cell<Size>,
    status: Cell<Status>,
}

impl Viewport {
    pub(super) fn ready(&self) -> Result<bool, &'static str> {
        match self.status.get() {
            Status::Ready => Ok(true),
            Status::Pending | Status::Retrying => Ok(false),
            Status::Failed if self.size.get().is_some() => Err(
                "WebView2 could not resize this hidden tab. Show the tab with preview_open or try again.",
            ),
            Status::Failed => Err("WebView2 could not restore the tab's own size. Try again."),
        }
    }

    pub(super) fn resize(self: &Rc<Self>, view: &View, size: Size) {
        let native = self.visible.get() || self.waiting.get().is_some();
        if self.request(if native { None } else { size }) {
            self.send(view);
        }
    }

    pub(super) fn place(self: &Rc<Self>, view: &View, frame: Frame, visible: bool) {
        if !visible {
            self.waiting.set(None);
            self.focus.set(false);
            if self.visible.replace(false)
                && let Some(native) = view.get()
            {
                let _ = native.set_visible(false);
            }
            return;
        }
        // Clear restores the bounds WebView2 had when emulation began.
        // Applying native bounds before its reply can lose the first
        // frame, especially if a resize is still in flight.
        self.waiting.set(Some(frame));
        if self.request(None) {
            self.send(view);
        } else if self.ready() == Ok(true) {
            self.apply(view, frame);
        }
    }

    pub(super) fn defer_focus(&self, focus: bool) -> bool {
        let waiting = self.waiting.get().is_some();
        self.focus.set(waiting && focus);
        waiting
    }

    fn apply(&self, view: &View, frame: Frame) {
        let Some(native) = view.get() else { return };
        self.waiting.set(None);
        self.visible.set(true);
        let _ = native.set_bounds(wry::Rect {
            position: wry::dpi::LogicalPosition::new(f64::from(frame.x), f64::from(frame.y)).into(),
            size: wry::dpi::LogicalSize::new(
                f64::from(frame.width.max(0.)),
                f64::from(frame.height.max(0.)),
            )
            .into(),
        });
        let _ = native.set_visible(true);
        if self.focus.replace(false) {
            let _ = native.raw().focus();
        }
    }

    // Keep only the latest size while WebView2 handles a request. A failed
    // request must be sent again even when its dimensions did not change.
    fn request(&self, size: Size) -> bool {
        let changed = self.size.replace(size) != size;
        match self.status.get() {
            Status::Pending | Status::Retrying => return false,
            Status::Ready if !changed => return false,
            Status::Ready | Status::Failed => {}
        }
        self.status.set(Status::Pending);
        true
    }

    fn finished(&self, sent: Size, success: bool) -> bool {
        let next = if self.size.get() != sent {
            Status::Pending
        } else if success {
            Status::Ready
        } else if sent.is_none()
            && self.waiting.get().is_some()
            && self.status.get() == Status::Pending
        {
            // Showing the tab has no agent waiting to retry a transient failure.
            Status::Retrying
        } else {
            Status::Failed
        };
        self.status.set(next);
        matches!(next, Status::Pending | Status::Retrying)
    }

    fn send(self: &Rc<Self>, view: &View) {
        let Some(native) = view.get() else { return };
        let sent = self.size.get();
        let page = native.raw().webview();
        let pending = self.clone();
        let weak = Rc::downgrade(view);
        if sent.is_some() && self.original.get().is_none() {
            // Remember this controller's own layout. It may be the last
            // frame it showed, or its initial size before the first frame.
            measure(&page, move |original| {
                let Some(view) = weak.upgrade() else { return };
                pending.original.set(original);
                if original.is_some() {
                    pending.send(&view);
                } else {
                    pending.complete(&view, sent, false);
                }
            });
            return;
        }
        let (method, params) = match sent {
            Some((width, height)) => (
                "Emulation.setDeviceMetricsOverride",
                // Changing the surface as well leaves WebView2 at the
                // emulated size even after a successful clear while hidden.
                json!({"width": width, "height": height, "deviceScaleFactor": 0,
                       "mobile": false, "dontSetVisibleSize": true}),
            ),
            None => ("Emulation.clearDeviceMetricsOverride", json!({})),
        };
        scripts::call(&page, method, params, move |result| {
            let Some(view) = weak.upgrade() else { return };
            if result.is_ok()
                && sent.is_none()
                && pending.waiting.get().is_none()
                && pending.original.get().is_some()
                && let Some(native) = view.get()
            {
                measure(&native.raw().webview(), move |actual| {
                    if let Some(view) = weak.upgrade() {
                        pending.cleared(&view, actual);
                    }
                });
            } else {
                pending.complete(&view, sent, result.is_ok());
            }
        });
    }

    fn cleared(self: &Rc<Self>, view: &View, actual: Size) {
        self.complete(
            view,
            None,
            actual.is_some() && actual == self.original.get(),
        );
    }

    fn complete(self: &Rc<Self>, view: &View, sent: Size, success: bool) {
        if sent.is_none() && success {
            self.original.set(None);
        }
        if self.finished(sent, success) {
            self.send(view);
        } else if let Some(frame) = self.waiting.take() {
            self.apply(view, frame);
        }
    }
}

fn measure(page: &ICoreWebView2, done: impl FnOnce(Size) + 'static) {
    scripts::call(page, "Page.getLayoutMetrics", json!({}), move |result| {
        done(result.ok().and_then(|value| {
            let layout = &value["cssLayoutViewport"];
            let width = u32::try_from(layout["clientWidth"].as_u64()?).ok()?;
            let height = u32::try_from(layout["clientHeight"].as_u64()?).ok()?;
            Some((width, height))
        }));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_show_waits_for_clear_and_switching_away_cancels_the_frame_and_focus() {
        let tab = Rc::new(Viewport::default());
        let view = View::default();
        let frame = Frame {
            width: 390.,
            height: 844.,
            ..Frame::default()
        };
        let phone = Some((390, 844));
        assert!(tab.request(phone));
        tab.resize(&view, Some((410, 800)));
        tab.place(&view, frame, true);
        assert!(tab.defer_focus(true));
        assert!(tab.finished(phone, true));
        assert_eq!(tab.size.get(), None);
        assert_eq!(tab.ready(), Ok(false));
        tab.place(&view, frame, false);
        assert!(tab.waiting.get().is_none());
        assert!(!tab.focus.get());
        tab.resize(&view, phone);
        assert!(tab.finished(None, false));
        assert!(!tab.finished(phone, true));
        assert_eq!(tab.ready(), Ok(true));
    }

    #[test]
    fn failures_allow_identical_retries_and_only_the_latest_size_is_applied() {
        let tab = Viewport::default();
        let first = Some((390, 844));
        let last = Some((430, 900));
        assert!(tab.request(first));
        assert!(!tab.finished(first, false));
        assert!(tab.ready().is_err());
        assert!(tab.request(first));
        assert!(!tab.request(Some((410, 800))));
        assert!(!tab.request(last));
        assert!(tab.finished(first, false));
        assert_eq!(tab.size.get(), last);
        assert!(!tab.finished(last, true));
        assert!(tab.request(None));
        assert!(!tab.finished(None, false));
        assert!(tab.ready().is_err());
        assert!(tab.request(None));
        assert!(!tab.finished(None, true));
        assert_eq!(tab.ready(), Ok(true));
    }

    #[test]
    fn hiding_again_returns_to_page_metrics_and_fill_checks_the_last_layout() {
        let tab = Rc::new(Viewport::default());
        let view = View::default();
        let frame = Frame {
            width: 760.,
            height: 918.,
            ..Frame::default()
        };
        tab.visible.set(true);
        tab.resize(&view, Some((390, 844)));
        assert_eq!(tab.size.get(), None);
        tab.place(&view, frame, false);
        let original = Some((760, 918));
        tab.original.set(original);
        let first = Some((560, 700));
        let last = Some((400, 850));
        tab.resize(&view, first);
        tab.resize(&view, last);
        assert!(tab.finished(first, true));
        assert_eq!(tab.size.get(), last);
        assert!(!tab.finished(last, true));
        tab.resize(&view, None);
        assert_eq!(tab.ready(), Ok(false));
        tab.cleared(&view, original);
        assert_eq!(tab.ready(), Ok(true));
    }

    #[test]
    fn a_successful_clear_must_restore_the_measured_layout_before_fill_succeeds() {
        let tab = Rc::new(Viewport::default());
        let view = View::default();
        let original = Some((775, 612));
        let phone = Some((390, 844));
        tab.original.set(original);
        assert!(tab.request(phone));
        assert!(!tab.finished(phone, true));
        assert!(tab.request(None));
        tab.cleared(&view, phone);
        assert!(tab.ready().is_err());
        assert_eq!(tab.original.get(), original);
        assert!(tab.request(None));
        tab.cleared(&view, original);
        assert_eq!(tab.ready(), Ok(true));
        assert_eq!(tab.original.get(), None);
    }

    #[test]
    fn first_show_retries_clear_once_and_a_later_request_can_recover() {
        let tab = Viewport::default();
        assert!(tab.request(Some((390, 844))));
        tab.waiting.set(Some(Frame::default()));
        assert!(!tab.request(None));
        assert!(tab.finished(Some((390, 844)), true));
        assert!(tab.finished(None, false));
        assert!(!tab.finished(None, false));
        assert!(tab.ready().is_err());
        assert!(tab.request(None));
        assert!(!tab.finished(None, true));
        assert_eq!(tab.ready(), Ok(true));
    }
}
