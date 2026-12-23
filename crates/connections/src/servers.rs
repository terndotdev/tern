//! Several servers at once, as upstream's clients follow several environments.
//!
//! Project and thread ids are only unique within one server, so whatever
//! spans servers names a server beside each id.

use tern_protocol::ids::{ProjectId, ThreadId, WorkflowRunId};

/// Names a server among those tern follows: its WebSocket origin, such as
/// `ws://127.0.0.1:3773`, as pairing gives it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ServerKey(pub String);

impl ServerKey {
    pub fn origin(&self) -> &str {
        &self.0
    }

    /// What the sidebar calls the server: its origin without the scheme.
    pub fn label(&self) -> &str {
        let origin = self.0.as_str();
        origin
            .split_once("://")
            .map_or(origin, |(_, rest)| rest)
            .trim_end_matches('/')
    }
}

/// An id of something on one server, such as a thread.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Scoped<Id> {
    pub server: ServerKey,
    pub id: Id,
}

pub type ServerThread = Scoped<ThreadId>;
pub type ServerProject = Scoped<ProjectId>;
pub type ServerRun = Scoped<WorkflowRunId>;

impl<Id> Scoped<Id> {
    pub fn new(server: ServerKey, id: Id) -> Self {
        Self { server, id }
    }
}

impl ServerThread {
    /// One string that names the thread among every server's, such as a
    /// notification's identifier. Like upstream's `scopedThreadKey`, it puts
    /// the server before the thread.
    pub fn key(&self) -> String {
        format!("{}#{}", self.server.0, self.id.0)
    }

    /// Reads a [`ServerThread::key`] back, or `None` for one that names no
    /// server, such as an older notification's bare thread id, or that names a
    /// workflow run.
    pub fn from_key(key: &str) -> Option<Self> {
        // An origin holds no `#`, so the first one ends it.
        let (server, thread) = key.split_once('#')?;
        (!server.is_empty() && !thread.is_empty() && !thread.starts_with(RUN_MARK))
            .then(|| Self::new(ServerKey(server.to_owned()), ThreadId(thread.to_owned())))
    }
}

/// Stands before the run in a [`ServerRun::key`], where a thread's key has the
/// thread.
const RUN_MARK: &str = "workflow#";

impl ServerRun {
    /// One string that names the workflow run among every server's threads
    /// and runs.
    pub fn key(&self) -> String {
        format!("{}#{RUN_MARK}{}", self.server.0, self.id.0)
    }

    /// One string that names one thing the run needs, such as the answer to a
    /// question, as a notification's identifier.
    pub fn need_key(&self, need: &str) -> String {
        format!("{}#{need}", self.key())
    }

    /// Reads the run back from its [`ServerRun::key`] or a
    /// [`ServerRun::need_key`].
    pub fn from_key(key: &str) -> Option<Self> {
        let (server, run) = key.split_once('#')?;
        let run = run.strip_prefix(RUN_MARK)?;
        let run = run.split_once('#').map_or(run, |(run, _)| run);
        (!server.is_empty() && !run.is_empty())
            .then(|| Self::new(ServerKey(server.to_owned()), WorkflowRunId(run.to_owned())))
    }
}

/// What tern keeps for each server, in the order the user added them, with
/// the one whose threads the window works on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Servers<T> {
    entries: Vec<(ServerKey, T)>,
    active: Option<ServerKey>,
}

impl<T> Default for Servers<T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            active: None,
        }
    }
}

impl<T> Servers<T> {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn contains(&self, key: &ServerKey) -> bool {
        self.position(key).is_some()
    }

    fn position(&self, key: &ServerKey) -> Option<usize> {
        self.entries.iter().position(|(entry, _)| entry == key)
    }

    /// Keeps `value` for `key` and returns what it replaces. A server added
    /// again, as by pairing anew, keeps its place in the list. The first
    /// server added becomes the active one.
    pub fn insert(&mut self, key: ServerKey, value: T) -> Option<T> {
        if self.active.is_none() {
            self.active = Some(key.clone());
        }
        match self.position(&key) {
            Some(index) => Some(std::mem::replace(&mut self.entries[index].1, value)),
            None => {
                self.entries.push((key, value));
                None
            }
        }
    }

    /// Forgets `key`. If it was the active server, the one listed after it
    /// takes over, or else the one before it.
    pub fn remove(&mut self, key: &ServerKey) -> Option<T> {
        let index = self.position(key)?;
        let (_, value) = self.entries.remove(index);
        if self.active.as_ref() == Some(key) {
            self.active = self
                .entries
                .get(index)
                .or_else(|| {
                    index
                        .checked_sub(1)
                        .and_then(|before| self.entries.get(before))
                })
                .map(|(key, _)| key.clone());
        }
        Some(value)
    }

