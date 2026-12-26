//! IOKit idle system assertion. Neither the display nor explicit sleep is inhibited.

// IOKit and CoreFoundation expose C APIs. Copy/Create results and assertion
// IDs have a single owner here. Get results are borrowed only while it lives.
#![allow(unsafe_code)]

use std::ffi::{CStr, c_char, c_void};
use std::ptr;

type CFRef = *const c_void;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(allocator: CFRef, text: *const c_char, encoding: u32) -> CFRef;
    fn CFEqual(a: CFRef, b: CFRef) -> u8;
    fn CFRelease(value: CFRef);
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPSCopyPowerSourcesInfo() -> CFRef;
    fn IOPSGetProvidingPowerSourceType(snapshot: CFRef) -> CFRef;
    fn IOPMAssertionCreateWithName(kind: CFRef, level: u32, name: CFRef, id: *mut u32) -> i32;
    fn IOPMAssertionRelease(id: u32) -> i32;
}

struct Owned(CFRef);

impl Owned {
    fn string(value: &CStr) -> Result<Self, &'static str> {
        const UTF8: u32 = 0x0800_0100;
        // SAFETY: default allocator and a NUL-terminated string copied by CF.
        let text = unsafe { CFStringCreateWithCString(ptr::null(), value.as_ptr(), UTF8) };
        if text.is_null() {
            return Err("could not create a power assertion string");
        }
        Ok(Self(text))
    }
}

impl Drop for Owned {
    fn drop(&mut self) {
        // SAFETY: only non-null, owned Copy/Create references become Owned.
        unsafe { CFRelease(self.0) };
    }
}

pub(super) struct Native;
pub(super) struct Request(u32);

impl super::Power for Native {
    type Request = Request;

    async fn plugged_in(&self) -> Result<bool, &'static str> {
        tokio::task::spawn_blocking(|| {
            // SAFETY: no arguments. Check for failure before taking ownership.
            let snapshot = unsafe { IOPSCopyPowerSourcesInfo() };
            if snapshot.is_null() {
                return Err("IOKit power snapshot unavailable");
            }
            let snapshot = Owned(snapshot);
            // SAFETY: the snapshot stays alive until the comparison is done.
            let source = unsafe { IOPSGetProvidingPowerSourceType(snapshot.0) };
            if source.is_null() {
                return Err("IOKit power source unknown");
            }
            let ac = Owned::string(c"AC Power")?;
            // SAFETY: both are live CF strings.
            Ok(unsafe { CFEqual(source, ac.0) } != 0)
        })
        .await
        .map_err(|_| "IOKit power check failed")?
    }

    async fn acquire(&self) -> Result<Request, &'static str> {
        tokio::task::spawn_blocking(|| {
            let kind = Owned::string(c"PreventUserIdleSystemSleep")?;
            let name = Owned::string(c"tern agents are working")?;
            let mut id = 0;
            // SAFETY: both CF strings and the output slot live through the call.
            // kIOPMAssertionLevelOn is 255.
            if unsafe { IOPMAssertionCreateWithName(kind.0, 255, name.0, &mut id) } != 0 {
                return Err("IOKit refused the sleep assertion");
            }
            Ok(Request(id))
        })
        .await
        .map_err(|_| "IOKit sleep assertion failed")?
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        // SAFETY: only a successful create yields a Request, released once.
        if unsafe { IOPMAssertionRelease(self.0) } != 0 {
            tracing::warn!("Could not release the IOKit sleep assertion.");
        }
    }
}
