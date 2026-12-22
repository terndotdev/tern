//! Which provider instance runs a thread, and the provider a server lists as
//! it, which name and mark the agent of a thread's row and of a subagent's.

use tern_protocol::server::ServerProvider;
use tern_protocol::shell::ThreadShell;

/// The provider instance that runs `thread`: the one the server says, else
/// the one its model names.
pub fn instance(thread: &ThreadShell) -> Option<&str> {
    thread.provider_instance_id.as_deref().or_else(|| {
        thread
            .model_selection
            .0
            .get("instanceId")
            .and_then(|id| id.as_str())
    })
}

/// The provider `providers` lists as instance `id`.
pub fn listed<'a>(id: &str, providers: &'a [ServerProvider]) -> Option<&'a ServerProvider> {
    providers.iter().find(|provider| provider.instance_id == id)
}
