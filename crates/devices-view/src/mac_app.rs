//! Mirrors one window of another Mac app and drives it without the user's
//! pointer or keyboard, for the Mac app tab: the window server's list of
//! windows, the capture, the input, and the apps themselves.
//!
//! ScreenCaptureKit captures the window into IOSurface-backed CoreVideo
//! buffers GPUI draws as they are. Input goes to the app's process alone with
//! `CGEventPostToPid`, so the real cursor stays put and the front-most app
//! keeps focus. Each mouse event carries the target window's number and the
//! point in that window, as the window server stamps a real click, so AppKit
//! routes it there although the pointer is elsewhere.
//!
//! These are C and Objective-C APIs, and one of them,
//! `CGEventSetWindowLocation`, is private, so this module needs `unsafe`.
//! Every block states what it relies on.
#![allow(unsafe_code)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchQueueAttr, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AllocAnyThread, DefinedClass, define_class, msg_send};
use objc2_app_kit::{
    NSApplicationActivationOptions, NSBitmapImageFileType, NSBitmapImageRep, NSImage,
    NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration,
};
use objc2_core_foundation::{CFRetained, CGPoint};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventType, CGMouseButton, CGPreflightPostEventAccess,
    CGPreflightScreenCaptureAccess, CGRequestPostEventAccess, CGRequestScreenCaptureAccess,
    CGScrollEventUnit, CGWindowListCopyWindowInfo, CGWindowListOption, kCGNullWindowID,
};
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_core_video::{CVPixelBuffer, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange};
use objc2_foundation::{
    NSArray, NSDictionary, NSError, NSNumber, NSPoint, NSRect, NSSize, NSString, NSURL,
};
use tern_devices::mac_app::agent::{Held, Pointer, Step};
use tern_devices::mac_app::permissions::{Permission, Permissions};
use tern_devices::mac_app::windows::{AppWindow, Frame};

use tern_protocol::mac_app::MouseButton;

use objc2_screen_capture_kit::{
    SCContentFilter, SCFrameStatus, SCShareableContent, SCStream, SCStreamConfiguration,
    SCStreamFrameInfoStatus, SCStreamOutput, SCStreamOutputType,
};

/// The windows of every app, front to back, as the window server lists
/// them: on the user's Space and off it. Which of them the picker offers is
/// [`tern_devices::mac_app::windows::group`]'s to say.
pub fn windows() -> Vec<AppWindow> {
    window_list(CGWindowListOption::ExcludeDesktopElements, kCGNullWindowID)
}

/// The window numbered `id` as it is now, wherever it is.
pub fn window(id: u32) -> Option<AppWindow> {
    window_list(CGWindowListOption::OptionIncludingWindow, id)
        .into_iter()
        .find(|window| window.id == id)
}

fn window_list(option: CGWindowListOption, relative_to: u32) -> Vec<AppWindow> {
    let Some(list) = CGWindowListCopyWindowInfo(option, relative_to) else {
        return Vec::new();
    };
    // SAFETY: CFArray and NSArray are toll-free bridged, and the window
    // server's list holds dictionaries keyed by strings.
    let list: &NSArray<NSDictionary<NSString, AnyObject>> =
        unsafe { &*(CFRetained::as_ptr(&list).as_ptr() as *const _) };
    list.iter()
        .filter_map(|info| {
            let bounds = info.objectForKey(&NSString::from_str("kCGWindowBounds"))?;
            let bounds = bounds.downcast::<NSDictionary>().ok()?;
            // SAFETY: the window server keys bounds by strings.
            let bounds: &NSDictionary<NSString, AnyObject> =
                unsafe { &*(Retained::as_ptr(&bounds) as *const _) };
            Some(AppWindow {
                id: number(&info, "kCGWindowNumber")? as u32,
                pid: number(&info, "kCGWindowOwnerPID")? as i32,
                app: string(&info, "kCGWindowOwnerName").unwrap_or_default(),
                title: string(&info, "kCGWindowName").unwrap_or_default(),
                layer: number(&info, "kCGWindowLayer")? as i32,
                on_screen: number(&info, "kCGWindowIsOnscreen").is_some_and(|on| on != 0.),
                frame: Frame {
                    x: number(bounds, "X")?,
                    y: number(bounds, "Y")?,
                    width: number(bounds, "Width")?,
                    height: number(bounds, "Height")?,
                },
            })
        })
        .collect()
}

