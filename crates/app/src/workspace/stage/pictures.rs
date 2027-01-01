use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui_kit::Image;
use tern_composer::composer_attachments::Staged;
use tern_composer::drafts::Draft;
use tern_composer::returned::Insertion;
use tern_composer_view::intake::Preview;

use crate::state::{File, PictureId};

/// The previews of the files that the state has, by the numbers it knows them by.
pub(in crate::workspace) struct Pictures(HashMap<PictureId, Arc<Image>>);

impl Pictures {
    pub(in crate::workspace) fn none() -> Self {
        Self(HashMap::new())
    }

    /// Holds `preview` for the state.
    pub(in crate::workspace) fn hold(&mut self, preview: Preview) -> PictureId {
        let id = PictureId::fresh();
        self.0.insert(id, preview);
        id
    }

    /// The files of a composer, as the state takes them.
    pub(in crate::workspace) fn give(&mut self, files: Vec<Staged<Preview>>) -> Vec<File> {
        let files = files.into_iter();
        files
            .map(|file| file.with_preview(|preview| Some(self.hold(preview))))
            .collect()
    }

    /// The same of a draft.
    pub(in crate::workspace) fn give_draft(
        &mut self,
        draft: Draft<Staged<Preview>>,
    ) -> Draft<File> {
        Draft {
            text: draft.text,
            attachments: self.give(draft.attachments),
        }
    }

    /// Those of the state, as a composer holds them.
    pub(in crate::workspace) fn take_back(&self, files: Vec<File>) -> Vec<Staged<Preview>> {
        let files = files.into_iter();
        files
            .map(|file| file.with_preview(|id| self.0.get(&id).cloned()))
            .collect()
    }

    /// The same of what came back to one.
    pub(in crate::workspace) fn bring_back(
        &self,
        back: Vec<Insertion<PictureId>>,
    ) -> Vec<Insertion<Preview>> {
        let back = back.into_iter().map(|insertion| Insertion {
            at: insertion.at,
            text: insertion.text,
            files_at: insertion.files_at,
            files: self.take_back(insertion.files),
        });
        back.collect()
    }

    /// The pictures that go by these names in a conversation.
    pub(in crate::workspace) fn named(
        &self,
        previews: &[(String, Option<PictureId>)],
    ) -> Vec<(String, Option<Preview>)> {
        let named = previews.iter().map(|(name, id)| {
            let picture = id.as_ref().and_then(|id| self.0.get(id));
            (name.clone(), picture.cloned())
        });
        named.collect()
    }

    /// Drops those that are in no `use` any more. It waits for the end of an update: a file on
    /// its way back to a composer is in none for a moment.
    pub(in crate::workspace) fn keep(&mut self, used: &HashSet<PictureId>) {
        self.0.retain(|id, _| used.contains(id));
    }

    #[cfg(test)]
    pub(in crate::workspace) fn count(&self) -> usize {
        self.0.len()
    }
}
