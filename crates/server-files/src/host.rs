//! `server.getHostResources`: CPU, memory and disk of the host, sampled as
//! upstream's `HostResources.read` samples them and kept for five seconds.

use std::collections::HashSet;
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::{Outcome, Reads, ServerPaths};

/// How long a sample answers before the next call takes a new one.
const TIME_TO_LIVE: Duration = Duration::from_secs(5);
/// The two CPU readings a utilization is the difference of.
const CPU_SAMPLE_GAP: Duration = Duration::from_millis(200);
/// A hung network mount must not hold the sample.
const STATFS_TIMEOUT: Duration = Duration::from_secs(1);
const HOST_FAILURE: &str = "Could not read host resources. Restart the server and try again.";
const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

#[derive(Default)]
pub struct HostState {
    /// The last sample. Held while sampling, so callers in the meantime wait
    /// for it instead of sampling again, as upstream's cache does.
    cache: Mutex<Option<(Instant, Value)>>,
    /// Folders with a `statfs` still running; libuv cannot cancel one, so a
    /// hung mount gets at most one in flight.
    pending_statfs: std::sync::Arc<Mutex<HashSet<String>>>,
}

pub fn answer(reads: &Reads, payload: &Value) -> Outcome {
    answer_on(reads, payload, Instant::now)
}

/// [`answer`] with the time read from `clock`: once the cache is free, and again once a new
/// sample is taken.
fn answer_on(reads: &Reads, payload: &Value, clock: impl Fn() -> Instant) -> Outcome {
    // Upstream decodes `Schema.Struct({})`, which takes any object.
    if !payload.is_object() {
        return Outcome::Unanswered;
    }
    let Some(paths) = reads.server_paths() else {
        return Outcome::Unanswered;
    };
    let Ok(mut cache) = reads.host.cache.lock() else {
        return Outcome::Defect(HOST_FAILURE);
    };
    // A timed-out worker may have failed to clean up since the last sample.
    if reads.host.pending_statfs.is_poisoned() {
        return Outcome::Defect(HOST_FAILURE);
    }
    if let Some((at, value)) = cache.as_ref()
        && clock().saturating_duration_since(*at) < TIME_TO_LIVE
    {
        return Outcome::Value(value.clone());
    }
    let value = match sample(&reads.host, paths) {
        Ok(value) => value,
        Err(message) => return Outcome::Defect(message),
    };
    *cache = Some((clock(), value.clone()));
    Outcome::Value(value)
}

fn sample(state: &HostState, paths: &ServerPaths) -> Result<Value, &'static str> {
    let cpu = cpu_sample();
    let sampled_at = jiff::Timestamp::now().as_millisecond();
    let disk = disk_space(state, &[paths.base_dir.clone(), paths.worktrees_dir()])?;
    Ok(json!({
        "sampledAt": sampled_at,
        "cpuUtilization": cpu.utilization.map(js_number),
        "cpuCount": cpu.count,
        "availableMemoryBytes": js_number(cpu.available_memory.clamp(0.0, cpu.total_memory)),
        "totalMemoryBytes": js_number(cpu.total_memory),
        "diskFreeBytes": disk.map(|disk| js_number(disk.free)),
        "diskTotalBytes": disk.map(|disk| js_number(disk.total)),
    }))
}

/// A number as JSON.stringify writes it: integers without a fraction.
fn js_number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

struct CpuMemory {
    utilization: Option<f64>,
    count: usize,
    available_memory: f64,
    total_memory: f64,
}

#[derive(Clone, Copy)]
struct CpuTimes {
    idle: f64,
    total: f64,
    count: usize,
}

