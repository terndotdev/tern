//! Where what comes over a server's channel goes: into the state, or straight to
//! the view that draws it, as what a conversation or a terminal streams is too
//! much for the state.
//!
//! Each source has a function of its own that names every kind it sends, so a
//! new kind does not build until someone says where it goes. What has not moved
//! to the state yet is in the last arm of each and goes to its old handler, as
//! does what is left of an event the state takes a part of
//! ([`Workspace::take_in`]).

use tern_devices::server::DeviceEvent;
#[cfg(target_os = "macos")]
use tern_devices::server::MacAppEvent;
use tern_preview::discovery::PreviewEvent;
use tern_protocol::preview_automation::RequestItem;
use tern_terminal::server::TerminalEvent;

use super::*;

/// What `incoming` changes in the state. `on_screen` says whether it is from the
/// server the window works on.
pub(super) fn route(incoming: &Incoming, on_screen: bool) -> Option<Input> {
    match incoming {
        Incoming::Backend(event) => backend(event, on_screen),
        Incoming::Terminal(event) => terminal(event),
        Incoming::Device(event) => device(event),
        #[cfg(target_os = "macos")]
        Incoming::MacApp(event) => mac_app(event),
        Incoming::Preview(event) => preview(event),
        Incoming::PreviewRequest(item) => preview_request(item),
    }
}

fn backend(event: &Event, on_screen: bool) -> Option<Input> {
    // The state keeps what waits for an answer for the server on screen alone.
    let answered = |command: &CommandId, taken| {
        on_screen.then(|| Input::CommandAnswered {
            command: command.clone(),
            taken,
        })
    };
    match event {
        Event::CommandTaken(command, _) => answered(command, true),
        Event::CommandFailed(refused, _) => {
            let command = refused.command.as_ref()?;
            answered(command, false)
        }
        // Straight to the conversation.
        Event::Thread(..)
        | Event::ThreadClosed(..)
        | Event::OlderPage { .. }
        | Event::TurnItem(..)
        | Event::CommandOutput(..) => None,
        // Not moved yet.
        Event::Status(_)
        | Event::Shell(_)
        | Event::SendFailed(..)
        | Event::Launched(_)
        | Event::Config(_)
        | Event::Providers(_)
        | Event::LimitsRefreshed(_)
        | Event::ProvidersRefreshed(_)
        | Event::ResetCreditUsed(_)
        | Event::Settings(_)
        | Event::ProviderAuth(..)
        | Event::ProviderInstall(..)
        | Event::PromptSuggestion(..)
        | Event::FileRead { .. }
        | Event::SearchResults(..)
        | Event::Entries { .. }
        | Event::ContentsFound { .. }
        | Event::TurnDiff { .. }
        | Event::GitStatus { .. }
        | Event::GitProgress(_)
        | Event::GitActionEnded { .. }
        | Event::CheckedOut(_)
        | Event::AttachmentBytes(..)
        | Event::MediaBytes(..)
        | Event::MediaUrl(..)
        | Event::ScheduledTasks(_)
        | Event::ScheduledTasksUnavailable
        | Event::Workflows(_)
        | Event::Coordination(_) => None,
    }
}

fn terminal(event: &TerminalEvent) -> Option<Input> {
    match event {
        // Straight to the terminal's screen.
        TerminalEvent::Attach { .. } | TerminalEvent::FolderMissing { .. } => None,
        // Not moved yet.
        TerminalEvent::Metadata(_) => None,
    }
}

fn device(event: &DeviceEvent) -> Option<Input> {
    match event {
        // Straight to the device's panel.
        DeviceEvent::Screen(..) | DeviceEvent::Status(..) => None,
        #[cfg(target_os = "macos")]
        DeviceEvent::Frame(..) => None,
        // Not moved yet.
        DeviceEvent::State(_) | DeviceEvent::PasteFailed(_) => None,
    }
}

#[cfg(target_os = "macos")]
fn mac_app(event: &MacAppEvent) -> Option<Input> {
    match event {
        // Not moved yet.
        MacAppEvent::Ready | MacAppEvent::Request { .. } => None,
    }
}

fn preview(event: &PreviewEvent) -> Option<Input> {
    match event {
        // Not moved yet.
        PreviewEvent::Servers(_) => None,
    }
}

fn preview_request(item: &RequestItem) -> Option<Input> {
    match item {
        // Not moved yet.
        RequestItem::Ready | RequestItem::Request(_) => None,
    }
}
