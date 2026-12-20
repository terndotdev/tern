//! The skill folders tern hands an app-server beside the ones Codex reads itself
//! (`skills/extraRoots/set`): the folder of the skills the user writes in tern
//! (`tern_server_provider::custom_skills`). Codex lists them as the user's, in every home, and
//! watches the folder for changes.

use std::path::PathBuf;

use serde_json::json;

use crate::Client;

/// Hands `roots` to the app-server behind `client`. A Codex that predates the method refuses it
/// and only lacks tern's skills, so a refusal is logged and the app-server used as it is.
pub async fn hand(client: &Client, roots: &[PathBuf]) {
    if roots.is_empty() {
        return;
    }
    let roots: Vec<String> = roots
        .iter()
        .map(|root| root.display().to_string())
        .collect();
    if let Err(error) = client
        .request("skills/extraRoots/set", json!({ "extraRoots": roots }))
        .await
    {
        tracing::info!(%error, "this Codex does not take tern's skill folder");
    }
}
