//! Opens the workers of a coordinator that the thread lists leave out, which are
//! the ones it gave a task to, from the Workflows page and from an alert about
//! what one asks. They show as a subagent opened from its thread does
//! ([`Workspace::select_unlisted`]).

use tern_protocol::coordination::CoordinationThread;

use crate::workspace::*;

#[cfg(test)]
mod tests;

impl Workspace {
    /// Opens `thread` where a coordinator of its server has it and the thread
    /// lists do not, and says whether that is so.
    pub(in crate::workspace) fn open_unlisted_worker(
        &mut self,
        thread: ServerThread,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((title, parent)) = self.unlisted_worker(&thread) else {
            return false;
        };
        let ServerThread { server, id } = thread;
        self.switch_server(
            server,
            move |this, cx| {
                this.change_pages(PageChange::Close(Layer::Settings), cx);
                this.select_unlisted(id, title, parent, cx);
                this.opened_alert(cx);
            },
            cx,
        );
        true
    }

    /// The title of the worker `thread` that the thread lists leave out, and the
    /// nearest thread above it that they have, which it goes with.
    fn unlisted_worker(&self, thread: &ServerThread) -> Option<(SharedString, Option<ThreadId>)> {
        let server = self.servers().get(&thread.server)?;
        let lists = |id: &ThreadId| server.shell().threads.iter().any(|row| row.id == *id);
        let threads: Vec<&CoordinationThread> =
            self.runs.of(server)?.old.coordination.threads()?.collect();
        let named = |id: &ThreadId| threads.iter().find(|row| row.thread_id == *id).copied();
        let worker = named(&thread.id).filter(|_| !lists(&thread.id))?;
        let above = std::iter::successors(worker.started_by.clone(), |by| {
            named(by)?.started_by.clone()
        });
        // No longer than all of them, should the server ever lead in circles.
        let parent = above.take(threads.len()).find(lists);
        Some((worker.title.clone().into(), parent))
    }
}
