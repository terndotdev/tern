//! Request only system availability. No display, away mode or execution override.

// Win32 has no safe power API. The owned handle balances every successful
// creation and the reason buffer lives through the call that reads it.
#![allow(unsafe_code)]

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::System::Power::{
    GetSystemPowerStatus, PowerClearRequest, PowerCreateRequest, PowerRequestSystemRequired,
    PowerSetRequest, SYSTEM_POWER_STATUS,
};
use windows_sys::Win32::System::Threading::{
    POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
};

pub(super) struct Native;
pub(super) struct Request(OwnedHandle);

impl super::Power for Native {
    type Request = Request;

    async fn plugged_in(&self) -> Result<bool, &'static str> {
        let mut status = SYSTEM_POWER_STATUS::default();
        // SAFETY: status is writable for the duration of this call.
        if unsafe { GetSystemPowerStatus(&mut status) } == 0 {
            return Err("GetSystemPowerStatus failed");
        }
        match status.ACLineStatus {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err("power source unknown"),
        }
    }

    async fn acquire(&self) -> Result<Request, &'static str> {
        let mut reason: Vec<_> = "tern agents are working\0".encode_utf16().collect();
        let context = REASON_CONTEXT {
            Version: 0,
            Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
            Reason: REASON_CONTEXT_0 {
                SimpleReasonString: reason.as_mut_ptr(),
            },
        };
        // SAFETY: the context selects the live, NUL-terminated simple string.
        let handle = unsafe { PowerCreateRequest(&context) };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            return Err("PowerCreateRequest failed");
        }
        // SAFETY: this is the only owner of the newly created request.
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        // SAFETY: the handle is alive and identifies a power request.
        if unsafe { PowerSetRequest(handle.as_raw_handle(), PowerRequestSystemRequired) } == 0 {
            return Err("PowerSetRequest failed");
        }
        Ok(Request(handle))
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        // SAFETY: a Request owns exactly one successful Set until this drop.
        if unsafe { PowerClearRequest(self.0.as_raw_handle(), PowerRequestSystemRequired) } == 0 {
            tracing::warn!("Could not clear the sleep request. Closing its handle.");
        }
    }
}
