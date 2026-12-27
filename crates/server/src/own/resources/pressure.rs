//! Host scheduler and memory pressure, using upstream's entry and exit thresholds.

use tern_protocol::performance::{Level, Pressure};

mod platform;

pub(super) use platform::read;
pub(super) const SUPPORTED: bool = cfg!(any(target_os = "linux", target_os = "macos", windows));

#[derive(Default)]
pub(super) struct Readings {
    memory_some: Option<f64>,
    memory_full: Option<f64>,
    memory_level: Option<Level>,
    cpu_some: Option<f64>,
    load_per_cpu: Option<f64>,
    snapshot: Option<Snapshot>,
}

/// Point-in-time values, unlike PSI and the one-minute load average.
struct Snapshot {
    waiting_per_cpu: Option<f64>,
    memory: Option<Level>,
}

#[cfg(any(windows, test))]
impl Snapshot {
    fn windows(
        low: Option<bool>,
        high: Option<bool>,
        waiting: Option<u64>,
        cpus: Option<std::num::NonZeroUsize>,
    ) -> Self {
        // Between the two notification thresholds Windows signals neither
        // event. A failed query is different from that intermediate state.
        let memory = match (low, high) {
            (Some(true), _) => Some(Level::Severe),
            (Some(false), Some(false)) => Some(Level::Elevated),
            (Some(false), Some(true)) => Some(Level::None),
            _ => None,
        };
        let waiting_per_cpu = waiting
            .zip(cpus)
            .map(|(n, cpus)| n as f64 / cpus.get() as f64);
        Self {
            waiting_per_cpu,
            memory,
        }
    }
}

#[derive(Default)]
pub(super) struct Tracker {
    levels: Pressure,
    unread_memory: u8,
    unread_cpu: u8,
    pending: (Level, Level),
}

impl Tracker {
    pub(super) fn update(&mut self, mut sample: Readings, cpu: Option<f32>) -> (Level, Level) {
        let instantaneous = sample.snapshot.is_some();
        if let Some(snapshot) = sample.snapshot.take() {
            sample.memory_level = snapshot.memory;
            // The ready queue excludes running threads. Include the busy fraction
            // of each CPU before applying the same load and idle thresholds.
            sample.load_per_cpu = snapshot
                .waiting_per_cpu
                .zip(cpu)
                .map(|(waiting, busy)| waiting + f64::from(busy) / 100.);
        }
        self.unread_memory = count_unread(
            self.unread_memory,
            sample.memory_some.is_none()
                && sample.memory_full.is_none()
                && sample.memory_level.is_none(),
        );
        self.unread_cpu = count_unread(
            self.unread_cpu,
            sample.cpu_some.is_none() && (sample.load_per_cpu.is_none() || cpu.is_none()),
        );
        let mut next = levels(&self.levels, sample, cpu);
        let pending = std::mem::replace(&mut self.pending, (next.memory, next.cpu));
        if instantaneous {
            // Require two consecutive observations for a rise. A missing reading
            // keeps the previous warning but cannot confirm a spike.
            next.memory = next.memory.min(pending.0);
            next.cpu = next.cpu.min(pending.1);
        }
        self.levels = next;
        if self.unread_memory >= 6 {
            self.levels.memory = Level::None;
            self.pending.0 = Level::None;
        }
        if self.unread_cpu >= 6 {
            self.levels.cpu = Level::None;
            self.pending.1 = Level::None;
        }
        (self.levels.memory, self.levels.cpu)
    }
}

fn count_unread(current: u8, unread: bool) -> u8 {
    if unread { current.saturating_add(1) } else { 0 }
}

const EXIT_RATIO: f64 = 0.4;

fn grade(previous: Level, value: Option<f64>, elevated: f64, severe: f64) -> Level {
    let holds = |level, limit| {
        value.is_some_and(|value| {
            value
                >= if previous >= level {
                    limit * EXIT_RATIO
                } else {
                    limit
                }
        })
    };
    if holds(Level::Severe, severe) {
        Level::Severe
    } else if holds(Level::Elevated, elevated) {
        Level::Elevated
    } else {
        Level::None
    }
}

