//! What the servers views ask of the window that holds them. The app's
//! workspace implements [`Host`]: it keeps the connect form's state and the
//! servers it follows.

use gpui_kit::{Context, SharedString, Window};
use tern_connections::servers::ServerKey;
use tern_core::Endpoint;

use crate::connect::ConnectForm;

pub trait Host: Sized + 'static {
    /// The connect form's fields and what pairing from it is doing.
    fn connect_form(&self) -> &ConnectForm;
    fn connect_form_mut(&mut self) -> &mut ConnectForm;
    /// Whether tern follows any server.
    fn following_any(&self) -> bool;
    /// Whether tern follows the server at `key`.
    fn follows(&self, key: &ServerKey) -> bool;
    /// Shows `notice` above the window's content.
    fn show_notice(&mut self, notice: SharedString);
    /// Takes `notice` away, if it is the one that shows.
    fn withdraw_notice(&mut self, notice: &SharedString);
    /// Has the window follow whether tern holds itself to its start screen
    /// ([`crate::front::node_lock`]), and says whether it does.
    fn sync_node_lock(&mut self, cx: &mut Context<Self>) -> bool;
    /// Opens the settings on the Node path.
    fn open_node_setting(&mut self, window: &mut Window, cx: &mut Context<Self>);
    /// Connects to `endpoint` and shows it.
    fn connect(&mut self, endpoint: Endpoint, cx: &mut Context<Self>);
    /// Follows `endpoint` beside the server on screen.
    fn follow(&mut self, endpoint: Endpoint, cx: &mut Context<Self>);
    /// Stops following the server at `key`.
    fn drop_server(&mut self, key: &ServerKey, cx: &mut Context<Self>);
}
