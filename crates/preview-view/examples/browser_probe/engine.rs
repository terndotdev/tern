//! What the probe changes of a platform's web view, all of it in this process
//! and none of it in tern: it lets the test site's own certificate through, and
//! gives a page a camera and a microphone that are made up, since a CI runner
//! has none to ask about.

#[cfg(target_os = "linux")]
pub use linux::{prepare, prepare_tab, version};
#[cfg(target_os = "macos")]
pub use mac::{prepare, prepare_tab, version};
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub use other::{prepare, prepare_tab, version};

/// WebView2 takes both from its environment, which the program that starts the
/// probe sets.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod other {
    use std::path::Path;

    pub fn prepare(_: bool) {}

    pub fn prepare_tab(_: Option<&Path>) {}

    /// None: a page is told WebView2's own.
    pub fn version() -> Option<String> {
        None
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::path::Path;

    use gtk::prelude::*;
    use webkit6::prelude::*;

    pub fn prepare(_: bool) {}

    /// Finds the tab's web view among GTK's windows, since tern keeps it to
    /// itself, and sets it up before it loads anything.
    pub fn prepare_tab(trust: Option<&Path>) {
        let certificate = trust.and_then(|file| {
            gtk::gio::TlsCertificate::from_file(file)
                .inspect_err(|error| eprintln!("Could not read the certificate: {error}"))
                .ok()
        });
        for view in gtk::Window::list_toplevels().iter().flat_map(views) {
            if let Some(settings) = WebViewExt::settings(&view) {
                settings.set_enable_mock_capture_devices(true);
            }
            if let (Some(certificate), Some(session)) = (&certificate, view.network_session()) {
                for host in ["localhost", "127.0.0.1"] {
                    session.allow_tls_certificate_for_host(certificate, host);
                }
            }
        }
    }

    fn views(widget: &gtk::Widget) -> Vec<webkit6::WebView> {
        if let Some(view) = widget.downcast_ref::<webkit6::WebView>() {
            return vec![view.clone()];
        }
        let mut found = Vec::new();
        let mut child = widget.first_child();
        while let Some(widget) = child {
            found.extend(views(&widget));
            child = widget.next_sibling();
        }
        found
    }

    pub fn version() -> Option<String> {
        let (major, minor, micro) = (
            webkit6::functions::major_version(),
            webkit6::functions::minor_version(),
            webkit6::functions::micro_version(),
        );
        Some(format!("WebKitGTK {major}.{minor}.{micro}"))
    }
}