    /// Makes `key` the active server. Reports whether it is one tern keeps.
    pub fn activate(&mut self, key: &ServerKey) -> bool {
        if !self.contains(key) {
            return false;
        }
        self.active = Some(key.clone());
        true
    }

    pub fn active_key(&self) -> Option<&ServerKey> {
        self.active.as_ref()
    }

    pub fn is_active(&self, key: &ServerKey) -> bool {
        self.active.as_ref() == Some(key)
    }

    pub fn active(&self) -> Option<&T> {
        self.get(self.active.as_ref()?)
    }

    pub fn active_mut(&mut self) -> Option<&mut T> {
        let key = self.active.clone()?;
        self.get_mut(&key)
    }

    pub fn get(&self, key: &ServerKey) -> Option<&T> {
        self.entries
            .iter()
            .find(|(entry, _)| entry == key)
            .map(|(_, value)| value)
    }

    pub fn get_mut(&mut self, key: &ServerKey) -> Option<&mut T> {
        self.entries
            .iter_mut()
            .find(|(entry, _)| entry == key)
            .map(|(_, value)| value)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&ServerKey, &T)> {
        self.entries.iter().map(|(key, value)| (key, value))
    }

    pub fn keys(&self) -> impl Iterator<Item = &ServerKey> {
        self.entries.iter().map(|(key, _)| key)
    }

    /// The servers other than the active one, in their order.
    pub fn others(&self) -> impl Iterator<Item = (&ServerKey, &T)> {
        self.iter().filter(|(key, _)| !self.is_active(key))
    }

    /// The same servers in the same order, each with what `f` makes of its
    /// value.
    pub fn map<U>(&self, mut f: impl FnMut(&ServerKey, &T) -> U) -> Servers<U> {
        Servers {
            entries: self
                .entries
                .iter()
                .map(|(key, value)| (key.clone(), f(key, value)))
                .collect(),
            active: self.active.clone(),
        }
    }
}

