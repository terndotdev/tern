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
pub trait Keep {
    /// One with nothing in it.
    fn new() -> Self;

    /// Whether it holds anything a new panel does not.
    fn holds_anything(&self) -> bool;
}

/// Where the panel of an owner comes from.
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

/// Every panel by its owner, one of them on screen and the others put away.
#[derive(Debug)]
pub struct Panels<P> {
    on_screen: Owner,
    shown: P,
    away: HashMap<Owner, P>,
    /// The threads that new threads were started as and that had no panel yet,
    /// with the project each was started in.
    starting: Vec<(ThreadId, ProjectId)>,
}

impl<P: Keep> Panels<P> {
    /// Those of a server that is about to show, with none but the one on screen.
    pub fn new() -> Self {
        Self {
            on_screen: Owner::Nothing,
            shown: P::new(),
            away: HashMap::new(),
            starting: Vec::new(),
        }
    }

    /// Whose panel is on screen.
    pub fn on_screen(&self) -> &Owner {
        &self.on_screen
    }

    /// The panel on screen.
    pub fn shown(&self) -> &P {
        &self.shown
    }

    pub fn shown_mut(&mut self) -> &mut P {
        &mut self.shown
    }

    /// Puts the panel on screen away and brings `owner`'s in its place.
    pub fn show(&mut self, owner: Owner) -> Came {
        if owner == self.on_screen {
            return Came::Stayed;
        }
        let left = std::mem::replace(&mut self.on_screen, owner.clone());
        // Away first, as the one that comes can be the one that leaves: a new
        // thread's, once it is the thread's.
        let shown = std::mem::replace(&mut self.shown, P::new());
        self.away.insert(left, shown);
        let (panel, came) = self.take(&owner);
        self.shown = panel;
        self.drop_empty();
        came
    }

    /// Has `owner` have a panel, which stays put away unless it is on screen. One
    /// that nothing came to is let go by [`Self::drop_empty`].
    pub fn make(&mut self, owner: &Owner) -> Came {
        if *owner == self.on_screen {
            return Came::Stayed;
        }
        let (panel, came) = self.take(owner);
        self.away.insert(owner.clone(), panel);
        came
    }

    /// Takes the panel of `owner`, which is not on screen, out of those put away.
    fn take(&mut self, owner: &Owner) -> (P, Came) {
        let started = self.take_start(owner);
        if let Some(kept) = self.away.remove(owner).filter(P::holds_anything) {
            return (kept, Came::Back);
        }
        let Some(project) = started else {
            return (P::new(), Came::New);
        };
        let kept = self.away.remove(&Owner::Draft(project.clone()));
        (kept.unwrap_or_else(P::new), Came::Started(project))
    }

    /// Drops the panels put away that hold nothing.
    pub fn drop_empty(&mut self) {
        self.away.retain(|_, panel| panel.holds_anything());
    }

    /// Notes that the new thread of `project` starts as `thread`, which
    /// takes its panel along once it has one. A thread that does not start leaves
    /// the panel with the new thread.
    pub fn start(&mut self, project: ProjectId, thread: ThreadId) {
        self.starting.push((thread, project));
    }

    /// The project `owner` was started in, the first time its panel is asked for.
    fn take_start(&mut self, owner: &Owner) -> Option<ProjectId> {
        let Owner::Thread(thread) = owner else {
            return None;
        };
        let at = self.starting.iter().position(|(id, _)| id == thread)?;
        let (_, project) = self.starting.remove(at);
        // Earlier tries of the same new thread did not start.
        self.starting.retain(|(_, other)| *other != project);
        Some(project)
    }

    /// Every panel with whose it is: the one on screen, then those put away.
    pub fn iter(&self) -> impl Iterator<Item = (&Owner, &P)> {
        std::iter::once((&self.on_screen, &self.shown)).chain(&self.away)
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&Owner, &mut P)> {
        std::iter::once((&self.on_screen, &mut self.shown)).chain(&mut self.away)
    }

    /// `owner`'s panel, on screen or not, if it has one.
    pub fn of(&self, owner: &Owner) -> Option<&P> {
        if *owner == self.on_screen {
            return Some(&self.shown);
        }
        self.away.get(owner)
    }

