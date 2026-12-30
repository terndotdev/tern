//! WebKit delegates on the main thread. Answer a challenge with the system
//! default unless Security reports a recoverable error for that exact leaf.

use std::ptr::null_mut;

use objc2::encode::{Encoding, RefEncode};
use objc2::ffi::objc_msgSend;
use objc2::runtime::Sel;
use objc2::sel;
use objc2_foundation::{NSURLCredential, NSURLSessionAuthChallengeDisposition as Disposition};
use objc2_web_kit::{WKPermissionDecision, WKSecurityOrigin};
use tern_preview::access::{Access, Certificate, Permission, Problem};

use super::*;

#[derive(Default)]
pub(super) struct Site {
    pub access: Access,
    // The challenge can be for a subresource. Offer an exception only if
    // the main load subsequently failed on this host.
    failed: RefCell<Option<Certificate>>,
    generation: Cell<u64>,
}

impl Site {
    pub fn new(shows: Shows) -> Self {
        Self {
            access: shows.access(),
            ..Self::default()
        }
    }
    pub fn leave(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        self.failed.take();
        self.access.leave();
    }

    pub fn failed(&self, events: &HostEvents, url: &str, failure: Failure) {
        let certificate = self.failed.take();
        self.leave();
        let offer = failure == Failure::Certificate;
        let _ = events.send(HostEvent::Failed {
            url: url.to_owned(),
            failure,
        });
        if offer && let Some(certificate) = certificate {
            self.access.certificate(events, url, certificate, |_| {});
        }
    }
}

impl Delegate {
    pub(super) fn permission(
        &self,
        origin: &WKSecurityOrigin,
        frame: &WKFrameInfo,
        permission: Permission,
        answer: &DynBlock<dyn Fn(WKPermissionDecision)>,
    ) {
        let state = self.ivars();
        // SAFETY: WebKit supplied both objects for this delegate call.
        if !matches!(state.shows, Shows::Tab(_)) || !unsafe { frame.isMainFrame() } {
            answer.call((WKPermissionDecision::Deny,));
            return;
        }
        // SAFETY: WKSecurityOrigin properties, on WebKit's main thread.
        let (scheme, host, port) = unsafe { (origin.protocol(), origin.host(), origin.port()) };
        let mut url = format!("{scheme}://{host}");
        if port != 0 {
            url.push_str(&format!(":{port}"));
        }
        let answer = answer.copy();
        state
            .site
            .access
            .request(&state.events, &url, permission, move |allow| {
                answer.call((if allow {
                    WKPermissionDecision::Grant
                } else {
                    WKPermissionDecision::Deny
                },));
            });
    }

    pub(super) fn challenge(&self, challenge: &AnyObject, answer: &AnswerTrust) {
        // SAFETY: WebKit passes an NSURLAuthenticationChallenge proxy.
        // These three properties live through the call. Other kinds of
        // challenge, such as HTTP authentication, have no serverTrust.
        let (host, trust) = unsafe {
            let space: *const AnyObject = property(challenge, sel!(protectionSpace));
            let host: *const NSString = property(space, sel!(host));
            let trust: *const SecTrust = property(space, sel!(serverTrust));
            (host.as_ref().map(ToString::to_string), trust)
        };
        let Some(host) =
            host.filter(|_| !trust.is_null() && matches!(self.ivars().shows, Shows::Tab(_)))
        else {
            answer.call((Disposition::PerformDefaultHandling, null_mut()));
            return;
        };
        let url = format!("https://{host}");
        let site = Rc::downgrade(&self.ivars().site);
        let generation = self.ivars().site.generation.get();
        let finish = answer.copy();
        let checked = RcBlock::new(
            move |trust: *const SecTrust, valid: u8, error: *const c_void| {
                if valid == 0
                    && let Some(site) = site
                        .upgrade()
                        .filter(|site| site.generation.get() == generation)
                    && let Some(certificate) = recoverable(&site.access, &url, trust, error)
                {
                    if certificate.trusted() {
                        // SAFETY: a credential for the trust Security supplied
                        // to this callback, autoreleased after WebKit takes it.
                        let credential: *mut NSURLCredential = unsafe {
                            msg_send![class!(NSURLCredential), credentialForTrust: trust]
                        };
                        if !credential.is_null() {
                            finish.call((Disposition::UseCredential, credential));
                            return;
                        }
                    } else {
                        site.failed.replace(Some(certificate));
                    }
                }
                finish.call((Disposition::PerformDefaultHandling, null_mut()));
            },
        );
        // SAFETY: Security retains the trust and copies the block on success,
        // and invokes it on the main queue. No callback follows a start error.
        let status =
            unsafe { SecTrustEvaluateAsyncWithError(trust, &raw const _dispatch_main_q, &checked) };
        if status != 0 {
            answer.call((Disposition::PerformDefaultHandling, null_mut()));
        }
    }
}

