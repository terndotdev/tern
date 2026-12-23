//! The stand-in on a platform without a web view tern can show, or where
//! the window gave it none: it reports
//! [`HostEvent::Unavailable`] and takes no calls, so the tab says why
//! instead of showing a page.

use tern_preview::address::Target;
use tern_preview::automation::World;
use tern_preview::find::{Find, Marks};
use tern_preview::host::{
    Answer, Detail, Edit, Frame, HostEvent, HostEvents, Pointer, Still, WebView,
};
use tern_preview::wheel::SharedWheel;
use tern_protocol::preview_automation::Screenshot;

pub struct Unavailable;

impl Unavailable {
    pub fn new(events: HostEvents) -> Self {
        Self::with_event(events, HostEvent::Unavailable)
    }

    pub(super) fn with_event(events: HostEvents, event: HostEvent) -> Self {
        let _ = events.send(event);
        Self
    }
}

impl WebView for Unavailable {
    fn set_frame(&mut self, _: Frame) {}
    fn set_visible(&mut self, _: bool) {}
    fn set_dark(&mut self, _: bool) {}
    fn load(&mut self, _: &Target) {}
    fn load_page(&mut self, _: &str) {}
    fn go_back(&mut self) {}
    fn go_forward(&mut self) {}
    fn reload(&mut self) {}
    fn stop(&mut self) {}
    fn find(&mut self, _: &Find, _: &Marks) {}
    fn set_viewport(&mut self, _: Option<(u32, u32)>, _: f64) {}
    // Dropping the answer ends what waits for it.
    fn evaluate(&mut self, _: &str, _: World, _: Answer<String>) {}
    fn picture(&mut self, _: Detail, _: Answer<Screenshot>) {}
    fn still(&mut self, _: Frame, _: Answer<Still>) {}
    fn answer_dialog(&mut self, _: bool, _: Option<&str>) {}
    fn share_wheel(&mut self, _: Option<SharedWheel>) {}
    fn point(&mut self, _: Pointer) {}
    fn focus(&mut self) {}
    fn blur(&mut self) {}
    fn edit(&mut self, _: Edit) {}
}
