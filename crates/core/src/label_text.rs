//! Names as labels show them.
//!
//! macOS hands out file names as they were typed or stored, and some carry
//! Korean decomposed: 한 as ᄒ, ᅡ and ᆫ. Whole, they draw as syllables, but
//! text cut short to fit counts each jamo, so a cut can fall inside a
//! syllable and leave its jamo apart.

use std::borrow::Cow;

use icu_normalizer::ComposingNormalizerBorrowed;

/// `text` with its characters composed (NFC), to show as a label. Compose
/// before cutting a label short. A path, a link's target or a name that
/// opens or saves a file stays as it is: some file systems tell the two
/// forms apart.
pub fn composed(text: &str) -> Cow<'_, str> {
    ComposingNormalizerBorrowed::new_nfc().normalize(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decomposed_korean_is_composed_and_the_rest_is_left_alone() {
        let decomposed = "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}.pdf";
        assert_eq!(composed(decomposed), "한글.pdf");
        assert!(matches!(composed("한글.pdf"), Cow::Borrowed("한글.pdf")));
        assert!(matches!(composed("notes.md"), Cow::Borrowed("notes.md")));
    }
}
