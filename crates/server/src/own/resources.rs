//! Share one process snapshot among the thread panel and Performance subscribers.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};
use tern_protocol::performance::{self, Level, Pressure};
use tern_protocol::thread_resources::{Sample, SharedUsage, Usage};
use tern_server_provider::adapter::ProcessRoot;
use tokio::sync::watch;

use super::{terminals::manager::TerminalManager, turns::Turns};

mod performance_sample;
mod pressure;

const INTERVAL: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct Subscriptions(Mutex<Subscribers>);

#[derive(Default)]
struct Subscribers {
    threads: HashMap<String, watch::Sender<Sample>>,
    usage: Option<watch::Sender<Option<performance::Sample>>>,
    pressure: Option<watch::Sender<Pressure>>,
    running: bool,
}

impl Subscriptions {
    pub(super) fn subscribe(
        self: &Arc<Self>,
        thread: String,
        turns: &Arc<Turns>,
        terminals: &Arc<TerminalManager>,
    ) -> watch::Receiver<Sample> {
        let mut subscribers = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sender = subscribers
            .threads
            .entry(thread)
            .or_insert_with(|| watch::Sender::new(Sample::default()));
        if sender.receiver_count() == 0 {
            sender.send_replace(Sample::default());
        }
        let mut receiver = sender.subscribe();
        self.start(&mut subscribers, turns, terminals);
        receiver.mark_changed();
        receiver
    }

    pub(super) fn usage(
        self: &Arc<Self>,
        turns: &Arc<Turns>,
        terminals: &Arc<TerminalManager>,
    ) -> watch::Receiver<Option<performance::Sample>> {
        let mut subscribers = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sender = subscribers
            .usage
            .get_or_insert_with(|| watch::Sender::new(None));
        if sender.receiver_count() == 0 {
            sender.send_replace(None);
        }
        let mut receiver = sender.subscribe();
        receiver.mark_changed();
        self.start(&mut subscribers, turns, terminals);
        receiver
    }

    pub(super) fn pressure(
        self: &Arc<Self>,
        turns: &Arc<Turns>,
        terminals: &Arc<TerminalManager>,
    ) -> watch::Receiver<Pressure> {
        let mut subscribers = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sender = subscribers
            .pressure
            .get_or_insert_with(|| watch::Sender::new(Pressure::default()));
        if sender.receiver_count() == 0 {
            sender.send_replace(Pressure::default());
        }
        let mut receiver = sender.subscribe();
        receiver.mark_changed();
        if pressure::SUPPORTED {
            self.start(&mut subscribers, turns, terminals);
        }
        receiver
    }

    fn start(
        self: &Arc<Self>,
        subscribers: &mut Subscribers,
        turns: &Arc<Turns>,
        terminals: &Arc<TerminalManager>,
    ) {
        if !subscribers.running {
            subscribers.running = true;
            tokio::spawn(self.clone().run(turns.clone(), terminals.clone()));
        }
    }

    fn active(&self) -> (Vec<String>, bool, bool) {
        let mut subscribers = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        subscribers
            .threads
            .retain(|_, sender| sender.receiver_count() != 0);
        let usage = subscribers
            .usage
            .as_ref()
            .is_some_and(|sender| sender.receiver_count() != 0);
        let pressure = pressure::SUPPORTED
            && subscribers
                .pressure
                .as_ref()
                .is_some_and(|sender| sender.receiver_count() != 0);
        subscribers.running = !subscribers.threads.is_empty() || usage || pressure;
        (
            subscribers.threads.keys().cloned().collect(),
            usage,
            pressure,
        )
    }

    async fn run(self: Arc<Self>, turns: Arc<Turns>, terminals: Arc<TerminalManager>) {
        let mut timer = tokio::time::interval(INTERVAL);
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut sampler = performance_sample::Sampler::default();
        loop {
            timer.tick().await;
            let (ids, usage, pressure) = self.active();
            if ids.is_empty() && !usage && !pressure {
                return;
            }
            let sessions = turns.process_roots().await;
            let mut threads = attribute(ids, &sessions);
            for (id, roots) in &mut threads {
                roots.dedicated.extend(
                    terminals
                        .process_roots(Some(id))
                        .into_iter()
                        .map(Pid::from_u32),
                );
            }
            let terminal_roots = if usage {
                terminals.process_roots(None)
            } else {
                Vec::new()
            };
            let readings = if pressure {
                pressure::read().await
            } else {
                Default::default()
            };
            let result = tokio::task::spawn_blocking(move || {
                let frame =
                    sampler.sample(threads, sessions, terminal_roots, readings, usage, pressure);
                (sampler, frame)
            })
            .await;
            match result {
                Ok((next, frame)) => {
                    sampler = next;
                    self.publish(frame);
                }
                Err(error) => {
                    tracing::warn!(%error, "Resource sampler failed");
                    sampler = Default::default();
                }
            }
        }
    }

    fn publish(&self, frame: performance_sample::Frame) {
        let subscribers = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (id, sample) in frame.threads {
            if let Some(sender) = subscribers.threads.get(&id) {
                sender.send_if_modified(|last| {
                    if *last == sample {
                        return false;
                    }
                    *last = sample;
                    true
                });
            }
        }
        if let (Some(sender), Some(sample)) = (&subscribers.usage, frame.usage) {
            sender.send_replace(Some(sample));
        }
        if let (Some(sender), Some(pressure)) = (&subscribers.pressure, frame.pressure) {
            sender.send_if_modified(|last| {
                if *last == pressure {
                    return false;
                }
                *last = pressure;
                true
            });
        }
    }
}

