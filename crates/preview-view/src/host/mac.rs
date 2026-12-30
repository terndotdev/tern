//! The page as a `WKWebView` the window draws beneath its own content.
//!
//! GPUI's [`NativeView`] holds the web view: it places it where the tab
//! paints it, hides it while the tab does not, and draws tern's menus,
//! popovers, dialogs and tooltips over it as over anything else. It also
//! gives the page the keys while it has the focus, which a click on it
//! gives, and hands the tab the keys the page leaves, such as Cmd-F.
//!
//! What the page shows reaches the tab by key-value observing the web
//! view's address, title, load and history. Every navigation the page makes
//! goes past [`tern_preview::navigation::decide`] first, so it never leaves
//! for a file outside its folder or a script URL.
//!
//! WebKit is an Objective-C API, so this module needs `unsafe`. Every block
//! says what it relies on.
#![allow(unsafe_code)]

mod access;
mod cookies;

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr::NonNull;
use std::rc::Rc;
use std::time::Instant;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use block2::{DynBlock, RcBlock};
use gpui_kit::{App, NativeView, Window};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, class, define_class, msg_send};
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSEvent, NSEventModifierFlags, NSEventPhase,
    NSEventType, NSImage,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGContext, CGImage, CGImageAlphaInfo, CGImageByteOrderInfo,
};
use objc2_foundation::{
    NSArray, NSBundle, NSDictionary, NSError, NSKeyValueObservingOptions, NSNumber,
    NSObjectNSKeyValueObserverRegistration, NSPoint, NSProcessInfo, NSRect, NSSize, NSString,
    NSURL, NSURLRequest,
};
use objc2_web_kit::{
    WKContentWorld, WKFrameInfo, WKNavigation, WKNavigationAction, WKNavigationActionPolicy,
    WKNavigationDelegate, WKNavigationType, WKOpenPanelParameters, WKSnapshotConfiguration,
    WKUIDelegate, WKWebView, WKWebViewConfiguration, WKWebsiteDataStore, WKWindowFeatures,
};
use tern_preview::address::Target;
use tern_preview::automation::World;
use tern_preview::failure::Failure;
use tern_preview::find::{self, Find, Marks};
use tern_preview::host::{
    Answer, Detail, Does, Edit, FileRequest, Frame, HostEvent, HostEvents, Keys, Navigation,
    PICTURE, Pointer, Still, WebView,
};
use tern_preview::navigation::{Decision, PAGE_URL, decide, decide_staying};
use tern_preview::opening::{Asked, By, From, NewWindow, Opens, Presses};
use tern_preview::wheel::{SharedWheel, Swipe, WheelTo};
use tern_protocol::preview_automation::{Dialog, DialogKind, Screenshot};

use super::{Host, Opened, Profile, Shows, Storage};
use objc2_foundation::NSUUID;

thread_local! {
    static PRIVATE: RefCell<Option<Retained<WKWebsiteDataStore>>> = const { RefCell::new(None) };
}

pub(super) fn forget_private() {
    PRIVATE.with_borrow_mut(Option::take);
}

fn store(id: Profile, mtm: MainThreadMarker) -> Option<Retained<WKWebsiteDataStore>> {
    // SAFETY: WebKit on its main thread. Only a nonzero UUID on macOS 14+
    // reaches the named-store API.
    unsafe {
        match id {
            Profile::Original => Some(WKWebsiteDataStore::defaultDataStore(mtm)),
            Profile::Incognito => Some(PRIVATE.with_borrow_mut(|store| {
                store
                    .get_or_insert_with(|| WKWebsiteDataStore::nonPersistentDataStore(mtm))
                    .clone()
            })),
            Profile::Named(bytes) if bytes != [0; 16] && super::supports_named() => Some(
                WKWebsiteDataStore::dataStoreForIdentifier(&NSUUID::from_bytes(bytes), mtm),
            ),
            Profile::Named(_) => None,
        }
    }
}

pub(super) fn clear(
    id: Profile,
    data: super::BrowserData,
    cx: &mut App,
) -> Option<gpui_kit::Task<bool>> {
    use objc2_foundation::{NSDate, NSMutableSet, NSSet};
    use objc2_web_kit::{WKWebsiteDataTypeDiskCache, WKWebsiteDataTypeMemoryCache};

    let mtm = MainThreadMarker::new()?;
    let (done, result) = tokio::sync::oneshot::channel();
    let done = Cell::new(Some(done));
    if data == super::BrowserData::Remove {
        let Profile::Named(bytes) = id else {
            return None;
        };
        if !super::supports_named() || bytes == [0; 16] {
            return None;
        }
        let finished = RcBlock::new(move |error: *mut NSError| {
            if let Some(done) = done.take() {
                let _ = done.send(error.is_null());
            }
        });
        // SAFETY: the identifier and completion block are copied by WebKit
        // on its main thread. No tab still owns this store.
        unsafe {
            WKWebsiteDataStore::removeDataStoreForIdentifier_completionHandler(
                &NSUUID::from_bytes(bytes),
                &finished,
                mtm,
            )
        };
        return Some(cx.spawn(async move |_| result.await.unwrap_or(false)));
    }
    let finished = RcBlock::new(move || {
        if let Some(done) = done.take() {
            let _ = done.send(true);
        }
    });
    // SAFETY: WebKit's constants and default store on the main thread. WebKit
    // copies the completion block and calls it on that thread, without an error
    // argument. Conversation pages have nonpersistent stores of their own.
    unsafe {
        let cache = NSSet::from_slice(&[WKWebsiteDataTypeDiskCache, WKWebsiteDataTypeMemoryCache]);
        let kinds = NSMutableSet::new();
        match data {
            super::BrowserData::Remove => return None,
            super::BrowserData::Cache => kinds.unionSet(&cache),
            super::BrowserData::Sites => {
                kinds.unionSet(&WKWebsiteDataStore::allWebsiteDataTypes(mtm));
                kinds.minusSet(&cache);
            }
        }
        store(id, mtm)?.removeDataOfTypes_modifiedSince_completionHandler(
            &kinds,
            &NSDate::distantPast(),
            &finished,
        );
    }
    Some(cx.spawn(async move |_| result.await.unwrap_or(false)))
}

/// The web view's properties the tab follows.
const OBSERVED: [&str; 6] = [
    "URL",
    "title",
    "loading",
    "estimatedProgress",
    "canGoBack",
    "canGoForward",
];

/// `WebKitErrorFrameLoadInterruptedByPolicyChange`: a load the navigation
/// rules cancelled, or a file WebKit hands over as a download. Neither is a
/// failure to show.
const POLICY_CHANGE: isize = 102;

