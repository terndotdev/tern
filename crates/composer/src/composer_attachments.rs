//! What the composer holds to send: images and files on their way in, ready
//! or turned away, in the order they were added, and the chips in the text
//! that stand for them.
//!
//! Ported in behavior from `useComposerAttachmentIntake.ts`,
//! `composerContextReferences.ts` and `composerContextUndo.ts` in
//! `upstream/apps/web/src`. A chip is a context link in the text, such as
//! `![shot.png](tern-context://v1/image/image_<id>)`, which the message carries
//! with a record naming the stored attachment.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;

use tern_protocol::attachments::Attachment;
use tern_protocol::context_links;
use uuid::Uuid;

use crate::attachments::{self, AttachError};
use crate::drafts::Draft;
use crate::relocate::context_label;
use tern_core::outgoing::{ChipRecord, Outgoing};

/// Whether an attachment goes as an image or as a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Image,
    File,
}

impl Kind {
    /// The kind a file named `name` goes as.
    pub fn of(name: &str) -> Self {
        if attachments::is_image(name) {
            Self::Image
        } else {
            Self::File
        }
    }

    fn tag(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::File => "file",
        }
    }
}

/// Where an attachment is on its way into the message.
#[derive(Debug, Clone, PartialEq)]
pub enum State {
    /// Being read and encoded.
    Preparing,
    /// Shared, so that a draft that goes elsewhere does not copy its bytes.
    Ready(Arc<Attachment>),
    /// Turned away, and why. It stays until removed, and is not sent.
    Failed(AttachError),
}

/// One attachment in the composer. `P` is the app's preview of an image.
#[derive(Debug, Clone, PartialEq)]
pub struct Staged<P> {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub state: State,
    pub preview: Option<P>,
    /// Whether a chip in the text stands for it.
    pub chipped: bool,
    /// The name, size and bytes, which tell a repeat.
    fingerprint: Option<u64>,
}

impl<P> Staged<P> {
    /// The id its chip names.
    pub fn context_id(&self) -> String {
        format!("{}_{}", self.kind.tag(), self.id)
    }

    /// The text of its chip, a context link.
    pub fn chip(&self) -> String {
        let bang = if self.kind == Kind::Image { "!" } else { "" };
        let tag = self.kind.tag();
        format!(
            "{bang}[{}]({}{tag}/{})",
            context_label(&self.name, tag),
            context_links::PREFIX,
            self.context_id()
        )
    }

    /// The same with its preview as `map` makes it, such as the number it goes by where
    /// nothing is drawn.
    pub fn with_preview<Q>(self, map: impl FnOnce(P) -> Option<Q>) -> Staged<Q> {
        let Self {
            id,
            name,
            kind,
            state,
            preview,
            chipped,
            fingerprint,
        } = self;
        Staged {
            id,
            name,
            kind,
            state,
            preview: preview.and_then(map),
            chipped,
            fingerprint,
        }
    }

    /// Its size, once read.
    pub fn size_bytes(&self) -> Option<u64> {
        match &self.state {
            State::Ready(attachment) => Some(attachment.size_bytes()),
            _ => None,
        }
    }
}

/// A chip in the text: where it is and what it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChipLink {
    pub range: Range<usize>,
    pub context_id: String,
    pub label: String,
}

/// The image and file chips in `text`, in order.
///
/// As `CONTEXT_LINK` in `upstream/packages/shared/src/composerContextReferences.ts`,
/// limited to the kinds attachments take.
pub fn chip_links(text: &str) -> Vec<ChipLink> {
    let mut links = Vec::new();
    let mut from = 0;
    while let Some((found, marker_len)) = context_links::find(&text[from..]) {
        let link = from + found;
        from = link + marker_len;
        let Some(open) = text[..link].rfind('[') else {
            continue;
        };
        let label = &text[open + 1..link];
        if label.contains([']', '\n']) {
            continue;
        }
        let Some(close) = text[from..].find(')') else {
            break;
        };
        let href = &text[from..from + close];
        let end = from + close + 1;
        let Some((kind, id)) = href.split_once('/') else {
            continue;
        };
        let id_chars = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
        if !matches!(kind, "image" | "file") || id.is_empty() || !id.chars().all(id_chars) {
            continue;
        }
        let start = if kind == "image" && text[..open].ends_with('!') {
            open - 1
        } else {
            open
        };
        links.push(ChipLink {
            range: start..end,
            context_id: id.to_owned(),
            label: label.to_owned(),
        });
        from = end;
    }
    links
}

