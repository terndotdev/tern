//! What a server streams only while something shows it: how much the thread on screen uses,
//! for the thread panel, and how short the computer runs, for the sidebar. The state says
//! what and for how long, and [`Runs`] holds what takes it in.

use tern_protocol::performance::{self, Mode, Pressure};
use tern_protocol::thread_resources::{self, Sample, SubscribeInput};
use tern_thread_panel::sections::Section;
use tokio::sync::watch;

use super::*;
use crate::state::{PanelAround, Said, Watch, WatchId};

impl Workspace {
    /// What decides whether the thread panel shows, from the parts that have not moved to
    /// the state.
    pub(super) fn panel_around(&self, cx: &App) -> PanelAround {
        let sections = &prefs::get(cx).thread_sections;
        PanelAround {
            covered: self.covers_thread(),
            shows_resources: sections.is_visible(Section::Resources),
        }
    }

    pub(super) fn watch(
        &mut self,
        server: ServerId,
        id: WatchId,
        watch: Watch,
        cx: &mut Context<Self>,
    ) {
        // A connection that dropped by now says so next, and the one after it is asked anew.
        let Some(session) = self.runs.backend(server).and_then(Backend::session) else {
            return;
        };
        let task = match watch {
            Watch::Resources(thread_id) => {
                let input = SubscribeInput { thread_id };
                let updates = session.latest::<_, Sample>(thread_resources::SUBSCRIBE, input);
                self.take_watched(id, updates, Said::Resources, cx)
            }
            Watch::Pressure => {
                let updates = session.latest::<_, Pressure>(performance::SUBSCRIBE, Mode::Pressure);
                self.take_watched(id, updates, Said::Pressure, cx)
            }
        };
        self.runs.watch(server, id, task);
    }

    /// Takes in what `updates` brings, until it ends or the task goes.
    fn take_watched<T: Clone + 'static>(
        &self,
        id: WatchId,
        mut updates: watch::Receiver<Option<T>>,
        said: fn(Option<T>) -> Said,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let door = self.door.clone();
        cx.spawn(async move |this, cx| {
            loop {
                let goes_on = updates.changed().await.is_ok();
                let last = match goes_on {
                    true => updates.borrow_and_update().clone(),
                    false => None,
                };
                let said = said(last);
                let taken = door.enter(&this, cx, |this, cx| {
                    this.take(Input::Watched { id, said }, cx);
                });
                if taken.await.is_none() || !goes_on {
                    return;
                }
            }
        })
    }
}
