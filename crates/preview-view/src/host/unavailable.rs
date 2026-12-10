//! The stand-in on a platform without a web view tern can show, or where
//! the window gave it none: it reports
//! [`HostEvent::Unavailable`] and takes no calls, so the tab says why
//! instead of showing a page.

use tern_preview::address::Target;
use tern_preview::find::{Find, Marks};
use tern_preview::host::{Edit, Frame, HostEvent, HostEvents, WebView};

pub struct Unavailable;

impl Unavailable {
    pub fn new(events: HostEvents) -> Self {
        let _ = events.send(HostEvent::Unavailable);
        Self
    }
}

impl WebView for Unavailable {
    fn set_frame(&mut self, _: Frame) {}
    fn set_visible(&mut self, _: bool) {}
    fn set_dark(&mut self, _: bool) {}
    fn load(&mut self, _: &Target) {}
    fn go_back(&mut self) {}
    fn go_forward(&mut self) {}
    fn reload(&mut self) {}
    fn stop(&mut self) {}
    fn find(&mut self, _: &Find, _: &Marks) {}
    fn focus(&mut self) {}
    fn blur(&mut self) {}
    fn edit(&mut self, _: Edit) {}
}
