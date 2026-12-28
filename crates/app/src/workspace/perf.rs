//! What a benchmark asks the window to show while the frame log is on
//! (`crate::perf`), since it makes no clicks. Without the log nothing here runs.

use super::*;

#[cfg(test)]
mod tests;

impl Workspace {
    /// Does what `scripts/benchmark-desktop.py` asks on standard input, a
    /// request a line: `open <thread>` shows a thread of the server on screen,
    /// as a press on its row does, and `close` goes back to the start screen.
    pub fn follow_requests(&self, cx: &mut Context<Self>) {
        let Some(mut requests) = crate::perf::requests() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            while let Some(request) = requests.recv().await {
                let followed = this.update(cx, |this, cx| this.follow_request(&request, cx));
                if followed.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn follow_request(&mut self, request: &str, cx: &mut Context<Self>) {
        let thread = match request.split_once(' ') {
            Some(("open", thread)) => Some(ThreadId(thread.to_owned())),
            None if request == "close" => None,
            _ => {
                eprintln!("tern takes `open <thread>` and `close`, not `{request}`");
                return;
            }
        };
        crate::perf::mark(&format!("asked to {request}"));
        self.select(thread, cx);
    }
}
