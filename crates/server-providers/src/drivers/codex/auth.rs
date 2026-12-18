//! A managed instance's ChatGPT sign-in on the registry's flow (`CodexChatGptAuth.ts`'s
//! controller): the methods, the sign-in, the sign-out and removing a saved registration.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::Value;
use tern_server_codex::provider::chatgpt::{Failure, NAMESPACE};
use tern_server_codex::provider::oauth::{ChatGptAuth, Interaction};
use tern_server_store::secrets;

use crate::auth::flow::Complete;
use crate::auth::{Authenticator, Binding, FlowContext, SetupError};

/// The credentials a managed instance keeps in tern's secrets, its own.
pub(super) fn binding(instance_id: &str) -> Binding {
    Binding {
        owner: "tern".into(),
        key: secrets::credential_name(NAMESPACE, instance_id),
    }
}

pub(super) struct ChatGptAuthenticator {
    pub(super) instance_id: String,
    pub(super) oauth: Arc<ChatGptAuth>,
}

impl ChatGptAuthenticator {
    fn error(&self) -> impl Fn(Failure) -> SetupError + Send + 'static {
        let instance_id = self.instance_id.clone();
        move |failure| SetupError::new(&instance_id, failure.operation, &failure.detail)
    }
}

impl Authenticator for ChatGptAuthenticator {
    fn methods(&self) -> BoxFuture<'static, Result<Vec<Value>, SetupError>> {
        let (oauth, error) = (self.oauth.clone(), self.error());
        Box::pin(async move { oauth.methods().await.map_err(error) })
    }

    fn options(&self) -> BoxFuture<'static, Result<crate::auth::flow::SignInOptions, SetupError>> {
        let (oauth, error) = (self.oauth.clone(), self.error());
        Box::pin(async move {
            let (methods, accounts) = oauth.options().await.map_err(error)?;
            Ok(crate::auth::flow::SignInOptions {
                methods,
                accounts: Some(accounts),
            })
        })
    }

    fn refresh_methods_after_auth(&self) -> bool {
        true
    }

    fn authenticate(
        &self,
        method: String,
        flow: FlowContext,
    ) -> BoxFuture<'static, Result<(), SetupError>> {
        let (oauth, error) = (self.oauth.clone(), self.error());
        let (shown, instance_id) = (flow.clone(), self.instance_id.clone());
        let interaction = Interaction {
            flow_id: flow.flow_id.clone(),
            show: Box::new(move |interaction, pasted| {
                let instance_id = instance_id.clone();
                let complete: Complete = Arc::new(move |url: String| {
                    let taken = pasted(&url).map_err(|failure| {
                        SetupError::new(&instance_id, failure.operation, &failure.detail)
                    });
                    Box::pin(async move { taken })
                });
                shown.set_browser_interaction(interaction, complete);
            }),
            verifying: Box::new(move || flow.verifying()),
        };
        Box::pin(async move {
            oauth
                .authenticate(&method, interaction)
                .await
                .map_err(error)
        })
    }

    fn logout(&self) -> BoxFuture<'static, Result<Option<String>, SetupError>> {
        let (oauth, error) = (self.oauth.clone(), self.error());
        Box::pin(async move { oauth.logout().await.map_err(error) })
    }

    fn removes_methods(&self) -> bool {
        true
    }

    fn remove_method(&self, method: String) -> BoxFuture<'static, Result<(), SetupError>> {
        let (oauth, error) = (self.oauth.clone(), self.error());
        Box::pin(async move { oauth.remove_method(&method).await.map_err(error) })
    }
}