    pub fn of_mut(&mut self, owner: &Owner) -> Option<&mut P> {
        if *owner == self.on_screen {
            return Some(&mut self.shown);
        }
        self.away.get_mut(owner)
    }

    /// Drops the panels put away whose owner `stays` does not keep.
    pub fn retain(&mut self, mut stays: impl FnMut(&Owner, &P) -> bool) {
        self.away.retain(|owner, panel| stays(owner, panel));
    }
}

impl<P: Keep> Default for Panels<P> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq)]
    struct Panel(Vec<&'static str>);

    impl Keep for Panel {
        fn new() -> Self {
            Self(Vec::new())
        }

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

    fn put_away(panels: &Panels<Panel>) -> usize {
        panels.iter().count() - 1
    }

    #[test]
    fn each_owner_keeps_its_own_panel() {
        let mut panels = Panels::<Panel>::new();
        assert_eq!(panels.show(thread("a")), Came::New);
        panels.shown_mut().0.push("a.rs");
        assert_eq!(panels.show(thread("b")), Came::New);
        assert_eq!(*panels.shown(), Panel::new());
        assert_eq!(panels.show(draft("p")), Came::New);
        assert_eq!(*panels.shown(), Panel::new());
        panels.shown_mut().0.push("draft.rs");
        assert_eq!(panels.show(thread("a")), Came::Back);
        assert_eq!(panels.shown().0, ["a.rs"]);
        assert_eq!(panels.show(thread("a")), Came::Stayed);
        assert_eq!(panels.show(draft("p")), Came::Back);
        assert_eq!(panels.shown().0, ["draft.rs"]);
        // A panel that holds nothing is not kept.
        panels.show(thread("b"));
        panels.show(thread("a"));
        assert_eq!(put_away(&panels), 1);
    }

    #[test]
    fn a_started_thread_takes_the_new_threads_panel_along() {
        let mut panels = Panels::<Panel>::new();
        let project = ProjectId("p".into());
        panels.show(draft("p"));
        panels.shown_mut().0.push("a.rs");
        // The first try did not start, and the second one did.
        panels.start(project.clone(), ThreadId("failed".into()));
        panels.start(project.clone(), ThreadId("started".into()));
        // The user looks at another thread before it is listed.
        panels.show(thread("other"));
        assert_eq!(panels.show(thread("started")), Came::Started(project));
        assert_eq!(panels.shown().0, ["a.rs"]);
        // The project's next new thread starts with a panel of its own.
        assert_eq!(panels.show(draft("p")), Came::New);
        assert_eq!(*panels.shown(), Panel::new());
    }

    #[test]
    fn what_comes_to_a_thread_off_screen_waits_in_its_panel() {
        let mut panels = Panels::<Panel>::new();
        let project = ProjectId("p".into());
        panels.show(draft("p"));
        panels.shown_mut().0.push("a.rs");
        panels.start(project.clone(), ThreadId("started".into()));
        panels.show(thread("other"));
        assert_eq!(panels.make(&thread("other")), Came::Stayed);

        // It takes the panel of the new thread along though it did not show yet.
        assert_eq!(panels.make(&thread("started")), Came::Started(project));
        assert_eq!(panels.make(&thread("started")), Came::Back);
        let panel = panels.of_mut(&thread("started")).unwrap();
        panel.0.push("late.rs");
        assert_eq!(*panels.on_screen(), thread("other"));
        assert_eq!(panels.show(thread("started")), Came::Back);
        assert_eq!(panels.shown().0, ["a.rs", "late.rs"]);

        // One that nothing came to is no panel its thread left.
        assert_eq!(panels.make(&thread("empty")), Came::New);
        panels.drop_empty();
        assert!(panels.of(&thread("empty")).is_none());
        assert_eq!(panels.make(&thread("empty")), Came::New);
        assert_eq!(panels.show(thread("empty")), Came::New);
    }

    #[test]
    fn a_panel_goes_with_its_owner() {
        let mut panels = Panels::<Panel>::new();
        for id in ["a", "b", "c"] {
            panels.show(thread(id));
            panels.shown_mut().0.push("file");
        }
        panels.retain(|owner, _| *owner != thread("a"));
        assert_eq!(panels.show(thread("a")), Came::New);
        assert_eq!(panels.show(thread("b")), Came::Back);
    }
}
