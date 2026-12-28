//! Giving a never-shown WebView2 child bounds can make its document
//! visible even while the controller and HWND stay hidden. Size only the
//! page until the first presentation. From then on native bounds work
//! even when the tab is hidden again.

use std::cell::{Cell, OnceCell};
use std::rc::Rc;

use serde_json::json;
use wry::WebViewExtWindows as _;

use super::scripts;

type Size = Option<(u32, u32)>;

#[derive(Default)]
pub(super) struct Viewport {
    presented: Cell<bool>,
    size: Cell<Size>,
    busy: Cell<bool>,
}

impl Viewport {
    pub(super) fn resize(self: &Rc<Self>, view: &Rc<OnceCell<gpui_webview::WebView>>, size: Size) {
        if !self.presented.get() && self.request(size) {
            self.send(view);
        }
    }

    pub(super) fn place(
        self: &Rc<Self>,
        view: &Rc<OnceCell<gpui_webview::WebView>>,
        visible: bool,
    ) -> bool {
        if visible && !self.presented.replace(true) && self.request(None) {
            self.send(view);
        }
        self.presented.get()
    }

    // Keep only the latest size while WebView2 handles a request. In
    // particular, a late resize must never win over Fill or first show.
    fn request(&self, size: Size) -> bool {
        self.size.replace(size) != size && !self.busy.replace(true)
    }

    fn finished(&self, sent: Size) -> bool {
        let again = self.size.get() != sent;
        self.busy.set(again);
        again
    }

    fn send(self: &Rc<Self>, view: &Rc<OnceCell<gpui_webview::WebView>>) {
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
        scripts::call(&native.raw().webview(), method, params, move |_| {
            if pending.finished(sent)
                && let Some(view) = view.upgrade()
            {
                pending.send(&view);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_show_clears_even_an_in_flight_resize_and_keeps_native_bounds_afterwards() {
        let tab = Rc::new(Viewport::default());
        let view = Rc::new(OnceCell::new());
        assert!(!tab.place(&view, false));
        let phone = Some((390, 844));
        assert!(tab.request(phone));
        tab.resize(&view, Some((410, 800)));
        assert!(tab.place(&view, true));
        assert!(tab.finished(phone));
        assert_eq!(tab.size.get(), None);
        assert!(tab.place(&view, false));
        tab.resize(&view, phone);
        assert!(!tab.finished(None));
        assert_eq!(tab.size.get(), None);
    }

    #[test]
    fn hidden_resizes_coalesce_and_fill_restores_the_original_size() {
        let tab = Viewport::default();
        let first = Some((390, 844));
        let last = Some((430, 900));
        assert!(tab.request(first));
        assert!(!tab.request(Some((410, 800))));
        assert!(!tab.request(last));
        assert!(tab.finished(first));
        assert_eq!(tab.size.get(), last);
        assert!(!tab.finished(last));
        assert!(tab.request(None));
        assert!(!tab.finished(None));
        assert!(!tab.request(None));
        assert!(tab.request(first));
    }
}
