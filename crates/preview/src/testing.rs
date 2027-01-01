//! A web view that records what it is told, for tests and examples that
//! run without a platform's web view, and a link to a folder for tests.

use std::cell::RefCell;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::address::Target;
use crate::automation::World;
use crate::find::{Find, Marks};
use crate::host::{Answer, Detail, Edit, FileRequest, Frame, Pointer, Still, WebView};
use crate::wheel::SharedWheel;
use tern_protocol::preview_automation::Screenshot;

/// The calls a [`FakeWebView`] took, in order, in words.
pub type Calls = Rc<RefCell<Vec<String>>>;

/// The page of a [`FakeWebView`]: what it answers to a script.
pub type Page = Box<dyn FnMut(&str, World) -> Result<String, String>>;

/// What a page heard of the files it asked for, each time.
pub type Heard = Rc<RefCell<Vec<Vec<PathBuf>>>>;

/// Makes the folder at `link` lead to `target`: a symlink, or on Windows, where a symlink needs
/// Developer Mode, a junction.
#[cfg(unix)]
pub fn link_folder(target: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
pub fn link_folder(target: &Path, link: &Path) -> io::Result<()> {
    use std::os::windows::process::CommandExt as _;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let mut child = Command::new("cmd")
        .args(["/d", "/c", "mklink", "/J"])
        .args([link, target])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    // Only stops one that hangs. What it says of an error fits in the pipe.
    let deadline = Instant::now() + Duration::from_secs(60);
    while child.try_wait()?.is_none() {
        if Instant::now() >= deadline {
            child.kill()?;
            child.wait()?;
            return Err(io::Error::other("mklink /J did not end"));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let made = child.wait_with_output()?;
    if made.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("mklink /J failed: {made:?}")))
    }
}

/// A page's request for several files, whose answers go to `heard`.
pub fn asks_for_files(heard: &Heard) -> Rc<FileRequest> {
    let heard = heard.clone();
    Rc::new(FileRequest::new(true, false, move |files| {
        heard.borrow_mut().push(files.to_vec());
    }))
}

/// Records every call into a shared list. A script runs in `page`, and is not
/// recorded, since a wait runs it many times.
#[derive(Default)]
pub struct FakeWebView {
    pub calls: Calls,
    pub page: Option<Page>,
    /// Whether it says that it sits over what tern draws.
    pub covers: bool,
    pub viewport_error: Option<&'static str>,
    /// Lets a test complete a child window's picture after it was requested.
    pub pictures: Option<tokio::sync::mpsc::UnboundedSender<Answer<Vec<u8>>>>,
}

impl FakeWebView {
    /// A fake, and the list its calls go to.
    pub fn new() -> (Self, Calls) {
        let calls = Calls::default();
        (
            Self {
                calls: calls.clone(),
                page: None,
                covers: false,
                viewport_error: None,
                pictures: None,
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

    fn covers(&self) -> bool {
        self.covers
    }

    fn cover(&mut self, picture: Option<Answer<Vec<u8>>>) {
        self.record(format!("cover {}", picture.is_some()));
        if let (Some(pictures), Some(answer)) = (&self.pictures, picture) {
            let _ = pictures.send(answer);
        }
    }

    fn clip_dialog(&mut self, card: Frame, _: f32, menu: Option<Frame>) -> bool {
        self.record(match menu {
            Some(menu) => format!("clip dialog and menu {:.0}x{:.0}", menu.width, menu.height),
            None => "clip dialog".into(),
        });
        !card.is_empty()
    }

    fn set_dark(&mut self, dark: bool) {
        self.record(format!("dark {dark}"));
    }

    fn load(&mut self, target: &Target) {
        self.record(format!("load {}", target.address()));
    }

    fn load_page(&mut self, html: &str) {
        self.record(format!("page {html}"));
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

    fn set_viewport(&mut self, size: Option<(u32, u32)>, scale: f64) {
        self.record(format!("viewport {size:?} {scale}"));
    }

    fn viewport_ready(&self) -> Result<bool, &'static str> {
        self.viewport_error.map_or(Ok(true), Err)
    }

    fn share_wheel(&mut self, wheel: Option<SharedWheel>) {
        self.record(format!("share wheel {}", wheel.is_some()));
    }

    fn point(&mut self, pointer: Pointer) {
        self.record(format!("{:?} {:?}", pointer.does, pointer.at));
    }

    fn evaluate(&mut self, script: &str, world: World, answer: Answer<String>) {
        let said = match &mut self.page {
            Some(page) => page(script, world),
            None => Err("no page".into()),
        };
        let _ = answer.send(said);
    }

    /// Gives all of the part asked for, in one pixel.
    fn still(&mut self, part: Frame, answer: Answer<Still>) {
        self.record(format!("still {part:?}"));
        let _ = answer.send(Ok(Still {
            width: 1,
            height: 1,
            pixels: vec![0; 4],
            part,
        }));
    }

    fn picture(&mut self, detail: Detail, answer: Answer<Screenshot>) {
        self.record(format!("picture {detail:?}"));
        let _ = answer.send(Err("no page".into()));
    }

    fn answer_dialog(&mut self, accept: bool, text: Option<&str>) {
        self.record(format!("dialog {accept} {text:?}"));
    }

    fn edit(&mut self, edit: Edit) {
        self.record(format!("edit {edit:?}"));
    }
}
