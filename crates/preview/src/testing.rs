//! A web view that records what it is told, for tests and examples that
//! run without a platform's web view.

use std::cell::RefCell;
use std::rc::Rc;

use crate::address::Target;
use crate::find::{Find, Marks};
use crate::host::{Edit, Frame, WebView};

/// The calls a [`FakeWebView`] took, in order, in words.
pub type Calls = Rc<RefCell<Vec<String>>>;

/// Records every call into a shared list.
#[derive(Default)]
pub struct FakeWebView {
    pub calls: Calls,
}

impl FakeWebView {
    /// A fake, and the list its calls go to.
    pub fn new() -> (Self, Calls) {
        let calls = Calls::default();
        (
            Self {
                calls: calls.clone(),
            },
            calls,
        )
    }

    fn record(&self, call: String) {
        self.calls.borrow_mut().push(call);
    }
}

impl WebView for FakeWebView {
    fn set_frame(&mut self, frame: Frame) {
        self.record(format!(
            "frame {} {} {} {}",
            frame.x, frame.y, frame.width, frame.height
        ));
    }

    fn set_visible(&mut self, visible: bool) {
        self.record(format!("visible {visible}"));
    }

    fn set_dark(&mut self, dark: bool) {
        self.record(format!("dark {dark}"));
    }

    fn load(&mut self, target: &Target) {
        self.record(format!("load {}", target.address()));
    }

    fn go_back(&mut self) {
        self.record("back".into());
    }

    fn go_forward(&mut self) {
        self.record("forward".into());
    }

    fn reload(&mut self) {
        self.record("reload".into());
    }

    fn stop(&mut self) {
        self.record("stop".into());
    }

    fn find(&mut self, find: &Find, _: &Marks) {
        self.record(format!("find {find:?}"));
    }

    fn focus(&mut self) {
        self.record("focus".into());
    }

    fn blur(&mut self) {
        self.record("blur".into());
    }

    fn edit(&mut self, edit: Edit) {
        self.record(format!("edit {edit:?}"));
    }
}