/// AppKit and WebKit are Objective-C APIs, so this needs `unsafe`. Every block
/// says what it relies on.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod mac {
    use std::path::Path;
    use std::ptr::null_mut;

    use block2::DynBlock;
    use objc2::encode::{Encoding, RefEncode};
    use objc2::ffi::{class_addMethod, objc_msgSend};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, Imp, Sel};
    use objc2::{MainThreadMarker, msg_send, sel};
    use objc2_foundation::{
        NSBundle, NSDictionary, NSNumber, NSString, NSURLCredential,
        NSURLSessionAuthChallengeDisposition, NSUserDefaults,
    };
    use tern_preview_view::host::page_delegate;

    /// What a server said it is, which the Security framework owns.
    #[repr(C)]
    struct SecTrust {
        _private: [u8; 0],
    }

    // SAFETY: this is the type's name in the headers.
    unsafe impl RefEncode for SecTrust {
        const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("__SecTrust", &[]));
    }

    type Answer = DynBlock<dyn Fn(NSURLSessionAuthChallengeDisposition, *mut NSURLCredential)>;

    pub fn prepare(trust: bool) {
        // WebKit takes its own settings from the defaults, by names that start
        // so. These last as long as the process.
        let name = NSString::from_str("WebKitDebugMockCaptureDevicesEnabled");
        let on: Retained<AnyObject> = NSNumber::new_bool(true).into();
        let defaults = NSDictionary::from_retained_objects(&[&*name], &[on]);
        // SAFETY: a defaults method that takes names and property lists.
        unsafe { NSUserDefaults::standardUserDefaults().registerDefaults(&defaults) };
        if trust {
            trust_loopback();
        }
    }

    /// Gives the class of tern's delegate the method that lets a certificate
    /// through, which it does not have. The first web view must come after,
    /// since WebKit looks once at which methods its delegate has.
    fn trust_loopback() {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        // Making one registers the class.
        let (events, _) = tokio::sync::mpsc::unbounded_channel();
        drop(page_delegate(events, mtm));
        let Some(class) = AnyClass::get(c"TernPreviewWebViewDelegate") else {
            eprintln!("tern's delegate has another name now, so no certificate is let through.");
            return;
        };
        // SAFETY: the method takes and gives what its types say, which are
        // those of `webView:didReceiveAuthenticationChallenge:completionHandler:`
        // in `WKNavigationDelegate`, and the class has none of that name.
        let added = unsafe {
            let method = std::mem::transmute::<
                unsafe extern "C-unwind" fn(&AnyObject, Sel, &AnyObject, &AnyObject, &Answer),
                Imp,
            >(answer_challenge);
            class_addMethod(
                std::ptr::from_ref(class).cast_mut(),
                sel!(webView:didReceiveAuthenticationChallenge:completionHandler:),
                method,
                c"v@:@@@?".as_ptr(),
            )
        };
        if !added.as_bool() {
            eprintln!("tern answers certificates itself now, so the probe leaves them to it.");
        }
    }

    /// Lets a server of this computer be who it says, and leaves the rest to
    /// WebKit.
    unsafe extern "C-unwind" fn answer_challenge(
        _: &AnyObject,
        _: Sel,
        _: &AnyObject,
        challenge: &AnyObject,
        answer: &Answer,
    ) {
        // SAFETY: getters of NSURLAuthenticationChallenge, NSURLProtectionSpace
        // and NSString that give objects alive for this call. `serverTrust` is
        // null when the question is not about a certificate.
        let (host, trust) = unsafe {
            let space: *const AnyObject = property(challenge, sel!(protectionSpace));
            let host: *const NSString = property(space, sel!(host));
            let trust: *const SecTrust = property(space, sel!(serverTrust));
            (host.as_ref().map(ToString::to_string), trust)
        };
        let own = matches!(host.as_deref(), Some("localhost" | "127.0.0.1"));
        if trust.is_null() || !own {
            answer.call((
                NSURLSessionAuthChallengeDisposition::PerformDefaultHandling,
                null_mut(),
            ));
            return;
        }
        let class = objc2::class!(NSURLCredential);
        // SAFETY: a class method that takes the trust it was just handed, and
        // gives an autoreleased credential, alive for the call.
        let credential: *mut NSURLCredential =
            unsafe { msg_send![class, credentialForTrust: trust] };
        answer.call((
            NSURLSessionAuthChallengeDisposition::UseCredential,
            credential,
        ));
    }

    /// Reads a property of an object that WebKit stands in for. Its stand-in
    /// forwards what it is sent and has no method of its own, which a debug
    /// build's `msg_send!` takes for a mistake and panics.
    ///
    /// # Safety
    ///
    /// `name` is a property of `object` that points to a `T`, or `object` is
    /// null, which gives null.
    unsafe fn property<T>(object: *const AnyObject, name: Sel) -> *const T {
        // SAFETY: a getter takes the object and its name and gives a pointer.
        let get = unsafe {
            std::mem::transmute::<
                unsafe extern "C-unwind" fn(),
                unsafe extern "C-unwind" fn(*const AnyObject, Sel) -> *const T,
            >(objc_msgSend)
        };
        // SAFETY: as this function asks of its caller.
        unsafe { get(object, name) }
    }

    pub fn prepare_tab(_: Option<&Path>) {}

    pub fn version() -> Option<String> {
        let webkit = NSBundle::bundleWithIdentifier(&NSString::from_str("com.apple.WebKit"))?;
        let version = webkit.objectForInfoDictionaryKey(&NSString::from_str("CFBundleVersion"))?;
        Some(format!("WebKit {}", version.downcast::<NSString>().ok()?))
    }
}