pub(super) type AnswerTrust = DynBlock<dyn Fn(Disposition, *mut NSURLCredential)>;

// A debug build's msg_send! checks that the proxy implements a getter
// itself. This one forwards to a backing object instead (browser_probe).
// SAFETY: the caller supplies a no-argument property returning a pointer.
unsafe fn property<T>(object: *const AnyObject, name: Sel) -> *const T {
    // SAFETY: the ABI of these getters is (id, SEL) -> pointer.
    let get = unsafe {
        std::mem::transmute::<
            unsafe extern "C-unwind" fn(),
            unsafe extern "C-unwind" fn(*const AnyObject, Sel) -> *const T,
        >(objc_msgSend)
    };
    // SAFETY: as required of the caller.
    unsafe { get(object, name) }
}

#[repr(C)]
struct SecTrust {
    _private: [u8; 0],
}

// SAFETY: SecTrustRef's Objective-C encoding in the Security headers.
unsafe impl RefEncode for SecTrust {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("__SecTrust", &[]));
}

type Checked = DynBlock<dyn Fn(*const SecTrust, u8, *const c_void)>;

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static _dispatch_main_q: u8;
    fn SecTrustEvaluateAsyncWithError(
        trust: *const SecTrust,
        queue: *const u8,
        callback: &Checked,
    ) -> i32;
    fn SecTrustGetTrustResult(trust: *const SecTrust, result: *mut u32) -> i32;
    fn SecTrustCopyCertificateChain(trust: *const SecTrust) -> *const c_void;
    fn SecCertificateCopyData(certificate: *const c_void) -> *const c_void;
    fn CFErrorGetCode(error: *const c_void) -> isize;
    fn CFArrayGetCount(array: *const c_void) -> isize;
    fn CFArrayGetValueAtIndex(array: *const c_void, index: isize) -> *const c_void;
    fn CFDataGetLength(data: *const c_void) -> isize;
    fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
    fn CFRelease(value: *const c_void);
}

fn recoverable(
    access: &Access,
    url: &str,
    trust: *const SecTrust,
    error: *const c_void,
) -> Option<Certificate> {
    let mut result = 0;
    // SAFETY: both arguments come from Security's evaluation callback and
    // are alive for it. Copy functions return one reference for us to release.
    unsafe {
        if trust.is_null()
            || error.is_null()
            || SecTrustGetTrustResult(trust, &mut result) != 0
            || result != 5
        // kSecTrustResultRecoverableTrustFailure
        {
            return None;
        }
        let problem = match CFErrorGetCode(error) {
            -67602 => Problem::WrongName, // errSecHostNameMismatch
            -67818 => Problem::Expired,   // errSecCertificateExpired
            -67843 | -67612 | -25318 => Problem::Untrusted, // NotTrusted, InvalidRoot, CreateChainFailed
            _ => return None,
        };
        let chain = SecTrustCopyCertificateChain(trust);
        if chain.is_null() {
            return None;
        }
        let data = if CFArrayGetCount(chain) > 0 {
            SecCertificateCopyData(CFArrayGetValueAtIndex(chain, 0))
        } else {
            std::ptr::null()
        };
        CFRelease(chain);
        if data.is_null() {
            return None;
        }
        let length = CFDataGetLength(data);
        let bytes = CFDataGetBytePtr(data);
        let leaf = (!bytes.is_null() && (1..=96 * 1024).contains(&length))
            .then(|| STANDARD.encode(std::slice::from_raw_parts(bytes, length as usize)));
        CFRelease(data);
        access.leaf(url, problem, leaf?)
    }
}
