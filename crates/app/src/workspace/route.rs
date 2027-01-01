//! Where what comes over a server's channel goes: into the state, or straight to
//! the view that draws it, as what a conversation or a terminal streams is too
//! much for the state.
//!
//! Each source has a function of its own that names every kind it sends, so a
//! new kind does not build until someone says where it goes. What has not moved
//! to the state yet is in the last arm of each and goes to its old handler, as
//! does what is [`Left`] of an event the state takes a part of
//! ([`Workspace::take_in`]).

use std::time::Instant;

use tern_core::RpcError;
use tern_devices::server::DeviceEvent;
#[cfg(target_os = "macos")]
use tern_devices::server::MacAppEvent;
use tern_preview::discovery::PreviewEvent;
use tern_protocol::preview_automation::{Request, RequestItem};
use tern_protocol::project::{ReadFileError, ReadFileResult, SearchContentsResult};
use tern_protocol::terminal::AttachEvent;
use tern_providers::setup::Progress;
use tern_terminal::server::TerminalEvent;
use tokio::sync::oneshot;

use super::*;
use crate::state::{
    DevicesChange, DraftChange, FileAsked, FileChange, GitChange, LimitsChange, SidebarChange,
    TerminalChange, WorkflowsChange,
};

/// What the old code gets of an event.
pub(super) enum Left {
    /// Boxed, as in [`Incoming`].
    Backend(Box<Event>),
    /// The rows are in the state.
    Shell {
        of_projects: bool,
    },
    /// The config is in the state.
    Config,
    /// The providers are in the state.
    Providers,
    /// The state has all of it.
    Nothing,
    TerminalStream {
        thread: ThreadId,
        terminal: String,
        event: AttachEvent,
        /// Dropped once the screen has the event, by which the backend reads on.
        read: Option<oneshot::Sender<()>>,
    },
    TerminalFolderMissing {
        thread: ThreadId,
        terminal: String,
        folder: String,
        /// What the server says.
        message: String,
    },
    /// Who opened it, if the user did, the state says.
    Attachment {
        id: String,
        bytes: Result<Vec<u8>, String>,
    },
    /// Whose panel it opens in, the state says.
    File {
        file: FileAsked,
        result: Result<ReadFileResult, ReadFileError>,
    },
    /// Which Search tab they are for, the state says.
    Found(Result<SearchContentsResult, RpcError>),
    /// The state has the devices.
    Devices,
    /// What a device streams, for its panel.
    Device(DeviceEvent),
    #[cfg(target_os = "macos")]
    MacApp(MacAppEvent),
    Preview(PreviewEvent),
    PreviewRequest {
        request: Request,
        /// As in [`Incoming`].
        came: Instant,
    },
}

/// What `incoming` changes in the state, and what is left of it. `on_screen` says
/// whether `server`, which sent it, is the one the window works on.
pub(super) fn route(
    server: ServerId,
    incoming: Incoming,
    on_screen: bool,
) -> (Option<Input>, Left) {
    match incoming {
        Incoming::Backend(event) => backend(server, *event, on_screen),
        Incoming::Terminal(event) => terminal(server, event),
        Incoming::Device(event) => device(server, event),
        #[cfg(target_os = "macos")]
        Incoming::MacApp(event) => (mac_app(&event), Left::MacApp(event)),
        Incoming::Preview(event) => (preview(&event), Left::Preview(event)),
        Incoming::PreviewRequest { item, came } => preview_request(server, item, came),
    }
}

