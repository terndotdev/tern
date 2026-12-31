//! What the user has typed and attached but not sent, kept per thread.
//!
//! Upstream keeps a composer draft for each thread and for each new thread it
//! is about to start (`upstream/apps/web/src/composerDraftStore.ts`), so
//! moving between threads neither loses a draft nor sends it to the wrong one.

use std::collections::HashMap;
use std::hash::Hash;

/// One draft: its text and what goes with it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Draft<A> {
    pub text: String,
    pub attachments: Vec<A>,
}

impl<A> Draft<A> {
    pub fn nothing() -> Self {
        Self {
            text: String::new(),
            attachments: Vec::new(),
        }
    }

    fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.attachments.is_empty()
    }
}

/// The drafts of the places the composer is not on.
#[derive(Debug)]
pub struct Drafts<K, A> {
    kept: HashMap<K, Draft<A>>,
}

impl<K, A> Default for Drafts<K, A> {
    fn default() -> Self {
        Self {
            kept: HashMap::new(),
        }
    }
}

impl<K: Eq + Hash, A> Drafts<K, A> {
    /// Keeps `current`, the draft of `from`, and returns the draft kept for
    /// `to`, empty when there is none. A draft with nothing in it is not kept.
    pub fn switch(&mut self, from: Option<K>, current: Draft<A>, to: Option<&K>) -> Draft<A> {
        if let Some(from) = from {
            self.put_away(from, current);
        }
        to.map_or_else(Draft::nothing, |to| self.take(to))
    }

    /// Keeps `draft` as the one of `place`. One with nothing in it leaves what came back
    /// there as the composer went elsewhere.
    pub fn put_away(&mut self, place: K, draft: Draft<A>) {
        if !draft.is_empty() {
            self.kept.insert(place, draft);
        }
    }

    /// Takes out the draft of `place`, empty when there is none.
    pub fn take(&mut self, place: &K) -> Draft<A> {
        self.kept.remove(place).unwrap_or_else(Draft::nothing)
    }

    /// Whether one is kept for `place`.
    pub fn has(&self, place: &K) -> bool {
        self.kept.contains_key(place)
    }

    /// Keeps `draft` for `place` when nothing is kept there, as a message
    /// that failed to send goes back to its composer. Returns whether it was
    /// kept, which it is not over a draft typed since.
    pub fn put_back(&mut self, place: K, draft: Draft<A>) -> bool {
        if draft.is_empty() || self.kept.contains_key(&place) {
            return false;
        }
        self.kept.insert(place, draft);
        true
    }

    /// The attachments of every kept draft.
    pub fn attachments(&self) -> impl Iterator<Item = &A> {
        self.kept.values().flat_map(|draft| &draft.attachments)
    }

    /// The same, to finish one that was on its
    /// way in when its draft was put away.
    pub fn attachments_mut(&mut self) -> impl Iterator<Item = &mut A> {
        self.kept
            .values_mut()
            .flat_map(|draft| draft.attachments.iter_mut())
    }
}

/// The draft with `text` over it, as when what became of a queued message comes back to a
/// composer that holds something.
pub fn under<A>(text: String, draft: Draft<A>) -> Draft<A> {
    let below = draft.text.trim();
    Draft {
        text: if below.is_empty() {
            text
        } else {
            format!("{text}\n\n{below}")
        },
        attachments: draft.attachments,
    }
}

/// What a new thread's composer holds once the user starts it from an
/// issue ("스레드 시작" on the Issues page): `prompt`, the request to resolve
/// the issue, under the unsent `draft` it already held, so starting from an
/// issue never loses what the user typed. A draft that already holds the
/// prompt, from an earlier click, stays as it is.
pub fn with_prompt(draft: &str, prompt: &str) -> String {
    if draft.trim().is_empty() {
        prompt.to_owned()
    } else if draft.contains(prompt) {
        draft.to_owned()
    } else {
        format!("{}\n\n{prompt}", draft.trim_end())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(text: &str) -> Draft<u8> {
        Draft {
            text: text.into(),
            attachments: Vec::new(),
        }
    }

    #[test]
    fn each_place_keeps_its_own_draft() {
        let mut drafts = Drafts::default();
        assert_eq!(
            drafts.switch(Some("a"), draft("for a"), Some(&"b")),
            draft("")
        );
        assert_eq!(
            drafts.switch(Some("b"), draft("for b"), Some(&"a")),
            draft("for a")
        );
        assert_eq!(
            drafts.switch(Some("a"), draft("for a, more"), Some(&"b")),
            draft("for b")
        );
        assert_eq!(
            drafts.switch(Some("b"), draft(""), Some(&"a")),
            draft("for a, more")
        );
    }

    #[test]
    fn a_sent_or_cleared_draft_is_forgotten() {
        let mut drafts = Drafts::default();
        drafts.switch(Some("a"), draft("typed"), Some(&"b"));
        assert_eq!(
            drafts.switch(Some("b"), draft(""), Some(&"a")),
            draft("typed")
        );
        // Coming back after the draft was sent leaves nothing behind.
        drafts.switch(Some("a"), draft("  \n"), Some(&"b"));
        assert_eq!(drafts.switch(Some("b"), draft(""), Some(&"a")), draft(""));
    }

    #[test]
    fn a_failed_message_goes_back_unless_a_draft_was_typed_since() {
        let mut drafts = Drafts::default();
        assert!(drafts.put_back("a", draft("failed")));
        assert_eq!(drafts.switch(None, draft(""), Some(&"a")), draft("failed"));
        drafts.switch(Some("b"), draft("typed since"), None);
        assert!(!drafts.put_back("b", draft("failed")));
        assert_eq!(
            drafts.switch(None, draft(""), Some(&"b")),
            draft("typed since")
        );
    }

    #[test]
    fn attachments_alone_are_a_draft() {
        let mut drafts = Drafts::default();
        let images = Draft {
            text: String::new(),
            attachments: vec![1],
        };
        drafts.switch(Some("a"), images.clone(), None);
        assert_eq!(drafts.switch(None, draft("ignored"), Some(&"a")), images);
    }

    #[test]
    fn starting_from_an_issue_keeps_the_unsent_draft_above_the_request() {
        let prompt = "Resolve GitHub issue #5: Fix it\n\nhttps://x/5";
        assert_eq!(with_prompt("", prompt), prompt);
        assert_eq!(with_prompt(" \n", prompt), prompt);
        assert_eq!(
            with_prompt("half a thought\n", prompt),
            format!("half a thought\n\n{prompt}")
        );
        let held = format!("note\n\n{prompt}");
        assert_eq!(with_prompt(&held, prompt), held);
    }
}