/// Whether `text` holds words besides its chips. Only then does a new image
/// get a chip too, as upstream gives one; a file always does.
pub fn has_words(text: &str) -> bool {
    let mut last = 0;
    for chip in chip_links(text) {
        if !text[last..chip.range.start].trim().is_empty() {
            return true;
        }
        last = chip.range.end;
    }
    !text[last..].trim().is_empty()
}

/// Whether a new attachment named `name` gets a chip in a composer that
/// holds `text`.
pub fn gets_chip(name: &str, text: &str) -> bool {
    Kind::of(name) == Kind::File || has_words(text)
}

/// How taking a file in ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finished {
    Ready,
    /// Turned away. It no longer counts as chipped, so its chip can go
    /// from the text without taking it away.
    Failed,
    /// The same file was already attached, so this one went away.
    Duplicate,
    /// It was removed while it was on its way in.
    Gone,
}

/// The composer's attachments.
#[derive(Debug)]
pub struct ComposerAttachments<P> {
    items: Vec<Staged<P>>,
    /// Those whose chip was deleted, by context id with where each was, so
    /// that bringing the chip back with undo brings it back too.
    retained: HashMap<String, (usize, Staged<P>)>,
}

impl<P> Default for ComposerAttachments<P> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            retained: HashMap::new(),
        }
    }
}

impl<P> ComposerAttachments<P> {
    /// The attachments of a draft brought back.
    pub fn from_items(items: Vec<Staged<P>>) -> Self {
        Self {
            items,
            retained: HashMap::new(),
        }
    }

