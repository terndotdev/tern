//! The input source picked in the menu bar or with the 한/영 key. GPUI gives only
//! the name of a keyboard layout, so Text Input Source Services is asked.
// It is a C interface of Carbon that no crate tern uses wraps. The comments below
// say what keeps the calls sound.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::ptr::NonNull;

use gpui_kit::App;
use objc2_core_foundation::{CFArray, CFRetained, CFString, CFType};

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    static kTISPropertyInputSourceLanguages: *const CFString;
    fn TISCopyCurrentKeyboardInputSource() -> *mut CFType;
    fn TISGetInputSourceProperty(source: *const CFType, key: *const CFString) -> *mut c_void;
}

/// The first language of the current input source, which is the one it is meant
/// for: ABC lists close to a hundred, with `en` ahead.
///
/// The services work on the main thread alone, where the `App` is.
pub(super) fn read(_: &App) -> Option<String> {
    // SAFETY: a function named Copy gives an object the caller releases, which
    // `CFRetained` does as it drops.
    let source =
        unsafe { CFRetained::from_raw(NonNull::new(TISCopyCurrentKeyboardInputSource())?) };
    // SAFETY: `source` is an input source, and the key an immutable constant of
    // the framework.
    let languages =
        unsafe { TISGetInputSourceProperty(&*source, kTISPropertyInputSourceLanguages) };
    let languages = NonNull::new(languages.cast::<CFArray<CFString>>())?;
    // SAFETY: the value of this key is an array of strings. It belongs to
    // `source`, which outlives this use of it.
    let first = unsafe { languages.as_ref() }.get(0)?;
    Some(first.to_string())
}

// What the system answers, on any Mac and with any input source: the test only
// shows that the calls above are right.
#[cfg(test)]
mod tests {
    use gpui_kit::TestAppContext;

    #[gpui_kit::test]
    fn the_input_source_of_this_mac_has_a_language(cx: &mut TestAppContext) {
        let language = cx.read(super::read);
        assert!(language.is_some_and(|language| !language.is_empty()));
    }
}
