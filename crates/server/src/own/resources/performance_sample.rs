use tern_protocol::ids::ThreadId;
use tern_protocol::performance::{HeavyAgent, ProviderUsage};

use super::*;

#[derive(Default)]
pub(super) struct Sampler {
    processes: Option<System>,
    host: Option<System>,
    pressure: pressure::Tracker,
}

pub(super) struct Frame {
    pub(super) threads: Vec<(String, Sample)>,
    pub(super) usage: Option<performance::Sample>,
    pub(super) pressure: Option<Pressure>,
}

impl Sampler {
    pub(super) fn sample(
        &mut self,
        threads: HashMap<String, Roots>,
        sessions: Vec<(String, String, ProcessRoot)>,
        terminals: Vec<u32>,
        readings: pressure::Readings,
        usage: bool,
        watch_pressure: bool,
    ) -> Frame {
        let cpu = if usage || watch_pressure {
            let has_baseline = self.host.is_some();
            if self.host.is_none() {
                self.host = System::new().ok();
            }
            self.host.as_mut().and_then(|host| {
                host.refresh_cpu_usage();
                let cpu = host.global_cpu_usage();
                (has_baseline && cpu.is_finite()).then_some(cpu)
            })
        } else {
            self.host = None;
            None
        };
        let (memory, cpu_level) = if watch_pressure {
            self.pressure.update(readings, cpu)
        } else {
            self.pressure = Default::default();
            (Level::None, Level::None)
        };
        let severe = memory == Level::Severe || cpu_level == Level::Severe;
        let needs_processes = usage
            || (severe && !sessions.is_empty())
            || threads
                .values()
                .any(|roots| !roots.dedicated.is_empty() || !roots.shared.is_empty());
        let table = if needs_processes {
            if self.processes.is_none() {
                self.processes = System::new().ok();
            }
            self.processes.as_mut().map(snapshot)
        } else {
            self.processes = None;
            None
        };
        let threads = threads
            .into_iter()
            .map(|(id, mut roots)| {
                let sample = table.as_ref().map_or_else(Sample::default, |table| {
                    roots.dedicated.retain(|&pid| table.is_server_child(pid));
                    roots.shared.retain(|&pid, _| table.is_server_child(pid));
                    table.sample(roots)
                });
                (id, sample)
            })
            .collect();
        let totals = if usage || severe {
            table
                .as_ref()
                .map(|table| aggregate(table, sessions, terminals))
        } else {
            None
        };
        let usage =
            if usage {
                self.host
                    .as_mut()
                    .zip(table.as_ref())
                    .zip(totals.as_ref())
                    .map(|((host, table), totals)| {
                        host.refresh_memory();
                        let server = table.processes.get(&Pid::from_u32(std::process::id())).map(
                            |process| Usage {
                                resident_bytes: process.resident_bytes,
                                cpu_percent: process.cpu_percent,
                            },
                        );
                        performance::Sample {
                            server,
                            agents: totals
                                .providers
                                .iter()
                                .map(|(provider, usage)| ProviderUsage {
                                    provider: provider.clone(),
                                    usage: *usage,
                                })
                                .collect(),
                            terminals: totals.terminals,
                            memory_used: host.used_memory(),
                            memory_total: host.total_memory(),
                            cpu_percent: cpu,
                            pressure_supported: pressure::SUPPORTED,
                        }
                    })
            } else {
                None
            };
        let mut pressure = watch_pressure.then_some(Pressure {
            memory,
            cpu: cpu_level,
            heaviest: Vec::new(),
        });
        if let (true, Some(pressure), Some(totals)) = (severe, pressure.as_mut(), totals) {
            pressure.heaviest = heaviest(totals.agents, memory != Level::Severe);
        }
        Frame {
            threads,
            usage,
            pressure,
        }
    }
}

const EMPTY: Usage = Usage {
    resident_bytes: 0,
    cpu_percent: None,
};

struct Totals {
    providers: BTreeMap<String, Usage>,
    terminals: Usage,
    agents: BTreeMap<(String, String), Usage>,
}

fn add(target: &mut Usage, usage: Usage) {
    target.resident_bytes = target.resident_bytes.saturating_add(usage.resident_bytes);
    if let Some(cpu) = usage.cpu_percent {
        *target.cpu_percent.get_or_insert(0.) += cpu;
    }
}

