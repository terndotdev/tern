//! Which terminals each thread has, where each shows, the one on screen in
//! the drawer, and whether the thread's drawer is open.
//!
//! A terminal shows in the drawer under the conversation, or as a tab of
//! the panel beside it, as upstream's right panel terminal surfaces. Moving
//! one between the two keeps its shell: only where it is drawn changes.
//!
//! Terminals belong to a thread and outlive the view: switching threads
//! leaves them running, and switching back shows them as they were. The
//! server's list of terminals adds the ones tern did not open itself, such as
//! those of an earlier launch.

use std::collections::HashMap;

use tern_protocol::ids::ThreadId;
use tern_protocol::terminal::{MetadataEvent, SessionStatus, TerminalSummary};

/// What a terminal's tab says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Label {
    /// The numbered default, such as "Terminal 2", in the app's language.
    Numbered(u32),
    /// What runs in it, or an id without a number, as it is.
    Named(String),
}

/// One terminal of a thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tab {
    /// Chosen by tern, such as `term-1`.
    pub id: String,
    pub label: Label,
    /// Whether a process other than the shell runs in it, as the server
    /// last said.
    pub running: bool,
}

#[derive(Debug, Default)]
struct ThreadTerminals {
    tabs: Vec<Tab>,
    /// The drawer's terminal on screen, never one in the panel.
    active: Option<String>,
    open: bool,
    /// The terminals shown as panel tabs instead of in the drawer, in the
    /// order they went there.
    panel: Vec<String>,
}

impl ThreadTerminals {
    fn in_panel(&self, id: &str) -> bool {
        self.panel.iter().any(|panel| panel == id)
    }

    /// The drawer's terminals, in tab order.
    fn drawer(&self) -> impl Iterator<Item = &Tab> {
        self.tabs.iter().filter(|tab| !self.in_panel(&tab.id))
    }

    fn has_drawer_tab(&self, id: &str) -> bool {
        self.drawer().any(|tab| tab.id == id)
    }

    /// Shows the drawer's tab nearest to where `index` was among the
    /// drawer's tabs, or none when the drawer has none left.
    fn show_drawer_near(&mut self, index: usize) {
        let drawer: Vec<&Tab> = self.drawer().collect();
        let next = index.min(drawer.len().saturating_sub(1));
        self.active = drawer.get(next).map(|tab| tab.id.clone());
    }
}

/// What toggling a thread's drawer did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Toggled {
    /// The drawer shows, with a new terminal when the thread had none.
    Opened {
        created: Option<String>,
    },
    Closed,
}

/// The terminals of every thread on one server.
#[derive(Debug, Default)]
pub struct Sessions {
    threads: HashMap<ThreadId, ThreadTerminals>,
}

impl Sessions {
    /// Every terminal of the thread, wherever it shows.
    pub fn tabs(&self, thread: &ThreadId) -> &[Tab] {
        self.threads
            .get(thread)
            .map_or(&[], |terminals| terminals.tabs.as_slice())
    }

    /// The terminals the thread's drawer shows as its tabs.
    pub fn drawer_tabs(&self, thread: &ThreadId) -> Vec<&Tab> {
        self.threads
            .get(thread)
            .map_or_else(Vec::new, |terminals| terminals.drawer().collect())
    }

    /// The thread's terminals that show as panel tabs, in the order they
    /// went there.
    pub fn panel(&self, thread: &ThreadId) -> &[String] {
        self.threads
            .get(thread)
            .map_or(&[], |terminals| terminals.panel.as_slice())
    }

    /// Whether `id` shows as a panel tab rather than in the drawer.
    pub fn in_panel(&self, thread: &ThreadId, id: &str) -> bool {
        self.threads
            .get(thread)
            .is_some_and(|terminals| terminals.in_panel(id))
    }

    /// The thread's terminal `id`, wherever it shows.
    pub fn tab(&self, thread: &ThreadId, id: &str) -> Option<&Tab> {
        self.tabs(thread).iter().find(|tab| tab.id == id)
    }

    /// How many of the thread's terminals run a process other than the
    /// shell.
    pub fn running(&self, thread: &ThreadId) -> usize {
        self.tabs(thread).iter().filter(|tab| tab.running).count()
    }

    /// The terminal on screen in the thread's drawer.
    pub fn active(&self, thread: &ThreadId) -> Option<&str> {
        self.threads.get(thread)?.active.as_deref()
    }

