//! What waits to go to a simulator until iOS types in the language it was typed
//! in.
//!
//! iOS makes the text of a key with the language picked there, and takes about
//! a second to change it ([`crate::simulator_keys`]). A key pressed meanwhile
//! would come out in the language before. So it waits, and with it all that is
//! sent after it: a touch that went ahead could move the keys to another field.

use std::collections::VecDeque;

/// Messages to one simulator, in the order they go, each with the language it
/// waits for.
#[derive(Debug, Default)]
pub struct Held(VecDeque<(String, Vec<u8>)>);

impl Held {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Keeps `message` until iOS types in `language`.
    pub fn hold(&mut self, language: &str, message: Vec<u8>) {
        self.0.push_back((language.to_owned(), message));
    }

    /// Puts `message`, which needs no language, behind what waits. It comes
    /// back when nothing does, to be sent.
    pub fn follow(&mut self, message: Vec<u8>) -> Option<Vec<u8>> {
        let Some((language, _)) = self.0.back() else {
            return Some(message);
        };
        let language = language.clone();
        self.0.push_back((language, message));
        None
    }

    /// The messages that can go now that iOS types in `language`, up to the
    /// first that waits for another one.
    pub fn release(&mut self, language: &str) -> Vec<Vec<u8>> {
        let others = self.0.iter().position(|(held, _)| held != language);
        let ready = self.0.drain(..others.unwrap_or(self.0.len()));
        ready.map(|(_, message)| message).collect()
    }

    /// The language the next message waits for.
    pub fn waits_for(&self) -> Option<&str> {
        self.0.front().map(|(language, _)| language.as_str())
    }

    /// Everything, whatever it waits for.
    pub fn release_all(&mut self) -> Vec<Vec<u8>> {
        self.0.drain(..).map(|(_, message)| message).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(name: &str) -> Vec<u8> {
        name.as_bytes().to_vec()
    }

    #[test]
    fn what_needs_no_language_goes_at_once_unless_something_waits() {
        let mut held = Held::default();
        assert_eq!(held.follow(message("touch")), Some(message("touch")));
        held.hold("ko", message("g"));
        assert_eq!(held.follow(message("touch")), None);
        assert_eq!(held.release("ko"), [message("g"), message("touch")]);
        assert!(held.is_empty());
    }

    #[test]
    fn each_key_waits_for_the_language_it_was_typed_in() {
        let mut held = Held::default();
        for (language, name) in [("ko", "g"), ("ko", "k"), ("en", "h"), ("ko", "s")] {
            held.hold(language, message(name));
        }
        assert!(held.release("en").is_empty());
        assert_eq!(held.release("ko"), [message("g"), message("k")]);
        assert_eq!(held.waits_for(), Some("en"));
        assert_eq!(held.release("en"), [message("h")]);
        assert_eq!(held.release_all(), [message("s")]);
        assert_eq!(held.waits_for(), None);
    }
}