fn number(info: &NSDictionary<NSString, AnyObject>, key: &str) -> Option<f64> {
    let value = info.objectForKey(&NSString::from_str(key))?;
    Some(value.downcast::<NSNumber>().ok()?.doubleValue())
}

fn string(info: &NSDictionary<NSString, AnyObject>, key: &str) -> Option<String> {
    let value = info.objectForKey(&NSString::from_str(key))?;
    Some(value.downcast::<NSString>().ok()?.to_string())
}

// MARK: Capture

/// A captured picture of the window. CoreVideo buffers are reference
/// counted and safe to hand between threads.
#[derive(Clone)]
pub struct Picture(pub CFRetained<CVPixelBuffer>);

// SAFETY: CVPixelBuffer is a thread-safe CoreFoundation type.
unsafe impl Send for Picture {}

type OnPicture = Box<dyn Fn(Picture) + Send + Sync>;

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the ivars are
    // only read.
    #[unsafe(super(NSObject))]
    #[name = "TernMacAppStreamOutput"]
    #[ivars = OnPicture]
    struct Output;

    // SAFETY: NSObjectProtocol has no requirements beyond NSObject's.
    unsafe impl NSObjectProtocol for Output {}

    // SAFETY: the method below has the signature the protocol declares.
    unsafe impl SCStreamOutput for Output {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn did_output(
            &self,
            _stream: &SCStream,
            sample: &CMSampleBuffer,
            kind: SCStreamOutputType,
        ) {
            if kind != SCStreamOutputType::Screen || !is_new_picture(sample) {
                return;
            }
            // SAFETY: the sample buffer is valid for the call.
            if let Some(image) = unsafe { sample.image_buffer() } {
                (self.ivars())(Picture(image));
            }
        }
    }
);

/// Whether `sample` holds a new picture of the window. ScreenCaptureKit also
/// sends frames that repeat the last one while nothing changed, or that mark
/// the window hidden, and drawing those again only costs time.
fn is_new_picture(sample: &CMSampleBuffer) -> bool {
    // SAFETY: the sample buffer is valid for the call.
    let Some(attachments) = (unsafe { sample.sample_attachments_array(false) }) else {
        return true;
    };
    // SAFETY: CFArray and NSArray are toll-free bridged, and a sample's
    // attachments are dictionaries keyed by strings.
    let attachments: &NSArray<NSDictionary<NSString, AnyObject>> =
        unsafe { &*(CFRetained::as_ptr(&attachments).as_ptr() as *const _) };
    let Some(info) = attachments.firstObject() else {
        return true;
    };
    // SAFETY: the key is ScreenCaptureKit's constant.
    let key = unsafe { SCStreamFrameInfoStatus };
    info.objectForKey(key)
        .and_then(|status| status.downcast::<NSNumber>().ok())
        .is_none_or(|status| status.integerValue() == SCFrameStatus::Complete.0)
}

impl Output {
    fn new(on_picture: OnPicture) -> Retained<Self> {
        let this = Self::alloc().set_ivars(on_picture);
        // SAFETY: NSObject's `init` takes no arguments and returns the object.
        unsafe { msg_send![super(this), init] }
    }
}

/// The stream once ScreenCaptureKit found the window, and whether the
/// capture was stopped before it did.
#[derive(Default)]
struct State {
    stream: Option<(Retained<SCStream>, Retained<Output>)>,
    stopped: bool,
}

// SAFETY: SCStream may be driven from any thread, and the output's ivars
// are Send and Sync.
unsafe impl Send for State {}

/// Captures one window until dropped.
pub struct Capture {
    state: Arc<Mutex<State>>,
    _queue: DispatchRetained<DispatchQueue>,
}