fn backend(server: ServerId, event: Event, on_screen: bool) -> (Option<Input>, Left) {
    let whole = |event| Left::Backend(Box::new(event));
    let answered = |command, taken| {
        Some(Input::CommandAnswered {
            server,
            command,
            taken,
            time: Timestamp::now(),
        })
    };
    match event {
        // The state has these to itself, as they are too large to have twice.
        Event::Shell(item) => {
            let left = Left::Shell {
                of_projects: state::is_of_projects(&item),
            };
            let time = Timestamp::now();
            (Some(Input::Shell { server, item, time }), left)
        }
        #[cfg_attr(not(debug_assertions), allow(unused_mut))]
        Event::Config(mut config) => {
            #[cfg(debug_assertions)]
            tern_providers::debug_limits::add(&mut config.providers);
            let input = Input::Config {
                server,
                config: Box::new(config),
                time: Timestamp::now(),
            };
            (Some(input), Left::Config)
        }
        #[cfg_attr(not(debug_assertions), allow(unused_mut))]
        Event::Providers(mut providers) => {
            #[cfg(debug_assertions)]
            tern_providers::debug_limits::add(&mut providers);
            let input = Input::Providers {
                server,
                providers,
                time: Timestamp::now(),
            };
            (Some(input), Left::Providers)
        }
        Event::Status(status) => {
            let link = link(&status);
            let input = link.map(|link| Input::Linked { server, link });
            (input, whole(Event::Status(status)))
        }
        Event::Settings(settings) => {
            let input = Input::Settings {
                server,
                settings: Box::new(settings.clone()),
            };
            (Some(input), whole(Event::Settings(settings)))
        }
        // A read ends on the server it ran on, whichever is on screen.
        Event::LimitsRefreshed(result) => {
            let ended = LimitsChange::Refreshed { server, result };
            (Some(Input::Limits(ended)), Left::Nothing)
        }
        Event::ProviderAuth(instance, auth) => {
            provider_setup(server, instance, Progress::Auth(auth))
        }
        Event::ProviderInstall(instance, install) => {
            provider_setup(server, instance, Progress::Install(install))
        }
        // The state keeps which check is under way for the server on screen alone.
        Event::ProvidersRefreshed(result) => {
            let input = on_screen.then_some(Input::ProvidersChecked(result));
            (input, Left::Nothing)
        }
        Event::Launched(thread) => (Some(Input::Launched { server, thread }), Left::Nothing),
        Event::CommandTaken(command, sequence) => {
            (answered(command, Some(sequence)), Left::Nothing)
        }
        Event::CommandFailed(ref refused, _) => {
            let command = refused.command.clone();
            let input = command.and_then(|command| answered(command, None));
            (input, whole(event))
        }
        Event::ScheduledTasks(list) => {
            let tasks = ScheduledState::Loaded(list);
            (Some(Input::ScheduledTasks { server, tasks }), Left::Nothing)
        }
        Event::ScheduledTasksUnavailable => {
            let tasks = ScheduledState::Unavailable;
            (Some(Input::ScheduledTasks { server, tasks }), Left::Nothing)
        }
        // Any server's runs and workers can notify, as the page shows one's.
        Event::Workflows(event) => {
            let came = WorkflowsChange::Came { server, event };
            (Some(Input::Workflows(came)), Left::Nothing)
        }
        Event::Coordination(event) => {
            let came = WorkflowsChange::WorkersCame { server, event };
            (Some(Input::Workflows(came)), Left::Nothing)
        }
        // The state has these of the server on screen alone.
        Event::GitStatus {
            request,
            cwd: folder,
            local_only: branch_alone,
            result,
        } => {
            let read = GitChange::StatusRead {
                request,
                folder,
                branch_alone,
                status: result.ok(),
            };
            (on_screen.then_some(Input::Git(read)), Left::Nothing)
        }
        Event::GitProgress(step) => {
            let stepped = Input::Git(GitChange::Stepped(step));
            (on_screen.then_some(stepped), Left::Nothing)
        }
        Event::GitActionEnded {
            action_id: action,
            error,
        } => {
            let ended = Input::Git(GitChange::StreamEnded { action, error });
            (on_screen.then_some(ended), Left::Nothing)
        }
        Event::CheckedOut(result) => {
            let ended = Input::Git(GitChange::Draft(DraftChange::CheckedOut(result)));
            (on_screen.then_some(ended), Left::Nothing)
        }
        // The one server on screen suggests, for the thread it streams there.
        Event::PromptSuggestion(thread, suggestion) => {
            let suggested = Input::Talk(TalkChange::Suggested { thread, suggestion });
            (on_screen.then_some(suggested), Left::Nothing)
        }
        Event::SearchResults(query, matches) => {
            let found = SidebarChange::Found {
                server,
                query,
                matches,
            };
            (Some(Input::Sidebar(found)), Left::Nothing)
        }
        Event::AttachmentBytes(id, bytes) => {
            let input = on_screen.then(|| Input::AttachmentCame(id.clone()));
            (input, Left::Attachment { id, bytes })
        }
        Event::FileRead {
            cwd,
            path,
            line,
            result,
        } => {
            let asked = FileAsked { cwd, path, line };
            let came = FileChange::Came(asked.clone());
            let left = Left::File {
                file: asked,
                result,
            };
            (on_screen.then_some(Input::Files(came)), left)
        }
        Event::ContentsFound { ticket, result } => {
            let found = Input::Files(FileChange::Found(ticket));
            (on_screen.then_some(found), Left::Found(result))
        }
        // Straight to the conversation.
        Event::Thread(..)
        | Event::ThreadClosed(..)
        | Event::OlderPage { .. }
        | Event::TurnItem(..)
        | Event::CommandOutput(..) => (None, whole(event)),
        // Not moved yet.
        Event::SendFailed(..)
        | Event::ResetCreditUsed(_)
        | Event::Entries { .. }
        | Event::TurnDiff { .. }
        | Event::MediaBytes(..)
        | Event::MediaUrl(..) => (None, whole(event)),
    }
}

