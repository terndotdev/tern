//! The menu typing `@`, `/` or `$` opens over the composer, which
//! `tern_composer_view::menu` keeps and draws. The thread view says what the
//! composer is like, asks for the project's files and takes the arrows no
//! menu takes.

use tern_composer_view::menu::{self, Menu, Scope};
use tern_protocol::project::SearchEntriesResult;

use super::*;
use crate::ToggleModelPicker;

impl ThreadView {
    pub fn set_command_catalog(&mut self, source: CatalogSource) {
        self.mention_menu.set_catalog(source);
    }

    /// Takes the server's answer to a file search the menu asked for.
    pub fn receive_files(
        &mut self,
        query: String,
        result: Result<SearchEntriesResult, String>,
        cx: &mut Context<Self>,
    ) {
        if self.mention_menu.take_files(query, result) {
            cx.notify();
        }
    }

    /// Whether the `/` menu offers `/side` and `/btw`: in the main view, on
    /// a thread that can start a side chat.
    fn offers_side_chat(&self) -> bool {
        !self.side_pane
            && self.shell_thread.as_ref().is_some_and(|shell| {
                Some(&shell.id) == self.open.as_ref()
                    && tern_conversation::side_chat::blocked(Some(shell), self.side_chat_support)
                        .is_none()
            })
    }
}

/// What the menu asks of the thread view.
impl menu::Host for ThreadView {
    fn menu(&self) -> &Menu {
        &self.mention_menu
    }

    fn menu_mut(&mut self) -> &mut Menu {
        &mut self.mention_menu
    }

    fn opens_menu(&self) -> bool {
        (self.open.is_some() || self.draft.is_some()) && !self.composer_history.shows_sent()
    }

    fn menu_scope(&self, cx: &App) -> Scope {
        Scope {
            attached: !self.attachments.is_empty(),
            skills_in_commands: prefs::get(cx).skills_in_slash_menu,
            side_chat: self.offers_side_chat(),
        }
    }

    fn search_files(&mut self, query: String, cx: &mut Context<Self>) {
        cx.emit(ThreadViewEvent::SearchFiles(query));
    }

    fn open_model_menu(window: &mut Window, cx: &mut Context<Self>) {
        window.dispatch_action(Box::new(ToggleModelPicker), cx);
    }

    fn arrow(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.recall_message(down, window, cx);
    }
}
