//! The composer of a conversation, which is `tern_composer_view::composer`'s. What the
//! conversation and the other features have of it is put together here as it is drawn.

use tern_composer_view::card::{Failure, Parts, QuestionWords};
use tern_composer_view::composer::{Settings, Uses};
use tern_conversation_view::rows::sent_prompts;

use super::*;
use crate::state::TalkFailure;
use crate::{SendAlternate, ToggleModelPicker, keymap};

#[cfg(test)]
mod history_tests;
#[cfg(test)]
mod list_tests;

/// The composer of the conversation that `cx` is of.
pub(super) fn new(window: &mut Window, cx: &mut Context<PaneView>) -> Entity<Composer> {
    let uses = Uses {
        settings,
        open_models: |window, cx| window.dispatch_action(Box::new(ToggleModelPicker), cx),
    };
    let composer = cx.new(|cx| Composer::new(uses, window, cx));
    // The view draws it, so it is drawn again with it.
    cx.observe(&composer, |_, _, cx| cx.notify()).detach();
    #[expect(
        clippy::disallowed_methods,
        reason = "the user goes through them outside the update of the conversation"
    )]
    let view = cx.weak_entity();
    composer.update(cx, |composer, _| {
        composer.browse_sent(move |cx| {
            let view = view.upgrade();
            let view = view.as_ref().map(|view| view.read(cx));
            // A conversation of no thread has none.
            let view = view.filter(|view| view.talk.thread().is_some());
            view.map_or_else(Vec::new, |view| {
                sent_prompts(view.conversation.read(cx).rows())
            })
        });
    });
    composer
}

/// What the user chose for it in the settings.
fn settings(cx: &App) -> Settings {
    let prefs = prefs::get(cx);
    let keys = keymap::keys_for("composer.sendAlternate", cx);
    let enter = tern_shortcuts_view::keybindings::Keys::parse(keymap::primary_key!("enter"));
    Settings {
        follow_up: prefs.follow_up,
        continues_lists: prefs.continue_markdown_lists,
        skills_in_commands: prefs.skills_in_slash_menu,
        alternate_keys: keymap::symbols_for("composer.sendAlternate", cx),
        alternate_is_enter: keys == enter,
    }
}

impl PaneView {
    pub fn composer(&self) -> &Entity<Composer> {
        &self.composer
    }

    /// The composer with what shows above it.
    pub(super) fn render_composer(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let controls = self.controls.draw(cx);
        let conversation = self.conversation.read(cx);
        let (locale, finds) = (conversation.reading.locale, conversation.find_open());
        let question = self.question().map(|shown| QuestionWords {
            placeholder: question_banner::placeholder(&shown.active, locale),
            previous: t(cx).previous_question,
            next: question_banner::next_label(&shown.active, shown.responding, cx),
        });
        let parts = Parts {
            mode: controls.mode,
            model: controls.model,
            notice: controls.notice,
            limit_banner: self.render_limit_banner(cx),
            question_banner: self.render_question_banner(cx),
            question,
            queue_notice: self.queue_notice(cx),
            failure: self.failure_notice(cx),
            gallery: attach::gallery(self.asks.with(PaneAsk::Image)),
            leaves_escape: finds,
        };
        let alternate = cx.listener(|this, _: &SendAlternate, window, cx| {
            let composer = this.composer.clone();
            composer.update(cx, |composer, cx| composer.send_alternate(window, cx));
        });
        let edit_last = cx.listener(Self::edit_last_queued);
        let keys = |column: Div| column.on_action(alternate).on_action(edit_last);
        let composer = self.composer.clone();
        composer.update(cx, |composer, cx| composer.render(parts, keys, window, cx))
    }

    /// What failed, above the composer. A new thread that did not find its
    /// project's folder has the button that changes the folder.
    fn failure_notice(&self, cx: &mut Context<Self>) -> Option<Failure> {
        Some(match self.talk.failure()? {
            TalkFailure::NoFolder(_) => {
                let change =
                    |view: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                        view.asks.send(PaneAsk::ChangeProjectFolder, cx)
                    };
                let change = Button::new("change-project-folder")
                    .outline()
                    .xsmall()
                    .label(t(cx).change_folder)
                    .on_click(cx.listener(change));
                Failure {
                    says: folder_change::missing(cx).to_owned(),
                    action: Some(change.into_any_element()),
                }
            }
            TalkFailure::Of(attempt, reason) => Failure {
                says: composer_text::t(cx).failed(*attempt, reason),
                action: None,
            },
            TalkFailure::Cannot(why) => Failure {
                says: composer_text::t(cx).failed(why.attempt(), &sending::reason(*why, cx)),
                action: None,
            },
        })
    }
}
