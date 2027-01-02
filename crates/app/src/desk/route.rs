//! Where what comes over a server's channel goes: into the state, or straight to
//! the view that draws it, as what a conversation or a terminal streams is too
//! much for the state.
//!
//! Each source has a function of its own that names every kind it sends, so a
//! new kind does not build until someone says where it goes. That of a server's
//! connection is [`state::route`], which a page in a browser goes by too. What
//! has not moved to the state yet is in the last arm of each and goes to its old
//! handler, as does what is [`Left`] of an event the state takes a part of
//! ([`Workspace::take_in`]).

use std::time::Instant;

use tern_devices::server::DeviceEvent;
#[cfg(target_os = "macos")]
use tern_devices::server::MacAppEvent;
use tern_preview::discovery::PreviewEvent;
use tern_protocol::preview_automation::{Request, RequestItem};
use tern_protocol::terminal::AttachEvent;
use tern_terminal::server::TerminalEvent;
use tokio::sync::oneshot;

use super::*;
use crate::state::{DevicesChange, LeftOfEvent, TerminalChange};

/// What the old code gets of an event.
pub(super) enum Left {
    /// What a server says over its connection, as [`state::route`] leaves it.
    Server(LeftOfEvent),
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
        Incoming::Backend(event) => {
            let (input, left) = state::route(server, *event, on_screen, Timestamp::now());
            (input, Left::Server(left))
        }
        Incoming::Terminal(event) => terminal(server, event),
        Incoming::Device(event) => device(server, event),
        #[cfg(target_os = "macos")]
        Incoming::MacApp(event) => (mac_app(&event), Left::MacApp(event)),
        Incoming::Preview(event) => (preview(&event), Left::Preview(event)),
        Incoming::PreviewRequest { item, came } => preview_request(server, item, came),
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
            (
                Some(Input::Terminals(listed)),
                Left::Server(LeftOfEvent::Nothing),
            )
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
        RequestItem::Ready => (
            Some(Input::BrowsersFollowed(server)),
            Left::Server(LeftOfEvent::Nothing),
        ),
        // The window does it, with its own answer.
        RequestItem::Request(request) => (None, Left::PreviewRequest { request, came }),
    }
}