    pub fn items(&self) -> &[Staged<P>] {
        &self.items
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Whether `id` is among them, or was until its chip was deleted.
    pub fn holds(&self, id: &str) -> bool {
        let retained = self.retained.values().map(|(_, item)| item);
        self.items.iter().chain(retained).any(|item| item.id == id)
    }

    /// Whether any is still on its way in, which holds sending back.
    pub fn preparing(&self) -> bool {
        self.items.iter().any(|item| item.state == State::Preparing)
    }

    /// Whether any would go with the message.
    pub fn any_ready(&self) -> bool {
        self.items
            .iter()
            .any(|item| matches!(item.state, State::Ready(_)))
    }

    pub fn into_items(self) -> Vec<Staged<P>> {
        self.items
    }

    /// Takes them all, for a draft put away.
    pub fn take(&mut self) -> Vec<Staged<P>> {
        self.retained.clear();
        std::mem::take(&mut self.items)
    }

    /// The attachment a chip names.
    pub fn by_context_id(&self, context_id: &str) -> Option<&Staged<P>> {
        self.items
            .iter()
            .find(|item| item.context_id() == context_id)
    }

    /// Starts taking a file named `name`, which shows as preparing at the
    /// end of the list until [`finish`](Self::finish). `chipped` says whether
    /// its chip goes in the text. Returns it, for its id and chip.
    pub fn begin(&mut self, name: &str, chipped: bool) -> &Staged<P> {
        self.items.push_mut(Staged {
            id: Uuid::new_v4().to_string(),
            name: name.to_owned(),
            kind: Kind::of(name),
            state: State::Preparing,
            preview: None,
            chipped,
            fingerprint: None,
        })
    }

    /// Ends taking the file `id`, as read and encoded or turned away. A
    /// file already attached goes away, and one that would go over a
    /// message's limits is turned away.
    pub fn finish(
        &mut self,
        id: &str,
        result: Result<Arc<Attachment>, AttachError>,
        preview: Option<P>,
    ) -> Finished {
        let Some(index) = self.items.iter().position(|item| item.id == id) else {
            if let Some((_, item)) = self.retained.values_mut().find(|(_, item)| item.id == id) {
                item.complete(result, preview);
            }
            return Finished::Gone;
        };
        if self.items[index].state != State::Preparing {
            return Finished::Gone;
        }
        let attachment = match result {
            Ok(attachment) => attachment,
            Err(error) => {
                self.items[index].fail(error);
                return Finished::Failed;
            }
        };
        let fingerprint = fingerprint(&self.items[index].name, &attachment);
        if self
            .items
            .iter()
            .any(|item| item.fingerprint == Some(fingerprint))
        {
            self.items.remove(index);
            return Finished::Duplicate;
        }
        let others = self.items.iter().filter_map(|item| match &item.state {
            State::Ready(attachment) => Some(&**attachment),
            _ => None,
        });
        if let Err(error) = attachments::check_more(others, &attachment) {
            self.items[index].fail(error);
            return Finished::Failed;
        }
        let item = &mut self.items[index];
        item.fingerprint = Some(fingerprint);
        item.state = State::Ready(attachment);
        item.preview = preview;
        Finished::Ready
    }

    /// Puts `files`, which went with a message that did not go, back in front
    /// of the one at `at`. All of them stay. An error says which limit of a
    /// message they are over together.
    pub fn bring_back(&mut self, at: usize, files: Vec<Staged<P>>) -> Result<(), AttachError> {
        let at = at.min(self.items.len());
        self.items.splice(at..at, files);
        let mut ready = self.items.iter().filter_map(|item| match &item.state {
            State::Ready(attachment) => Some(&**attachment),
            _ => None,
        });
        let last = ready.next_back();
        last.map_or(Ok(()), |last| attachments::check_more(ready, last))
    }

    /// Removes `id`, as its × does, keeping it in case undo brings its chip
    /// back.
    pub fn remove(&mut self, id: &str) -> Option<&Staged<P>> {
        let index = self.items.iter().position(|item| item.id == id)?;
        let item = self.items.remove(index);
        let context_id = item.context_id();
        self.retained.insert(context_id.clone(), (index, item));
        self.retained.get(&context_id).map(|(_, item)| item)
    }

    /// Follows the chips in `text` after an edit: an attachment whose chip
    /// was deleted goes, and one whose chip came back, as with undo, returns
    /// to where it was. Returns whether anything changed.
    pub fn reconcile(&mut self, text: &str) -> bool {
        let chips: Vec<String> = chip_links(text)
            .into_iter()
            .map(|chip| chip.context_id)
            .collect();
        let mut changed = false;
        let mut index = 0;
        while index < self.items.len() {
            let item = &self.items[index];
            let context_id = item.context_id();
            if item.chipped && !chips.contains(&context_id) {
                let item = self.items.remove(index);
                self.retained.insert(context_id, (index, item));
                changed = true;
            } else {
                index += 1;
            }
        }
        for context_id in chips {
            if let Some((index, item)) = self.retained.remove(&context_id) {
                let index = index.min(self.items.len());
                self.items.insert(index, item);
                changed = true;
            }
        }
        changed
    }

    /// What goes with a message of `text`, and the text to send: the ready
    /// attachments in order, each with its chip's record when the text has
    /// its chip, and the text with any chip that names nothing ready shown
    /// as its label outside code. Empties the composer's attachments.
    pub fn outgoing(&mut self, text: &str) -> (String, Vec<Outgoing>) {
        let chips = chip_links(text);
        let items = self.take();
        let ready: Vec<(String, Staged<P>)> = items
            .into_iter()
            .filter(|item| matches!(item.state, State::Ready(_)))
            .map(|item| (item.context_id(), item))
            .collect();
        let mut sent = String::with_capacity(text.len());
        let mut last = 0;
        let mut code = crate::markdown::code_ranges(text).peekable();
        for chip in &chips {
            if ready.iter().any(|(id, _)| *id == chip.context_id) {
                continue;
            }
            // A pasted example of a context link is literal Markdown.
            while code.next_if(|span| span.end <= chip.range.start).is_some() {}
            if code
                .peek()
                .is_some_and(|span| span.contains(&chip.range.start))
            {
                continue;
            }
            sent.push_str(&text[last..chip.range.start]);
            sent.push_str(&chip.label);
            last = chip.range.end;
        }
        sent.push_str(&text[last..]);
        let outgoing = ready
            .into_iter()
            .filter_map(|(context_id, item)| {
                let State::Ready(attachment) = item.state else {
                    return None;
                };
                let chip = chips
                    .iter()
                    .find(|chip| chip.context_id == context_id)
                    .map(|chip| ChipRecord {
                        image: item.kind == Kind::Image,
                        context_id,
                        label: chip.label.clone(),
                        name: item.name,
                        mime_type: mime_type(&attachment).to_owned(),
                        size_bytes: attachment.size_bytes(),
                    });
                Some(Outgoing { attachment, chip })
            })
            .collect();
        (sent, outgoing)
    }
}

impl<P> Draft<Staged<P>> {
    /// Starts taking files of these `names` in while no composer holds the draft: each goes
    /// to the end, and so does its chip where it gets one. Gives their ids, to
    /// [`complete`](Staged::complete) them.
    pub fn begin(&mut self, names: &[String]) -> Vec<String> {
        let mut attachments =
            ComposerAttachments::from_items(std::mem::take(&mut self.attachments));
        let begun = names.iter().map(|name| {
            let chipped = gets_chip(name, &self.text);
            let staged = attachments.begin(name, chipped);
            if chipped {
                if !self.text.is_empty() && !self.text.ends_with(char::is_whitespace) {
                    self.text.push(' ');
                }
                self.text.push_str(&staged.chip());
                self.text.push(' ');
            }
            staged.id.clone()
        });
        let ids = begun.collect();
        self.attachments = attachments.into_items();
        ids
    }
}

impl<P> Staged<P> {
    /// Ends taking it in a draft that is not on screen, where nothing else
    /// is checked until it comes back.
    pub fn complete(&mut self, result: Result<Arc<Attachment>, AttachError>, preview: Option<P>) {
        if self.state != State::Preparing {
            return;
        }
        match result {
            Ok(attachment) => {
                self.fingerprint = Some(fingerprint(&self.name, &attachment));
                self.state = State::Ready(attachment);
                self.preview = preview;
            }
            Err(error) => self.fail(error),
        }
    }