fn cpu_sample() -> CpuMemory {
    #[cfg(target_os = "linux")]
    let linux = linux::Limits::read();

    // sysinfo cannot fail to start on macOS or Linux; where it does, it reads
    // as a host with no CPUs and no memory, as before it could fail.
    let mut system = sysinfo::System::new().ok();
    let read_cpu = |system: &mut Option<sysinfo::System>| -> Option<CpuTimes> {
        #[cfg(target_os = "linux")]
        {
            let _ = system;
            linux.cpu_times()
        }
        #[cfg(not(target_os = "linux"))]
        {
            if let Some(system) = system {
                system.refresh_cpu_usage();
            }
            None
        }
    };
    let previous = read_cpu(&mut system);
    #[cfg(target_os = "linux")]
    let previous_usage = linux.cpu_usage();
    let started = Instant::now();
    std::thread::sleep(CPU_SAMPLE_GAP);
    let current = read_cpu(&mut system);
    #[cfg(target_os = "linux")]
    let usage = linux.cpu_usage();
    #[cfg(target_os = "linux")]
    let elapsed_micros = started.elapsed().as_secs_f64() * 1_000_000.0;
    #[cfg(not(target_os = "linux"))]
    let _ = started;

    // Outside Linux, os.cpus() reads per-CPU ticks; the share busy between
    // two readings is the same whether summed per CPU or over the host.
    let (host_utilization, cpu_count) = match (previous, current) {
        (Some(previous), Some(current)) => {
            let total = current.total - previous.total;
            let idle = current.idle - previous.idle;
            let utilization = (previous.count == current.count && total > 0.0 && idle >= 0.0)
                .then(|| (1.0 - idle / total).clamp(0.0, 1.0));
            (utilization, current.count)
        }
        _ => {
            let count = system.as_ref().map_or(0, |system| system.cpus().len());
            let usage = system
                .as_ref()
                .map_or(0.0, |system| f64::from(system.global_cpu_usage()))
                / 100.0;
            ((count > 0).then_some(usage.clamp(0.0, 1.0)), count)
        }
    };
    #[allow(unused_mut)]
    let mut cpu_utilization = host_utilization;
    #[allow(unused_mut)]
    let mut count = cpu_count;

    #[cfg(target_os = "linux")]
    if let Some((quota, period)) = linux.cpu_max {
        let capacity = (quota / period).min(cpu_count as f64);
        count = capacity.floor().max(1.0) as usize;
        let cgroup_idle = match (previous_usage, usage) {
            (Some(previous), Some(usage)) if elapsed_micros > 0.0 => {
                Some(capacity - (usage - previous) / elapsed_micros)
            }
            _ => None,
        };
        let host_idle = host_utilization.map(|utilization| cpu_count as f64 * (1.0 - utilization));
        let idle = match (cgroup_idle, host_idle) {
            (Some(cgroup), Some(host)) => Some(cgroup.min(host)),
            (cgroup, host) => cgroup.or(host),
        };
        cpu_utilization = idle.map(|idle| (1.0 - idle / capacity).clamp(0.0, 1.0));
    }

    if let Some(system) = system.as_mut() {
        system.refresh_memory();
    }
    #[allow(unused_mut)]
    let mut total_memory = system.as_ref().map_or(0, |system| system.total_memory()) as f64;
    #[allow(unused_mut)]
    let mut available_memory = system.as_ref().map_or(0, |system| system.free_memory()) as f64;
    #[cfg(target_os = "linux")]
    {
        if let Some(available) = linux::mem_available() {
            available_memory = available;
        }
        if let Some((max, current, reclaimable)) = linux.memory() {
            total_memory = total_memory.min(max);
            // inactive_file is page cache the kernel reclaims before hitting memory.max.
            available_memory = available_memory.min(max - (current - reclaimable));
        }
    }
    #[cfg(target_os = "macos")]
    if let Some(available) = darwin_available_memory() {
        available_memory = available;
    }
    CpuMemory {
        utilization: cpu_utilization,
        count,
        available_memory: available_memory.max(0.0),
        total_memory,
    }
}

