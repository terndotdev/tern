#![allow(clippy::unwrap_used)]

use super::*;

fn pid(n: u32) -> Pid {
    Pid::from_u32(n)
}

fn process(parent: u32, bytes: u64, cpu: Option<f32>) -> Process {
    Process {
        parent: Some(pid(parent)),
        resident_bytes: bytes,
        cpu_percent: cpu,
    }
}

#[test]
fn trees_count_each_process_once_and_keep_codex_separate() {
    let table = Table::new(HashMap::from([
        (pid(1), process(0, 100, Some(40.0))),
        (pid(2), process(1, 200, Some(80.0))),
        (pid(3), process(0, 400, None)),
        (pid(4), process(3, 800, None)),
        (pid(5), process(0, 1_000, Some(100.0))),
    ]));
    let sample = table.sample(Roots {
        dedicated: vec![pid(1), pid(2), pid(6)],
        shared: BTreeMap::from([(pid(3), 2)]),
    });
    assert_eq!(
        sample.dedicated,
        Some(Usage {
            resident_bytes: 300,
            cpu_percent: Some(120.0)
        })
    );
    assert_eq!(
        sample.shared,
        vec![SharedUsage {
            thread_count: 2,
            usage: Usage {
                resident_bytes: 1_200,
                cpu_percent: None
            },
        }]
    );
}

#[test]
fn exited_roots_and_children_drop_out() {
    let roots = || Roots {
        dedicated: vec![pid(1), pid(3)],
        ..Roots::default()
    };
    let before = Table::new(HashMap::from([
        (pid(1), process(0, 100, Some(20.0))),
        (pid(2), process(1, 200, Some(80.0))),
        (pid(3), process(0, 300, Some(30.0))),
    ]));
    let after = Table::new(HashMap::from([(pid(1), process(0, 100, Some(20.0)))]));
    assert_eq!(
        before
            .sample(roots())
            .dedicated
            .map(|usage| usage.resident_bytes),
        Some(600)
    );
    assert_eq!(
        after
            .sample(roots())
            .dedicated
            .map(|usage| usage.resident_bytes),
        Some(100)
    );
    assert_eq!(
        Table::new(HashMap::new()).sample(roots()),
        Sample::default()
    );
}

#[test]
fn only_the_server_and_the_processes_under_it_are_read() {
    let server = std::process::id();
    let [child, grandchild, other] = [1, 2, 3].map(|offset| server + offset);
    let mut table = Table::new(HashMap::from([
        // Windows can reuse the ID of the server's own parent for a child.
        (pid(server), process(grandchild, 100, None)),
        (pid(child), process(server, 200, None)),
        (pid(grandchild), process(child, 300, None)),
        (pid(other), process(0, 400, None)),
    ]));
    table.read_memory(|id, resident| if id == child { resident } else { 1 });
    assert_eq!(
        [server, child, grandchild, other].map(|id| table.processes[&pid(id)].resident_bytes),
        [1, 200, 1, 400]
    );
}

#[test]
fn sampling_stays_active_through_the_last_subscription() {
    let (sender, first) = watch::channel(Sample::default());
    let second = sender.subscribe();
    let state = Subscriptions(Mutex::new(Subscribers {
        running: true,
        threads: HashMap::from([("thread".to_owned(), sender)]),
        ..Subscribers::default()
    }));
    assert_eq!(state.active().0, ["thread"]);
    drop(first);
    assert_eq!(state.active().0, ["thread"]);
    drop(second);
    assert!(state.active().0.is_empty());
    assert!(!state.0.lock().unwrap().running);
}

#[test]
fn closing_usage_stops_totals_even_while_pressure_stays_subscribed() {
    let (usage, reading) = watch::channel(None);
    let (pressure, warning) = watch::channel(Pressure::default());
    let state = Subscriptions(Mutex::new(Subscribers {
        usage: Some(usage),
        pressure: Some(pressure),
        ..Subscribers::default()
    }));
    assert_eq!(state.active(), (vec![], true, pressure::SUPPORTED));
    drop(reading);
    assert_eq!(state.active(), (vec![], false, pressure::SUPPORTED));
    drop(warning);
    assert_eq!(state.active(), (vec![], false, false));
    assert!(!state.0.lock().unwrap().running);
}

#[test]
fn shared_counts_include_threads_without_subscribers_and_deduplicate_sessions() {
    let shared = ProcessRoot {
        pid: 10,
        shared: true,
    };
    let result = attribute(
        vec!["open".into(), "elsewhere".into()],
        &[
            ("open".into(), "codex".into(), shared),
            ("open".into(), "codex".into(), shared),
            ("closed".into(), "codex".into(), shared),
            (
                "elsewhere".into(),
                "codex".into(),
                ProcessRoot {
                    pid: 11,
                    shared: true,
                },
            ),
            (
                "open".into(),
                "codex".into(),
                ProcessRoot {
                    pid: 12,
                    shared: false,
                },
            ),
        ],
    );
    assert_eq!(result["open"].shared, BTreeMap::from([(pid(10), 2)]));
    assert_eq!(result["open"].dedicated, [pid(12)]);
    assert_eq!(result["elsewhere"].shared, BTreeMap::from([(pid(11), 1)]));
}