/// Safari's version for the user agent when Safari's own can't be read.
const SAFARI_VERSION: &str = "26.0";

/// Where a page is until its tab shows: one opened behind another lays out at
/// this size.
const UNPLACED: NSRect = NSRect::new(NSPoint::new(0., 0.), NSSize::new(1280., 800.));

pub struct MacWebView {
    view: Retained<PageView>,
    delegate: Retained<Delegate>,
    /// [`World::Tern`]. WebKit drops a world nothing holds, with all that its
    /// scripts left in the page.
    world: Retained<WKContentWorld>,
}

struct State {
    events: HostEvents,
    site: Rc<access::Site>,
    shows: Shows,
    /// Whether it is a tab's page or that of a window a page opened.
    from: From,
    /// Whether what the page asks for follows a press.
    presses: Rc<Presses>,
    /// The folder the file the tab loaded may read, none for a web page.
    file_root: RefCell<Option<PathBuf>>,
    /// The page is one an agent wrote, and stays.
    stays: Cell<bool>,
    /// The dialog the page waits on.
    dialog: RefCell<Option<Waiting>>,
    /// Whether the page was told that a frame of it has no cookies
    /// (`cookies`). Each page has its own, so what is still being looked up
    /// for the one before does not count for it.
    told_of_cookies: RefCell<Rc<Cell<bool>>>,
}

/// What WebKit calls with the answer to a page's dialog. It must be called
/// once, whatever becomes of the tab.
enum Waiting {
    Alert(RcBlock<dyn Fn()>),
    Confirm(RcBlock<dyn Fn(Bool)>),
    Prompt(RcBlock<dyn Fn(*mut NSString)>),
}

