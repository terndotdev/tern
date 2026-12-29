//! Says in a page's own console that WebKit held back the cookies of another
//! site from a frame of it, which looks like a mistake of the page's and is
//! none (docs/browser-sign-in.md).
//!
//! WebKit tells an app nothing of this, so it is put together from what it does
//! tell: a frame has no access to its cookies, there is one that it would get
//! otherwise, and it is of another site than the page. Where one of them is not
//! known nothing is said, which leaves out:
//!
//! - A cookie that another site sets from inside a page. WebKit drops it, and
//!   takes `Set-Cookie` out of the answers it shows an app.
//! - A request of a script. Whether it asked for cookies (`credentials`) can
//!   only be seen from the page's own functions, which stay as they are.
//!
//! The frame asks from tern's world, and writes the line itself when it gets
//! one. So a page sees neither the script nor what it leaves behind, its own
//! `console` is not called, and tern runs no script in it, which WebKit would
//! take for a person's press.

use std::cell::Cell;
use std::ptr::{NonNull, null_mut};
use std::rc::Rc;

use block2::{DynBlock, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_foundation::{NSArray, NSHTTPCookie, NSSet, NSString};
use objc2_web_kit::{
    WKContentWorld, WKScriptMessage, WKScriptMessageHandlerWithReply, WKUserContentController,
    WKUserScript, WKUserScriptInjectionTime, WKWebView, WKWebViewConfiguration,
    WKWebsiteDataRecord, WKWebsiteDataStore, WKWebsiteDataTypeCookies,
};
use url::Url;

use super::Delegate;

/// What a frame without its cookies calls, in tern's world alone.
const HANDLER: &str = "ternCookies";

/// Runs in every frame. A frame of another site is told that it has no access,
/// and so is one whose port or subdomain alone is another, which WebKit gives
/// its cookies all the same. The frame hears a line or, as for any question an
/// app leaves unanswered, an error.
const WATCH: &str = "if (window !== top) document.hasStorageAccess().then(async (has) => {
  if (has) return;
  const above = location.ancestorOrigins;
  const asked = JSON.stringify([location.href, above[above.length - 1]]);
  console.warn(await webkit.messageHandlers.ternCookies.postMessage(asked));
}).catch(() => {});";

/// Watches the frames of the pages shown with `configuration`, which must be a
/// new one: a controller that has a handler raises for another of the same name.
/// `world` is tern's.
pub(super) fn watch(
    configuration: &WKWebViewConfiguration,
    world: &WKContentWorld,
    mtm: MainThreadMarker,
) {
    let watcher: Retained<Watcher> = {
        let this = Watcher::alloc(mtm).set_ivars(());
        // SAFETY: `init` is NSObject's initializer, which `Watcher` keeps.
        unsafe { msg_send![super(this), init] }
    };
    // SAFETY: methods of the configuration's controller and WKUserScript's
    // initializer, on the main thread. The controller has no other handler of
    // the name, and it keeps the watcher, which keeps nothing.
    unsafe {
        let scripts = configuration.userContentController();
        scripts.addScriptMessageHandlerWithReply_contentWorld_name(
            ProtocolObject::from_ref(&*watcher),
            world,
            &NSString::from_str(HANDLER),
        );
        scripts.addUserScript(
            &WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
                WKUserScript::alloc(mtm),
                &NSString::from_str(WATCH),
                WKUserScriptInjectionTime::AtDocumentStart,
                false,
                world,
            ),
        );
    }
}

type Reply = dyn Fn(*mut AnyObject, *mut NSString);

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and `Watcher`
    // implements no `dealloc`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "TernPreviewCookieWatcher"]
    struct Watcher;

    // SAFETY: Watcher inherits NSObject's implementation of the protocol and
    // overrides none of its methods.
    unsafe impl NSObjectProtocol for Watcher {}

    // SAFETY: the signature is the protocol's, as objc2-web-kit declares it.
    unsafe impl WKScriptMessageHandlerWithReply for Watcher {
        #[unsafe(method(userContentController:didReceiveScriptMessage:replyHandler:))]
        fn heard(
            &self,
            _: &WKUserContentController,
            message: &WKScriptMessage,
            reply: &DynBlock<Reply>,
        ) {
            if let Some(question) = Question::read(message, reply) {
                question.look_for_cookie();
            }
        }
    }
);

