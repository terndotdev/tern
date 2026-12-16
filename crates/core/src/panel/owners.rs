//! Whose panel shows: each thread keeps a panel of its own, as upstream's
//! `byThreadKey` in `apps/web/src/rightPanelStore.ts` does, and so does the
//! new thread of each project. The panels of one server are kept while tern
//! runs, until their thread or project is gone.

use std::collections::HashMap;

use tern_protocol::ids::{ProjectId, ThreadId};

/// What a panel is about.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub enum Owner {
    /// No thread is on screen.
    #[default]
    Nothing,
    Thread(ThreadId),
    /// The new thread of a project, until its first message starts it.
    Draft(ProjectId),
}

/// A panel that can be put away and brought back.
pub trait Keep: Default {
    /// Whether it holds anything a new panel does not.
    fn holds_anything(&self) -> bool;
}

/// Where the panel that [`Panels::show`] brought on screen comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Came {
    /// It was on screen already.
    Stayed,
    /// Its owner had none yet.
    New,
    /// It is as its owner left it.
    Back,
    /// It is the new thread's of this project, which became the thread.
    Started(ProjectId),
}

/// The panels put away, by owner. The one on screen is the caller's.
#[derive(Debug)]
pub struct Panels<P> {
    on_screen: Owner,
    away: HashMap<Owner, P>,
    /// The threads that new threads were started as and that did not show
    /// yet, with the project each was started in.
    starting: Vec<(ThreadId, ProjectId)>,
}

impl<P> Default for Panels<P> {
    fn default() -> Self {
        Self {
            on_screen: Owner::Nothing,
            away: HashMap::new(),
            starting: Vec::new(),
        }
    }
}

impl<P: Keep> Panels<P> {
    /// Whose panel is on screen.
    pub fn on_screen(&self) -> &Owner {
        &self.on_screen
    }

    /// Puts the panel on screen away and brings `owner`'s in its place.
    pub fn show(&mut self, owner: Owner, panel: &mut P) -> Came {
        if owner == self.on_screen {
            return Came::Stayed;
        }
        let left = std::mem::replace(&mut self.on_screen, owner);
        let put_away = std::mem::take(panel);
        if put_away.holds_anything() {
            self.away.insert(left, put_away);
        }
        let started = self.take_start();
        if let Some(kept) = self.away.remove(&self.on_screen) {
            *panel = kept;
            return Came::Back;
        }
        let Some(project) = started else {
            return Came::New;
        };
        if let Some(kept) = self.away.remove(&Owner::Draft(project.clone())) {
            *panel = kept;
        }
        Came::Started(project)
    }

    /// Notes that the new thread of `project` starts as `thread`, which
    /// takes its panel along once it shows. One that does not start leaves
    /// the panel with the new thread.
    pub fn start(&mut self, project: ProjectId, thread: ThreadId) {
        self.starting.push((thread, project));
    }

    /// The project the thread on screen was started in, the first time it
    /// shows.
    fn take_start(&mut self) -> Option<ProjectId> {
        let Owner::Thread(thread) = &self.on_screen else {
            return None;
        };
        let at = self.starting.iter().position(|(id, _)| id == thread)?;
        let (_, project) = self.starting.remove(at);
        // Earlier tries of the same new thread did not start.
        self.starting.retain(|(_, other)| *other != project);
        Some(project)
    }

    /// The panels put away.
    pub fn away(&self) -> impl Iterator<Item = &P> {
        self.away.values()
    }

    /// The panels put away, with whose each is.
    pub fn put_away(&self) -> impl Iterator<Item = (&Owner, &P)> {
        self.away.iter()
    }

    /// `owner`'s panel, if it is put away.
    pub fn put_away_mut(&mut self, owner: &Owner) -> Option<&mut P> {
        self.away.get_mut(owner)
    }

    pub fn away_mut(&mut self) -> impl Iterator<Item = &mut P> {
        self.away.values_mut()
    }

    /// Drops the panels put away whose owner `stays` does not keep.
    pub fn retain(&mut self, mut stays: impl FnMut(&Owner, &P) -> bool) {
        self.away.retain(|owner, panel| stays(owner, panel));
    }

    /// Drops every panel put away, as the server they are about goes.
    pub fn clear(&mut self) {
        self.away.clear();
        self.starting.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Default, PartialEq)]
    struct Panel(Vec<&'static str>);

    impl Keep for Panel {
        fn holds_anything(&self) -> bool {
            !self.0.is_empty()
        }
    }

    fn thread(id: &str) -> Owner {
        Owner::Thread(ThreadId(id.into()))
    }

    fn draft(project: &str) -> Owner {
        Owner::Draft(ProjectId(project.into()))
    }

    #[test]
    fn each_owner_keeps_its_own_panel() {
        let (mut panels, mut shown) = (Panels::default(), Panel::default());
        assert_eq!(panels.show(thread("a"), &mut shown), Came::New);
        shown.0.push("a.rs");
        assert_eq!(panels.show(thread("b"), &mut shown), Came::New);
        assert_eq!(shown, Panel::default());
        assert_eq!(panels.show(draft("p"), &mut shown), Came::New);
        assert_eq!(shown, Panel::default());
        shown.0.push("draft.rs");
        assert_eq!(panels.show(thread("a"), &mut shown), Came::Back);
        assert_eq!(shown.0, ["a.rs"]);
        assert_eq!(panels.show(thread("a"), &mut shown), Came::Stayed);
        assert_eq!(panels.show(draft("p"), &mut shown), Came::Back);
        assert_eq!(shown.0, ["draft.rs"]);
        // A panel that holds nothing is not kept.
        panels.show(thread("b"), &mut shown);
        panels.show(thread("a"), &mut shown);
        assert_eq!(panels.away().count(), 1);
    }

    #[test]
    fn a_started_thread_takes_the_new_threads_panel_along() {
        let (mut panels, mut shown) = (Panels::default(), Panel::default());
        let project = ProjectId("p".into());
        panels.show(draft("p"), &mut shown);
        shown.0.push("a.rs");
        // The first try did not start, and the second one did.
        panels.start(project.clone(), ThreadId("failed".into()));
        panels.start(project.clone(), ThreadId("started".into()));
        // The user looks at another thread before it is listed.
        panels.show(thread("other"), &mut shown);
        assert_eq!(
            panels.show(thread("started"), &mut shown),
            Came::Started(project)
        );
        assert_eq!(shown.0, ["a.rs"]);
        // The project's next new thread starts with a panel of its own.
        assert_eq!(panels.show(draft("p"), &mut shown), Came::New);
        assert_eq!(shown, Panel::default());
    }

    #[test]
    fn a_panel_goes_with_its_owner() {
        let (mut panels, mut shown) = (Panels::default(), Panel::default());
        for id in ["a", "b", "c"] {
            panels.show(thread(id), &mut shown);
            shown.0.push("file");
        }
        panels.retain(|owner, _| *owner != thread("a"));
        assert_eq!(panels.show(thread("a"), &mut shown), Came::New);
        assert_eq!(panels.show(thread("b"), &mut shown), Came::Back);
        panels.clear();
        assert_eq!(panels.show(thread("c"), &mut shown), Came::New);
    }
}
