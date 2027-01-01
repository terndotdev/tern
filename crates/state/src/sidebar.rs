//! What the sidebar says of the servers and of the threads that they list.

use tern_connections::servers::{self, ServerKey};
use tern_git::status_reads::Head;
use tern_protocol::shell::ThreadShell;
use tern_sidebar::hover_card::Checkout;

use super::{Server, State};

impl State {
    /// What the sidebar calls each server, in their order.
    pub fn server_names(&self) -> Vec<(ServerKey, String)> {
        let labels: Vec<_> = self
            .servers
            .iter()
            .map(|(key, server)| (key, server.label()))
            .collect();
        let names = servers::names(&labels);
        self.servers.keys().cloned().zip(names).collect()
    }

    /// What the sidebar calls the server at `key`, once the window follows it.
    pub fn server_name(&self, key: &ServerKey) -> Option<String> {
        let mut names = self.server_names().into_iter();
        names.find(|(named, _)| named == key).map(|(_, name)| name)
    }

    /// What the folder of `thread` has checked out, as far as it is known. Only the server
    /// on screen is asked for that, and only while it is connected.
    pub fn checkout_on(&self, server: &ServerKey, thread: &ThreadShell) -> Checkout<'_> {
        if self.servers.is_active(server) {
            self.checkout(thread)
        } else {
            Checkout::RecordedOnly
        }
    }

    /// The same of a thread of the server on screen.
    pub fn checkout(&self, thread: &ThreadShell) -> Checkout<'_> {
        let server = self.servers.active();
        let Some(server) = server.filter(|server| server.is_connected()) else {
            return Checkout::RecordedOnly;
        };
        // A thread without a project works in a plain folder, whose missing
        // branch is nothing to tell of.
        if server.is_without_project(thread) {
            return Checkout::RecordedOnly;
        }
        let projects = &server.shell().projects;
        let Some(folder) = tern_core::menus::thread_folder(thread, projects) else {
            return Checkout::RecordedOnly;
        };
        match self.git_head(folder) {
            None => Checkout::Reading,
            Some(Head::Branch(branch)) => Checkout::Branch(branch),
            Some(Head::Detached) => Checkout::Detached,
            Some(Head::Unavailable) => Checkout::Unavailable,
        }
    }
}

impl Server {
    /// The name it gives itself.
    fn label(&self) -> Option<&str> {
        let environment = self.config()?.environment.as_ref()?;
        environment.label.as_deref()
    }
}