impl Capture {
    /// Starts capturing window `id` at `width` by `height` pixels. Pictures
    /// go to `on_picture` on a capture thread, and a failure to `on_error`.
    pub fn start(
        id: u32,
        (width, height): (usize, usize),
        on_picture: impl Fn(Picture) + Send + Sync + 'static,
        on_error: impl Fn(String) + Send + Sync + 'static,
    ) -> Self {
        let state = Arc::new(Mutex::new(State::default()));
        let queue = DispatchQueue::new("tern.mac-app.capture", DispatchQueueAttr::SERIAL);
        let output = Output::new(Box::new(on_picture));
        let found = {
            let state = state.clone();
            let queue = queue.clone();
            RcBlock::new(
                move |content: *mut SCShareableContent, error: *mut NSError| {
                    // SAFETY: ScreenCaptureKit passes either valid content or an
                    // error, each alive for the call.
                    let (content, error) = unsafe { (content.as_ref(), error.as_ref()) };
                    let Some(content) = content else {
                        on_error(error.map_or_else(
                            || "Screen capture is unavailable".into(),
                            |error| error.localizedDescription().to_string(),
                        ));
                        return;
                    };
                    let Ok(mut state) = state.lock() else {
                        return;
                    };
                    if state.stopped {
                        return;
                    }
                    // SAFETY: the content's windows are valid SCWindows.
                    let window = unsafe { content.windows() }
                        .iter()
                        .find(|window| unsafe { window.windowID() } == id);
                    let Some(window) = window else {
                        on_error("The window is gone".into());
                        return;
                    };
                    // SAFETY: the window comes from the content just listed.
                    let filter = unsafe {
                        SCContentFilter::initWithDesktopIndependentWindow(
                            SCContentFilter::alloc(),
                            &window,
                        )
                    };
                    let config = configuration(width, height);
                    // SAFETY: the filter and configuration are valid, and a
                    // stream needs no delegate.
                    let stream = unsafe {
                        SCStream::initWithFilter_configuration_delegate(
                            SCStream::alloc(),
                            &filter,
                            &config,
                            None,
                        )
                    };
                    // SAFETY: the output outlives the stream, which `Drop` stops.
                    let added = unsafe {
                        stream.addStreamOutput_type_sampleHandlerQueue_error(
                            ProtocolObject::from_ref(&*output),
                            SCStreamOutputType::Screen,
                            Some(&queue),
                        )
                    };
                    if let Err(error) = added {
                        on_error(error.localizedDescription().to_string());
                        return;
                    }
                    // SAFETY: the stream is configured; a failure to start shows
                    // as no pictures.
                    unsafe { stream.startCaptureWithCompletionHandler(None) };
                    state.stream = Some((stream, output.clone()));
                },
            )
        };
        // SAFETY: the block lives until ScreenCaptureKit calls it.
        unsafe {
            SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
                true, false, &found,
            )
        };
        Self {
            state,
            _queue: queue,
        }
    }

    /// Captures at `width` by `height` pixels from now on, as after the
    /// window was resized.
    pub fn resize(&self, (width, height): (usize, usize)) {
        let Ok(state) = self.state.lock() else {
            return;
        };
        if let Some((stream, _)) = &state.stream {
            // SAFETY: the configuration is valid; a failure keeps the size.
            unsafe {
                stream.updateConfiguration_completionHandler(&configuration(width, height), None)
            };
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        state.stopped = true;
        if let Some((stream, _)) = state.stream.take() {
            // SAFETY: stopping a running stream; the output may still get a
            // last picture, which it hands on harmlessly.
            unsafe { stream.stopCaptureWithCompletionHandler(None) };
        }
    }
}

/// Pictures GPUI can draw: biplanar 4:2:0, at up to 60 a second, without
/// the cursor.
fn configuration(width: usize, height: usize) -> Retained<SCStreamConfiguration> {
    // SAFETY: plain setters on a fresh configuration.
    unsafe {
        let config = SCStreamConfiguration::new();
        config.setWidth(width.max(1));
        config.setHeight(height.max(1));
        config.setPixelFormat(kCVPixelFormatType_420YpCbCr8BiPlanarFullRange);
        config.setMinimumFrameInterval(CMTime::new(1, 60));
        config.setShowsCursor(false);
        config.setQueueDepth(5);
        config.setIgnoreShadowsSingleWindow(true);
        config
    }
}

// MARK: Input

/// Where input goes: one app's process, aimed at one of its windows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Target {
    pub pid: i32,
    pub window: u32,
    /// The window's frame in global points, to turn a point in the window
    /// into a point on screen.
    pub frame: Frame,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mouse {
    Move,
    Down(Button),
    Drag(Button),
    Up(Button),
}

/// Modifier keys held with an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    pub command: bool,
    pub shift: bool,
    pub option: bool,
    pub control: bool,
}

impl Modifiers {
    fn flags(self) -> CGEventFlags {
        let mut flags = CGEventFlags::empty();
        for (held, flag) in [
            (self.command, CGEventFlags::MaskCommand),
            (self.shift, CGEventFlags::MaskShift),
            (self.option, CGEventFlags::MaskAlternate),
            (self.control, CGEventFlags::MaskControl),
        ] {
            if held {
                flags |= flag;
            }
        }
        flags
    }
}

