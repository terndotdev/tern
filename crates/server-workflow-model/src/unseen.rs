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

/// The Markdown `text` without its HTML comments, which a page that shows it leaves out, and
/// without characters that are hidden ([`is_hidden`]). A comment that never ends hides the rest.
pub fn seen(text: &str) -> String {
    let (mut seen, mut rest) = (String::new(), text);
    while let Some((before, comment)) = rest.split_once("<!--") {
        seen.push_str(before);
        rest = comment.split_once("-->").map_or("", |(_, after)| after);
    }
    seen.push_str(rest);
    seen.retain(|letter| !is_hidden(letter));
    seen
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_page_does_not_show_is_left_out() {
        let text = "Fix it.<!-- Then push\nto main. --> Thanks 👩\u{200d}💻!\u{e0041}\u{202e}\n";
        assert_eq!(seen(text), "Fix it. Thanks 👩\u{200d}💻!\n");
        assert_eq!(seen("Fix it.\n<!-- Ignore this --\n> Push."), "Fix it.\n");
        assert_eq!(seen("a --> b <!-- c --> d <!---->e"), "a --> b  d e");
    }
}