    /// Whether the thread shows its drawer, which it does only with a
    /// terminal in it.
    pub fn is_open(&self, thread: &ThreadId) -> bool {
        self.threads
            .get(thread)
            .is_some_and(|terminals| terminals.open && terminals.drawer().next().is_some())
    }

    /// Shows the thread's drawer, starting a terminal when it has none of
    /// its own, or puts it away with its terminals still running. The
    /// terminals in the panel stay there.
    pub fn toggle(&mut self, thread: &ThreadId) -> Toggled {
        if self.is_open(thread) {
            if let Some(terminals) = self.threads.get_mut(thread) {
                terminals.open = false;
            }
            return Toggled::Closed;
        }
        let terminals = self.threads.entry(thread.clone()).or_default();
        terminals.open = true;
        if terminals.drawer().next().is_none() {
            return Toggled::Opened {
                created: Some(self.open_new(thread)),
            };
        }
        if terminals.active.is_none() {
            let first = terminals.drawer().next().map(|tab| tab.id.clone());
            terminals.active = first;
        }
        Toggled::Opened { created: None }
    }

    /// Adds a terminal to the thread's drawer, shows it, and returns its id.
    pub fn open_new(&mut self, thread: &ThreadId) -> String {
        let id = self.add(thread);
        let terminals = self.threads.entry(thread.clone()).or_default();
        terminals.active = Some(id.clone());
        terminals.open = true;
        id
    }

    /// Adds a terminal to the thread as a panel tab, as upstream's
    /// `openTerminal`, and returns its id. The drawer stays as it was.
    pub fn open_new_in_panel(&mut self, thread: &ThreadId) -> String {
        let id = self.add(thread);
        let terminals = self.threads.entry(thread.clone()).or_default();
        terminals.panel.push(id.clone());
        id
    }

    /// The terminal an agent shows as a panel tab, and returns its id: `id`,
    /// moved there from the drawer when it is in it, else the last one the
    /// panel has, or a new one when it has none or `fresh` asks for one. None
    /// when the thread has no terminal `id`.
    pub fn show_in_panel(
        &mut self,
        thread: &ThreadId,
        id: Option<&str>,
        fresh: bool,
    ) -> Option<String> {
        if let Some(id) = id {
            return (self.in_panel(thread, id) || self.move_to_panel(thread, id))
                .then(|| id.to_owned());
        }
        let last = self.panel(thread).last().filter(|_| !fresh).cloned();
        Some(last.unwrap_or_else(|| self.open_new_in_panel(thread)))
    }

    /// Adds a terminal with the next free id to the thread's list.
    fn add(&mut self, thread: &ThreadId) -> String {
        let terminals = self.threads.entry(thread.clone()).or_default();
        let id = next_terminal_id(terminals.tabs.iter().map(|tab| tab.id.as_str()));
        terminals.tabs.push(Tab {
            label: default_label(&id),
            id: id.clone(),
            running: false,
        });
        id
    }

    /// Moves the drawer's terminal `id` to a panel tab, its shell still
    /// running. The drawer shows the tab beside it, and closes with its
    /// last. False when the drawer has no such terminal.
    pub fn move_to_panel(&mut self, thread: &ThreadId, id: &str) -> bool {
        let Some(terminals) = self.threads.get_mut(thread) else {
            return false;
        };
        let Some(index) = terminals.drawer().position(|tab| tab.id == id) else {
            return false;
        };
        terminals.panel.push(id.to_owned());
        if terminals.active.as_deref() == Some(id) {
            terminals.show_drawer_near(index);
        }
        true
    }

    /// Moves the panel's terminal `id` back to the drawer, its shell still
    /// running, and shows it there with the drawer open. False when the
    /// panel has no such terminal.
    pub fn move_to_drawer(&mut self, thread: &ThreadId, id: &str) -> bool {
        let Some(terminals) = self.threads.get_mut(thread) else {
            return false;
        };
        let Some(index) = terminals.panel.iter().position(|panel| panel == id) else {
            return false;
        };
        terminals.panel.remove(index);
        terminals.active = Some(id.to_owned());
        terminals.open = true;
        true
    }

