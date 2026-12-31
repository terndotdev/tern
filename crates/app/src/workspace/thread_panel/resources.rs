//! Follow the visible thread panel's live resource subscription.

use tern_backend::Session;
use tern_protocol::thread_resources::{SUBSCRIBE, Sample, SubscribeInput};

use super::*;

#[derive(Default)]
pub(in crate::workspace) struct Resources {
    connection: Option<(Session, ThreadId)>,
    _task: Option<Task<()>>,
    pub(super) sample: Option<Sample>,
}

impl Workspace {
    pub(in crate::workspace) fn follow_thread_resources(&mut self, cx: &mut Context<Self>) {
        let target = (|| {
            if !self.thread_panel_shows()
                || self.state.draft().is_some()
                || !prefs::get(cx)
                    .thread_sections
                    .is_visible(Section::Resources)
            {
                return None;
            }
            let thread = self.state.selected().cloned()?;
            Some((self.backend()?.session()?, thread))
        })();
        match (&self.thread_resources.connection, &target) {
            (None, None) => return,
            (Some((old, old_thread)), Some((session, thread)))
                if old.same_connection(session) && old_thread == thread =>
            {
                return;
            }
            _ => {}
        }
        self.thread_resources = Resources::default();
        let Some((session, thread)) = target else {
            return;
        };
        let mut updates = session.latest::<_, Sample>(
            SUBSCRIBE,
            SubscribeInput {
                thread_id: thread.clone(),
            },
        );
        let task = cx.spawn(async move |workspace, cx| {
            while updates.changed().await.is_ok() {
                let sample = updates.borrow_and_update().clone();
                if workspace
                    .update(cx, |this, cx| {
                        this.thread_resources.sample = sample;
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
            let _ = workspace.update(cx, |this, cx| {
                this.thread_resources.sample = None;
                cx.notify();
            });
        });
        self.thread_resources = Resources {
            connection: Some((session, thread)),
            _task: Some(task),
            sample: None,
        };
    }
}