#[derive(Default)]
struct Roots {
    dedicated: Vec<Pid>,
    shared: BTreeMap<Pid, usize>,
}

fn attribute(
    ids: Vec<String>,
    sessions: &[(String, String, ProcessRoot)],
) -> HashMap<String, Roots> {
    let mut threads: HashMap<_, _> = ids.into_iter().map(|id| (id, Roots::default())).collect();
    let mut owners = HashMap::<_, HashSet<_>>::new();
    for (thread, _, root) in sessions {
        let pid = Pid::from_u32(root.pid);
        if root.shared {
            owners.entry(pid).or_default().insert(thread);
        } else if let Some(roots) = threads.get_mut(thread) {
            roots.dedicated.push(pid);
        }
    }
    for (pid, owners) in owners {
        for owner in &owners {
            if let Some(roots) = threads.get_mut(*owner) {
                roots.shared.insert(pid, owners.len());
            }
        }
    }
    threads
}

struct Process {
    parent: Option<Pid>,
    /// What [`Usage`] calls it: resident memory until [`Table::read_memory`].
    resident_bytes: u64,
    cpu_percent: Option<f32>,
}

struct Table {
    processes: HashMap<Pid, Process>,
    children: HashMap<Pid, Vec<Pid>>,
}

impl Table {
    fn new(processes: HashMap<Pid, Process>) -> Self {
        let mut children = HashMap::<_, Vec<_>>::new();
        for (&pid, process) in &processes {
            if let Some(parent) = process.parent {
                children.entry(parent).or_default().push(pid);
            }
        }
        Self {
            processes,
            children,
        }
    }

    /// Has the server and every process under it hold what `used` makes of its
    /// ID and resident memory. The rest keep theirs: no reading sums them, and
    /// asking the system about each takes a call or two.
    fn read_memory(&mut self, used: impl Fn(u32, u64) -> u64) {
        let mut pending = vec![Pid::from_u32(std::process::id())];
        let mut read = HashSet::new();
        while let Some(pid) = pending.pop() {
            if !read.insert(pid) {
                continue;
            }
            if let Some(process) = self.processes.get_mut(&pid) {
                process.resident_bytes = used(pid.as_u32(), process.resident_bytes);
            }
            pending.extend(self.children.get(&pid).into_iter().flatten());
        }
    }

    fn is_server_child(&self, mut pid: Pid) -> bool {
        let server = Pid::from_u32(std::process::id());
        for _ in 0..self.processes.len() {
            let Some(parent) = self.processes.get(&pid).and_then(|process| process.parent) else {
                return false;
            };
            if parent == server {
                return true;
            }
            pid = parent;
        }
        false
    }

    fn sample(&self, roots: Roots) -> Sample {
        let mut counted = HashSet::new();
        let dedicated = self.sum(roots.dedicated, &mut counted);
        let shared = roots
            .shared
            .into_iter()
            .filter_map(|(pid, thread_count)| {
                let usage = self.sum(vec![pid], &mut counted)?;
                Some(SharedUsage {
                    usage,
                    thread_count,
                })
            })
            .collect();
        Sample { dedicated, shared }
    }

    fn sum(&self, mut pending: Vec<Pid>, counted: &mut HashSet<Pid>) -> Option<Usage> {
        let mut usage = None::<Usage>;
        while let Some(pid) = pending.pop() {
            let Some(process) = self.processes.get(&pid) else {
                continue;
            };
            if !counted.insert(pid) {
                continue;
            }
            let usage = usage.get_or_insert(Usage {
                resident_bytes: 0,
                cpu_percent: None,
            });
            usage.resident_bytes = usage.resident_bytes.saturating_add(process.resident_bytes);
            if let Some(cpu) = process.cpu_percent {
                *usage.cpu_percent.get_or_insert(0.0) += cpu;
            }
            if let Some(children) = self.children.get(&pid) {
                pending.extend(children);
            }
        }
        usage
    }
}

fn snapshot(system: &mut System) -> Table {
    let previous: HashMap<_, _> = system
        .processes()
        .iter()
        .map(|(&pid, process)| (pid, process.start_time()))
        .collect();
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing()
            .with_cpu()
            .with_memory()
            .without_tasks(),
    );
    let mut table = Table::new(
        system
            .processes()
            .iter()
            .filter_map(|(&pid, process)| {
                if matches!(
                    process.status(),
                    ProcessStatus::Zombie | ProcessStatus::Dead
                ) {
                    return None;
                }
                let cpu = process.cpu_usage();
                Some((
                    pid,
                    Process {
                        parent: process.parent(),
                        resident_bytes: process.memory(),
                        cpu_percent: (cpu.is_finite()
                            && previous.get(&pid) == Some(&process.start_time()))
                        .then_some(cpu),
                    },
                ))
            })
            .collect(),
    );
    table.read_memory(tern_process_memory::used);
    table
}

#[cfg(test)]
mod tests;