    fn fail(&mut self, error: AttachError) {
        self.state = State::Failed(error);
        self.chipped = false;
    }
}

fn mime_type(attachment: &Attachment) -> &str {
    match attachment {
        Attachment::Image(image) => &image.mime_type,
        Attachment::File(file) => &file.mime_type,
    }
}

/// What tells a repeat of the same file: its name, size and bytes, as
/// upstream's `composerImageDedupKey`.
fn fingerprint(name: &str, attachment: &Attachment) -> u64 {
    let mut hasher = DefaultHasher::new();
    name.hash(&mut hasher);
    attachment.size_bytes().hash(&mut hasher);
    match attachment {
        Attachment::Image(image) => image.data_url.hash(&mut hasher),
        Attachment::File(file) => file.bytes.hash(&mut hasher),
    }
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tern_core::outgoing::context_records;
    use tern_protocol::command::ContextRecord;

    type List = ComposerAttachments<()>;

    fn add(list: &mut List, name: &str, bytes: &[u8], chipped: bool) -> (String, Finished) {
        let id = list.begin(name, chipped).id.clone();
        let finished = list.finish(&id, attachments::attach(name, bytes.to_vec()), None);
        (id, finished)
    }

    fn names(list: &List) -> Vec<&str> {
        list.items().iter().map(|item| item.name.as_str()).collect()
    }

    fn chip_of(list: &List, name: &str) -> String {
        list.items()
            .iter()
            .find(|item| item.name == name)
            .expect("attached")
            .chip()
    }

    #[test]
    fn keeps_the_order_they_were_added_in() {
        let mut list = List::default();
        let first = list.begin("a.png", false).id.clone();
        add(&mut list, "b.png", b"b", false);
        // The first finishes last, and keeps its place.
        list.finish(&first, attachments::attach("a.png", b"a".to_vec()), None);
        add(&mut list, "notes.md", b"# hi", false);
        assert_eq!(names(&list), ["a.png", "b.png", "notes.md"]);
        assert_eq!(list.items()[2].kind, Kind::File);
        assert_eq!(list.items()[0].size_bytes(), Some(1));
    }

    #[test]
    fn is_preparing_until_read() {
        let mut list = List::default();
        let id = list.begin("a.png", false).id.clone();
        assert!(list.preparing());
        assert!(!list.any_ready());
        list.finish(&id, attachments::attach("a.png", b"a".to_vec()), None);
        assert!(!list.preparing());
        assert!(list.any_ready());
    }

    #[test]
    fn drops_a_repeat_of_the_same_file() {
        let mut list = List::default();
        assert_eq!(add(&mut list, "a.png", b"same", false).1, Finished::Ready);
        assert_eq!(
            add(&mut list, "a.png", b"same", false).1,
            Finished::Duplicate
        );
        // The same name with other bytes, or the same bytes under another
        // name, is another file.
        assert_eq!(add(&mut list, "a.png", b"other", false).1, Finished::Ready);
        assert_eq!(add(&mut list, "b.png", b"same", false).1, Finished::Ready);
        assert_eq!(names(&list), ["a.png", "a.png", "b.png"]);
    }

    #[test]
    fn keeps_what_was_turned_away_with_why() {
        let mut list = List::default();
        let (_, finished) = add(&mut list, "photo.heic", b"x", true);
        assert_eq!(finished, Finished::Failed);
        let big = vec![0; attachments::MAX_IMAGE_BYTES as usize + 1];
        add(&mut list, "big.png", &big, false);
        let states: Vec<&State> = list.items().iter().map(|item| &item.state).collect();
        assert_eq!(
            states,
            [
                &State::Failed(AttachError::Unsupported("photo.heic".into())),
                &State::Failed(AttachError::TooLarge("big.png".into())),
            ]
        );
        assert!(!list.any_ready());
        // Its chip can go without taking it along.
        assert!(!list.reconcile(""));
        assert_eq!(names(&list), ["photo.heic", "big.png"]);
    }

    #[test]
    fn turns_away_what_goes_over_a_messages_limits() {
        let mut list = List::default();
        let images = attachments::MAX_TOTAL_IMAGE_BYTES / attachments::MAX_IMAGE_BYTES;
        for index in 0..images {
            let bytes = vec![index as u8; attachments::MAX_IMAGE_BYTES as usize];
            assert_eq!(
                add(&mut list, &format!("{index}.png"), &bytes, false).1,
                Finished::Ready
            );
        }
        assert_eq!(
            add(&mut list, "one-more.png", b"x", false).1,
            Finished::Failed
        );
        assert_eq!(
            list.items().last().map(|item| &item.state),
            Some(&State::Failed(AttachError::TooMuch))
        );
    }

    #[test]
    fn what_comes_back_stays_over_a_messages_limits_which_are_told() {
        let of = |names: std::ops::Range<usize>| {
            let mut list = List::default();
            for name in names {
                add(&mut list, &format!("{name}.md"), b"x", false);
            }
            list
        };
        let mut list = of(0..attachments::MAX_ATTACHMENTS - 1);
        let one = of(100..101).into_items();
        assert_eq!(list.bring_back(0, one), Ok(()));
        assert_eq!(names(&list)[..2], ["100.md", "0.md"]);
        let more = of(200..202).into_items();
        assert_eq!(list.bring_back(1, more), Err(AttachError::TooMany));
        assert_eq!(list.items().len(), attachments::MAX_ATTACHMENTS + 2);
        assert_eq!(names(&list)[..4], ["100.md", "200.md", "201.md", "0.md"]);
    }

    #[test]
    fn removing_one_leaves_the_rest_in_order() {
        let mut list = List::default();
        add(&mut list, "a.png", b"a", false);
        let (b, _) = add(&mut list, "b.png", b"b", false);
        add(&mut list, "c.png", b"c", false);
        assert_eq!(
            list.remove(&b).map(|item| item.name.clone()),
            Some("b.png".into())
        );
        assert_eq!(names(&list), ["a.png", "c.png"]);
        assert!(list.remove(&b).is_none());
    }

    #[test]
    fn one_removed_on_its_way_in_stays_gone() {
        let mut list = List::default();
        let id = list.begin("a.png", false).id.clone();
        list.remove(&id);
        let finished = list.finish(&id, attachments::attach("a.png", b"a".to_vec()), None);
        assert_eq!(finished, Finished::Gone);
        assert!(list.is_empty());
    }

    #[test]
    fn chips_are_context_links_to_the_attachment() {
        let mut list = List::default();
        add(&mut list, "Screen [1].png", b"a", true);
        add(&mut list, "notes.md", b"n", true);
        let image = &list.items()[0];
        assert_eq!(
            image.chip(),
            format!(
                "![Screen 1 .png](tern-context://v1/image/image_{})",
                image.id
            )
        );
        let file = &list.items()[1];
        assert_eq!(
            file.chip(),
            format!("[notes.md](tern-context://v1/file/file_{})", file.id)
        );
    }

    #[test]
    fn finds_the_chips_in_text() {
        let text = "see ![a.png](tern-context://v1/image/image_1) and \
                    [b.md](tern-context://v1/file/file_2), \
                    [old](tern-context://v1/thread/thread_3) [x](tern-context://v1/image/bad id)";
        let chips = chip_links(text);
        let found: Vec<(&str, &str)> = chips
            .iter()
            .map(|chip| (&text[chip.range.clone()], chip.context_id.as_str()))
            .collect();
        assert_eq!(
            found,
            [
                ("![a.png](tern-context://v1/image/image_1)", "image_1"),
                ("[b.md](tern-context://v1/file/file_2)", "file_2"),
            ]
        );
        assert_eq!(chips[0].label, "a.png");
    }

    #[test]
    fn an_image_gets_a_chip_only_among_words() {
        let chip = "![a.png](tern-context://v1/image/image_1)";
        assert!(!gets_chip("shot.png", ""));
        assert!(!gets_chip("shot.png", &format!("  {chip} \n")));
        assert!(gets_chip("shot.png", &format!("look at {chip}")));
        assert!(gets_chip("shot.png", "look"));
        // A file always gets one.
        assert!(gets_chip("notes.md", ""));
    }

    #[test]
    fn deleting_a_chip_removes_its_attachment_and_undo_brings_it_back() {
        let mut list = List::default();
        add(&mut list, "a.png", b"a", true);
        add(&mut list, "b.png", b"b", true);
        add(&mut list, "c.png", b"c", false);
        let (a, b) = (chip_of(&list, "a.png"), chip_of(&list, "b.png"));
        let text = format!("look {a} {b} here");
        assert!(!list.reconcile(&text));

        // Backspace over b's chip.
        let edited = format!("look {a}  here");
        assert!(list.reconcile(&edited));
        assert_eq!(names(&list), ["a.png", "c.png"]);

        // Undo brings the chip back, and b with it, in its place.
        assert!(list.reconcile(&text));
        assert_eq!(names(&list), ["a.png", "b.png", "c.png"]);
    }

    #[test]
    fn an_attachment_without_a_chip_stays_whatever_the_text_says() {
        let mut list = List::default();
        add(&mut list, "a.png", b"a", false);
        assert!(!list.reconcile(""));
        assert_eq!(names(&list), ["a.png"]);
    }

    #[test]
    fn removing_with_its_x_comes_back_with_its_chip() {
        let mut list = List::default();
        let (id, _) = add(&mut list, "a.png", b"a", true);
        let chip = chip_of(&list, "a.png");
        list.remove(&id);
        // The app takes the chip out of the text, and undo puts it back.
        assert!(!list.reconcile(""));
        assert!(list.reconcile(&chip));
        assert_eq!(names(&list), ["a.png"]);
    }

    #[test]
    fn sends_what_is_ready_with_its_chips_records() {
        let mut list = List::default();
        add(&mut list, "a.png", b"a", true);
        add(&mut list, "b.png", b"b", false);
        list.begin("slow.png", true);
        add(&mut list, "bad.heic", b"x", true);
        let chips: Vec<String> = list.items().iter().map(Staged::chip).collect();
        let text = format!("{} then {} and {}", chips[0], chips[2], chips[3]);

        let (sent, outgoing) = list.outgoing(&text);
        // Chips that name nothing ready show as their labels.
        assert_eq!(sent, format!("{} then slow.png and bad.heic", chips[0]));
        assert_eq!(outgoing.len(), 2);
        assert_eq!(outgoing[0].attachment.name(), "a.png");
        assert!(outgoing[0].chip.is_some());
        assert_eq!(outgoing[1].attachment.name(), "b.png");
        assert!(outgoing[1].chip.is_none());
        assert!(list.is_empty());
    }

    #[test]
    fn only_unresolved_links_outside_code_become_labels() {
        let link = "![shot](tern-context://v1/image/sample)";
        let code = format!("```md\n{link}\n```");
        let text = format!("{link}\n{code}\n{link}\n{code}");
        let (sent, outgoing) = List::default().outgoing(&text);
        assert_eq!(sent, format!("shot\n{code}\nshot\n{code}"));
        assert!(outgoing.is_empty());
    }

    #[test]
    fn records_name_the_stored_attachments() {
        let mut list = List::default();
        let (a, _) = add(&mut list, "a.png", b"abc", true);
        add(&mut list, "b.png", b"b", false);
        add(&mut list, "c.md", b"c", true);
        let text: String = list
            .items()
            .iter()
            .filter(|item| item.chipped)
            .map(Staged::chip)
            .collect();
        let (_, outgoing) = list.outgoing(&text);
        let chips = outgoing.into_iter().map(|outgoing| outgoing.chip).collect();
        let stored = [
            json!({"id": "s1"}),
            json!({"id": "s2"}),
            json!({"id": "s3"}),
        ];
        assert_eq!(
            context_records(chips, &stored),
            [
                ContextRecord::Image {
                    version: 1,
                    context_id: format!("image_{a}"),
                    label: "a.png".into(),
                    attachment_id: "s1".into(),
                    name: "a.png".into(),
                    mime_type: "image/png".into(),
                    size_bytes: 3,
                },
                ContextRecord::File {
                    version: 1,
                    context_id: text
                        .rsplit_once("file/")
                        .map(|(_, id)| id.trim_end_matches(')').to_owned())
                        .unwrap(),
                    label: "c.md".into(),
                    attachment_id: "s3".into(),
                    name: "c.md".into(),
                    mime_type: "text/markdown".into(),
                    size_bytes: 1,
                },
            ]
        );
    }

    #[test]
    fn a_draft_away_from_the_screen_takes_files_at_its_end() {
        let begun = |held: &str, names: &[&str]| {
            let mut list = List::default();
            add(&mut list, "held.png", b"a", false);
            let mut draft = Draft {
                text: held.into(),
                attachments: list.into_items(),
            };
            let names: Vec<String> = names.iter().map(|name| (*name).into()).collect();
            let ids = draft.begin(&names);
            let list = List::from_items(draft.attachments);
            assert!(list.preparing());
            let new = list.items()[1..].iter().map(|item| item.id.clone());
            assert_eq!(new.collect::<Vec<_>>(), ids);
            let chips = names.iter().map(|name| chip_of(&list, name));
            (draft.text, chips.collect::<Vec<_>>())
        };
        let (text, chips) = begun("See", &["a.md", "b.png"]);
        assert_eq!(text, format!("See {} {} ", chips[0], chips[1]));
        // As in a composer, an image gets no chip where there are no words.
        let (text, chips) = begun("", &["b.png", "a.md"]);
        assert_eq!(text, format!("{} ", chips[1]));
    }

    #[test]
    fn a_draft_away_from_the_screen_still_finishes() {
        let mut list = List::default();
        let id = list.begin("a.png", true).id.clone();
        let mut kept = list.take();
        kept[0].complete(attachments::attach("a.png", b"a".to_vec()), Some(()));
        let mut back = List::from_items(kept);
        assert!(back.any_ready());
        // The finish meant for the screen then finds nothing to do.
        assert_eq!(
            back.finish(&id, attachments::attach("a.png", b"a".to_vec()), None),
            Finished::Gone
        );
        assert!(back.any_ready());
    }
}