/// `vm_stat`'s free, inactive and speculative pages: what macOS can hand out
/// without swapping, as upstream counts it.
#[cfg(target_os = "macos")]
fn darwin_available_memory() -> Option<f64> {
    use std::process::{Command, Stdio};
    let mut child = Command::new("/usr/bin/vm_stat")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        match child.try_wait().ok()? {
            Some(_) => break,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    let mut output = String::new();
    std::io::Read::read_to_string(&mut child.stdout.take()?, &mut output).ok()?;
    parse_vm_stat(&output)
}

#[cfg(any(target_os = "macos", test))]
fn parse_vm_stat(output: &str) -> Option<f64> {
    let page_size: f64 = output
        .split("page size of ")
        .nth(1)?
        .split(' ')
        .next()?
        .parse()
        .ok()?;
    let pages = |label: &str| -> Option<f64> {
        output.lines().find_map(|line| {
            let value = line.strip_prefix(label)?.trim_start();
            value.strip_suffix('.')?.parse().ok()
        })
    };
    let free = pages("Pages free:")?;
    let inactive = pages("Pages inactive:")?;
    let speculative = pages("Pages speculative:")?;
    let available = (free + inactive + speculative) * page_size;
    (page_size > 0.0 && available <= 9_007_199_254_740_991.0).then_some(available)
}

#[derive(Clone, Copy)]
struct Volume {
    free: f64,
    total: f64,
}

/// The volume under the most pressure decides, so a severe small volume is
/// not hidden by a larger one.
fn disk_space(state: &HostState, directories: &[String]) -> Result<Option<Volume>, &'static str> {
    let mut seen = HashSet::new();
    let volumes = directories
        .iter()
        .filter(|directory| seen.insert(directory.as_str()))
        .map(|directory| statfs(state, directory))
        .collect::<Result<Vec<_>, _>>()?;
    // Upstream grades against its pressure state, which only its pressure
    // stream moves; with nobody listening to it, that is calm.
    let rank = |volume: &Volume| disk_rank(volume.free, volume.total);
    Ok(volumes
        .into_iter()
        .flatten()
        .fold(None, |chosen, volume| match chosen {
            None => Some(volume),
            Some(chosen) => {
                if rank(&volume) > rank(&chosen)
                    || (rank(&volume) == rank(&chosen) && volume.free < chosen.free)
                {
                    Some(volume)
                } else {
                    Some(chosen)
                }
            }
        }))
}

/// Upstream's disk level from calm: 2 severe, 1 elevated, 0 none.
fn disk_rank(free: f64, total: f64) -> u8 {
    if free < (5.0 * GIB).min(total * 0.05) {
        2
    } else if free < (20.0 * GIB).min(total * 0.15) {
        1
    } else {
        0
    }
}

fn statfs(state: &HostState, directory: &str) -> Result<Option<Volume>, &'static str> {
    statfs_with(state, directory, STATFS_TIMEOUT, |path| {
        crate::platform::volume_space(path).map(|(free, total)| Volume { free, total })
    })
}

