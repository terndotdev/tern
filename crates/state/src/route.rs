//! Which input what a server says becomes, one rule for the desktop's window and for a page
//! in a browser. Each kind is named, so a new one does not build until someone says where it
//! goes. What the state has no part in goes back to whoever follows the server, as what a
//! conversation streams, which is too much for the state.

use jiff::Timestamp;
use tern_core::RpcError;
use tern_core::server_events::{ConnectionStatus, Event};
use tern_protocol::project::{ReadFileError, ReadFileResult, SearchContentsResult};
use tern_providers::setup::Progress;
use tern_scheduled::server::ScheduledState;

use super::{
    DraftChange, FileAsked, FileChange, GitChange, Input, LimitsChange, Link, ServerId,
    SidebarChange, TalkChange, WorkflowsChange, is_of_projects,
};

/// What is left of an event once the state has its part.
#[derive(Debug)]
pub enum LeftOfEvent {
    /// The event, as the state takes nothing of it or only notes that it came.
    Event(Box<Event>),
    /// The rows are in the state.
    Shell { of_projects: bool },
    /// The config is in the state.
    Config,
    /// The state has all of it.
    Nothing,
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
}

/// What `event` changes in the state, and what is left of it. `on_screen` says whether
/// `server`, which said it, is the one the window works on, and `time` what time it is by
/// the computer's clock.
pub fn route(
    server: ServerId,
    event: Event,
    on_screen: bool,
    time: Timestamp,
) -> (Option<Input>, LeftOfEvent) {
    let whole = |event| LeftOfEvent::Event(Box::new(event));
    let answered = |command, taken| {
        Some(Input::CommandAnswered {
            server,
            command,
            taken,
            time,
        })
    };
    match event {
        // The state has these to itself, as they are too large to have twice.
        Event::Shell(item) => {
            let left = LeftOfEvent::Shell {
                of_projects: is_of_projects(&item),
            };
            (Some(Input::Shell { server, item, time }), left)
        }
        #[cfg_attr(not(debug_assertions), allow(unused_mut))]
        Event::Config(mut config) => {
            #[cfg(debug_assertions)]
            tern_providers::debug_limits::add(&mut config.providers);
            let input = Input::Config {
                server,
                config: Box::new(config),
                time,
            };
            (Some(input), LeftOfEvent::Config)
        }
        #[cfg_attr(not(debug_assertions), allow(unused_mut))]
        Event::Providers(mut providers) => {
            #[cfg(debug_assertions)]
            tern_providers::debug_limits::add(&mut providers);
            let input = Input::Providers {
                server,
                providers,
                time,
            };
            (Some(input), LeftOfEvent::Nothing)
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
            (Some(Input::Limits(ended)), LeftOfEvent::Nothing)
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
            (input, LeftOfEvent::Nothing)
        }
        Event::Launched(thread) => (
            Some(Input::Launched { server, thread }),
            LeftOfEvent::Nothing,
        ),
        Event::CommandTaken(command, sequence) => {
            (answered(command, Some(sequence)), LeftOfEvent::Nothing)
        }
        Event::CommandFailed(ref refused, _) => {
            let command = refused.command.clone();
            let input = command.and_then(|command| answered(command, None));
            (input, whole(event))
        }
        Event::ScheduledTasks(list) => {
            let tasks = ScheduledState::Loaded(list);
            (
                Some(Input::ScheduledTasks { server, tasks }),
                LeftOfEvent::Nothing,
            )
        }
        Event::ScheduledTasksUnavailable => {
            let tasks = ScheduledState::Unavailable;
            (
                Some(Input::ScheduledTasks { server, tasks }),
                LeftOfEvent::Nothing,
            )
        }
        // Any server's runs and workers can notify, as the page shows one's.
        Event::Workflows(event) => {
            let came = WorkflowsChange::Came { server, event };
            (Some(Input::Workflows(came)), LeftOfEvent::Nothing)
        }
        Event::Coordination(event) => {
            let came = WorkflowsChange::WorkersCame { server, event };
            (Some(Input::Workflows(came)), LeftOfEvent::Nothing)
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
            (on_screen.then_some(Input::Git(read)), LeftOfEvent::Nothing)
        }
        Event::GitProgress(step) => {
            let stepped = Input::Git(GitChange::Stepped(step));
            (on_screen.then_some(stepped), LeftOfEvent::Nothing)
        }
        Event::GitActionEnded {
            action_id: action,
            error,
        } => {
            let ended = Input::Git(GitChange::StreamEnded { action, error });
            (on_screen.then_some(ended), LeftOfEvent::Nothing)
        }
        Event::CheckedOut(result) => {
            let ended = Input::Git(GitChange::Draft(DraftChange::CheckedOut(result)));
            (on_screen.then_some(ended), LeftOfEvent::Nothing)
        }
        // The one server on screen suggests, for the thread it streams there.
        Event::PromptSuggestion(thread, suggestion) => {
            let suggested = Input::Talk(TalkChange::Suggested { thread, suggestion });
            (on_screen.then_some(suggested), LeftOfEvent::Nothing)
        }
        Event::SearchResults(query, matches) => {
            let found = SidebarChange::Found {
                server,
                query,
                matches,
            };
            (Some(Input::Sidebar(found)), LeftOfEvent::Nothing)
        }
        Event::AttachmentBytes(id, bytes) => {
            let input = on_screen.then(|| Input::AttachmentCame(id.clone()));
            (input, LeftOfEvent::Attachment { id, bytes })
        }
        Event::FileRead {
            cwd,
            path,
            line,
            result,
        } => {
            let asked = FileAsked { cwd, path, line };
            let file = asked.clone();
            let came = FileChange::Came { server, file };
            let left = LeftOfEvent::File {
                file: asked,
                result,
            };
            (Some(Input::Files(came)), left)
        }
        Event::ContentsFound { ticket, result } => {
            let found = Input::Files(FileChange::Found(ticket));
            (on_screen.then_some(found), LeftOfEvent::Found(result))
        }
        // Straight to the conversation.
        Event::Thread(..)
        | Event::ThreadClosed(..)
        | Event::OlderPage { .. }
        | Event::TurnItem(..)
        | Event::CommandOutput(..) => (None, whole(event)),
        // Whoever follows the server does these: it words them, or a view of its own asked.
        Event::SendFailed(..)
        | Event::ResetCreditUsed(_)
        | Event::Entries { .. }
        | Event::TurnDiff { .. }
        | Event::MediaBytes(..)
        | Event::MediaUrl(..) => (None, whole(event)),
    }
}

fn provider_setup(
    server: ServerId,
    instance: String,
    progress: Progress,
) -> (Option<Input>, LeftOfEvent) {
    let input = Input::ProviderSetup {
        server,
        instance,
        progress,
    };
    (Some(input), LeftOfEvent::Nothing)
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
