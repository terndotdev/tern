//! What a person who reads a text does not see of it, while an agent that is given it does.

/// Whether a screen shows nothing of `letter` while an agent reads it, or shows what is around it
/// in another order: control characters, the ones that turn the direction of text, and the tags
/// and variation selectors that can spell out whole sentences unseen. The joiners that emoji and
/// some scripts are written with stay.
pub fn is_hidden(letter: char) -> bool {
    let control = letter.is_control() && !matches!(letter, '\n' | '\r' | '\t');
    control
        || matches!(letter, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        || matches!(letter, '\u{2060}'..='\u{2064}' | '\u{e0000}'..='\u{e0fff}')
}