fn statfs_with(
    state: &HostState,
    directory: &str,
    timeout: Duration,
    read: impl FnOnce(&str) -> Option<Volume> + Send + 'static,
) -> Result<Option<Volume>, &'static str> {
    {
        let mut pending = state.pending_statfs.lock().map_err(|_| HOST_FAILURE)?;
        if !pending.insert(directory.to_owned()) {
            return Ok(None);
        }
    }
    let (sender, receiver) = mpsc::channel();
    let pending = state.pending_statfs.clone();
    let owned = directory.to_owned();
    std::thread::spawn(move || {
        let stats = read(&owned);
        let result = pending.lock().map_err(|_| HOST_FAILURE).map(|mut pending| {
            pending.remove(&owned);
            stats
        });
        let _ = sender.send(result);
    });
    match receiver.recv_timeout(timeout) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) if !state.pending_statfs.is_poisoned() => Ok(None),
        Err(_) => Err(HOST_FAILURE),
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::CpuTimes;
    use std::collections::HashSet;

    fn read(path: &str) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    /// The first number a line starting with `prefix` holds.
    fn number(text: &str, prefix: &str) -> Option<f64> {
        text.lines()
            .find_map(|line| line.strip_prefix(prefix))
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|value| value.parse().ok())
    }

    pub fn mem_available() -> Option<f64> {
        let meminfo = read("/proc/meminfo");
        let line = meminfo
            .lines()
            .find(|line| line.starts_with("MemAvailable:"))?;
        let mut words = line.split_whitespace().skip(1);
        let value: f64 = words.next()?.parse().ok()?;
        (words.next() == Some("kB")).then_some(value * 1024.0)
    }

    /// cgroup v2 limits of the server's own cgroup, and its CPU affinity.
    pub struct Limits {
        cgroup: Option<String>,
        pub cpu_max: Option<(f64, f64)>,
        allowed_cpus: Option<HashSet<u32>>,
    }

    impl Limits {
        pub fn read() -> Self {
            let cgroup = read("/proc/self/cgroup")
                .lines()
                .find_map(|line| line.strip_prefix("0::"))
                .filter(|path| path.starts_with('/'))
                .map(|path| format!("/sys/fs/cgroup{}", path.trim_end_matches('/')));
            let cpu_max = cgroup.as_ref().and_then(|cgroup| {
                let text = read(&format!("{cgroup}/cpu.max"));
                let mut words = text.trim().split(' ');
                let quota = words.next()?.parse().ok()?;
                let period = words.next()?.parse().ok()?;
                words.next().is_none().then_some((quota, period))
            });
            let allowed_cpus = read("/proc/self/status")
                .lines()
                .find_map(|line| line.strip_prefix("Cpus_allowed_list:"))
                .and_then(|list| parse_cpu_list(list.trim()));
            Self {
                cgroup,
                cpu_max,
                allowed_cpus,
            }
        }

        pub fn cpu_usage(&self) -> Option<f64> {
            self.cpu_max?;
            number(
                &read(&format!("{}/cpu.stat", self.cgroup.as_ref()?)),
                "usage_usec ",
            )
        }

        /// Ticks as Node's `os.cpus()` counts them, over the CPUs the server
        /// may run on: user, nice, system, idle and irq.
        pub fn cpu_times(&self) -> Option<CpuTimes> {
            let stat = read("/proc/stat");
            let mut times = CpuTimes {
                idle: 0.0,
                total: 0.0,
                count: 0,
            };
            for line in stat.lines() {
                let Some(rest) = line.strip_prefix("cpu") else {
                    continue;
                };
                let Some((id, fields)) = rest.split_once(' ') else {
                    continue;
                };
                let Ok(id) = id.parse::<u32>() else {
                    continue;
                };
                if self
                    .allowed_cpus
                    .as_ref()
                    .is_some_and(|allowed| !allowed.contains(&id))
                {
                    continue;
                }
                let counters: Vec<f64> = fields
                    .split_whitespace()
                    .map(|value| value.parse().unwrap_or(0.0))
                    .collect();
                let at = |index: usize| counters.get(index).copied().unwrap_or(0.0);
                if self.allowed_cpus.is_some() {
                    // user nice system idle iowait irq softirq steal
                    let idle = at(3) + at(4);
                    times.idle += idle;
                    times.total += idle + at(0) + at(1) + at(2) + at(5) + at(6) + at(7);
                } else {
                    times.idle += at(3);
                    times.total += at(0) + at(1) + at(2) + at(3) + at(5);
                }
                times.count += 1;
            }
            (times.count > 0).then_some(times)
        }

        /// memory.max, memory.current and reclaimable page cache.
        pub fn memory(&self) -> Option<(f64, f64, f64)> {
            let cgroup = self.cgroup.as_ref()?;
            let max = read(&format!("{cgroup}/memory.max")).trim().parse().ok()?;
            let current = read(&format!("{cgroup}/memory.current"))
                .trim()
                .parse()
                .ok()?;
            let reclaimable =
                number(&read(&format!("{cgroup}/memory.stat")), "inactive_file ").unwrap_or(0.0);
            Some((max, current, reclaimable))
        }
    }

    /// Linux CPU list syntax, as in Cpus_allowed_list: "0-3,8,10-11".
    pub fn parse_cpu_list(list: &str) -> Option<HashSet<u32>> {
        let mut cpus = HashSet::new();
        for range in list.split(',') {
            let range = range.trim();
            let (first, last) = range.split_once('-').unwrap_or((range, range));
            let (first, last): (u32, u32) = (first.parse().ok()?, last.parse().ok()?);
            cpus.extend(first..=last);
        }
        Some(cpus)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn poison<T>(lock: &Mutex<T>) {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = lock.lock().unwrap();
            panic!("synthetic lock failure");
        }));
        assert!(lock.is_poisoned());
    }

    fn host_reads() -> std::sync::Arc<Reads> {
        let base = std::path::Path::new("/synthetic");
        Reads::with_paths("/synthetic", Some(ServerPaths::own(base, base, None)))
    }

    #[test]
    fn poisoned_cache_never_serves_its_sample() {
        let reads = host_reads();
        *reads.host.cache.lock().unwrap() = Some((Instant::now(), json!({"sampledAt": 1})));
        poison(&reads.host.cache);
        assert_eq!(answer(&reads, &json!({})), Outcome::Defect(HOST_FAILURE));
        assert_eq!(answer(&reads, &Value::Null), Outcome::Unanswered);
    }

    #[test]
    fn poisoned_pending_set_fails_the_read_without_filling_the_cache() {
        let reads = host_reads();
        poison(&reads.host.pending_statfs);
        assert!(matches!(statfs(&reads.host, "folder"), Err(HOST_FAILURE)));
        let payload = serde_json::value::RawValue::from_string("{}".into()).unwrap();
        let result = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(crate::answer(
                crate::Read::HostResources,
                Some(&payload),
                &reads,
            ));
        assert_eq!(result, Outcome::Defect(HOST_FAILURE));
        assert!(reads.host.cache.lock().unwrap().is_none());
    }

    #[test]
    fn cleanup_failure_discards_even_a_successful_disk_read() {
        let state = HostState::default();
        let pending = state.pending_statfs.clone();
        let result = statfs_with(&state, "folder", crate::PATIENCE, move |_| {
            poison(&pending);
            Some(Volume {
                free: GIB,
                total: 2.0 * GIB,
            })
        });
        assert!(matches!(result, Err(HOST_FAILURE)));
    }

    #[test]
    fn timeout_leaves_only_one_read_in_flight_per_folder() {
        let state = HostState::default();
        let (release, wait) = mpsc::channel();
        let result = statfs_with(&state, "slow", Duration::ZERO, move |_| {
            let _ = wait.recv();
            None
        });
        assert!(matches!(result, Ok(None)));
        assert!(matches!(
            statfs_with(&state, "slow", STATFS_TIMEOUT, |_| {
                panic!("duplicate read")
            }),
            Ok(None)
        ));
        assert!(matches!(
            statfs_with(&state, "other", crate::PATIENCE, |_| {
                Some(Volume {
                    free: GIB,
                    total: 2.0 * GIB,
                })
            }),
            Ok(Some(_))
        ));
        release.send(()).unwrap();
    }

    #[test]
    fn a_late_cleanup_failure_stops_cached_reads() {
        let reads = host_reads();
        let sample = json!({"sampledAt": 1});
        let taken = Instant::now();
        *reads.host.cache.lock().unwrap() = Some((taken, sample.clone()));
        assert_eq!(
            answer_on(&reads, &json!({}), || taken),
            Outcome::Value(sample)
        );
        poison(&reads.host.pending_statfs);
        assert_eq!(
            answer_on(&reads, &json!({}), || taken),
            Outcome::Defect(HOST_FAILURE)
        );
    }

    #[test]
    fn a_sample_answers_until_its_time_is_up() {
        let reads = host_reads();
        let sample = json!({"sampledAt": 1});
        let taken = Instant::now();
        *reads.host.cache.lock().unwrap() = Some((taken, sample.clone()));
        let over = taken + TIME_TO_LIVE;
        let just_before = over - Duration::from_nanos(1);
        assert_eq!(
            answer_on(&reads, &json!({}), || just_before),
            Outcome::Value(sample)
        );
        let Outcome::Value(renewed) = answer_on(&reads, &json!({}), || over) else {
            panic!("a new sample");
        };
        assert_ne!(renewed["sampledAt"], 1);
        // The new one answers for as long, from when it was taken.
        let just_before = over + TIME_TO_LIVE - Duration::from_nanos(1);
        assert_eq!(
            answer_on(&reads, &json!({}), || just_before),
            Outcome::Value(renewed)
        );
    }

    #[test]
    fn vm_stat_counts_free_inactive_and_speculative_pages() {
        let output = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\n\
            Pages free:                               10.\n\
            Pages active:                             99.\n\
            Pages inactive:                           20.\n\
            Pages speculative:                         3.\n";
        assert_eq!(parse_vm_stat(output), Some(33.0 * 16384.0));
        assert_eq!(parse_vm_stat("Pages free: 1."), None);
    }

    #[test]
    fn the_fullest_volume_decides() {
        let roomy = Volume {
            free: 400.0 * GIB,
            total: 1000.0 * GIB,
        };
        let tight = Volume {
            free: 2.0 * GIB,
            total: 100.0 * GIB,
        };
        assert_eq!(disk_rank(roomy.free, roomy.total), 0);
        assert_eq!(disk_rank(tight.free, tight.total), 2);
        assert_eq!(disk_rank(10.0 * GIB, 100.0 * GIB), 1);
    }

    #[test]
    fn numbers_are_written_as_javascript_writes_them() {
        assert_eq!(js_number(0.0).to_string(), "0");
        assert_eq!(js_number(1.0).to_string(), "1");
        assert_eq!(js_number(0.09375).to_string(), "0.09375");
    }
}
