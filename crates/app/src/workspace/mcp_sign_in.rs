//! Signing an agent's MCP server in, from the notice that says it needs it or
//! from the server's row in the settings: the workspace opens
//! `tern_conversation_view::mcp_sign_in`'s dialog on the active server and
//! finds the notice that asked.

use std::rc::Rc;

use tern_conversation::mcp::{Asked, NoticeState};
use tern_conversation_view::mcp_sign_in::{self, Finished, Started};
use tern_protocol::mcp::{McpSignInCompleteInput, McpSignInStartInput};
#[cfg(debug_assertions)]
use tern_protocol::mcp::{McpSignInCompleteResult, McpSignInStartResult};

use super::*;

pub use mcp_sign_in::McpSignIns;

impl Workspace {
    /// Opens the sign-in for `target`, from the notice raised at
    /// `notice_at`, and starts it.
    pub(super) fn open_mcp_sign_in(
        &mut self,
        target: McpSignInStartInput,
        notice_at: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = self.backend().cloned() else {
            return;
        };
        mcp_sign_in::open(target, notice_at, Rc::new(SignInHost(backend)), window, cx);
    }

    /// The latest notice on this server's threads that asked `server` to
    /// sign in, and where its sign-in is.
    fn mcp_sign_in_request(&self, server: &str, cx: &App) -> Option<(Asked, NoticeState)> {
        let (asked, state) = cx.try_global::<McpSignIns>()?.0.request(server)?;
        let thread = &asked.target.thread_id;
        #[cfg(debug_assertions)]
        let made_up = asked.target.provider_thread_id.as_str()
            == crate::thread_view::DEBUG_MCP_PROVIDER_THREAD;
        #[cfg(not(debug_assertions))]
        let made_up = false;
        // A notice on another server's thread cannot sign in through this one.
        let here = made_up || self.shell().threads.iter().any(|row| &row.id == thread);
        here.then(|| (asked.clone(), state))
    }
}

/// The latest notice on the active server's threads that asked `server` to
/// sign in, and where its sign-in is, for the settings.
pub(crate) fn mcp_sign_in_request(server: &str, cx: &App) -> Option<(Asked, NoticeState)> {
    let workspace = cx.try_global::<Links>()?.0.upgrade()?;
    workspace.read(cx).mcp_sign_in_request(server, cx)
}

/// Opens the sign-in `request` asked for, from the settings.
pub(crate) fn sign_in_from_settings(request: Asked, window: &mut Window, cx: &mut App) {
    let Some(Links(workspace)) = cx.try_global::<Links>() else {
        return;
    };
    let workspace = workspace.clone();
    let _ = workspace.update(cx, |workspace, cx| {
        workspace.open_mcp_sign_in(request.target, request.at, window, cx)
    });
}

/// Asks the active server, through the workspace's connection.
struct SignInHost(Backend);

impl mcp_sign_in::Host for SignInHost {
    /// A debug build answers for the made-up notice of `TERN_DEBUG_MCP`
    /// itself.
    fn start(&self, target: McpSignInStartInput) -> Started {
        #[cfg(debug_assertions)]
        if target.provider_thread_id.as_str() == crate::thread_view::DEBUG_MCP_PROVIDER_THREAD {
            let (reply, answer) = tokio::sync::oneshot::channel();
            let _ = reply.send(Ok(McpSignInStartResult {
                authorization_url: Some(
                    "https://auth.example.com/oauth/authorize?client_id=tern-debug".to_owned(),
                ),
                signed_in_at: None,
            }));
            return answer;
        }
        self.0.mcp_sign_in_start(target)
    }

    /// In a debug build the made-up notice signs in, unless the address
    /// holds `fail`.
    fn complete(&self, input: McpSignInCompleteInput) -> Finished {
        #[cfg(debug_assertions)]
        if input.target.provider_thread_id.as_str() == crate::thread_view::DEBUG_MCP_PROVIDER_THREAD
        {
            let (reply, answer) = tokio::sync::oneshot::channel();
            let _ = reply.send(if input.callback_url.contains("fail") {
                Err("The sign-in was not approved. Try again from the start.".to_owned())
            } else {
                Ok(McpSignInCompleteResult {
                    signed_in_at: Timestamp::now().to_string(),
                })
            });
            return answer;
        }
        self.0.mcp_sign_in_complete(input)
    }
}