fn provider_setup(server: ServerId, instance: String, progress: Progress) -> (Option<Input>, Left) {
    let input = Input::ProviderSetup {
        server,
        instance,
        progress,
    };
    (Some(input), Left::Nothing)
}

/// `None` for a server that refused the session: the window drops it, and has to
/// know of it until then.
fn link(status: &ConnectionStatus) -> Option<Link> {
    match status {
        ConnectionStatus::Connecting => Some(Link::Connecting),
        ConnectionStatus::Connected => Some(Link::Connected),
        ConnectionStatus::Disconnected(reason) => Some(Link::Disconnected(reason.clone())),
        ConnectionStatus::Unencrypted => Some(Link::Unencrypted),
        ConnectionStatus::Unauthorized => None,
    }
}

fn terminal(server: ServerId, event: TerminalEvent) -> (Option<Input>, Left) {
    match event {
        // Straight to the terminal's screen.
        TerminalEvent::Attach {
            thread,
            terminal,
            event,
            read,
        } => {
            let left = Left::TerminalStream {
                thread,
                terminal,
                event,
                read,
            };
            (None, left)
        }
        TerminalEvent::FolderMissing {
            thread,
            terminal,
            folder,
            message,
        } => {
            let left = Left::TerminalFolderMissing {
                thread,
                terminal,
                folder,
                message,
            };
            (None, left)
        }
        TerminalEvent::Metadata(event) => {
            let listed = TerminalChange::Listed { server, event };
            (Some(Input::Terminals(listed)), Left::Nothing)
        }
    }
}

fn device(server: ServerId, event: DeviceEvent) -> (Option<Input>, Left) {
    match event {
        DeviceEvent::State(devices) => {
            let devices = Box::new(devices);
            let came = DevicesChange::Came { server, devices };
            (Some(Input::Devices(came)), Left::Devices)
        }
        // Straight to the device's panel, or to a toast.
        DeviceEvent::Screen(..) | DeviceEvent::Status(..) | DeviceEvent::PasteFailed(_) => {
            (None, Left::Device(event))
        }
        #[cfg(target_os = "macos")]
        DeviceEvent::Frame(..) => (None, Left::Device(event)),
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

fn preview_request(server: ServerId, item: RequestItem, came: Instant) -> (Option<Input>, Left) {
    match item {
        RequestItem::Ready => (Some(Input::BrowsersFollowed(server)), Left::Nothing),
        // The window does it, with its own answer.
        RequestItem::Request(request) => (None, Left::PreviewRequest { request, came }),
    }
}
