//! Giving a never-shown WebView2 child bounds can make its document
//! visible even while the controller and HWND stay hidden. Size only the
//! page until the first presentation. From then on native bounds work
//! even when the tab is hidden again.

use std::cell::{Cell, OnceCell};
use std::rc::Rc;

use serde_json::json;
use tern_preview::host::Frame;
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
    presented: Cell<bool>,
    waiting: Cell<Option<Frame>>,
    focus: Cell<bool>,
    size: Cell<Size>,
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
        let native = self.presented.get() || self.waiting.get().is_some();
        if self.request(if native { None } else { size }) {
            self.send(view);
        }
    }

    pub(super) fn place(self: &Rc<Self>, view: &View, frame: Frame, visible: bool) {
        if !visible {
            self.waiting.set(None);
            self.focus.set(false);
            if !self.presented.get() {
                return;
            }
        } else {
            // Clear restores the bounds WebView2 had when emulation began.
            // Applying native bounds before its reply can lose the first
            // frame, especially if a resize is still in flight.
            self.waiting.set(Some(frame));
            if self.request(None) {
                self.send(view);
                return;
            }
            if self.ready() == Ok(false) {
                return;
            }
        }
        self.apply(view, frame, visible);
    }

    pub(super) fn defer_focus(&self, focus: bool) -> bool {
        let waiting = self.waiting.get().is_some();
        self.focus.set(waiting && focus);
        waiting
    }

    fn apply(&self, view: &View, frame: Frame, visible: bool) {
        let Some(native) = view.get() else { return };
        self.waiting.set(None);
        self.presented.set(true);
        let _ = native.set_bounds(wry::Rect {
            position: wry::dpi::LogicalPosition::new(f64::from(frame.x), f64::from(frame.y)).into(),
            size: wry::dpi::LogicalSize::new(
                f64::from(frame.width.max(0.)),
                f64::from(frame.height.max(0.)),
            )
            .into(),
        });
        let _ = native.set_visible(visible);
        if self.focus.replace(false) && visible {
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
            // First show has no agent waiting to retry a transient failure.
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
        let (method, params) = match sent {
            Some((width, height)) => (
                "Emulation.setDeviceMetricsOverride",
                json!({"width": width, "height": height, "deviceScaleFactor": 0, "mobile": false}),
            ),
            None => ("Emulation.clearDeviceMetricsOverride", json!({})),
        };
        let pending = self.clone();
        let view = Rc::downgrade(view);
        scripts::call(&native.raw().webview(), method, params, move |result| {
            let Some(view) = view.upgrade() else { return };
            if pending.finished(sent, result.is_ok()) {
                pending.send(&view);
            } else if let Some(frame) = pending.waiting.take() {
                pending.apply(&view, frame, true);
            }
        });
    }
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