/// What the sidebar calls each server: the name it gives itself, else its
/// address. Where more than one server gives the same name, such as two
/// servers on one machine, the address comes first, so a narrow sidebar
/// still tells them apart.
pub fn names(servers: &[(&ServerKey, Option<&str>)]) -> Vec<String> {
    let name = |(key, label): &(&ServerKey, Option<&str>)| {
        label
            .map(str::trim)
            .filter(|label| !label.is_empty())
            .unwrap_or(key.label())
            .to_owned()
    };
    let names: Vec<String> = servers.iter().map(name).collect();
    names
        .iter()
        .zip(servers)
        .map(|(name, (key, _))| {
            let shared = names.iter().filter(|other| *other == name).count() > 1;
            if shared && name != key.label() {
                format!("{} ({name})", key.label())
            } else {
                name.clone()
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(origin: &str) -> ServerKey {
        ServerKey(origin.to_owned())
    }

    fn servers(origins: &[&str]) -> Servers<String> {
        let mut servers = Servers::default();
        for origin in origins {
            servers.insert(key(origin), format!("state of {origin}"));
        }
        servers
    }

    const A: &str = "ws://127.0.0.1:3773";
    const B: &str = "ws://127.0.0.1:4317";
    const C: &str = "wss://box.example";

    #[test]
    fn the_same_thread_id_on_two_servers_names_two_threads() {
        let thread = ThreadId("thread-1".to_owned());
        let on_a = ServerThread::new(key(A), thread.clone());
        let on_b = ServerThread::new(key(B), thread);
        assert_ne!(on_a, on_b);
        let set: std::collections::HashSet<_> = [on_a.clone(), on_b, on_a].into();
        assert_eq!(set.len(), 2);
    }

    #[test]
    fn a_thread_key_names_its_server_and_reads_back() {
        let thread = ServerThread::new(key(B), ThreadId("thread-1".to_owned()));
        assert_eq!(thread.key(), "ws://127.0.0.1:4317#thread-1");
        assert_eq!(ServerThread::from_key(&thread.key()), Some(thread.clone()));
        let other = ServerThread::new(key(A), ThreadId("thread-1".to_owned()));
        assert_ne!(thread.key(), other.key());
    }

    #[test]
    fn a_bare_thread_id_is_no_thread_key() {
        assert_eq!(ServerThread::from_key("thread-1"), None);
        assert_eq!(ServerThread::from_key("#thread-1"), None);
        assert_eq!(ServerThread::from_key("ws://127.0.0.1:4317#"), None);
    }

    #[test]
    fn a_workflow_runs_key_names_its_server_and_never_reads_as_a_thread() {
        let run = ServerRun::new(key(B), WorkflowRunId("run-1".to_owned()));
        for named in [run.key(), run.need_key("question:1")] {
            assert_eq!(ServerRun::from_key(&named), Some(run.clone()));
            assert_eq!(ServerThread::from_key(&named), None);
        }
        assert_ne!(run.need_key("question:1"), run.need_key("question:2"));
        let thread = ServerThread::new(key(B), ThreadId("run-1".to_owned()));
        assert_eq!(ServerRun::from_key(&thread.key()), None);
        assert_eq!(ServerRun::from_key("ws://127.0.0.1:4317#workflow#"), None);
    }

    #[test]
    fn each_server_keeps_its_own_state() {
        let mut servers = servers(&[A, B]);
        servers.get_mut(&key(B)).unwrap().push_str(" changed");
        assert_eq!(
            servers.get(&key(A)).unwrap(),
            "state of ws://127.0.0.1:3773"
        );
        assert_eq!(
            servers.get(&key(B)).unwrap(),
            "state of ws://127.0.0.1:4317 changed"
        );
    }

    #[test]
    fn the_first_server_added_is_active() {
        let servers = servers(&[A, B]);
        assert_eq!(servers.active_key(), Some(&key(A)));
        assert_eq!(servers.active().unwrap(), "state of ws://127.0.0.1:3773");
        let others: Vec<_> = servers.others().map(|(key, _)| key.clone()).collect();
        assert_eq!(others, [key(B)]);
    }

    #[test]
    fn a_server_added_again_keeps_its_place() {
        let mut servers = servers(&[A, B, C]);
        let old = servers.insert(key(B), "paired again".to_owned());
        assert_eq!(old.as_deref(), Some("state of ws://127.0.0.1:4317"));
        let keys: Vec<_> = servers.keys().cloned().collect();
        assert_eq!(keys, [key(A), key(B), key(C)]);
        assert_eq!(servers.get(&key(B)).unwrap(), "paired again");
    }

    #[test]
    fn removing_the_active_server_activates_the_next_one_or_the_one_before() {
        for (removed, successor) in [(B, C), (C, B)] {
            let mut servers = servers(&[A, B, C]);
            assert!(servers.activate(&key(removed)));
            servers.remove(&key(removed));
            assert_eq!(
                servers.active_key(),
                Some(&key(successor)),
                "after removing {removed}"
            );
        }
    }

    #[test]
    fn removing_another_server_keeps_the_active_one() {
        let mut servers = servers(&[A, B, C]);
        servers.activate(&key(C));
        assert_eq!(
            servers.remove(&key(A)).as_deref(),
            Some("state of ws://127.0.0.1:3773")
        );
        assert_eq!(servers.active_key(), Some(&key(C)));
        assert!(!servers.contains(&key(A)));
    }

    #[test]
    fn removing_every_server_leaves_none_active() {
        let mut servers = servers(&[A]);
        servers.remove(&key(A));
        assert!(servers.is_empty());
        assert_eq!(servers.active_key(), None);
        assert!(servers.remove(&key(A)).is_none());
    }

    #[test]
    fn only_a_kept_server_can_be_activated() {
        let mut servers = servers(&[A]);
        assert!(!servers.activate(&key(B)));
        assert_eq!(servers.active_key(), Some(&key(A)));
    }

    #[test]
    fn a_server_goes_by_the_name_it_gives_else_its_address() {
        let (a, b) = (key(A), key(B));
        assert_eq!(
            names(&[(&a, Some("studio")), (&b, None)]),
            ["studio", "127.0.0.1:4317"]
        );
        assert_eq!(names(&[(&a, Some("  "))]), ["127.0.0.1:3773"]);
    }

    #[test]
    fn servers_sharing_a_name_show_their_addresses() {
        let (a, b, c) = (key(A), key(B), key(C));
        assert_eq!(
            names(&[
                (&a, Some("studio")),
                (&b, Some("studio")),
                (&c, Some("box"))
            ]),
            ["127.0.0.1:3773 (studio)", "127.0.0.1:4317 (studio)", "box"]
        );
    }

    #[test]
    fn a_server_is_labeled_without_its_scheme() {
        assert_eq!(key(A).label(), "127.0.0.1:3773");
        assert_eq!(key(C).label(), "box.example");
        assert_eq!(key("wss://box.example/").label(), "box.example");
        assert_eq!(key("box.example").label(), "box.example");
    }
}