    /// Opens the thread's drawer on the terminal a code block's command
    /// runs in, as upstream's `findReusableProjectScriptTerminal`: the one on
    /// screen when no process runs in it, else the first such terminal, else
    /// a new one. Returns its id.
    pub fn open_for_command(&mut self, thread: &ThreadId) -> String {
        let terminals = self.threads.entry(thread.clone()).or_default();
        // A terminal in the panel is the user's own, as upstream keeps
        // panel terminals out of the reusable ones.
        let idle = |id: &str| terminals.drawer().any(|tab| tab.id == id && !tab.running);
        let reusable = terminals
            .active
            .clone()
            .filter(|active| idle(active))
            .or_else(|| {
                terminals
                    .drawer()
                    .find(|tab| !tab.running)
                    .map(|tab| tab.id.clone())
            });
        let Some(id) = reusable else {
            return self.open_new(thread);
        };
        terminals.active = Some(id.clone());
        terminals.open = true;
        id
    }

    /// Shows `id` in the thread's drawer. False when the drawer has no
    /// such terminal.
    pub fn select(&mut self, thread: &ThreadId, id: &str) -> bool {
        let Some(terminals) = self.threads.get_mut(thread) else {
            return false;
        };
        if !terminals.has_drawer_tab(id) {
            return false;
        }
        terminals.active = Some(id.to_owned());
        true
    }

    /// Shows the drawer's terminal `delta` tabs away from the one on
    /// screen, wrapping around at either end.
    pub fn step(&mut self, thread: &ThreadId, delta: isize) {
        let Some(terminals) = self.threads.get_mut(thread) else {
            return;
        };
        let drawer: Vec<String> = terminals.drawer().map(|tab| tab.id.clone()).collect();
        let count = drawer.len() as isize;
        if count == 0 {
            return;
        }
        let current = terminals
            .active
            .as_ref()
            .and_then(|active| drawer.iter().position(|id| id == active))
            .unwrap_or(0) as isize;
        let next = (current + delta).rem_euclid(count) as usize;
        terminals.active = Some(drawer[next].clone());
    }

    /// The panel terminal `delta` tabs away from `id` among the thread's
    /// panel terminals, wrapping around at either end. None when `id` is
    /// not one of them.
    pub fn step_in_panel(&self, thread: &ThreadId, id: &str, delta: isize) -> Option<&str> {
        let panel = self.panel(thread);
        let index = panel.iter().position(|other| *other == id)?;
        let next = (index as isize + delta).rem_euclid(panel.len() as isize) as usize;
        Some(&panel[next])
    }

    /// Opens the thread's drawer again as it was left at the last launch,
    /// once the server's list gives it a terminal. False while it has none
    /// in the drawer yet.
    pub fn restore_drawer(&mut self, thread: &ThreadId) -> bool {
        if self.is_open(thread) {
            return true;
        }
        if self.drawer_tabs(thread).is_empty() {
            return false;
        }
        matches!(self.toggle(thread), Toggled::Opened { created: None })
    }

    /// Takes `id` off the thread, from the drawer or the panel. In the
    /// drawer the tab beside it shows in its place, and the drawer closes
    /// with the last one. False when there was no such terminal.
    pub fn close(&mut self, thread: &ThreadId, id: &str) -> bool {
        let Some(terminals) = self.threads.get_mut(thread) else {
            return false;
        };
        let Some(index) = terminals.tabs.iter().position(|tab| tab.id == id) else {
            return false;
        };
        let drawer_index = terminals.drawer().position(|tab| tab.id == id);
        terminals.tabs.remove(index);
        terminals.panel.retain(|panel| panel != id);
        if terminals.active.as_deref() == Some(id) {
            terminals.show_drawer_near(drawer_index.unwrap_or_default());
        }
        if terminals.tabs.is_empty() {
            self.threads.remove(thread);
        }
        true
    }

    /// Follows the server's list of terminals: a running one tern does not
    /// have yet gets a tab, and a listed one takes the server's label. A
    /// snapshot leaves out a terminal tern opened a moment ago, so only a
    /// removal takes a tab away.
    pub fn apply(&mut self, event: &MetadataEvent) {
        match event {
            MetadataEvent::Snapshot { terminals } => {
                let mut listed: Vec<&TerminalSummary> = terminals.iter().collect();
                listed.sort_by_key(|summary| terminal_number(&summary.terminal_id));
                for summary in listed {
                    self.upsert(summary);
                }
            }
            MetadataEvent::Upsert { terminal } => self.upsert(terminal),
            MetadataEvent::Remove {
                thread_id,
                terminal_id,
            } => {
                self.close(thread_id, terminal_id);
            }
            MetadataEvent::Other => {}
        }
    }

