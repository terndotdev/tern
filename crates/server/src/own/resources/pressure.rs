//! Host scheduler and memory pressure, using upstream's entry and exit thresholds.

use tern_protocol::performance::{Level, Pressure};

mod platform;

pub(super) use platform::read;
pub(super) const SUPPORTED: bool = cfg!(any(target_os = "linux", target_os = "macos"));

#[derive(Default)]
pub(super) struct Readings {
    memory_some: Option<f64>,
    memory_full: Option<f64>,
    mac_memory: Option<i32>,
    cpu_some: Option<f64>,
    load_per_cpu: Option<f64>,
}

#[derive(Default)]
pub(super) struct Tracker {
    levels: Pressure,
    unread_memory: u8,
    unread_cpu: u8,
}

impl Tracker {
    pub(super) fn update(&mut self, sample: Readings, cpu: Option<f32>) -> (Level, Level) {
        self.unread_memory = count_unread(
            self.unread_memory,
            sample.memory_some.is_none()
                && sample.memory_full.is_none()
                && sample.mac_memory.is_none(),
        );
        self.unread_cpu = count_unread(
            self.unread_cpu,
            sample.cpu_some.is_none() && (sample.load_per_cpu.is_none() || cpu.is_none()),
        );
        self.levels = levels(&self.levels, sample, cpu);
        if self.unread_memory >= 6 {
            self.levels.memory = Level::None;
        }
        if self.unread_cpu >= 6 {
            self.levels.cpu = Level::None;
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
    let memory = if let Some(level) = sample.mac_memory {
        match level {
            4.. => Level::Severe,
            2.. => Level::Elevated,
            _ => Level::None,
        }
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
