//! What comes back to a composer, as messages that did not go, and where it goes among what
//! the composer holds by then. What the user typed and attached since stays as it is, and
//! what came back goes below it, in the order that it was sent. Only the text of an edit that
//! was refused goes above.

use std::ops::Range;

use crate::composer_attachments::Staged;
use crate::drafts::Draft;

/// What is between two texts in one composer.
const BETWEEN: &str = "\n\n";

/// What came back to one place. `P` is the preview of an image.
#[derive(Debug)]
pub struct Returned<P> {
    /// What its draft does not have yet, each with the number that it was sent as.
    waiting: Vec<(u64, Draft<Staged<P>>)>,
    /// What goes above all that is there by then, in the order that it came.
    above: Vec<String>,
    /// What its draft got, by the order that it was sent, which is how it was put in.
    joined: Vec<Piece>,
}

#[derive(Debug)]
struct Piece {
    order: u64,
    text: String,
    files: Vec<String>,
}

/// What goes into a composer, and where. Nothing else of what that holds changes.
#[derive(Debug, PartialEq)]
pub struct Insertion<P> {
    /// It takes the place of this, which is all of the text where that is blank and nothing
    /// otherwise.
    pub at: Range<usize>,
    pub text: String,
    /// The files go before the one that is there.
    pub files_at: usize,
    pub files: Vec<Staged<P>>,
}

impl<P> Default for Returned<P> {
    fn default() -> Self {
        Self {
            waiting: Vec::new(),
            above: Vec::new(),
            joined: Vec::new(),
        }
    }
}

impl<P> Returned<P> {
    /// `draft`, which was sent as number `order`, came back.
    pub fn came(&mut self, order: u64, draft: Draft<Staged<P>>) {
        let at = self.waiting.partition_point(|(other, _)| *other < order);
        self.waiting.insert(at, (order, draft));
    }

    /// `text`, which is no message of its own, came back. It goes above what is there.
    pub fn came_above(&mut self, text: String) {
        self.above.push(text);
    }

    /// Whether anything is not with the draft yet.
    pub fn waits(&self) -> bool {
        !self.waiting.is_empty() || !self.above.is_empty()
    }

    /// The files of that.
    pub fn files(&self) -> impl Iterator<Item = &Staged<P>> {
        self.waiting
            .iter()
            .flat_map(|(_, draft)| &draft.attachments)
    }

    /// The same, to finish one that is still read.
    pub fn files_mut(&mut self) -> impl Iterator<Item = &mut Staged<P>> {
        self.waiting
            .iter_mut()
            .flat_map(|(_, draft)| &mut draft.attachments)
    }

    /// Hands on what waits, for a composer that holds `text` and the files of these ids. Each
    /// goes in after the ones before it did.
    pub fn join(&mut self, text: &str, files: Vec<String>) -> Vec<Insertion<P>> {
        let (mut text, mut files) = (text.to_owned(), files);
        let mut insertions = Vec::new();
        for came in std::mem::take(&mut self.above) {
            let (at, came) = match text.trim().is_empty() {
                true => (0..text.len(), came),
                false => (0..0, format!("{came}{BETWEEN}")),
            };
            text.replace_range(at.clone(), &came);
            insertions.push(Insertion {
                at,
                text: came,
                files_at: 0,
                files: Vec::new(),
            });
        }
        for (order, draft) in std::mem::take(&mut self.waiting) {
            let insertion = self.insertion(order, draft, &text, &files);
            text.replace_range(insertion.at.clone(), &insertion.text);
            let ids = insertion.files.iter().map(|file| file.id.clone());
            files.splice(insertion.files_at..insertion.files_at, ids);
            insertions.push(insertion);
        }
        insertions
    }

    /// The same for a draft that no composer holds.
    pub fn join_draft(&mut self, draft: Draft<Staged<P>>) -> Draft<Staged<P>> {
        let mut draft = draft;
        let ids = draft.attachments.iter().map(|file| file.id.clone());
        for insertion in self.join(&draft.text, ids.collect()) {
            draft.text.replace_range(insertion.at, &insertion.text);
            let at = insertion.files_at;
            draft.attachments.splice(at..at, insertion.files);
        }
        draft
    }

    fn insertion(
        &mut self,
        order: u64,
        draft: Draft<Staged<P>>,
        held: &str,
        held_files: &[String],
    ) -> Insertion<P> {
        // What the user changed since is theirs, so the next goes below it like any other
        // text. Of what came back before, only what still ends the text is known.
        let joined = text_of(&self.joined);
        let is_as_it_was = held
            .strip_suffix(&joined)
            .is_some_and(|above| above.is_empty() || joined.is_empty() || above.ends_with(BETWEEN));
        if !is_as_it_was {
            self.joined.clear();
        }

        let index = self.joined.partition_point(|piece| piece.order < order);
        let later = &self.joined[index..];
        let mut later_files = later.iter().flat_map(|piece| &piece.files);
        let files_at = later_files
            .find_map(|file| held_files.iter().position(|held| held == file))
            .unwrap_or(held_files.len());

        let later = text_of(later);
        let end = held.len() - later.len();
        let Draft { text, attachments } = draft;
        let (at, text, piece) = if text.trim().is_empty() {
            (end..end, String::new(), String::new())
        } else if held.trim().is_empty() {
            (0..held.len(), text.clone(), text)
        } else {
            let text = text.trim();
            let between = if later.is_empty() {
                format!("{BETWEEN}{text}")
            } else {
                format!("{text}{BETWEEN}")
            };
            (end..end, between, text.to_owned())
        };
        let files = attachments.iter().map(|file| file.id.clone()).collect();
        self.joined.insert(
            index,
            Piece {
                order,
                text: piece,
                files,
            },
        );
        Insertion {
            at,
            text,
            files_at,
            files: attachments,
        }
    }
}