// SAFETY: CoreGraphics exports it on every macOS tern runs on. It sets the
// point AppKit reads into `NSEvent.locationInWindow`, in the window's points
// from its top left. Without it a posted event lands on the window's corner.
unsafe extern "C" {
    fn CGEventSetWindowLocation(event: &CGEvent, location: CGPoint);
}

/// Undocumented: the window number AppKit reads into `NSEvent.windowNumber`.
const WINDOW_NUMBER_FIELD: CGEventField = CGEventField(51);

/// Posts `event` to the target's process, stamped with its window, and with
/// `at` in the window's points when it is a mouse event.
fn post(target: &Target, event: &CGEvent, at: Option<(f64, f64)>) {
    let window = i64::from(target.window);
    CGEvent::set_integer_value_field(
        Some(event),
        CGEventField::MouseEventWindowUnderMousePointer,
        window,
    );
    CGEvent::set_integer_value_field(
        Some(event),
        CGEventField::MouseEventWindowUnderMousePointerThatCanHandleThisEvent,
        window,
    );
    CGEvent::set_integer_value_field(Some(event), WINDOW_NUMBER_FIELD, window);
    if let Some((x, y)) = at {
        // SAFETY: the event is a valid mouse event.
        unsafe { CGEventSetWindowLocation(event, CGPoint::new(x, y)) };
    }
    CGEvent::post_to_pid(target.pid, Some(event));
}

/// Sends a mouse event at `at`, in the window's points from its top left.
/// `false` when CoreGraphics could not make the event, so nothing was sent.
pub fn mouse(
    target: &Target,
    kind: Mouse,
    at: (f64, f64),
    clicks: i64,
    modifiers: Modifiers,
) -> bool {
    let (event_type, button) = match kind {
        Mouse::Move => (CGEventType::MouseMoved, CGMouseButton::Left),
        Mouse::Down(Button::Left) => (CGEventType::LeftMouseDown, CGMouseButton::Left),
        Mouse::Down(Button::Right) => (CGEventType::RightMouseDown, CGMouseButton::Right),
        Mouse::Drag(Button::Left) => (CGEventType::LeftMouseDragged, CGMouseButton::Left),
        Mouse::Drag(Button::Right) => (CGEventType::RightMouseDragged, CGMouseButton::Right),
        Mouse::Up(Button::Left) => (CGEventType::LeftMouseUp, CGMouseButton::Left),
        Mouse::Up(Button::Right) => (CGEventType::RightMouseUp, CGMouseButton::Right),
    };
    let global = CGPoint::new(target.frame.x + at.0, target.frame.y + at.1);
    let Some(event) = CGEvent::new_mouse_event(None, event_type, global, button) else {
        return false;
    };
    CGEvent::set_flags(Some(&event), modifiers.flags());
    CGEvent::set_integer_value_field(
        Some(&event),
        CGEventField::MouseEventClickState,
        clicks.max(1),
    );
    post(target, &event, Some(at));
    true
}

/// Scrolls by `delta` points at `at` in the window, as the scroll wheel
/// posts it: positive moves the content down and right. `false` when
/// CoreGraphics could not make the event.
pub fn scroll(target: &Target, at: (f64, f64), delta: (f64, f64), modifiers: Modifiers) -> bool {
    let Some(event) = CGEvent::new_scroll_wheel_event2(
        None,
        CGScrollEventUnit::Pixel,
        2,
        delta.1.round() as i32,
        delta.0.round() as i32,
        0,
    ) else {
        return false;
    };
    CGEvent::set_location(
        Some(&event),
        CGPoint::new(target.frame.x + at.0, target.frame.y + at.1),
    );
    CGEvent::set_flags(Some(&event), modifiers.flags());
    post(target, &event, Some(at));
    true
}

/// Presses and lets go of the key with virtual key code `code`, typing
/// `text` when given, whatever keyboard layout the app reads. `false` when
/// CoreGraphics could not make the events, and none or only the press went.
pub fn key(target: &Target, code: u16, text: Option<&str>, modifiers: Modifiers) -> bool {
    let text: Vec<u16> = text
        .map(|text| text.encode_utf16().collect())
        .unwrap_or_default();
    for down in [true, false] {
        let Some(event) = CGEvent::new_keyboard_event(None, code, down) else {
            return false;
        };
        CGEvent::set_flags(Some(&event), modifiers.flags());
        if !text.is_empty() {
            // SAFETY: the pointer and length describe `text`.
            unsafe {
                CGEvent::keyboard_set_unicode_string(Some(&event), text.len() as _, text.as_ptr())
            };
        }
        post(target, &event, None);
    }
    true
}

