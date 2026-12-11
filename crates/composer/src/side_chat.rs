//! `/side` and its alias `/btw`, which ask a side question in a new side
//! chat beside the thread instead of sending it to the thread.
//!
//! Ported from `parseSideChatCommand` in
//! `upstream/packages/shared/src/composerTrigger.ts`.

/// The commands that start a side chat, as the `/` menu lists them.
pub const COMMANDS: [&str; 2] = ["side", "btw"];

/// The question of `/side [question]`, or of `/btw [question]`, when the
/// command is the whole message: trimmed, and empty for the command alone.
/// `None` for any other message. The command reads in any case, as
/// upstream's.
pub fn parse(text: &str) -> Option<&str> {
    let text = text.trim();
    let rest = text.strip_prefix('/')?;
    let name_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let (name, question) = rest.split_at(name_end);
    COMMANDS
        .iter()
        .any(|command| name.eq_ignore_ascii_case(command))
        .then(|| question.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn side_and_btw_take_the_rest_as_the_question() {
        assert_eq!(parse("/side why is this slow?"), Some("why is this slow?"));
        assert_eq!(
            parse("/btw   what does LRU mean"),
            Some("what does LRU mean")
        );
        assert_eq!(parse("  /side\n여러 줄\n질문  "), Some("여러 줄\n질문"));
        assert_eq!(parse("/SIDE loud"), Some("loud"));
        assert_eq!(parse("/Btw\tq"), Some("q"));
    }

    #[test]
    fn the_command_alone_opens_an_empty_side_chat() {
        assert_eq!(parse("/side"), Some(""));
        assert_eq!(parse(" /btw  "), Some(""));
    }

    #[test]
    fn other_messages_are_not_side_chats() {
        assert_eq!(parse("side question"), None);
        assert_eq!(parse("/sidebar open"), None);
        assert_eq!(parse("/btwx"), None);
        assert_eq!(parse("ask /side later"), None);
        assert_eq!(parse("/model"), None);
        assert_eq!(parse("/"), None);
        assert_eq!(parse(""), None);
    }
}