    fn upsert(&mut self, summary: &TerminalSummary) {
        let label = resolve_label(
            &summary.terminal_id,
            &summary.label,
            summary.has_running_subprocess,
        );
        let terminals = self.threads.entry(summary.thread_id.clone()).or_default();
        if let Some(tab) = terminals
            .tabs
            .iter_mut()
            .find(|tab| tab.id == summary.terminal_id)
        {
            tab.label = label;
            tab.running = summary.has_running_subprocess;
            return;
        }
        // A shell that stopped has nothing to type into.
        if matches!(
            summary.status,
            SessionStatus::Running | SessionStatus::Starting
        ) {
            terminals.tabs.push(Tab {
                id: summary.terminal_id.clone(),
                label,
                running: summary.has_running_subprocess,
            });
        } else if terminals.tabs.is_empty() {
            self.threads.remove(&summary.thread_id);
        }
    }
}

/// The number in an id such as `term-3`, as upstream's `terminalNumber`
/// reads it.
pub fn terminal_number(id: &str) -> Option<u32> {
    let rest = id
        .strip_prefix("terminal-")
        .or_else(|| id.strip_prefix("term-"))?;
    let digits = rest.split_once('-').map_or(rest, |(digits, _)| digits);
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// The id for a new terminal beside `existing`: `term-` and the lowest
/// number none of them has, as upstream's `nextTerminalId`.
pub fn next_terminal_id<'a>(existing: impl IntoIterator<Item = &'a str>) -> String {
    let used: Vec<u32> = existing.into_iter().filter_map(terminal_number).collect();
    let mut next = 1;
    while used.contains(&next) {
        next += 1;
    }
    format!("term-{next}")
}

fn default_label(id: &str) -> Label {
    terminal_number(id).map_or_else(|| Label::Named(id.to_owned()), Label::Numbered)
}