/// Posts an agent's `steps` to the target, in order. It blocks while
/// pointer events wait a moment apart. Stops at the first event CoreGraphics
/// could not make, and says how far it got.
pub fn perform(target: &Target, steps: &[Step]) -> Result<(), String> {
    let modifiers = |held: Held| Modifiers {
        command: held.command,
        shift: held.shift,
        option: held.option,
        control: held.control,
    };
    let button = |button: MouseButton| match button {
        MouseButton::Left => Button::Left,
        MouseButton::Right => Button::Right,
    };
    for (index, step) in steps.iter().enumerate() {
        let posted = match step {
            Step::Pointer {
                kind,
                at,
                clicks,
                held,
            } => {
                let kind = match *kind {
                    Pointer::Move => Mouse::Move,
                    Pointer::Down(pressed) => Mouse::Down(button(pressed)),
                    Pointer::Drag(pressed) => Mouse::Drag(button(pressed)),
                    Pointer::Up(pressed) => Mouse::Up(button(pressed)),
                };
                mouse(target, kind, *at, i64::from(*clicks), modifiers(*held))
            }
            Step::Scroll { at, delta } => scroll(target, *at, *delta, Modifiers::default()),
            Step::Key { code, text, held } => key(target, *code, text.as_deref(), modifiers(*held)),
        };
        if !posted {
            return Err(format!(
                "macOS could not make input event {} of {}, so the action stopped there.",
                index + 1,
                steps.len()
            ));
        }
        // Keys go one after another, as typed text does from the tab.
        if !matches!(step, Step::Key { .. }) {
            std::thread::sleep(STEP_GAP);
        }
    }
    Ok(())
}

/// The pause after each of an agent's pointer events, as a person's come
/// apart, so a drag travels and a double click reads as one.
const STEP_GAP: std::time::Duration = std::time::Duration::from_millis(8);

// MARK: Apps

/// An app that runs, as AppKit knows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningApp {
    pub pid: i32,
    pub name: String,
    /// Its bundle, to launch it again.
    pub bundle: Option<PathBuf>,
    pub bundle_id: Option<String>,
}

fn running(pid: i32) -> Option<Retained<NSRunningApplication>> {
    NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
        .filter(|app| !app.isTerminated())
}

/// The app with `pid`, while it runs.
pub fn running_app(pid: i32) -> Option<RunningApp> {
    let app = running(pid)?;
    Some(RunningApp {
        pid,
        name: app
            .localizedName()
            .map(|name| name.to_string())
            .unwrap_or_default(),
        bundle: app
            .bundleURL()
            .and_then(|url| url.path())
            .map(|path| PathBuf::from(path.to_string())),
        bundle_id: app.bundleIdentifier().map(|id| id.to_string()),
    })
}

/// Whether the app with `pid` still runs.
pub fn is_running(pid: i32) -> bool {
    running(pid).is_some()
}

/// Brings the app's windows in front of the others and makes it the
/// active app, as clicking its Dock icon does. The user asked to leave tern.
pub fn bring_to_front(pid: i32) -> bool {
    running(pid).is_some_and(|app| {
        app.activateWithOptions(NSApplicationActivationOptions::ActivateAllWindows)
    })
}

/// Asks the app to quit, as its Quit menu item does. It may ask to save.
pub fn quit(pid: i32) -> bool {
    running(pid).is_some_and(|app| app.terminate())
}

/// The app's icon as a PNG `side` points a side, at 2x.
pub fn app_icon(pid: i32, side: f64) -> Option<Vec<u8>> {
    let icon = running(pid)?.icon()?;
    png(&icon, side)
}

/// The icon Finder shows for the app at `path`, as a PNG `side` points a
/// side, at 2x.
pub fn file_icon(path: &Path, side: f64) -> Option<Vec<u8>> {
    let path = NSString::from_str(&path.to_string_lossy());
    png(&NSWorkspace::sharedWorkspace().iconForFile(&path), side)
}

