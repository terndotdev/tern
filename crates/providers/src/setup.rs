//! Setting a provider instance up through its server, which signs it in or
//! installs its runtime: how far it is, and which instances the server does that
//! for.

use serde_json::{Map, Value};
use tern_protocol::provider_setup::{AuthPhase, AuthState, InstallPhase, InstallState};
use tern_protocol::server::ServerProvider;

use crate::accounts;
use crate::provider_settings::{self, Service};

/// Where a provider instance's setup through the server is, once the server
/// said.
#[derive(Debug, Clone, Default)]
pub struct SetupState {
    pub auth: Option<AuthState>,
    pub install: Option<InstallState>,
}

/// What a server says of an instance's setup, each time it changes.
#[derive(Debug, Clone)]
pub enum Progress {
    Auth(AuthState),
    Install(InstallState),
}

impl SetupState {
    /// Takes in how far the setup is, and says whether that is news of a sign-in
    /// or an install that succeeded.
    pub fn take(&mut self, progress: Progress) -> bool {
        match progress {
            Progress::Auth(auth) => {
                let done = |auth: &AuthState| auth.phase == AuthPhase::Succeeded;
                let is_new = done(&auth) && !self.auth.as_ref().is_some_and(done);
                self.auth = Some(auth);
                is_new
            }
            Progress::Install(install) => {
                let done = |install: &InstallState| install.phase == InstallPhase::Succeeded;
                let is_new = done(&install) && !self.install.as_ref().is_some_and(done);
                self.install = Some(install);
                is_new
            }
        }
    }
}

/// The instances of the three services, each account of them, that the server
/// signs in or installs itself. `saved` are the instances' saved settings.
pub fn set_up_by_server(providers: &[ServerProvider], saved: &Map<String, Value>) -> Vec<String> {
    let instances = Service::ALL
        .into_iter()
        .flat_map(|service| accounts::instances(service, providers, saved));
    let set_up = instances.filter(|instance| {
        let provider = provider_settings::provider(providers, &instance.id);
        let setup = provider.and_then(|provider| provider.setup.as_ref());
        setup.is_some_and(|setup| setup.can_authenticate || setup.can_install)
    });
    set_up.map(|instance| instance.id).collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn each_success_is_news_once_until_it_is_tried_again() {
        let auth = |phase: &str| {
            let state = json!({ "instanceId": "codex", "phase": phase });
            Progress::Auth(serde_json::from_value(state).unwrap())
        };
        let install = |phase: &str| {
            Progress::Install(serde_json::from_value(json!({ "phase": phase })).unwrap())
        };
        let mut setup = SetupState::default();
        for (progress, is_new) in [
            (auth("starting"), false),
            (auth("succeeded"), true),
            (auth("succeeded"), false),
            // The other one goes its own way.
            (install("succeeded"), true),
            (auth("failed"), false),
            (auth("succeeded"), true),
            (install("succeeded"), false),
        ] {
            assert_eq!(setup.take(progress.clone()), is_new, "{progress:?}");
        }
    }
}