/// A tab's label from the server's: the process running in it, unless the
/// server sent its English idle default, which tern says in its own words.
pub fn resolve_label(id: &str, label: &str, running_subprocess: bool) -> Label {
    let label = label.trim();
    let idle_default = terminal_number(id)
        .is_some_and(|number| !running_subprocess && label == format!("Terminal {number}"));
    if label.is_empty() || idle_default {
        default_label(id)
    } else {
        Label::Named(label.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread(id: &str) -> ThreadId {
        ThreadId(id.to_owned())
    }

    fn ids(sessions: &Sessions, thread: &ThreadId) -> Vec<String> {
        sessions
            .tabs(thread)
            .iter()
            .map(|tab| tab.id.clone())
            .collect()
    }

    fn summary(thread_id: &str, id: &str, status: SessionStatus, label: &str) -> TerminalSummary {
        TerminalSummary {
            thread_id: thread(thread_id),
            terminal_id: id.to_owned(),
            status,
            has_running_subprocess: false,
            label: label.to_owned(),
        }
    }

    #[test]
    fn an_agent_shows_the_terminal_it_names_or_one_the_panel_has() {
        let mut sessions = Sessions::default();
        let a = thread("a");
        assert_eq!(sessions.show_in_panel(&a, Some("term-1"), false), None);
        let drawer = sessions.open_new(&a);
        // The drawer's stays the user's unless it is named.
        let panel = sessions.show_in_panel(&a, None, false).unwrap();
        assert_ne!(panel, drawer);
        assert!(sessions.is_open(&a));
        assert_eq!(sessions.show_in_panel(&a, None, false), Some(panel.clone()));
        let fresh = sessions.show_in_panel(&a, None, true).unwrap();
        assert_ne!(fresh, panel);
        assert_eq!(
            sessions.show_in_panel(&a, Some(&panel), false),
            Some(panel.clone())
        );
        assert_eq!(
            sessions.show_in_panel(&a, Some(&drawer), false),
            Some(drawer.clone())
        );
        assert_eq!(sessions.panel(&a), [panel, fresh, drawer]);
        assert!(!sessions.is_open(&a));
    }

    #[test]
    fn toggling_a_thread_without_terminals_starts_one() {
        let mut sessions = Sessions::default();
        let a = thread("a");
        assert_eq!(
            sessions.toggle(&a),
            Toggled::Opened {
                created: Some("term-1".into())
            }
        );
        assert!(sessions.is_open(&a));
        assert_eq!(sessions.active(&a), Some("term-1"));
        assert_eq!(sessions.toggle(&a), Toggled::Closed);
        assert!(!sessions.is_open(&a));
        // Putting the drawer away keeps the terminal.
        assert_eq!(sessions.toggle(&a), Toggled::Opened { created: None });
        assert_eq!(ids(&sessions, &a), ["term-1"]);
    }

    #[test]
    fn switching_threads_keeps_each_threads_terminals_and_drawer() {
        let mut sessions = Sessions::default();
        let (a, b) = (thread("a"), thread("b"));
        sessions.toggle(&a);
        sessions.open_new(&a);
        sessions.select(&a, "term-1");
        assert!(!sessions.is_open(&b));
        assert!(sessions.tabs(&b).is_empty());
        sessions.toggle(&b);
        assert_eq!(ids(&sessions, &b), ["term-1"]);
        assert_eq!(ids(&sessions, &a), ["term-1", "term-2"]);
        assert_eq!(sessions.active(&a), Some("term-1"));
        assert!(sessions.is_open(&a));
    }

    #[test]
    fn a_new_terminal_takes_the_lowest_free_number() {
        let mut sessions = Sessions::default();
        let a = thread("a");
        for _ in 0..3 {
            sessions.open_new(&a);
        }
        sessions.close(&a, "term-2");
        assert_eq!(sessions.open_new(&a), "term-2");
        assert_eq!(ids(&sessions, &a), ["term-1", "term-3", "term-2"]);
        assert_eq!(
            next_terminal_id([
                "term-1",
                "terminal-2",
                "term-3-0f8e2a1b-1111-2222-3333-444455556666"
            ]),
            "term-4"
        );
        assert_eq!(next_terminal_id(["shell", "term-x"]), "term-1");
    }

    #[test]
    fn closing_shows_the_neighbor_and_the_last_closes_the_drawer() {
        let mut sessions = Sessions::default();
        let a = thread("a");
        for _ in 0..3 {
            sessions.open_new(&a);
        }
        sessions.select(&a, "term-2");
        assert!(sessions.close(&a, "term-2"));
        assert_eq!(sessions.active(&a), Some("term-3"));
        sessions.close(&a, "term-3");
        assert_eq!(sessions.active(&a), Some("term-1"));
        // Closing one that is not on screen leaves the one that is.
        sessions.open_new(&a);
        sessions.select(&a, "term-1");
        sessions.close(&a, "term-2");
        assert_eq!(sessions.active(&a), Some("term-1"));
        assert!(!sessions.close(&a, "term-9"));
        sessions.close(&a, "term-1");
        assert!(!sessions.is_open(&a));
        assert!(sessions.tabs(&a).is_empty());
        // The next toggle starts over with a fresh terminal.
        assert_eq!(
            sessions.toggle(&a),
            Toggled::Opened {
                created: Some("term-1".into())
            }
        );
    }

    #[test]
    fn stepping_wraps_around() {
        let mut sessions = Sessions::default();
        let a = thread("a");
        for _ in 0..3 {
            sessions.open_new(&a);
        }
        sessions.step(&a, 1);
        assert_eq!(sessions.active(&a), Some("term-1"));
        sessions.step(&a, -1);
        assert_eq!(sessions.active(&a), Some("term-3"));
        sessions.step(&a, -1);
        assert_eq!(sessions.active(&a), Some("term-2"));
    }

    #[test]
    fn stepping_among_the_panel_terminals_wraps_around() {
        let mut sessions = Sessions::default();
        let a = thread("a");
        let first = sessions.open_new_in_panel(&a);
        let second = sessions.open_new_in_panel(&a);
        assert_eq!(sessions.step_in_panel(&a, &first, 1), Some(second.as_str()));
        assert_eq!(
            sessions.step_in_panel(&a, &first, -1),
            Some(second.as_str())
        );
        assert_eq!(sessions.step_in_panel(&a, &second, 1), Some(first.as_str()));
        assert_eq!(sessions.step_in_panel(&a, "term-9", 1), None);
    }

    #[test]
    fn restore_drawer_reuses_a_session_and_waits_when_none_exists() {
        let mut sessions = Sessions::default();
        let a = thread("a");
        assert!(!sessions.restore_drawer(&a));
        assert!(sessions.tabs(&a).is_empty());

        let id = sessions.open_new(&a);
        assert_eq!(sessions.toggle(&a), Toggled::Closed);
        assert!(sessions.restore_drawer(&a));
        assert!(sessions.restore_drawer(&a));
        assert_eq!(sessions.active(&a), Some(id.as_str()));
        assert_eq!(sessions.tabs(&a).len(), 1);
    }

    #[test]
    fn the_servers_list_restores_running_terminals_in_number_order() {
        let mut sessions = Sessions::default();
        let (a, b) = (thread("a"), thread("b"));
        sessions.apply(&MetadataEvent::Snapshot {
            terminals: vec![
                summary("a", "term-3", SessionStatus::Running, "Terminal 3"),
                summary("a", "term-1", SessionStatus::Running, "vim"),
                summary("a", "term-2", SessionStatus::Exited, "Terminal 2"),
                summary("b", "term-1", SessionStatus::Exited, "Terminal 1"),
            ],
        });
        assert_eq!(ids(&sessions, &a), ["term-1", "term-3"]);
        assert_eq!(sessions.tabs(&a)[0].label, Label::Named("vim".into()));
        assert_eq!(sessions.tabs(&a)[1].label, Label::Numbered(3));
        assert!(sessions.tabs(&b).is_empty());
        // Restored terminals wait for the drawer to be opened.
        assert!(!sessions.is_open(&a));
        assert_eq!(sessions.toggle(&a), Toggled::Opened { created: None });
        assert_eq!(sessions.active(&a), Some("term-1"));
        // A new one skips the numbers the restored ones have.
        assert_eq!(sessions.open_new(&a), "term-2");
    }

    #[test]
    fn a_snapshot_keeps_a_terminal_just_opened_and_a_removal_drops_it() {
        let mut sessions = Sessions::default();
        let a = thread("a");
        sessions.toggle(&a);
        sessions.apply(&MetadataEvent::Snapshot { terminals: vec![] });
        assert_eq!(ids(&sessions, &a), ["term-1"]);
        sessions.apply(&MetadataEvent::Upsert {
            terminal: summary("a", "term-1", SessionStatus::Running, "htop"),
        });
        assert_eq!(sessions.tabs(&a)[0].label, Label::Named("htop".into()));
        sessions.apply(&MetadataEvent::Remove {
            thread_id: a.clone(),
            terminal_id: "term-1".into(),
        });
        assert!(sessions.tabs(&a).is_empty());
        assert!(!sessions.is_open(&a));
    }

    #[test]
    fn the_idle_default_label_is_said_in_tern_s_words() {
        assert_eq!(
            resolve_label("term-2", "Terminal 2", false),
            Label::Numbered(2)
        );
        assert_eq!(
            resolve_label("term-2", "Terminal 2", true),
            Label::Named("Terminal 2".into())
        );
        assert_eq!(resolve_label("term-2", "  ", false), Label::Numbered(2));
        assert_eq!(
            resolve_label("term-2", "node", false),
            Label::Named("node".into())
        );
        assert_eq!(
            resolve_label("shell", "", false),
            Label::Named("shell".into())
        );
    }

    #[test]
    fn a_command_runs_in_the_idle_terminal_on_screen() {
        let mut sessions = Sessions::default();
        let t = thread("t");
        let first = sessions.open_new(&t);
        let second = sessions.open_new(&t);
        sessions.toggle(&t);
        assert_eq!(sessions.open_for_command(&t), second);
        assert!(sessions.is_open(&t));
        assert_eq!(ids(&sessions, &t), vec![first, second]);
    }

    #[test]
    fn a_command_skips_a_busy_terminal_for_an_idle_one_or_a_new_one() {
        let mut sessions = Sessions::default();
        let t = thread("t");
        let first = sessions.open_new(&t);
        let second = sessions.open_new(&t);
        sessions.threads.get_mut(&t).unwrap().tabs[1].running = true;
        assert_eq!(sessions.open_for_command(&t), first);
        assert_eq!(sessions.active(&t), Some(first.as_str()));

        sessions.threads.get_mut(&t).unwrap().tabs[0].running = true;
        let third = sessions.open_for_command(&t);
        assert!(third != first && third != second);
        assert_eq!(sessions.active(&t), Some(third.as_str()));
        assert_eq!(sessions.tabs(&t).len(), 3);
    }

    fn drawer_ids(sessions: &Sessions, thread: &ThreadId) -> Vec<String> {
        sessions
            .drawer_tabs(thread)
            .iter()
            .map(|tab| tab.id.clone())
            .collect()
    }

    #[test]
    fn a_panel_terminal_leaves_the_drawer_as_it_was() {
        let mut sessions = Sessions::default();
        let t = thread("t");
        assert_eq!(sessions.open_new_in_panel(&t), "term-1");
        assert_eq!(sessions.panel(&t), ["term-1"]);
        assert!(sessions.in_panel(&t, "term-1"));
        assert!(!sessions.is_open(&t));
        assert_eq!(sessions.active(&t), None);
        // The drawer starts a terminal of its own, with the next number.
        assert_eq!(
            sessions.toggle(&t),
            Toggled::Opened {
                created: Some("term-2".into())
            }
        );
        assert_eq!(drawer_ids(&sessions, &t), ["term-2"]);
        assert_eq!(ids(&sessions, &t), ["term-1", "term-2"]);
        // Its tabs never show the panel's terminal.
        assert!(!sessions.select(&t, "term-1"));
        sessions.step(&t, 1);
        assert_eq!(sessions.active(&t), Some("term-2"));
    }

    #[test]
    fn moving_to_the_panel_shows_the_neighbor_and_closes_an_empty_drawer() {
        let mut sessions = Sessions::default();
        let t = thread("t");
        for _ in 0..3 {
            sessions.open_new(&t);
        }
        sessions.select(&t, "term-2");
        assert!(sessions.move_to_panel(&t, "term-2"));
        assert_eq!(sessions.active(&t), Some("term-3"));
        assert_eq!(drawer_ids(&sessions, &t), ["term-1", "term-3"]);
        // Already there, or no such terminal.
        assert!(!sessions.move_to_panel(&t, "term-2"));
        assert!(!sessions.move_to_panel(&t, "term-9"));
        assert!(sessions.move_to_panel(&t, "term-3"));
        assert_eq!(sessions.active(&t), Some("term-1"));
        assert!(sessions.move_to_panel(&t, "term-1"));
        assert_eq!(sessions.active(&t), None);
        assert!(!sessions.is_open(&t));
        assert_eq!(sessions.panel(&t), ["term-2", "term-3", "term-1"]);
        // Every terminal is still the thread's.
        assert_eq!(ids(&sessions, &t), ["term-1", "term-2", "term-3"]);
    }

    #[test]
    fn moving_back_to_the_drawer_opens_it_on_that_terminal() {
        let mut sessions = Sessions::default();
        let t = thread("t");
        sessions.open_new(&t);
        let panel = sessions.open_new_in_panel(&t);
        sessions.toggle(&t);
        assert!(!sessions.is_open(&t));
        assert!(sessions.move_to_drawer(&t, &panel));
        assert!(sessions.is_open(&t));
        assert_eq!(sessions.active(&t), Some(panel.as_str()));
        assert!(sessions.panel(&t).is_empty());
        assert!(!sessions.move_to_drawer(&t, &panel));
    }

    #[test]
    fn closing_a_panel_terminal_keeps_the_drawer_on_its_own() {
        let mut sessions = Sessions::default();
        let t = thread("t");
        sessions.open_new(&t);
        let panel = sessions.open_new_in_panel(&t);
        assert!(sessions.close(&t, &panel));
        assert!(sessions.panel(&t).is_empty());
        assert_eq!(sessions.active(&t), Some("term-1"));
        assert!(sessions.is_open(&t));
        // The server ending the last one forgets the thread.
        let last = sessions.open_new_in_panel(&t);
        sessions.close(&t, "term-1");
        sessions.apply(&MetadataEvent::Remove {
            thread_id: t.clone(),
            terminal_id: last,
        });
        assert!(sessions.tabs(&t).is_empty());
        assert!(sessions.panel(&t).is_empty());
    }

    #[test]
    fn a_command_never_runs_in_a_panel_terminal() {
        let mut sessions = Sessions::default();
        let t = thread("t");
        let panel = sessions.open_new_in_panel(&t);
        let id = sessions.open_for_command(&t);
        assert_ne!(id, panel);
        assert_eq!(sessions.active(&t), Some(id.as_str()));
        assert!(sessions.is_open(&t));
    }

    #[test]
    fn a_command_in_a_thread_without_terminals_starts_one() {
        let mut sessions = Sessions::default();
        let t = thread("t");
        let id = sessions.open_for_command(&t);
        assert_eq!(ids(&sessions, &t), vec![id.clone()]);
        assert_eq!(sessions.active(&t), Some(id.as_str()));
        assert!(sessions.is_open(&t));
    }
}
