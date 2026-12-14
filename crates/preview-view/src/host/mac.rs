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

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::PathBuf;
use std::ptr::NonNull;

use block2::{DynBlock, RcBlock};
use gpui_kit::{App, NativeView, Window};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, class, define_class, msg_send};
use objc2_foundation::{
    NSBundle, NSDictionary, NSError, NSKeyValueObservingOptions,
    NSObjectNSKeyValueObserverRegistration, NSPoint, NSRect, NSSize, NSString, NSURL, NSURLRequest,
};
use objc2_web_kit::{
    WKNavigation, WKNavigationAction, WKNavigationActionPolicy, WKNavigationDelegate, WKUIDelegate,
    WKWebView, WKWebViewConfiguration, WKWindowFeatures,
};
use tern_preview::address::Target;
use tern_preview::failure::Failure;
use tern_preview::find::{self, Find, Marks};
use tern_preview::host::{Edit, Frame, HostEvent, HostEvents, Navigation, WebView};
use tern_preview::navigation::{Decision, decide};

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

pub struct MacWebView {
    view: Retained<WKWebView>,
    delegate: Retained<Delegate>,
}

struct State {
    events: HostEvents,
    /// The folder the file the tab loaded may read, none for a web page.
    file_root: RefCell<Option<PathBuf>>,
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
            let url = url_string(request.URL().as_deref());
            // A new window, from `target=_blank`, opens in the tab itself.
            // SAFETY: `isMainFrame` is a WKFrameInfo property.
            let main_frame = frame.is_none_or(|frame| unsafe { frame.isMainFrame() });
            let root = self.ivars().file_root.borrow().clone();
            let policy = match decide(&url, root.as_deref(), main_frame) {
                Decision::Allow => WKNavigationActionPolicy::Allow,
                Decision::OpenElsewhere => {
                    let _ = self.ivars().events.send(HostEvent::OpenElsewhere(url));
                    WKNavigationActionPolicy::Cancel
                }
                Decision::Block => WKNavigationActionPolicy::Cancel,
            };
            handler.call((policy,));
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
            let failure = Failure::Crashed;
            let _ = self.ivars().events.send(HostEvent::Failed { url, failure });
        }
    }

    // SAFETY: the signature is the protocol's, as objc2-web-kit declares it.
    unsafe impl WKUIDelegate for Delegate {
        #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn create_web_view(
            &self,
            web_view: &WKWebView,
            _configuration: &WKWebViewConfiguration,
            action: &WKNavigationAction,
            _features: &WKWindowFeatures,
        ) -> Option<Retained<WKWebView>> {
            // A page opens a window only as the tab: it loads there, past
            // the same rules, and no second web view is made.
            // SAFETY: `request` is a WKNavigationAction property, and
            // `loadRequest:` a WKWebView method, both on the main thread.
            unsafe {
                web_view.loadRequest(&action.request());
            }
            None
        }
    }

    impl Delegate {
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

impl Delegate {
    fn new(events: HostEvents, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(State {
            events,
            file_root: RefCell::new(None),
        });
        // SAFETY: `init` is NSObject's initializer, which `Delegate` keeps.
        unsafe { msg_send![super(this), init] }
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
        let _ = self.ivars().events.send(HostEvent::Failed { url, failure });
    }
}

impl MacWebView {
    /// A web view for `window`, with the handle that shows it there, or
    /// none when this is not the main thread or the window cannot show it.
    pub fn open(
        window: &mut Window,
        cx: &mut App,
        events: HostEvents,
    ) -> Option<(Self, NativeView)> {
        let mtm = MainThreadMarker::new()?;
        let delegate = Delegate::new(events.clone(), mtm);
        // SAFETY: WKWebView's designated initializer, run on a new web view
        // with a new configuration, on the main thread. The configuration
        // copies the name it is given.
        let view: Retained<WKWebView> = unsafe {
            let configuration = WKWebViewConfiguration::new(mtm);
            configuration
                .setApplicationNameForUserAgent(Some(&NSString::from_str(&application_name())));
            WKWebView::initWithFrame_configuration(
                WKWebView::alloc(mtm),
                rect(0., 0., 0., 0.),
                &configuration,
            )
        };
        // SAFETY: WKWebView methods taking the delegate, which `MacWebView`
        // keeps alive as long as the web view, and booleans. WebKit holds
        // its delegates weakly.
        unsafe {
            view.setNavigationDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            view.setUIDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            view.setAllowsBackForwardNavigationGestures(true);
            view.setAllowsMagnification(true);
        }
        // Safari's Web Inspector can open the page, as a browser's dev tools,
        // on macOS 13.3 and later.
        let inspectable = objc2::sel!(setInspectable:);
        if view.respondsToSelector(inspectable) {
            // SAFETY: the web view answers `setInspectable:`, which takes a
            // BOOL.
            unsafe { view.setInspectable(true) };
        }
        // SAFETY: `view` is a live NSView in no view hierarchy. GPUI retains
        // it and decides its frame, whether it is hidden and its order from
        // here on, which nothing here touches again.
        let page = unsafe { NativeView::new(NonNull::from(&*view).cast(), window, cx) }.ok()?;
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
        let _ = events.send(HostEvent::Ready);
        Some((Self { view, delegate }, page))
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

fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
}