/// The text that these make together.
fn text_of(pieces: &[Piece]) -> String {
    let texts = pieces.iter().map(|piece| piece.text.as_str());
    let texts: Vec<&str> = texts.filter(|text| !text.is_empty()).collect();
    texts.join(BETWEEN)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::composer_attachments::ComposerAttachments;

    type Held = Draft<Staged<()>>;

    fn draft(text: &str, files: &[&str]) -> Held {
        let mut attached = ComposerAttachments::default();
        for name in files {
            attached.begin(name, false);
        }
        Draft {
            text: text.into(),
            attachments: attached.into_items(),
        }
    }

    fn says(draft: &Held) -> (&str, Vec<&str>) {
        let names = draft.attachments.iter().map(|file| file.name.as_str());
        (&draft.text, names.collect())
    }

    /// Has these come back to a composer that holds `held`, one after the other.
    fn back(returned: &mut Returned<()>, held: Held, came: &[(u64, &str, &[&str])]) -> Held {
        came.iter().fold(held, |held, (order, text, files)| {
            returned.came(*order, draft(text, files));
            assert!(returned.waits());
            let held = returned.join_draft(held);
            assert!(!returned.waits(), "once");
            held
        })
    }

    #[test]
    fn what_was_typed_since_stays_above_what_comes_back() {
        for (typed, all) in [
            ("", "One\n\nTwo"),
            (" \n", "One\n\nTwo"),
            ("Since", "Since\n\nOne\n\nTwo"),
            // Not a space of it changes.
            ("  Since ", "  Since \n\nOne\n\nTwo"),
        ] {
            let held = draft(typed, &["mine.md"]);
            let came: [(u64, &str, &[&str]); 2] = [(1, "One", &["a.png"]), (2, "Two", &["b.png"])];
            let held = back(&mut Returned::default(), held, &came);
            assert_eq!(says(&held), (all, vec!["mine.md", "a.png", "b.png"]));
        }
    }

    #[test]
    fn what_comes_back_is_in_the_order_it_was_sent() {
        let sent: [(u64, &str, &[&str]); 3] = [
            (1, "One", &["a.png"]),
            (2, "", &["b.png"]),
            (3, "Three", &[]),
        ];
        for order in [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ] {
            let came = order.map(|at| sent[at]);
            let held = draft("Since", &["mine.md"]);
            let one_by_one = back(&mut Returned::default(), held.clone(), &came);
            let mut returned = Returned::default();
            for (order, text, files) in came {
                returned.came(order, draft(text, files));
            }
            for held in [one_by_one, returned.join_draft(held)] {
                let all = ("Since\n\nOne\n\nThree", vec!["mine.md", "a.png", "b.png"]);
                assert_eq!(says(&held), all, "{order:?}");
            }
        }
    }

    #[test]
    fn what_came_back_is_the_users_once_they_changed_it() {
        let mut returned = Returned::default();
        let mut held = back(&mut returned, draft("", &[]), &[(5, "Five", &["e.png"])]);
        held.text = "Five, at length".into();
        held.attachments.extend(draft("", &["mine.md"]).attachments);
        // Though it was sent before that one.
        let held = back(&mut returned, held, &[(4, "Four", &["d.png"])]);
        assert_eq!(
            says(&held),
            ("Five, at length\n\nFour", vec!["e.png", "mine.md", "d.png"])
        );
        // What the user typed above leaves it as it came back.
        let held = Held {
            text: format!("Above\n\n{}", held.text),
            ..held
        };
        let held = back(&mut returned, held, &[(3, "Three", &[])]);
        assert_eq!(held.text, "Above\n\nFive, at length\n\nThree\n\nFour");
    }

    #[test]
    fn a_composer_that_was_emptied_since_starts_over() {
        let mut returned = Returned::default();
        back(&mut returned, draft("", &[]), &[(1, "One", &["a.png"])]);
        let held = back(&mut returned, draft("", &[]), &[(2, "Two", &["b.png"])]);
        assert_eq!(says(&held), ("Two", vec!["b.png"]));
        // The first was sent again meanwhile.
        let held = back(&mut returned, held, &[(3, "One", &["a.png"])]);
        assert_eq!(says(&held), ("Two\n\nOne", vec!["b.png", "a.png"]));
    }

    #[test]
    fn the_text_of_an_edit_goes_above_all_that_is_there() {
        for (held, all) in [
            ("", "Edited\n\nOne"),
            (" \n", "Edited\n\nOne"),
            (" Since ", "Edited\n\n Since \n\nOne"),
        ] {
            let mut returned = Returned::default();
            returned.came(1, draft("One", &["a.png"]));
            returned.came_above("Edited".into());
            assert!(returned.waits());
            let held = returned.join_draft(draft(held, &["mine.md"]));
            assert_eq!(says(&held), (all, vec!["mine.md", "a.png"]));
            assert!(!returned.waits());
            // What came back before is known still, so the next goes among it.
            let held = back(&mut returned, held, &[(2, "Two", &[])]);
            assert_eq!(held.text, format!("{all}\n\nTwo"));
        }
    }

    #[test]
    fn nothing_that_the_composer_holds_is_replaced() {
        let mut returned = Returned::default();
        returned.came(2, draft("Two", &["b.png"]));
        returned.came(1, draft("One", &[]));
        let insertions = returned.join("Since", vec!["mine".into()]);
        let places = insertions.iter().map(|insertion| {
            let Insertion {
                at, text, files_at, ..
            } = insertion;
            (at.clone(), text.as_str(), *files_at)
        });
        assert_eq!(
            places.collect::<Vec<_>>(),
            [(5..5, "\n\nOne", 1), (10..10, "\n\nTwo", 1)]
        );
    }
}
