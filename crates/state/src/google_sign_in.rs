//! Who Google's `agy` is signed in as on this computer, for the servers here that leave an
//! existing sign-in to it. Those that sign it in themselves watch their own.

use tern_connections::local_server;
use tern_protocol::server::ServerProvider;
use tern_providers::provider_settings;

use super::{AccountRequest, Out, Request, ServerId, State};

impl State {
    fn local_google(&self) -> impl Iterator<Item = (ServerId, &ServerProvider)> {
        let servers = self.servers.iter();
        let here = servers.filter(|(key, server)| {
            local_server::is_loopback(key.origin()) && server.is_connected()
        });
        here.filter_map(|(_, server)| Some((server.id(), server.config()?)))
            .flat_map(|(server, config)| {
                provider_settings::local_google(config)
                    .filter(|provider| !provider_settings::signs_in_through_server(provider))
                    .map(move |provider| (server, provider))
            })
    }

    /// Whether the window is to look who that is.
    pub fn watches_google(&self) -> bool {
        self.local_google().next().is_some()
    }

    /// Takes in the account it saw, by its id, or that there is none. As that is another
    /// than the last one, each server checks its instances again, so that their status and
    /// models are right at once.
    pub(super) fn google_seen(&mut self, account: Option<String>) -> Out {
        let mut out = Out::nothing();
        if !self.window.google_sign_in_mut().changed(account) {
            return out;
        }
        let rechecks = self.local_google().map(|(server, provider)| {
            let instance = provider.instance_id.clone();
            Request::Accounts(AccountRequest::RecheckSignIn { server, instance })
        });
        out.requests.extend(rechecks);
        out
    }
}