/// A frame that has no access to its cookies, and waits for the line to write.
#[derive(Clone)]
struct Question {
    frame: Frame,
    /// Whether another frame of the page got a line.
    told: Rc<Cell<bool>>,
    store: Retained<WKWebsiteDataStore>,
    reply: RcBlock<Reply>,
}

impl Question {
    fn read(message: &WKScriptMessage, reply: &DynBlock<Reply>) -> Option<Self> {
        // SAFETY: WKScriptMessage properties, read on the main thread WebKit
        // calls this on.
        let (body, view) = unsafe { (message.body(), message.webView()?) };
        let frame = Frame::read(&body.downcast_ref::<NSString>()?.to_string())?;
        Some(Self {
            frame,
            told: told(&view)?,
            // SAFETY: WKWebView and WKWebViewConfiguration properties, on the
            // main thread.
            store: unsafe { view.configuration().websiteDataStore() },
            reply: reply.copy(),
        })
    }

    /// Goes on when there is a cookie that the frame would get.
    fn look_for_cookie(self) {
        if self.told.get() {
            return;
        }
        // SAFETY: a WKWebsiteDataStore property, on the main thread.
        let cookies = unsafe { self.store.httpCookieStore() };
        let found = RcBlock::new(move |cookies: NonNull<NSArray<NSHTTPCookie>>| {
            // SAFETY: WebKit passes an array, alive for the call.
            let mut cookies = unsafe { cookies.as_ref() }.iter();
            if cookies.any(|cookie| self.frame.gets(&Cookie::of(&cookie))) {
                self.clone().look_for_site();
            }
        });
        // SAFETY: a WKHTTPCookieStore method taking a block WebKit copies, on
        // the main thread.
        unsafe { cookies.getAllCookies(&found) };
    }

    /// Answers when the frame is of another site than its page. Where the site
    /// in the name of a host starts is a long list, which WebKit has: it names
    /// what it keeps by site.
    fn look_for_site(self) {
        // SAFETY: a constant of WebKit's.
        let kinds = NSSet::from_slice(&[unsafe { WKWebsiteDataTypeCookies }]);
        let store = self.store.clone();
        let found = RcBlock::new(move |records: NonNull<NSArray<WKWebsiteDataRecord>>| {
            // SAFETY: WebKit passes an array, alive for the call, and
            // `displayName` is a property of what is in it.
            let crosses = unsafe {
                let mut sites = records.as_ref().iter().map(|record| record.displayName());
                sites.any(|site| self.frame.crosses(&site.to_string()))
            };
            if crosses && !self.told.replace(true) {
                let line = NSString::from_str(&self.frame.line());
                let line = Retained::as_ptr(&line).cast_mut().cast::<AnyObject>();
                self.reply.call((line, null_mut()));
            }
        });
        // SAFETY: a WKWebsiteDataStore method taking a set of its constants and
        // a block WebKit copies, on the main thread.
        unsafe { store.fetchDataRecordsOfTypes_completionHandler(&kinds, &found) };
    }
}

/// Whether the page `view` shows was told, which its delegate begins anew for
/// each.
fn told(view: &WKWebView) -> Option<Rc<Cell<bool>>> {
    // SAFETY: a WKWebView property, on the main thread.
    let delegate = unsafe { view.navigationDelegate() }?;
    let delegate: &AnyObject = (*delegate).as_ref();
    let delegate = delegate.downcast_ref::<Delegate>()?;
    Some(delegate.ivars().told_of_cookies.borrow().clone())
}

/// What decides whether a cookie goes with a request.
struct Cookie {
    /// Starts with a dot when it goes to the subdomains as well.
    domain: String,
    path: String,
    secure: bool,
    /// It asks to stay within its site (`SameSite=Lax` or `Strict`), or within
    /// the pages of one (`Partitioned`). WebKit takes one that says nothing for
    /// `None`, and tells an app the same, where Chromium takes it for `Lax`.
    stays: bool,
}

impl Cookie {
    fn of(cookie: &NSHTTPCookie) -> Self {
        let policy = cookie.sameSitePolicy().map(|policy| policy.to_string());
        // Foundation has no name for this one, only the property.
        let partition = cookie
            .properties()
            .and_then(|all| all.objectForKey(&NSString::from_str("StoragePartition")));
        Self {
            domain: cookie.domain().to_string(),
            path: cookie.path().to_string(),
            secure: cookie.isSecure(),
            stays: partition.is_some() || matches!(policy.as_deref(), Some("lax" | "strict")),
        }
    }
}