impl Waiting {
    fn answer(self, accept: bool, text: Option<&str>) {
        match self {
            Self::Alert(answer) => answer.call(()),
            Self::Confirm(answer) => answer.call((Bool::new(accept),)),
            Self::Prompt(answer) => {
                let text = accept.then(|| NSString::from_str(text.unwrap_or_default()));
                let text = text.as_deref().map_or(std::ptr::null_mut(), |text| {
                    std::ptr::from_ref(text).cast_mut()
                });
                answer.call((text,));
            }
        }
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and `Delegate`
    // implements no `dealloc`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "TernPreviewWebViewDelegate"]
    #[ivars = State]
    struct Delegate;

    // SAFETY: Delegate inherits NSObject's implementation of the protocol
    // and overrides none of its methods.
    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: each method's signature is the protocol's, as objc2-web-kit
    // declares it.
    unsafe impl WKNavigationDelegate for Delegate {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide_policy(
            &self,
            _web_view: &WKWebView,
            action: &WKNavigationAction,
            handler: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            // SAFETY: `request` and `targetFrame` are WKNavigationAction
            // properties, read on the main thread WebKit calls this on.
            let (request, frame) = unsafe { (action.request(), action.targetFrame()) };
            let Some(frame) = frame else {
                // It goes to a window or tab that is not there yet, so WebKit
                // asks for one next (`create_web_view`), which decides.
                handler.call((WKNavigationActionPolicy::Allow,));
                return;
            };
            let url = url_string(request.URL().as_deref());
            if self.opens_a_tab(&url, action) {
                handler.call((WKNavigationActionPolicy::Cancel,));
                return;
            }
            // SAFETY: `isMainFrame` is a WKFrameInfo property.
            let main_frame = unsafe { frame.isMainFrame() };
            let decision = self.decision(&url, main_frame);
            let policy = match decision {
                Decision::Allow => {
                    if main_frame
                        && request.HTTPMethod().is_some_and(|method| {
                            !method.isEqualToString(&NSString::from_str("GET"))
                        })
                    {
                        let _ = self.ivars().events.send(HostEvent::NonGet);
                    }
                    WKNavigationActionPolicy::Allow
                }
                Decision::OpenElsewhere => {
                    let _ = self.ivars().events.send(HostEvent::OpenElsewhere(url));
                    WKNavigationActionPolicy::Cancel
                }
                Decision::Block => WKNavigationActionPolicy::Cancel,
            };
            handler.call((policy,));
        }

        #[unsafe(method(webView:didStartProvisionalNavigation:))]
        fn started(&self, _view: &WKWebView, _navigation: Option<&WKNavigation>) {
            self.ivars().site.leave();
        }

        #[unsafe(method(webView:didReceiveAuthenticationChallenge:completionHandler:))]
        fn authenticate(&self, _view: &WKWebView, challenge: &AnyObject, answer: &access::AnswerTrust) {
            self.challenge(challenge, answer);
        }

        #[unsafe(method(webView:didCommitNavigation:))]
        fn committed(&self, web_view: &WKWebView, _navigation: Option<&WKNavigation>) {
            let site = &self.ivars().site;
            site.leave();
            // SAFETY: the main-frame URL at commit, on the main thread.
            site.access.commit(&url_string(unsafe { web_view.URL() }.as_deref()));
            self.ivars().told_of_cookies.take();
            let _ = self.ivars().events.send(HostEvent::Committed);
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn failed_to_start(
            &self,
            web_view: &WKWebView,
            _navigation: Option<&WKNavigation>,
            error: &NSError,
        ) {
            self.failed(web_view, error);
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn failed_to_finish(
            &self,
            web_view: &WKWebView,
            _navigation: Option<&WKNavigation>,
            error: &NSError,
        ) {
            self.failed(web_view, error);
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn page_crashed(&self, web_view: &WKWebView) {
            // SAFETY: `URL` is a WKWebView property, read on the main thread.
            let url = url_string(unsafe { web_view.URL() }.as_deref());
            self.ivars().site.leave();
            let failure = Failure::Crashed;
            let _ = self.ivars().events.send(HostEvent::Failed { url, failure });
        }
    }

    // SAFETY: the signature is the protocol's, as objc2-web-kit declares it.
    unsafe impl WKUIDelegate for Delegate {
        #[unsafe(method(webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:))]
        fn media(&self, _view: &WKWebView, origin: &objc2_web_kit::WKSecurityOrigin, frame: &WKFrameInfo,
            kind: objc2_web_kit::WKMediaCaptureType, answer: &DynBlock<dyn Fn(objc2_web_kit::WKPermissionDecision)>) {
            use objc2_web_kit::WKMediaCaptureType as Media;
            use tern_preview::access::Permission;
            let permission = match kind {
                Media::Camera => Permission::Camera,
                Media::Microphone => Permission::Microphone,
                Media::CameraAndMicrophone => Permission::CameraAndMicrophone,
                _ => return answer.call((objc2_web_kit::WKPermissionDecision::Deny,)),
            };
            self.permission(origin, frame, permission, answer);
        }

        #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn create_web_view(
            &self,
            web_view: &WKWebView,
            configuration: &WKWebViewConfiguration,
            action: &WKNavigationAction,
            features: &WKWindowFeatures,
        ) -> Option<Retained<WKWebView>> {
            self.open(web_view, configuration, action, features)
        }

        #[unsafe(method(webViewDidClose:))]
        fn closed(&self, _web_view: &WKWebView) {
            let _ = self.ivars().events.send(HostEvent::Closed);
        }

        #[unsafe(method(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn alert(
            &self,
            _web_view: &WKWebView,
            message: &NSString,
            _frame: &WKFrameInfo,
            answer: &DynBlock<dyn Fn()>,
        ) {
            self.ask(DialogKind::Alert, message, None, Waiting::Alert(answer.copy()));
        }

        #[unsafe(method(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn confirm(
            &self,
            _web_view: &WKWebView,
            message: &NSString,
            _frame: &WKFrameInfo,
            answer: &DynBlock<dyn Fn(Bool)>,
        ) {
            self.ask(DialogKind::Confirm, message, None, Waiting::Confirm(answer.copy()));
        }

        #[unsafe(method(webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:))]
        fn prompt(
            &self,
            _web_view: &WKWebView,
            message: &NSString,
            default_text: Option<&NSString>,
            _frame: &WKFrameInfo,
            answer: &DynBlock<dyn Fn(*mut NSString)>,
        ) {
            self.ask(DialogKind::Prompt, message, default_text, Waiting::Prompt(answer.copy()));
        }

        #[unsafe(method(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:))]
        fn open_panel(
            &self,
            _web_view: &WKWebView,
            parameters: &WKOpenPanelParameters,
            _frame: &WKFrameInfo,
            answer: &DynBlock<dyn Fn(*mut NSArray<NSURL>)>,
        ) {
            // SAFETY: WKOpenPanelParameters properties, read on the main
            // thread WebKit calls this on.
            let (multiple, folders) =
                unsafe { (parameters.allowsMultipleSelection(), parameters.allowsDirectories()) };
            // WebKit raises unless it hears exactly once, which the request
            // sees to.
            let answer = answer.copy();
            let request = FileRequest::new(multiple, folders, move |files| {
                let files: Vec<_> = files.iter().filter_map(NSURL::from_file_path).collect();
                let files = (!files.is_empty()).then(|| NSArray::from_retained_slice(&files));
                let files = files.as_deref().map_or(std::ptr::null_mut(), |files| {
                    std::ptr::from_ref(files).cast_mut()
                });
                answer.call((files,));
            });
            let _ = self.ivars().events.send(HostEvent::Files(Rc::new(request)));
        }
    }

    impl Delegate {
        // SAFETY: WKUIDelegate's macOS 27 signature. Older systems never
        // send it, and the pinned bindings predate the public selector.
        #[unsafe(method(webView:requestGeolocationPermissionForOrigin:initiatedByFrame:decisionHandler:))]
        fn location(&self, _view: &WKWebView, origin: &objc2_web_kit::WKSecurityOrigin,
            frame: &WKFrameInfo, answer: &DynBlock<dyn Fn(objc2_web_kit::WKPermissionDecision)>) {
            self.permission(origin, frame, tern_preview::access::Permission::Location, answer);
        }

        // SAFETY: This matches Foundation's KVO callback signature. The
        // change dictionary and context go unused, and we check the
        // observed object's class before reading web view properties.
        #[unsafe(method(observeValueForKeyPath:ofObject:change:context:))]
        fn observe(
            &self,
            _key_path: Option<&NSString>,
            object: Option<&AnyObject>,
            _change: Option<&NSDictionary>,
            _context: *mut c_void,
        ) {
            if let Some(web_view) = object.and_then(AnyObject::downcast_ref::<WKWebView>) {
                let _ = self
                    .ivars()
                    .events
                    .send(HostEvent::Navigation(navigation(web_view)));
            }
        }
    }
);

/// Where the window puts the page, and the size the page has of its own.
#[derive(Default)]
struct Placement {
    placed: Cell<Option<NSRect>>,
    size: Cell<Option<NSSize>>,
    /// Where the wheel goes, when the page shares it, and what hears of the
    /// wheel the page leaves.
    wheel: RefCell<Option<(SharedWheel, HostEvents)>>,
    /// Hears of the buttons and keys the page gets.
    presses: Rc<Presses>,
}

define_class!(
    /// A web view that can be laid out larger than it is drawn. WebKit's page
    /// zoom would do, but it keeps text readable by not shrinking it along,
    /// and the page would wrap as it does at no size.
    // SAFETY: WKWebView can be subclassed, and `PageView` implements no
    // `dealloc`.
    #[unsafe(super(WKWebView))]
    #[thread_kind = MainThreadOnly]
    #[name = "TernPreviewPageView"]
    #[ivars = Placement]
    struct PageView;

    impl PageView {
        // SAFETY: the signature is NSView's. The window places the page with
        // it, inside a view of the window's own that clips it.
        #[unsafe(method(setFrame:))]
        fn set_frame(&self, frame: NSRect) {
            self.ivars().placed.set(Some(frame));
            self.lay_out(frame);
        }

        // SAFETY: the signature is NSResponder's.
        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            if let Some((wheel, events)) = &*self.ivars().wheel.borrow() {
                // A wheel with steps counts lines, which GPUI takes as 20 points.
                let line = if event.hasPreciseScrollingDeltas() { 1. } else { 20. };
                let (x, y) = (event.scrollingDeltaX() * line, event.scrollingDeltaY() * line);
                let to = wheel.borrow_mut().route(x, y, swipe(event), Instant::now());
                if let WheelTo::Holder(by) = to {
                    let _ = events.send(HostEvent::Wheel(by as f32));
                    return;
                }
            }
            // SAFETY: `scrollWheel:` is a WKWebView method, on the main thread.
            unsafe { msg_send![super(self), scrollWheel: event] }
        }

        // SAFETY: the signature of this and of those below is NSResponder's.
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.ivars().presses.press();
            // SAFETY: a WKWebView method, on the main thread, as those below.
            unsafe { msg_send![super(self), mouseDown: event] }
        }

        #[unsafe(method(otherMouseDown:))]
        fn other_mouse_down(&self, event: &NSEvent) {
            self.ivars().presses.press();
            unsafe { msg_send![super(self), otherMouseDown: event] }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            self.ivars().presses.press();
            unsafe { msg_send![super(self), keyDown: event] }
        }
    }
);

