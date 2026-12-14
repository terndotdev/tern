//! Node's `util.stripVTControlCharacters`, for text a terminal program wrote.

use std::sync::LazyLock;

use regex::Regex;

// Matches Node.js `util.stripVTControlCharacters` (`lib/internal/util/inspect.js` `ansi` regex).
static VT_CONTROL: LazyLock<Regex> = LazyLock::new(|| {
    #[expect(
        clippy::expect_used,
        reason = "the pattern is a fixed literal compiled in the VT control test"
    )]
    let pattern = Regex::new(concat!(
        r"(?:",
        r"\x1b\[[0-?]*[ -/]*[@-~]",    // 7-bit CSI
        r"|\u{009b}[0-?]*[ -/]*[@-~]", // 8-bit CSI
        r"|\x1b\][^\x07\x1b\u{009c}]*(?:\x07|\x1b\\|\u{009c})?", // 7-bit OSC
        r"|\u{009d}[^\x07\x1b\u{009c}]*(?:\x07|\x1b\\|\u{009c})?", // 8-bit OSC
        r"|\x1b[PX^_][^\x1b\u{009c}]*(?:\x1b\\|\u{009c})?", // 7-bit DCS/SOS/PM/APC
        r"|[\u{0090}\u{0098}\u{009e}\u{009f}][^\x1b\u{009c}]*(?:\x1b\\|\u{009c})?", // 8-bit
        r"|\x1b[ -/]*[0-~]",           // 2-byte / intermediate ESC sequences
        r")",
    ))
    .expect("valid VT control pattern");
    pattern
});

/// `util.stripVTControlCharacters`: the text without its terminal escape sequences.
pub fn strip_vt_control_characters(text: &str) -> String {
    if !text.contains('\x1b') && !text.chars().any(|c| ('\u{0080}'..='\u{009f}').contains(&c)) {
        return text.to_owned();
    }
    VT_CONTROL.replace_all(text, "").into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vt_control_pattern_compiles_and_strips_color() {
        assert_eq!(strip_vt_control_characters("\x1b[31mred\x1b[0m"), "red");
    }
}