fn aggregate(
    table: &Table,
    sessions: Vec<(String, String, ProcessRoot)>,
    terminals: Vec<u32>,
) -> Totals {
    let mut roots = BTreeMap::<Pid, BTreeMap<String, std::collections::BTreeSet<String>>>::new();
    for (thread, provider, root) in sessions {
        let pid = Pid::from_u32(root.pid);
        if table.is_server_child(pid) {
            roots
                .entry(pid)
                .or_default()
                .entry(provider)
                .or_default()
                .insert(thread);
        }
    }
    let terminals: HashSet<_> = terminals
        .into_iter()
        .map(Pid::from_u32)
        .filter(|&pid| table.is_server_child(pid))
        .collect();
    // Deepest roots own their own subtrees, even if started inside another root.
    let mut order: Vec<_> = roots.keys().chain(terminals.iter()).copied().collect();
    order.sort_unstable_by_key(|&pid| (std::cmp::Reverse(depth(table, pid)), pid));
    order.dedup();
    let mut totals = Totals {
        providers: BTreeMap::new(),
        terminals: EMPTY,
        agents: BTreeMap::new(),
    };
    let mut counted = HashSet::new();
    for pid in order {
        let Some(usage) = table.sum(vec![pid], &mut counted) else {
            continue;
        };
        if terminals.contains(&pid) {
            add(&mut totals.terminals, usage);
        } else if let Some((provider, owners)) = roots
            .remove(&pid)
            .and_then(|owners| owners.into_iter().next())
        {
            add(
                totals.providers.entry(provider.clone()).or_insert(EMPTY),
                usage,
            );
            // A shared runtime is counted once for its provider, and divided among its threads.
            let count = owners.len();
            let share = Usage {
                resident_bytes: usage.resident_bytes / count as u64,
                cpu_percent: usage.cpu_percent.map(|cpu| cpu / count as f32),
            };
            for thread in owners {
                add(
                    totals
                        .agents
                        .entry((thread, provider.clone()))
                        .or_insert(EMPTY),
                    share,
                );
            }
        }
    }
    totals
}

fn depth(table: &Table, mut pid: Pid) -> usize {
    for depth in 0..table.processes.len() {
        let Some(parent) = table.processes.get(&pid).and_then(|process| process.parent) else {
            return depth;
        };
        pid = parent;
    }
    table.processes.len()
}

fn heaviest(agents: BTreeMap<(String, String), Usage>, by_cpu: bool) -> Vec<HeavyAgent> {
    let mut agents: Vec<_> = agents
        .into_iter()
        .filter(|(_, usage)| {
            if by_cpu {
                usage.cpu_percent.unwrap_or_default() > 0.
            } else {
                usage.resident_bytes > 0
            }
        })
        .collect();
    agents.sort_by(|(_, left), (_, right)| {
        if by_cpu {
            right
                .cpu_percent
                .unwrap_or_default()
                .total_cmp(&left.cpu_percent.unwrap_or_default())
        } else {
            right.resident_bytes.cmp(&left.resident_bytes)
        }
    });
    agents
        .into_iter()
        .take(3)
        .map(|((thread, provider), usage)| HeavyAgent {
            thread_id: ThreadId(thread),
            provider,
            usage,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_only_three_agents_ranked_by_the_pressured_resource() {
        let agents = (1..=5)
            .map(|i| {
                (
                    (format!("thread-{i}"), "claude".into()),
                    Usage {
                        resident_bytes: i,
                        cpu_percent: Some((5 - i) as f32),
                    },
                )
            })
            .collect::<BTreeMap<_, _>>();
        let ranking = |cpu| {
            heaviest(agents.clone(), cpu)
                .into_iter()
                .map(|agent| agent.thread_id.0)
                .collect::<Vec<_>>()
        };
        assert_eq!(ranking(false), ["thread-5", "thread-4", "thread-3"]);
        assert_eq!(ranking(true), ["thread-1", "thread-2", "thread-3"]);
    }

    #[test]
    fn nested_roots_and_repeated_shared_sessions_are_counted_once() {
        let server = Pid::from_u32(std::process::id());
        let [agent, terminal, child] =
            [1, 2, 3].map(|offset| Pid::from_u32(std::process::id() + offset));
        let process = |parent, resident_bytes| Process {
            parent: Some(parent),
            resident_bytes,
            cpu_percent: Some(resident_bytes as f32),
        };
        let table = Table::new(HashMap::from([
            (agent, process(server, 100)),
            (terminal, process(agent, 200)),
            (child, process(terminal, 300)),
        ]));
        let root = ProcessRoot {
            pid: agent.as_u32(),
            shared: true,
        };
        let sessions = ["a", "a", "b"]
            .map(|thread| (thread.into(), "codex".into(), root))
            .into();
        let totals = aggregate(&table, sessions, vec![terminal.as_u32()]);
        assert_eq!(totals.providers["codex"].resident_bytes, 100);
        assert_eq!(totals.terminals.resident_bytes, 500);
        let agents = heaviest(totals.agents, true);
        assert_eq!(agents.len(), 2);
        assert!(agents.iter().all(|agent| agent.usage.resident_bytes == 50));
    }
}
