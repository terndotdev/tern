//! What a conversation asks of the window that it is in, by what its rows showed.

use gpui_kit::component::menu::PopupMenu;
use gpui_kit::{Entity, Pixels, Point, SharedString};
use tern_conversation::file_links::LinkItem;
use tern_protocol::command::Command;
use tern_protocol::ids::{MessageId, RunId, RuntimeRequestId, ThreadId, TurnItemId};
use tern_protocol::mcp::McpSignInStartInput;
use tern_protocol::thread::ApprovalDecision;

pub enum Ask {
    /// To open the menu of a message over the conversation, at this position.
    Menu(Entity<PopupMenu>, Point<Pixels>),
    /// What the rows lack, to have the server send it.
    Fetch(Fetch),
    /// To send a command that was made from the items of the thread.
    Send(Box<Command>),
    /// To rewind the thread by `command`, and to put the `text` of the message that it goes
    /// back before in the composer.
    Rewind {
        command: Box<Command>,
        text: SharedString,
    },
    /// What the user asked for cannot be done, for this reason.
    Fail(String),
    /// The user answers what the provider waits on.
    Respond {
        request: RuntimeRequestId,
        decision: ApprovalDecision,
    },
    /// They send the queued message that starts this run now.
    SendQueued(RunId),
    /// They edit it in the composer.
    EditQueued(RunId),
    /// They end that edit without saving it.
    CancelEdit,
    /// They take it off the queue.
    CancelQueued(RunId),
    /// The server's copies of these messages show now.
    Echoed(Vec<MessageId>),
    /// The folder of the thread's project is somewhere else now.
    ChangeProjectFolder,
    /// To open a stored file that a message carries, by its id and name.
    OpenAttachment(String, String),
    /// A new thread to fork from a thread at the end of a run.
    Fork(ThreadId, RunId),
    /// A code block's shell command to run in a terminal of the thread.
    RunInTerminal(String),
    /// The changes of a turn to show, by its turn count.
    ShowChanges(u64),
    /// To open a thread of this server.
    OpenThread(ThreadId),
    /// To open a link, a web page or an HTML file the other way from the user's choice where
    /// `other_way`, which is a click with Shift.
    OpenLink { href: SharedString, other_way: bool },
    /// To do what an item of a link's menu says.
    ActOnLink(SharedString, LinkItem),
    /// An MCP server of the agent's to sign in to, from the notice that asked, with when that
    /// was raised.
    McpSignIn(McpSignInStartInput, Option<String>),
}

/// What a conversation needs of the server beside the stream of its thread.
pub enum Fetch {
    /// The bytes of this stored image, for [`image_came`](super::Conversation::image_came).
    Image(String),
    /// A turn item whole, for what the stream left out of it.
    Item(ThreadId, TurnItemId),
    /// The output of a running command, as it streams.
    Output(ThreadId, TurnItemId),
    /// The page of a thread before a cursor.
    Older(ThreadId, String),
}
