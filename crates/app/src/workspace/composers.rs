//! What the composers ask, and what they hold as they go from one place to another.

use std::path::PathBuf;

use tern_composer::drafts::Draft;
use tern_composer_view::composer::{Ask, Composer};
use tern_composer_view::intake;

use super::*;
use crate::state::{DraftPlace, OpenTalk, PicksFor, StreamId, TakesPicked};

/// Where a composer is: what it asks is of that.
#[derive(Clone, PartialEq)]
pub(super) struct At {
    place: Option<DraftPlace>,
    stream: StreamId,
}

impl Workspace {
    pub(super) fn composer(&self, pane: Pane, cx: &App) -> Entity<Composer> {
        self.stage
            .conversations
            .of(pane)
            .read(cx)
            .composer()
            .clone()
    }

    /// Has the composer of `pane` be where the conversation is, and hold what was typed there.
    /// What it held until then stays where it was.
    pub(super) fn turn_composer(&mut self, pane: Pane, talk: OpenTalk, cx: &mut Context<Self>) {
        let OpenTalk {
            thread: _,
            stream,
            place,
        } = talk;
        let at = At { place, stream };
        let before = self.stage.conversations.at(pane);
        if before.as_ref() == Some(&at) {
            return;
        }
        let from = before.replace(at.clone()).and_then(|before| before.place);
        let moves = from != at.place;
        let is_somewhere = at.place.is_some();
        let asks = self.sending(move |ask| (pane, at.clone(), ask), Self::composer_asks, cx);
        let composer = self.composer(pane, cx);
        let held = composer.update(cx, |composer, cx| {
            let held = moves.then(|| composer.leave(cx));
            composer.turn(is_somewhere, asks, cx);
            held
        });
        let Some(held) = held else {
            return;
        };
        let held = self.stage.conversations.pictures.give_draft(held);
        let turned = Input::Talk(TalkChange::Turned { pane, from, held });
        let out = self.state.apply(turned, cx.background_executor().now());
        let Some(Reply::Draft(Draft { text, attachments })) = out.reply else {
            unreachable!("a composer that goes elsewhere gets what is kept there");
        };
        let draft = Draft {
            text,
            attachments: self.stage.conversations.pictures.take_back(attachments),
        };
        composer.update(cx, |composer, cx| composer.hold(draft, cx));
    }

    /// Does what the composer of `pane` asked where it was `at`.
    fn composer_asks(
        &mut self,
        (pane, at, ask): (Pane, At, Ask),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let At { place, stream } = at;
        let asks = |ask| Input::Talk(TalkChange::Asked { stream, ask });
        let answers = |ask| asks(TalkAsk::Answer(ask));
        let composer = self.composer(pane, cx);
        let pictures = &mut self.stage.conversations.pictures;
        let asked = match ask {
            Ask::Send {
                question,
                editing,
                alternate,
            } => {
                let Some(place) = place else {
                    return;
                };
                let held = composer.read(cx).draft(cx);
                let composed =
                    composer.update(cx, |composer, cx| composer.text_composed(window, cx));
                let ask = Box::new(SendAsk {
                    place,
                    question,
                    editing,
                    held: pictures.give_draft(held),
                    composed,
                    follow_up: prefs::get(cx).follow_up,
                    alternate,
                    time: Timestamp::now(),
                });
                Input::Talk(TalkChange::Send { pane, ask })
            }
            Ask::Stop => asks(TalkAsk::Stop),
            Ask::Resume => {
                let Some(DraftPlace::Thread(thread)) = place else {
                    return;
                };
                let resume = tern_composer::command::resume_queue(thread);
                asks(TalkAsk::Send(Box::new(resume)))
            }
            Ask::Dismiss(run) => asks(TalkAsk::Dismiss(run)),
            Ask::Attach => asks(TalkAsk::Attach),
            Ask::Pick => return self.pick_files(pane, place, window, cx),
            Ask::Type { question, text } => answers(AnswerAsk::Type { question, text }),
            Ask::Leave {
                question,
                step,
                composed,
                files,
            } => answers(AnswerAsk::Step {
                question,
                step,
                composed,
                files: pictures.give(files),
            }),
            Ask::BringBack { text } => answers(AnswerAsk::BringBack { text }),
            Ask::Search(query) => return self.search_files(&composer, query, cx),
            Ask::FileRead {
                file,
                result,
                preview,
            } => {
                let preview = preview.map(|preview| pictures.hold(preview));
                let read = TalkChange::FileRead {
                    file,
                    result,
                    preview,
                };
                return self.take(Input::Talk(read), cx);
            }
            Ask::TakeDraft => return self.give_back(pane, &composer, window, cx),
        };
        self.take(asked, cx);
        composer.update(cx, |composer, cx| composer.settle(window, cx));
    }

    /// Has the user pick files for the composer of `pane` at `place`. They go there wherever
    /// the user is by the time that they have picked them.
    fn pick_files(
        &self,
        pane: Pane,
        place: Option<DraftPlace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(picks) = place.and_then(|place| self.state.picks_for(pane, place)) else {
            return;
        };
        let paths = intake::ask_for_files(cx);
        cx.spawn_in(window, async move |this, cx| {
            let Some(paths) = paths.await else {
                return;
            };
            // The window can have closed meanwhile.
            let _ = this.update_in(cx, |this, window, cx| {
                this.take_picked(pane, picks, paths, window, cx);
            });
        })
        .detach();
    }

    /// Has what the files at `paths` were picked for take them, as the state says.
    fn take_picked(
        &mut self,
        pane: Pane,
        picks: PicksFor,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let names = paths.iter().map(|path| intake::file_name(path)).collect();
        let picked = Input::Talk(TalkChange::Picked { picks, names });
        let Some(Reply::Picked(takes)) = self.take_for_reply(picked, cx) else {
            return;
        };
        self.composer(pane, cx)
            .update(cx, |composer, cx| match takes {
                TakesPicked::Composer => composer.attach_picked(paths, window, cx),
                TakesPicked::Draft(files) => {
                    composer.read_picked(files.into_iter().zip(paths), window, cx);
                }
            });
    }

    /// Asks the server for the files of the folder on screen that match `query`.
    fn search_files(&self, composer: &Entity<Composer>, query: String, cx: &mut Context<Self>) {
        match (self.backend(), self.state.composer_folder()) {
            (Some(backend), Some(cwd)) => backend.search_entries(cwd.to_owned(), query),
            // A new thread without a project has no folder yet.
            (Some(_), None) => {
                let none = SearchEntriesResult {
                    entries: Vec::new(),
                    truncated: false,
                };
                composer.update(cx, |composer, cx| composer.take_files(query, Ok(none), cx));
            }
            (None, _) => {}
        }
    }

    /// Gives a composer that can take it what came back to it.
    fn give_back(
        &mut self,
        pane: Pane,
        composer: &Entity<Composer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let held = composer.update(cx, |composer, cx| composer.takes_draft(window, cx));
        let Some((text, files)) = held else {
            return;
        };
        let back = Input::Talk(TalkChange::BringBack { pane, text, files });
        if let Some(Reply::Returned(back)) = self.take_for_reply(back, cx) {
            let back = self.stage.conversations.pictures.bring_back(back);
            composer.update(cx, |composer, cx| composer.take_back(back, window, cx));
        }
    }
}