fn png(image: &NSImage, side: f64) -> Option<Vec<u8>> {
    image.setSize(NSSize::new(side, side));
    let mut rect = NSRect::new(NSPoint::new(0., 0.), NSSize::new(2. * side, 2. * side));
    // SAFETY: the rect lives across the call; no context or hints are
    // needed to draw the image into a bitmap of that size.
    let image = unsafe { image.CGImageForProposedRect_context_hints(&mut rect, None, None) }?;
    let rep = NSBitmapImageRep::initWithCGImage(NSBitmapImageRep::alloc(), &image);
    // SAFETY: PNG takes no properties.
    let data = unsafe {
        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }?;
    Some(data.to_vec())
}

/// Launches the app at `app` without taking focus from tern, a new copy of
/// it when `new_copy`, and calls `done` with its process, or why it did not
/// start, on a thread of AppKit's.
pub fn launch(app: &Path, new_copy: bool, done: impl FnOnce(Result<i32, String>) + Send + 'static) {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&app.to_string_lossy()));
    let configuration = NSWorkspaceOpenConfiguration::configuration();
    configuration.setActivates(false);
    configuration.setCreatesNewApplicationInstance(new_copy);
    let done = Mutex::new(Some(done));
    let finished = RcBlock::new(move |app: *mut NSRunningApplication, error: *mut NSError| {
        let Some(done) = done.lock().ok().and_then(|mut done| done.take()) else {
            return;
        };
        // SAFETY: AppKit passes the launched app or an error, each alive
        // for the call.
        let (app, error) = unsafe { (app.as_ref(), error.as_ref()) };
        done(match (app, error) {
            (Some(app), _) => Ok(app.processIdentifier()),
            (None, Some(error)) => Err(error.localizedDescription().to_string()),
            (None, None) => Err(String::new()),
        });
    });
    NSWorkspace::sharedWorkspace().openApplicationAtURL_configuration_completionHandler(
        &url,
        &configuration,
        Some(&finished),
    );
}

/// Shows `path` selected in a Finder window.
pub fn reveal_in_finder(path: &Path) {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&NSArray::from_slice(&[&*url]));
}

/// How long `screencapture` may take before tern gives up on it.
const SCREENSHOT_LIMIT: std::time::Duration = std::time::Duration::from_secs(15);

/// Takes a picture of window `id` as it is now, at its full size, without
/// its shadow, as a PNG. It runs `screencapture`, so it blocks, for at most
/// [`SCREENSHOT_LIMIT`].
pub fn screenshot(id: u32, to: &Path) -> Result<Vec<u8>, String> {
    let mut child = std::process::Command::new("/usr/sbin/screencapture")
        .args(["-x", "-o", &format!("-l{id}")])
        .arg(to)
        .spawn()
        .map_err(|error| error.to_string())?;
    let started = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
            break status;
        }
        if started.elapsed() > SCREENSHOT_LIMIT {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "screencapture took longer than {} seconds",
                SCREENSHOT_LIMIT.as_secs()
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    if !status.success() {
        return Err(status.to_string());
    }
    std::fs::read(to).map_err(|error| error.to_string())
}

// MARK: Permissions

/// What macOS allows tern now.
pub fn permissions() -> Permissions {
    Permissions {
        screen_recording: CGPreflightScreenCaptureAccess(),
        accessibility: CGPreflightPostEventAccess(),
    }
}

/// Asks macOS for `permission`, which adds tern to its list in System
/// Settings and, the first time, asks the user, then opens that list.
pub fn ask_for(permission: Permission) {
    match permission {
        Permission::ScreenRecording => {
            CGRequestScreenCaptureAccess();
        }
        Permission::Accessibility => {
            CGRequestPostEventAccess();
        }
    }
    if let Some(url) = NSURL::URLWithString(&NSString::from_str(permission.settings_url())) {
        NSWorkspace::sharedWorkspace().openURL(&url);
    }
}

/// The processes of the app at `bundle` that run now, as an earlier build
/// of it.
pub fn running_from(bundle: &Path) -> Vec<i32> {
    NSWorkspace::sharedWorkspace()
        .runningApplications()
        .iter()
        .filter(|app| {
            !app.isTerminated()
                && app
                    .bundleURL()
                    .and_then(|url| url.path())
                    .is_some_and(|path| Path::new(&path.to_string()) == bundle)
        })
        .map(|app| app.processIdentifier())
        .collect()
}
