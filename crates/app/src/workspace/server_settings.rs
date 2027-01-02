//! The settings of the servers, as the menus and the settings page show them, and changing them.

use tern_backend::Event;
use tern_conversation::mcp::Asked;
use tern_core::RpcError;
use tern_protocol::server::{ServerSettings, SettingsPatch, UPDATE_SETTINGS, UpdateSettingsInput};
use tern_scheduled::workflows::Failure;

use super::*;
use crate::settings_page::given::{Around, AsOf, Asks, Change, Details, Given, Offers};
use crate::state::settings_page::{OpenSettings, SettingsChange};

#[cfg(test)]
mod tests;

/// What the settings page goes by, with what the user changes by it.
pub(super) fn given(door: &Door, cx: &Context<Workspace>) -> Given {
    Given::new(Asks {
        page: door.telling(|change| change, Workspace::change_settings_page, cx),
        update: door.telling(
            |patch| patch,
            |this, patch, _| this.update_server_settings(patch),
            cx,
        ),
        change: door.telling(|change| change, Workspace::change_server_settings, cx),
        sign_in: door.sending(
            |asked: Asked| asked,
            |this, asked, window, cx| {
                this.open_mcp_sign_in(asked.target, asked.at, window, cx);
            },
            cx,
        ),
    })
}

impl Workspace {
    fn change_settings_page(&mut self, change: SettingsChange, cx: &mut Context<Self>) {
        // The page says what it drew last, which changes nothing that shows.
        self.take_again(Input::SettingsPage(change), cx);
    }

    /// Has the page go on with the section that is chosen by now and with what is open there.
    pub(super) fn show_settings_page(&self, shown: Option<OpenSettings>, cx: &mut Context<Self>) {
        let pages = &self.stage.pages;
        let places = |page: &OpenSettings| (page.chosen, page.opened.clone());
        let places = |page: Option<&OpenSettings>| page.map(places);
        let is_same = places(pages.given.read(cx).page()) == places(shown.as_ref());
        pages.given.update(cx, |given, _| given.show_page(shown));
        // Another section drawn is no news to the page.
        if let Some(page) = pages.settings().filter(|_| !is_same) {
            page.update(cx, SettingsPage::follow);
        }
    }

    /// Shows the settings of the server on screen in the menu bar and on the settings page.
    /// `None` until it sent them.
    pub(super) fn show_settings(
        &mut self,
        settings: Option<ServerSettings>,
        cx: &mut Context<Self>,
    ) {
        crate::set_server_menus(settings.as_ref(), cx);
        let given = &self.stage.pages.given;
        given.update(cx, |given, cx| given.show_settings(settings, cx));
        // The sections hear of it once this update is over, and read the rest then too.
        self.surround_settings(cx);
    }

    /// Gives the settings page what it goes by of the window, before that is drawn or a section
    /// reads it again. The dialogs of the backup stay once the page closes, so the connections
    /// are given then too.
    pub(super) fn surround_settings(&self, cx: &mut Context<Self>) {
        let connected = self.servers().keys().filter_map(|key| {
            let backend = self.connected_backend(key)?;
            Some((key.clone(), backend.clone()))
        });
        let mut around = Around {
            locked: self.state.lock_reason().is_some(),
            server: self.servers().active_key().cloned(),
            connected: connected.collect(),
            sign_ins: Vec::new(),
        };
        let given = &self.stage.pages.given;
        if !self.state.is_open(Layer::Settings) {
            given.update(cx, |given, _| given.surround(around));
            return;
        }
        let settings = given.read(cx).settings();
        let names = settings.into_iter().flat_map(|all| all.mcp_servers.keys());
        let asked = names.filter_map(|name| {
            let asked = self.mcp_sign_in_request(name, cx)?;
            Some((name.clone(), asked))
        });
        around.sign_ins = asked.collect();
        let server = self.servers().active();
        let (config, rows) = (
            server.map(state::Server::config_as_of),
            server.map(state::Server::rows_revision),
        );
        given.update(cx, |given, _| {
            given.surround(around);
            let Details { offers, projects } = given.details_mut();
            AsOf::keep(offers, config, || {
                Some(Offers {
                    config: self.server_config()?.clone(),
                    models: self.state.models().to_vec(),
                })
            });
            AsOf::keep(projects, rows, || Some(self.shell().projects.clone()));
        });
    }

    /// Turns the server's next-prompt suggestions on or off.
    pub(super) fn toggle_suggestions(&mut self, cx: &mut Context<Self>) {
        let settings = self.stage.pages.given.read(cx).settings();
        let Some(on) = settings.map(|settings| settings.prompt_suggestions_enabled) else {
            return;
        };
        self.update_server_settings(SettingsPatch {
            prompt_suggestions_enabled: Some(!on),
            ..SettingsPatch::default()
        });
    }

    /// Asks the server to change its settings. The menu and the settings
    /// page show the change once the server confirms.
    fn update_server_settings(&mut self, patch: SettingsPatch) {
        if let Some(backend) = self.backend() {
            backend.update_settings(patch);
        }
    }

    fn change_server_settings(&mut self, change: Change, cx: &mut Context<Self>) {
        let Change {
            server,
            patch,
            reply,
        } = change;
        let Some(backend) = self.connected_backend(&server) else {
            // The row can have gone.
            let _ = reply.send(Err(Failure::Offline));
            return;
        };
        let input = UpdateSettingsInput::patch(patch);
        let answer = backend.call::<_, ServerSettings>(UPDATE_SETTINGS, input);
        cx.spawn(async move |this, cx| {
            let changed = match changed(answer.await.unwrap_or(Err(RpcError::Interrupted))) {
                Ok(settings) => {
                    let _ = this.update(cx, |this, cx| {
                        this.receive(&server, Event::Settings(settings), cx);
                    });
                    Ok(())
                }
                Err(failure) => Err(failure),
            };
            let _ = reply.send(changed);
        })
        .detach();
    }
}

/// The settings after a change, or why it was not made.
fn changed(answer: Result<ServerSettings, RpcError>) -> Result<ServerSettings, Failure> {
    answer.map_err(|error| match &error {
        RpcError::Interrupted | RpcError::Closed(_) | RpcError::Decode(_) => Failure::Unanswered,
        // An error about the settings has no message, and says why as its cause.
        RpcError::Failed(refusal) => {
            let why = refusal["cause"].as_str().map(str::to_owned);
            Failure::Failed(why.unwrap_or_else(|| error.to_string()))
        }
        RpcError::Defect(_) | RpcError::Encode(_) => Failure::Failed(error.to_string()),
    })
}