pub(super) fn levels(previous: &Pressure, sample: Readings, cpu: Option<f32>) -> Pressure {
    let memory = if let Some(level) = sample.memory_level {
        level
    } else if sample.memory_some.is_some() || sample.memory_full.is_some() {
        grade(previous.memory, sample.memory_some, 10., f64::INFINITY).max(grade(
            previous.memory,
            sample.memory_full,
            2.,
            10.,
        ))
    } else {
        previous.memory
    };
    let cpu = if sample.cpu_some.is_some() {
        grade(previous.cpu, sample.cpu_some, 25., 60.)
    } else if let (Some(load), Some(cpu)) = (sample.load_per_cpu, cpu) {
        let load = grade(previous.cpu, Some(load), 1.5, 3.);
        let idle = 1. - f64::from(cpu) / 100.;
        let busy = |level| {
            idle < if previous.cpu >= level {
                0.1 / EXIT_RATIO
            } else {
                0.1
            }
        };
        if load == Level::Severe && busy(Level::Severe) {
            Level::Severe
        } else if load != Level::None && busy(Level::Elevated) {
            Level::Elevated
        } else {
            Level::None
        }
    } else {
        previous.cpu
    };
    Pressure {
        memory,
        cpu,
        heaviest: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn windows(low: Option<bool>, high: Option<bool>, waiting: Option<u64>) -> Readings {
        Readings {
            snapshot: Some(Snapshot::windows(
                low,
                high,
                waiting,
                std::num::NonZeroUsize::new(4),
            )),
            ..Readings::default()
        }
    }

    #[test]
    fn windows_requires_sustained_pressure_and_recovers_with_the_existing_thresholds() {
        let mut tracker = Tracker::default();
        let normal = || windows(Some(false), Some(true), Some(0));
        let busy = || windows(Some(true), Some(false), Some(8));
        let clear = (Level::None, Level::None);
        let severe = (Level::Severe, Level::Severe);
        assert_eq!(tracker.update(normal(), Some(10.)), clear);
        assert_eq!(tracker.update(busy(), Some(100.)), clear);
        assert_eq!(tracker.update(normal(), Some(10.)), clear);
        // Eight waiting plus four running threads on four CPUs reach load 3.
        assert_eq!(tracker.update(busy(), Some(100.)), clear);
        assert_eq!(tracker.update(busy(), Some(100.)), severe);
        // At load 1.3 and 20% idle, severe CPU pressure still holds.
        assert_eq!(
            tracker.update(windows(Some(false), Some(false), Some(2)), Some(80.)),
            (Level::Elevated, Level::Severe)
        );
        assert_eq!(
            tracker.update(windows(Some(false), Some(true), Some(1)), Some(80.)),
            (Level::None, Level::Elevated)
        );
        assert_eq!(tracker.update(busy(), Some(70.)), clear);
    }

    #[test]
    fn windows_needs_both_cpu_saturation_and_a_queue() {
        let mut tracker = Tracker::default();
        let clear = (Level::None, Level::None);
        for _ in 0..2 {
            assert_eq!(
                tracker.update(windows(None, None, Some(0)), Some(100.)),
                clear
            );
        }
        for _ in 0..2 {
            assert_eq!(
                tracker.update(windows(None, None, Some(12)), Some(40.)),
                clear
            );
        }
        let queued = || windows(None, None, Some(2));
        assert_eq!(tracker.update(queued(), Some(100.)), clear);
        assert_eq!(
            tracker.update(queued(), Some(100.)),
            (Level::None, Level::Elevated)
        );
    }

    #[test]
    fn windows_missing_samples_neither_confirm_a_spike_nor_signal_recovery() {
        let mut tracker = Tracker::default();
        let busy = || windows(Some(true), Some(false), Some(12));
        let missing = || windows(None, None, None);
        let clear = (Level::None, Level::None);
        assert_eq!(tracker.update(busy(), None), clear);
        assert_eq!(tracker.update(missing(), Some(100.)), clear);
        assert_eq!(tracker.update(busy(), Some(98.)), clear);
        assert_eq!(
            tracker.update(busy(), Some(98.)),
            (Level::Severe, Level::Severe)
        );
        assert_eq!(
            tracker.update(windows(Some(false), None, Some(12)), Some(98.)),
            (Level::Severe, Level::Severe)
        );
        // Only memory has a healthy sample. The CPU is missing its usage baseline.
        let cpu_only = (Level::None, Level::Severe);
        assert_eq!(
            tracker.update(windows(Some(false), Some(true), Some(0)), None),
            cpu_only
        );
        for _ in 0..4 {
            assert_eq!(tracker.update(missing(), Some(10.)), cpu_only);
        }
        assert_eq!(tracker.update(missing(), Some(10.)), clear);
        assert_eq!(tracker.update(busy(), Some(98.)), clear);
    }

    #[test]
    fn psi_requires_lower_readings_to_exit_severe_pressure() {
        let sample = |memory, cpu| Readings {
            memory_full: Some(memory),
            cpu_some: Some(cpu),
            ..Readings::default()
        };
        let severe = levels(&Pressure::default(), sample(10., 60.), None);
        assert_eq!((severe.memory, severe.cpu), (Level::Severe, Level::Severe));
        assert_eq!(levels(&severe, sample(4., 24.), None), severe);
        let elevated = levels(&severe, sample(3.9, 23.9), None);
        assert_eq!(
            (elevated.memory, elevated.cpu),
            (Level::Elevated, Level::Elevated)
        );
        assert_eq!(
            levels(&elevated, sample(0.7, 9.), None),
            Pressure::default()
        );
    }

    #[test]
    fn prolonged_missing_readings_clear_a_stale_warning() {
        let mut tracker = Tracker::default();
        let severe = (Level::Severe, Level::Severe);
        assert_eq!(
            tracker.update(
                Readings {
                    memory_full: Some(12.),
                    cpu_some: Some(61.),
                    ..Readings::default()
                },
                None
            ),
            severe
        );
        for _ in 0..5 {
            assert_eq!(tracker.update(Readings::default(), None), severe);
        }
        assert_eq!(
            tracker.update(Readings::default(), None),
            (Level::None, Level::None)
        );
    }

    #[test]
    fn load_needs_saturated_cpus() {
        let load = || Readings {
            load_per_cpu: Some(4.),
            ..Readings::default()
        };
        assert_eq!(
            levels(&Pressure::default(), load(), Some(15.)).cpu,
            Level::None
        );
        let severe = levels(&Pressure::default(), load(), Some(98.));
        assert_eq!(severe.cpu, Level::Severe);
        assert_eq!(levels(&severe, load(), Some(80.)).cpu, Level::Severe);
    }
}