fn modifier_flags(keys: Keys) -> NSEventModifierFlags {
    let flags = [
        (keys.shift, NSEventModifierFlags::Shift),
        (keys.control, NSEventModifierFlags::Control),
        (keys.alt, NSEventModifierFlags::Option),
        (keys.command, NSEventModifierFlags::Command),
    ];
    flags
        .into_iter()
        .filter(|(held, _)| *held)
        .fold(NSEventModifierFlags::empty(), |all, (_, flag)| all | flag)
}

/// Where `event` stands in its swipe, as AppKit tells.
fn swipe(event: &NSEvent) -> Swipe {
    let (phase, coasting) = (event.phase(), event.momentumPhase());
    if phase.0 & (NSEventPhase::Began.0 | NSEventPhase::MayBegin.0) != 0 {
        Swipe::Starts
    } else if phase == NSEventPhase::None && coasting == NSEventPhase::None {
        // A mouse wheel, which has no swipes.
        Swipe::Unknown
    } else {
        Swipe::Goes
    }
}

impl PageView {
    /// A web view for what it `shows`.
    fn new(
        configuration: &WKWebViewConfiguration,
        shows: Shows,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Placement::default());
        // SAFETY: WKWebView's designated initializer, with a new configuration.
        let this: Retained<Self> = unsafe {
            msg_send![super(this), initWithFrame: UNPLACED, configuration: configuration]
        };
        // WebKit still gives the scripts of a page that does not grow the
        // pinch, so a map that zooms with one goes on doing so.
        // SAFETY: a WKWebView property, on the main thread.
        unsafe { this.setAllowsMagnification(shows.grows()) };
        // WebKit pushes a page down by as much as its view reaches under an
        // opaque title bar, which the window has in full screen. A page in the
        // conversation scrolls up under it, and stood still on screen while
        // its frame moved (#1416). tern lays its pages out clear of the title
        // bar itself. The setter is not in WebKit's public headers, so the
        // web view is asked for it first.
        let adjusts = objc2::sel!(_setAutomaticallyAdjustsContentInsets:);
        if this.respondsToSelector(adjusts) {
            // SAFETY: the web view answers the setter, which takes a BOOL.
            unsafe {
                let _: () = msg_send![&*this, _setAutomaticallyAdjustsContentInsets: false];
            }
        }
        this
    }

    fn set_size(&self, size: Option<(u32, u32)>) {
        let size = size.map(|(width, height)| NSSize::new(width.into(), height.into()));
        if self.ivars().size.replace(size) != size {
            self.lay_out(self.ivars().placed.get().unwrap_or(UNPLACED));
        }
    }

    /// Fills `frame` with the page at its own size: the view it is in measures
    /// itself in the page's points, and AppKit draws and points to match.
    fn lay_out(&self, frame: NSRect) {
        // SAFETY: `superview` is an NSView property, read on the main thread.
        let clip = unsafe { self.superview() };
        let size = self.ivars().size.get();
        let scale = match size {
            Some(size) if clip.is_some() && frame.size.width >= 1. => frame.size.width / size.width,
            _ => 1.,
        };
        if let Some(clip) = clip {
            let room = clip.frame().size;
            let room = NSSize::new(room.width / scale, room.height / scale);
            if clip.bounds().size != room {
                clip.setBoundsSize(room);
            }
        }
        let origin = NSPoint::new(frame.origin.x / scale, frame.origin.y / scale);
        let frame = NSRect::new(origin, size.unwrap_or(frame.size));
        // SAFETY: `setFrame:` is an NSView method, on the main thread.
        unsafe { msg_send![super(self), setFrame: frame] }
    }
}

impl Delegate {
    fn new(
        events: HostEvents,
        shows: Shows,
        from: From,
        presses: Rc<Presses>,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(State {
            events,
            site: Rc::new(access::Site::new(shows)),
            shows,
            from,
            presses,
            file_root: RefCell::new(None),
            stays: Cell::new(false),
            dialog: RefCell::new(None),
            told_of_cookies: RefCell::default(),
        });
        // SAFETY: `init` is NSObject's initializer, which `Delegate` keeps.
        unsafe { msg_send![super(this), init] }
    }

    fn decision(&self, url: &str, main_frame: bool) -> Decision {
        if self.ivars().stays.get() {
            return decide_staying(url, main_frame);
        }
        let root = self.ivars().file_root.borrow();
        decide(url, root.as_deref(), main_frame)
    }

    /// What becomes of `action`, by which the page asks for a window or a tab.
    fn opens(&self, url: &str, action: &WKNavigationAction) -> Opens {
        let from = if self.ivars().stays.get() {
            From::AgentsPage
        } else {
            self.ivars().from
        };
        Asked {
            url,
            from,
            by: asked_by(action),
            // WebKit asks for none by itself, since `configuration` says that
            // scripts may not open windows.
            pressed: self.ivars().presses.pressed(Instant::now()),
            decision: self.decision(url, true),
        }
        .opens()
    }

    /// Whether a click on a plain link asks for a tab of its own, with Command
    /// or the middle button, and it opened. WebKit follows such a link in place
    /// unless it is told not to.
    fn opens_a_tab(&self, url: &str, action: &WKNavigationAction) -> bool {
        if !matches!(asked_by(action), By::Link { apart: true, .. }) {
            return false;
        }
        let Opens::Tab { background } = self.opens(url, action) else {
            return false;
        };
        let url = url.to_owned();
        let _ = self
            .ivars()
            .events
            .send(HostEvent::NewTab { url, background });
        true
    }

    /// Opens what the page asked for. The web view of a window is made with the
    /// configuration WebKit hands over, which ties it to the page: the two hear
    /// each other and share cookies.
    fn open(
        &self,
        web_view: &WKWebView,
        configuration: &WKWebViewConfiguration,
        action: &WKNavigationAction,
        features: &WKWindowFeatures,
    ) -> Option<Retained<WKWebView>> {
        // SAFETY: a WKNavigationAction property, on the main thread.
        let request = unsafe { action.request() };
        let url = url_string(request.URL().as_deref());
        let event = match self.opens(&url, action) {
            Opens::Window => {
                let shows = self.ivars().shows;
                let (events, received) = tokio::sync::mpsc::unbounded_channel();
                let made = MacWebView::new(
                    configuration,
                    events.clone(),
                    shows,
                    From::Window,
                    self.mtm(),
                );
                let view = made.view.clone().into_super();
                let opened = Opened::new(received, shows != Shows::Unseen, move |window, cx| {
                    let page = made.page(window, cx)?;
                    let _ = events.send(HostEvent::Ready);
                    Some(Host {
                        web_view: Box::new(made),
                        page: Some(page),
                    })
                });
                // SAFETY: WKWindowFeatures properties, on the main thread.
                let size = unsafe { (features.width(), features.height()) };
                let points = |side: Option<Retained<NSNumber>>| side.map(|side| side.floatValue());
                let window = NewWindow::new((points(size.0), points(size.1)), opened);
                let _ = self.ivars().events.send(HostEvent::Opened(Rc::new(window)));
                return Some(view);
            }
            Opens::Here => {
                // SAFETY: a WKWebView method, on the main thread.
                unsafe { web_view.loadRequest(&request) };
                return None;
            }
            Opens::Nothing => return None,
            Opens::Tab { background } => HostEvent::NewTab { url, background },
            Opens::Elsewhere => HostEvent::OpenElsewhere(url),
        };
        let _ = self.ivars().events.send(event);
        None
    }

