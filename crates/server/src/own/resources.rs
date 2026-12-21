//! Sample local process usage while a thread panel is following it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};
use tern_protocol::thread_resources::{Sample, SharedUsage, Usage};
use tern_server_provider::adapter::ProcessRoot;
use tokio::sync::watch;

use super::{terminals::manager::TerminalManager, turns::Turns};

const INTERVAL: Duration = Duration::from_secs(2);

#[derive(Default)]
pub(super) struct Subscriptions(Mutex<Subscribers>);

#[derive(Default)]
struct Subscribers {
    threads: HashMap<String, watch::Sender<Sample>>,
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
        if !subscribers.running {
            subscribers.running = true;
            let this = self.clone();
            let turns = turns.clone();
            let terminals = terminals.clone();
            tokio::spawn(this.run(turns, terminals));
        }
        receiver.mark_changed();
        receiver
    }

    fn active_threads(&self) -> Vec<String> {
        let mut subscribers = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        subscribers
            .threads
            .retain(|_, sender| sender.receiver_count() != 0);
        subscribers.running = !subscribers.threads.is_empty();
        subscribers.threads.keys().cloned().collect()
    }

    async fn run(self: Arc<Self>, turns: Arc<Turns>, terminals: Arc<TerminalManager>) {
        let mut timer = tokio::time::interval(INTERVAL);
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut system = None;
        loop {
            timer.tick().await;
            let ids = self.active_threads();
            if ids.is_empty() {
                return;
            }
            let mut threads = attribute(ids, &turns.process_roots().await);
            for (id, roots) in &mut threads {
                roots
                    .dedicated
                    .extend(terminals.process_roots(id).into_iter().map(Pid::from_u32));
            }
            if threads
                .values()
                .all(|roots| roots.dedicated.is_empty() && roots.shared.is_empty())
            {
                system = None;
                self.publish(threads.into_keys().map(|id| (id, Sample::default())));
                continue;
            }
            let result = tokio::task::spawn_blocking(move || {
                let mut next = match system {
                    Some(system) => Some(system),
                    None => System::new().ok(),
                };
                let table = next.as_mut().map(snapshot);
                let samples: Vec<_> = threads
                    .into_iter()
                    .map(|(id, mut roots)| {
                        // A root may have exited since its runtime supplied the PID.
                        // A recycled PID from another application is outside our tree.
                        let sample = table.as_ref().map_or_else(Sample::default, |table| {
                            roots.dedicated.retain(|&pid| table.is_server_child(pid));
                            roots.shared.retain(|&pid, _| table.is_server_child(pid));
                            table.sample(roots)
                        });
                        (id, sample)
                    })
                    .collect();
                (next, samples)
            })
            .await;
            match result {
                Ok((next, samples)) => {
                    system = next;
                    self.publish(samples);
                }
                Err(error) => {
                    tracing::warn!(%error, "Thread resource sampler failed");
                    system = None;
                }
            }
        }
    }

    fn publish(&self, samples: impl IntoIterator<Item = (String, Sample)>) {
        let subscribers = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (id, sample) in samples {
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
    }
}

#[derive(Default)]
struct Roots {
    dedicated: Vec<Pid>,
    shared: BTreeMap<Pid, usize>,
}

fn attribute(ids: Vec<String>, sessions: &[(String, ProcessRoot)]) -> HashMap<String, Roots> {
    let mut threads: HashMap<_, _> = ids.into_iter().map(|id| (id, Roots::default())).collect();
    let mut owners = HashMap::<_, HashSet<_>>::new();
    for (thread, root) in sessions {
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
    Table::new(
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
    )
}

#[cfg(test)]
mod tests;