/// A frame that has no access to its cookies.
#[derive(Clone)]
struct Frame {
    url: Url,
    /// The origin of the page it is in, however deep.
    page: String,
}

impl Frame {
    fn read(said: &str) -> Option<Self> {
        let (url, page): (String, String) = serde_json::from_str(said).ok()?;
        let url = Url::parse(&url).ok()?;
        Some(Self { url, page })
    }

    /// Whether `cookie` would go with it if other sites' did. Without `Secure`
    /// Chromium holds one back as well, so it is not worth a word.
    fn gets(&self, cookie: &Cookie) -> bool {
        let Some(host) = self.url.host_str() else {
            return false;
        };
        let to_host = match cookie.domain.strip_prefix('.') {
            Some(domain) => within(host, domain),
            None => host == cookie.domain,
        };
        let path = self.url.path();
        let to_path = path.strip_prefix(&cookie.path).is_some_and(|rest| {
            rest.is_empty() || rest.starts_with('/') || cookie.path.ends_with('/')
        });
        cookie.secure && self.url.scheme() == "https" && !cookie.stays && to_host && to_path
    }

    /// Whether it is of `site`, and its page is not.
    fn crosses(&self, site: &str) -> bool {
        let page = Url::parse(&self.page).ok();
        let page = page.as_ref().and_then(Url::host_str);
        self.url.host_str().is_some_and(|host| within(host, site))
            && page.is_some_and(|page| !within(page, site))
    }

    fn line(&self) -> String {
        format!(
            "WebKit held back the cookies of {} from its frame, as it does on macOS with every \
             site other than the page's, in requests too. So does Safari. Cookies set with \
             SameSite=None; Secure; Partitioned come through.",
            self.url.host_str().unwrap_or_default(),
        )
    }
}

/// `host` is `domain` or a subdomain of it.
fn within(host: &str, domain: &str) -> bool {
    host.strip_suffix(domain)
        .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(url: &str, page: &str) -> Frame {
        let said = serde_json::json!([url, page]).to_string();
        Frame::read(&said).expect("a frame says where it is")
    }

    fn cookie(domain: &str, path: &str) -> Cookie {
        Cookie {
            domain: domain.into(),
            path: path.into(),
            secure: true,
            stays: false,
        }
    }

    #[test]
    fn only_a_cookie_the_frame_would_get_counts() {
        let sign_in = frame(
            "https://sso.example.com/login/form",
            "http://localhost:3000",
        );
        for (domain, path) in [
            ("sso.example.com", "/"),
            (".example.com", "/login"),
            (".sso.example.com", "/login/"),
        ] {
            assert!(sign_in.gets(&cookie(domain, path)), "{domain}{path}");
        }
        for (domain, path) in [
            ("example.com", "/"),
            (".ample.com", "/"),
            ("other.example.com", "/"),
            ("sso.example.com", "/log"),
            ("sso.example.com", "/api"),
        ] {
            assert!(!sign_in.gets(&cookie(domain, path)), "{domain}{path}");
        }
        let stays = Cookie {
            stays: true,
            ..cookie("sso.example.com", "/")
        };
        let plain = Cookie {
            secure: false,
            ..cookie("sso.example.com", "/")
        };
        assert!(!sign_in.gets(&stays) && !sign_in.gets(&plain));
        let over_http = frame("http://sso.example.com/login", "http://localhost:3000");
        assert!(!over_http.gets(&cookie("sso.example.com", "/")));
    }

    #[test]
    fn a_frame_of_the_pages_own_site_crosses_none() {
        let api = "https://api.example.co.uk/frame";
        let crosses = |page, site| frame(api, page).crosses(site);
        assert!(crosses("http://localhost:3000", "example.co.uk"));
        assert!(crosses("https://myexample.co.uk", "example.co.uk"));
        assert!(!crosses("https://www.example.co.uk", "example.co.uk"));
        // The site of something else WebKit keeps.
        assert!(!crosses("http://localhost:3000", "example.com"));
        let ports = frame("https://localhost:4483/frame", "https://localhost:4482");
        assert!(!ports.crosses("localhost"));
    }
}