    fn ask(
        &self,
        kind: DialogKind,
        message: &NSString,
        default_value: Option<&NSString>,
        answer: Waiting,
    ) {
        if let Some(before) = self.ivars().dialog.replace(Some(answer)) {
            before.answer(false, None);
        }
        let _ = self.ivars().events.send(HostEvent::Dialog(Dialog {
            kind,
            message: message.to_string(),
            default_value: default_value.map(ToString::to_string).unwrap_or_default(),
        }));
    }

    fn answer_dialog(&self, accept: bool, text: Option<&str>) {
        // Taken first: the page may ask again before the answer returns.
        let waiting = self.ivars().dialog.take();
        if let Some(waiting) = waiting {
            waiting.answer(accept, text);
        }
    }

    fn failed(&self, web_view: &WKWebView, error: &NSError) {
        let domain = error.domain().to_string();
        let code = error.code();
        if domain == "WebKitErrorDomain" && code == POLICY_CHANGE {
            return;
        }
        let description = error.localizedDescription().to_string();
        let failure = match domain.as_str() {
            "NSURLErrorDomain" => match Failure::from_url_error(code as i64, &description) {
                Some(failure) => failure,
                None => return,
            },
            _ => Failure::Other(description),
        };
        // The address that failed, which the web view's own `URL` may not
        // be yet for a load that never started.
        // SAFETY: `userInfo` is an NSError property; the failing URL's key
        // holds an NSURL when it is there.
        let failing: Option<Retained<AnyObject>> = unsafe {
            msg_send![&*error.userInfo(), objectForKey: &*NSString::from_str("NSErrorFailingURLKey")]
        };
        let url = match failing
            .as_deref()
            .and_then(AnyObject::downcast_ref::<NSURL>)
        {
            Some(url) => url_string(Some(url)),
            // SAFETY: `URL` is a WKWebView property, read on the main thread.
            None => url_string(unsafe { web_view.URL() }.as_deref()),
        };
        self.ivars()
            .site
            .failed(&self.ivars().events, &url, failure);
    }
}

/// What on the page asks for `action`.
fn asked_by(action: &WKNavigationAction) -> By {
    // SAFETY: WKNavigationAction properties, read on the main thread.
    let (kind, keys, buttons) = unsafe {
        let buttons = action.buttonNumber();
        (action.navigationType(), action.modifierFlags(), buttons)
    };
    match kind {
        WKNavigationType::FormSubmitted | WKNavigationType::FormResubmitted => By::Form,
        WKNavigationType::LinkActivated => By::link(
            keys.contains(NSEventModifierFlags::Command),
            // A mask, as AppKit's `pressedMouseButtons` is.
            buttons & (1 << 2) != 0,
            keys.contains(NSEventModifierFlags::Shift),
        ),
        // WebKit says nothing apart for `window.open` with a `popup` alone and
        // with no features, so each is taken for a window.
        _ => By::Script,
    }
}

/// Where tern's scripts run, which no page sees.
fn own_world(mtm: MainThreadMarker) -> Retained<WKContentWorld> {
    // SAFETY: a WKContentWorld class method, on the main thread.
    unsafe { WKContentWorld::worldWithName(&NSString::from_str("tern"), mtm) }
}

/// What a web view in no window needs to know for what it `shows`. A window its
/// page opens gets the same from WebKit, with what watches the cookies.
fn configuration(shows: Shows, mtm: MainThreadMarker) -> Retained<WKWebViewConfiguration> {
    // SAFETY: a new configuration, on the main thread, which copies the name it
    // is given and keeps the store.
    let configuration = unsafe {
        let configuration = WKWebViewConfiguration::new(mtm);
        configuration
            .setApplicationNameForUserAgent(Some(&NSString::from_str(&application_name())));
        // Else a page opens windows and tabs that nobody pressed for.
        configuration
            .preferences()
            .setJavaScriptCanOpenWindowsAutomatically(false);
        let data = match shows.storage() {
            Storage::Shared(id) => store(id, mtm),
            Storage::None => None,
        };
        configuration.setWebsiteDataStore(
            &data.unwrap_or_else(|| WKWebsiteDataStore::nonPersistentDataStore(mtm)),
        );
        configuration
    };
    if matches!(shows, Shows::Tab(_)) {
        cookies::watch(&configuration, &own_world(mtm), mtm);
    }
    configuration
}

/// The web view of a page for what it `shows`, in no window yet.
pub fn page_view(shows: Shows, mtm: MainThreadMarker) -> Retained<WKWebView> {
    PageView::new(&configuration(shows, mtm), shows, mtm).into_super()
}

/// What answers a page as its tab does, reporting to `events`. A web view does
/// not keep it.
pub fn page_delegate(
    events: HostEvents,
    mtm: MainThreadMarker,
) -> Retained<ProtocolObject<dyn WKUIDelegate>> {
    let presses = Rc::default();
    ProtocolObject::from_retained(Delegate::new(
        events,
        Shows::Unseen,
        From::Tab,
        presses,
        mtm,
    ))
}

impl MacWebView {
    /// A web view for `window`, with the handle that shows it there, or
    /// none when this is not the main thread or the window cannot show it.
    pub fn open(
        window: &mut Window,
        cx: &mut App,
        events: HostEvents,
        shows: Shows,
    ) -> Option<(Self, NativeView)> {
        let mtm = MainThreadMarker::new()?;
        if let Shows::Tab(Profile::Named(_)) = shows
            && !super::supports_named()
        {
            return None;
        }
        let made = Self::new(
            &configuration(shows, mtm),
            events.clone(),
            shows,
            From::Tab,
            mtm,
        );
        let page = made.page(window, cx)?;
        let _ = events.send(HostEvent::Ready);
        Some((made, page))
    }

    /// A web view in no window yet, which reports to `events` already.
    fn new(
        configuration: &WKWebViewConfiguration,
        events: HostEvents,
        shows: Shows,
        from: From,
        mtm: MainThreadMarker,
    ) -> Self {
        let view = PageView::new(configuration, shows, mtm);
        let presses = view.ivars().presses.clone();
        let delegate = Delegate::new(events, shows, from, presses, mtm);
        // SAFETY: WKWebView methods taking the delegate, which `MacWebView`
        // keeps alive as long as the web view, and booleans. WebKit holds
        // its delegates weakly.
        unsafe {
            view.setNavigationDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            view.setUIDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            view.setAllowsBackForwardNavigationGestures(true);
        }
        // Safari's Web Inspector can open the page, as a browser's dev tools,
        // on macOS 13.3 and later.
        let inspectable = objc2::sel!(setInspectable:);
        if view.respondsToSelector(inspectable) {
            // SAFETY: the web view answers `setInspectable:`, which takes a
            // BOOL.
            unsafe { view.setInspectable(true) };
        }
        for key in OBSERVED {
            // SAFETY: the delegate observes the web view's KVO-compliant
            // properties with no context, and `Drop` removes each before
            // either goes.
            unsafe {
                view.addObserver_forKeyPath_options_context(
                    &delegate,
                    &NSString::from_str(key),
                    NSKeyValueObservingOptions::New,
                    std::ptr::null_mut(),
                );
            }
        }
        Self {
            view,
            delegate,
            world: own_world(mtm),
        }
    }

    /// A tab's, for `tests/mac_web_view.rs`, which puts it in a window itself.
    pub fn in_no_window(events: HostEvents, mtm: MainThreadMarker) -> Self {
        let shows = Shows::Unseen;
        Self::new(&configuration(shows, mtm), events, shows, From::Tab, mtm)
    }

    pub fn page_view(&self) -> &WKWebView {
        &self.view
    }

    /// Puts it in `window`, once, which gives the handle that shows it there.
    fn page(&self, window: &mut Window, cx: &mut App) -> Option<NativeView> {
        // SAFETY: `view` is a live NSView in no view hierarchy. GPUI retains
        // it and decides its frame, whether it is hidden and its order from
        // here on, which nothing here touches again.
        unsafe { NativeView::new(NonNull::from(&*self.view).cast(), window, cx) }.ok()
    }
}

impl WebView for MacWebView {
    // The window places, shows and focuses the page where the tab paints
    // its `NativeView`.
    fn set_frame(&mut self, _: Frame) {}

    fn set_visible(&mut self, _: bool) {}

    fn set_dark(&mut self, dark: bool) {
        let name = NSString::from_str(if dark {
            "NSAppearanceNameDarkAqua"
        } else {
            "NSAppearanceNameAqua"
        });
        let class: &AnyClass = class!(NSAppearance);
        // SAFETY: `appearanceNamed:` is an NSAppearance class method taking
        // an NSString and returning an autoreleased appearance or nil, and
        // `setAppearance:` an NSView method taking one or nil.
        unsafe {
            let appearance: *mut AnyObject = msg_send![class, appearanceNamed: &*name];
            let _: () = msg_send![&*self.view, setAppearance: appearance];
        }
    }

    fn load(&mut self, target: &Target) {
        self.delegate.ivars().stays.set(false);
        match target {
            Target::Web(url) => {
                *self.delegate.ivars().file_root.borrow_mut() = None;
                let Some(url) = NSURL::URLWithString(&NSString::from_str(url)) else {
                    let failure = Failure::Other("The address is not valid.".into());
                    let url = url.clone();
                    let _ = self
                        .delegate
                        .ivars()
                        .events
                        .send(HostEvent::Failed { url, failure });
                    return;
                };
                // SAFETY: `loadRequest:` is a WKWebView method, on the main
                // thread.
                unsafe {
                    self.view.loadRequest(&NSURLRequest::requestWithURL(&url));
                }
            }
            Target::File { path, root } => {
                *self.delegate.ivars().file_root.borrow_mut() = Some(root.clone());
                let file = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
                let folder = NSURL::fileURLWithPath_isDirectory(
                    &NSString::from_str(&root.to_string_lossy()),
                    true,
                );
                // SAFETY: `loadFileURL:allowingReadAccessToURL:` is a
                // WKWebView method taking two file URLs, on the main thread.
                unsafe {
                    self.view
                        .loadFileURL_allowingReadAccessToURL(&file, &folder);
                }
            }
        }
    }

    fn load_page(&mut self, html: &str) {
        *self.delegate.ivars().file_root.borrow_mut() = None;
        self.delegate.ivars().stays.set(true);
        let address = NSURL::URLWithString(&NSString::from_str(PAGE_URL));
        // SAFETY: a WKWebView method taking the page and its address, on the
        // main thread.
        unsafe {
            self.view
                .loadHTMLString_baseURL(&NSString::from_str(html), address.as_deref());
        }
    }

    fn go_back(&mut self) {
        // SAFETY: a WKWebView method, on the main thread.
        unsafe {
            self.view.goBack();
        }
    }

    fn go_forward(&mut self) {
        // SAFETY: a WKWebView method, on the main thread.
        unsafe {
            self.view.goForward();
        }
    }

    fn reload(&mut self) {
        // SAFETY: a WKWebView method, on the main thread.
        unsafe {
            self.view.reload();
        }
    }

    fn stop(&mut self) {
        // SAFETY: a WKWebView method, on the main thread.
        unsafe { self.view.stopLoading() }
    }

    fn find(&mut self, find: &Find, marks: &Marks) {
        let script = NSString::from_str(&find::script(find, marks));
        let events = self.delegate.ivars().events.clone();
        let answer = RcBlock::new(move |result: *mut AnyObject, _error: *mut NSError| {
            // SAFETY: WebKit passes the script's result, an NSString for
            // the JSON it returns, or nil, alive for the call.
            let result = unsafe { result.as_ref() };
            let found = result
                .and_then(AnyObject::downcast_ref::<NSString>)
                .and_then(|text| find::parse(&text.to_string()));
            let _ = events.send(HostEvent::Found(found));
        });
        // SAFETY: `evaluateJavaScript:completionHandler:` is a WKWebView
        // method taking a script and a block WebKit copies, on the main
        // thread.
        unsafe {
            self.view
                .evaluateJavaScript_completionHandler(&script, Some(&answer));
        }
    }

    // The page's room over its size gives the scale.
    fn set_viewport(&mut self, size: Option<(u32, u32)>, _: f64) {
        self.view.set_size(size);
    }

    fn share_wheel(&mut self, wheel: Option<SharedWheel>) {
        let events = self.delegate.ivars().events.clone();
        *self.view.ivars().wheel.borrow_mut() = wheel.map(|wheel| (wheel, events));
    }

    fn point(&mut self, pointer: Pointer) {
        let Some(window) = self.view.window() else {
            return;
        };
        // The web view measures itself in the page's points.
        let at = NSPoint::new(pointer.at.0.into(), pointer.at.1.into());
        let (kind, pressure) = match pointer.does {
            Does::Press => (NSEventType::LeftMouseDown, 1.),
            Does::Drag => (NSEventType::LeftMouseDragged, 1.),
            Does::Release => (NSEventType::LeftMouseUp, 0.),
        };
        let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            self.view.convertPoint_toView(at, None),
            modifier_flags(pointer.keys),
            NSProcessInfo::processInfo().systemUptime(),
            window.windowNumber(),
            None,
            0,
            pointer.clicks as isize,
            pressure,
        );
        let Some(event) = event else {
            return;
        };
        match pointer.does {
            Does::Press => self.view.mouseDown(&event),
            Does::Drag => self.view.mouseDragged(&event),
            Does::Release => self.view.mouseUp(&event),
        }
    }

    fn evaluate(&mut self, script: &str, world: World, answer: Answer<String>) {
        let presses = self.delegate.ivars().presses.clone();
        let counts = presses.starts(world, Instant::now());
        let world = match world {
            // SAFETY: a WKContentWorld class method, on the main thread.
            World::Page => unsafe { WKContentWorld::pageWorld(self.delegate.mtm()) },
            World::Tern | World::Touch | World::Press => self.world.clone(),
        };
        let answer = Cell::new(Some(answer));
        let answered = RcBlock::new(move |result: *mut AnyObject, error: *mut NSError| {
            if counts {
                presses.ended(Instant::now());
            }
            let Some(answer) = answer.take() else {
                return;
            };
            // SAFETY: WebKit passes the function's result, an NSString for the
            // text it returns, or nil, and an error or nil, alive for the call.
            let (result, error) = unsafe { (result.as_ref(), error.as_ref()) };
            let said = match (result.and_then(AnyObject::downcast_ref::<NSString>), error) {
                (Some(text), None) => Ok(text.to_string()),
                (_, Some(error)) => Err(script_error(error)),
                (None, None) => Err("The page answered nothing.".to_owned()),
            };
            let _ = answer.send(said);
        });
        // SAFETY: a WKWebView method taking a function's body, no arguments, no
        // frame for the main one, a world and a block WebKit copies, on the
        // main thread.
        unsafe {
            self.view
                .callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
                    &NSString::from_str(script),
                    None,
                    None,
                    &world,
                    Some(&answered),
                );
        }
    }

    fn picture(&mut self, detail: Detail, answer: Answer<Screenshot>) {
        let size = self.view.bounds().size;
        if size.width < 1. || size.height < 1. {
            let _ = answer.send(Err("The tab has no size yet.".to_owned()));
            return;
        }
        // SAFETY: WKSnapshotConfiguration's initializer and its width, in
        // points, on the main thread.
        let configuration = unsafe {
            let configuration = WKSnapshotConfiguration::new(self.delegate.mtm());
            // A width in points gets as many pixels as the screen has for them.
            let scale = self
                .view
                .window()
                .map_or(1., |window| window.backingScaleFactor());
            let width = match detail {
                Detail::Full => None,
                Detail::Capped => {
                    let longest = size.width.max(size.height) * scale;
                    let shrink = (f64::from(PICTURE) / longest).min(1.);
                    Some((size.width * shrink).floor().max(1.))
                }
                Detail::Css => Some(size.width / scale),
            };
            if let Some(width) = width {
                configuration.setSnapshotWidth(Some(&NSNumber::new_f64(width)));
            }
            configuration
        };
        let answer = Cell::new(Some(answer));
        let taken = RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
            let Some(answer) = answer.take() else {
                return;
            };
            // SAFETY: WebKit passes the picture or nil, and an error or nil,
            // alive for the call.
            let (image, error) = unsafe { (image.as_ref(), error.as_ref()) };
            let _ = answer.send(match (image, error) {
                (Some(image), None) => {
                    png(image).ok_or_else(|| "The picture could not be read.".to_owned())
                }
                (_, Some(error)) => Err(error.localizedDescription().to_string()),
                (None, None) => Err("The page gave no picture.".to_owned()),
            });
        });
        // SAFETY: a WKWebView method taking a configuration and a block WebKit
        // copies, on the main thread.
        unsafe {
            self.view
                .takeSnapshotWithConfiguration_completionHandler(Some(&configuration), &taken);
        }
    }

    fn still(&mut self, part: Frame, answer: Answer<Still>) {
        // Past where the page is laid out WebKit draws nothing: the web view
        // measures itself in the page's points.
        let laid = self.view.frame().size;
        let part = Frame {
            width: part.width.min(laid.width as f32 - part.x),
            height: part.height.min(laid.height as f32 - part.y),
            ..part
        };
        if part.is_empty() {
            let _ = answer.send(Err("The page is not laid out there.".to_owned()));
            return;
        }
        // SAFETY: WKSnapshotConfiguration's initializer and properties, on the
        // main thread.
        let configuration = unsafe {
            let configuration = WKSnapshotConfiguration::new(self.delegate.mtm());
            configuration.setRect(NSRect::new(
                NSPoint::new(part.x.into(), part.y.into()),
                NSSize::new(part.width.into(), part.height.into()),
            ));
            // What shows already, rather than what the page draws next.
            configuration.setAfterScreenUpdates(false);
            configuration
        };
        let answer = Cell::new(Some(answer));
        let taken = RcBlock::new(move |image: *mut NSImage, _: *mut NSError| {
            let Some(answer) = answer.take() else {
                return;
            };
            // SAFETY: WebKit passes the picture or nil, alive for the call.
            let image = unsafe { image.as_ref() };
            let _ = answer.send(
                image
                    .and_then(|image| pixels(image, part))
                    .ok_or_else(|| "The page gave no picture.".to_owned()),
            );
        });
        // SAFETY: a WKWebView method taking a configuration and a block WebKit
        // copies, on the main thread.
        unsafe {
            self.view
                .takeSnapshotWithConfiguration_completionHandler(Some(&configuration), &taken);
        }
    }

    fn presented(&mut self, answer: Answer<()>) {
        // A web view draws in a process of its own, and what it drew shows a
        // frame or two later. A picture taken after the screen updates is
        // ready once it shows; one point of it is enough.
        // SAFETY: WKSnapshotConfiguration's initializer and properties, on the
        // main thread.
        let configuration = unsafe {
            let configuration = WKSnapshotConfiguration::new(self.delegate.mtm());
            configuration.setRect(NSRect::new(NSPoint::new(0., 0.), NSSize::new(1., 1.)));
            configuration.setAfterScreenUpdates(true);
            configuration
        };
        let answer = Cell::new(Some(answer));
        let taken = RcBlock::new(move |_: *mut NSImage, _: *mut NSError| {
            if let Some(answer) = answer.take() {
                let _ = answer.send(Ok(()));
            }
        });
        // SAFETY: a WKWebView method taking a configuration and a block WebKit
        // copies, on the main thread.
        unsafe {
            self.view
                .takeSnapshotWithConfiguration_completionHandler(Some(&configuration), &taken);
        }
    }

    fn answer_dialog(&mut self, accept: bool, text: Option<&str>) {
        self.delegate.answer_dialog(accept, text);
    }

    fn focus(&mut self) {}

    fn blur(&mut self) {}

    fn edit(&mut self, edit: Edit) {
        let view = &*self.view;
        let none = std::ptr::null::<AnyObject>();
        // SAFETY: WKWebView's responder actions, each taking a sender, which
        // may be nil, and NSResponder's `undoManager`, whose `canUndo`,
        // `undo`, `canRedo` and `redo` take nothing, on the main thread.
        unsafe {
            match edit {
                Edit::Cut => msg_send![view, cut: none],
                Edit::Copy => msg_send![view, copy: none],
                Edit::Paste => msg_send![view, paste: none],
                Edit::SelectAll => msg_send![view, selectAll: none],
                Edit::Undo | Edit::Redo => {
                    // WebKit keeps a field's typing on the web view's own
                    // undo manager.
                    let manager: Option<Retained<AnyObject>> = msg_send![view, undoManager];
                    let Some(manager) = manager else {
                        return;
                    };
                    if edit == Edit::Undo {
                        let can: bool = msg_send![&*manager, canUndo];
                        if can {
                            let _: () = msg_send![&*manager, undo];
                        }
                    } else {
                        let can: bool = msg_send![&*manager, canRedo];
                        if can {
                            let _: () = msg_send![&*manager, redo];
                        }
                    }
                }
            }
        }
    }
}

impl Drop for MacWebView {
    fn drop(&mut self) {
        self.delegate.ivars().site.leave();
        self.delegate.answer_dialog(false, None);
        for key in OBSERVED {
            // SAFETY: `open` added the delegate as an observer of each key,
            // once.
            unsafe {
                self.view
                    .removeObserver_forKeyPath(&self.delegate, &NSString::from_str(key));
            }
        }
        // SAFETY: WKWebView methods, on the main thread: the delegates go
        // first so nothing reports to a tab that is gone, then the load.
        // The window takes the web view off itself when the tab's
        // `NativeView` goes.
        unsafe {
            self.view.setNavigationDelegate(None);
            self.view.setUIDelegate(None);
            self.view.stopLoading();
        }
    }
}

/// `image` as a PNG, in base64.
fn png(image: &NSImage) -> Option<Screenshot> {
    let bitmap = NSBitmapImageRep::imageRepWithData(&*image.TIFFRepresentation()?)?;
    // SAFETY: an NSBitmapImageRep method, with no properties.
    let png = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }?;
    Some(Screenshot {
        data: STANDARD.encode(png.to_vec()),
        width: u32::try_from(bitmap.pixelsWide()).ok()?,
        height: u32::try_from(bitmap.pixelsHigh()).ok()?,
    })
}

/// The pixels of `image`, of `part` of the page, in the order GPUI's images
/// have them.
fn pixels(image: &NSImage, part: Frame) -> Option<Still> {
    // SAFETY: an NSImage method that takes no rect, context or hints.
    let image =
        unsafe { image.CGImageForProposedRect_context_hints(std::ptr::null_mut(), None, None) }?;
    let (width, height) = (CGImage::width(Some(&image)), CGImage::height(Some(&image)));
    let mut pixels = vec![0u8; width * height * 4];
    let space = CGImage::color_space(Some(&image))?;
    let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
    // SAFETY: `pixels` holds `height` rows of `width * 4` bytes and outlives
    // the context, which is dropped at the end of this block.
    unsafe {
        let context = CGBitmapContextCreate(
            pixels.as_mut_ptr().cast(),
            width,
            height,
            8,
            width * 4,
            Some(&space),
            info,
        )?;
        let whole = NSRect::new(
            NSPoint::new(0., 0.),
            NSSize::new(width as f64, height as f64),
        );
        CGContext::draw_image(Some(&context), whole, Some(&image));
    }
    Some(Still {
        width: u32::try_from(width).ok()?,
        height: u32::try_from(height).ok()?,
        pixels,
        part,
    })
}

/// Why a script did not run: what it threw, when WebKit says.
fn script_error(error: &NSError) -> String {
    let thrown = error
        .userInfo()
        .objectForKey(&NSString::from_str("WKJavaScriptExceptionMessage"))
        .and_then(|message| message.downcast::<NSString>().ok());
    match thrown {
        Some(message) => message.to_string(),
        None => error.localizedDescription().to_string(),
    }
}

/// What the web view shows now.
fn navigation(web_view: &WKWebView) -> Navigation {
    // SAFETY: WKWebView properties, read on the main thread KVO notifies on
    // for changes WebKit makes.
    unsafe {
        Navigation {
            url: web_view
                .URL()
                .map(|url| url_string(Some(&url)))
                .filter(|url| !url.is_empty()),
            title: web_view
                .title()
                .map(|title| title.to_string())
                .unwrap_or_default(),
            loading: web_view.isLoading(),
            progress: web_view.estimatedProgress(),
            can_go_back: web_view.canGoBack(),
            can_go_forward: web_view.canGoForward(),
        }
    }
}

fn url_string(url: Option<&NSURL>) -> String {
    url.and_then(NSURL::absoluteString)
        .map(|url| url.to_string())
        .unwrap_or_default()
}

/// The name the web view puts at the end of its user agent: Safari's, as
/// browsers built on WebKit give. Without it sites such as Google take the
/// page for an old browser and serve their plain version.
fn application_name() -> String {
    let version = NSBundle::bundleWithPath(&NSString::from_str("/Applications/Safari.app"))
        .and_then(|safari| {
            safari.objectForInfoDictionaryKey(&NSString::from_str("CFBundleShortVersionString"))
        })
        .and_then(|version| version.downcast::<NSString>().ok())
        .map(|version| version.to_string())
        .unwrap_or_else(|| SAFARI_VERSION.to_owned());
    format!("Version/{version} Safari/605.1.15")
}
