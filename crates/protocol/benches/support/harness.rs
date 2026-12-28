//! What every benchmark does the same way: running a workload's passes, checking
//! what they gave and printing the result in the format of `docs/performance.md`.
//!
//! It lies in the crate every other one may use, so a change to it checks them
//! all, and in a folder of its own, so cargo takes it for no benchmark. Each
//! target includes it as a module by its path.

use std::fmt::{Debug, Display};
use std::process::ExitCode;
use std::time::Duration;

use serde_json::{Map, Value, json};

/// The shape of the printed document, which `scripts/benchmark.py` reads.
const FORMAT: u32 = 1;

// Every target takes this many. A change to either is another way of timing, so
// raise the `version` of each target's `Benchmark` with it.
const WARM_UP: usize = 10;
const SAMPLES: usize = 50;

/// One `[[bench]]` target.
pub struct Benchmark {
    /// As `<crate>/<target>`.
    pub name: &'static str,
    /// Goes up when the target times its workloads another way, such as with
    /// more of the work inside the timed region. Older results then no longer
    /// compare.
    pub version: u32,
    /// The target's file, which holds the numbers its results are checked
    /// against.
    pub source: &'static str,
}

/// Something to time, and what one pass of it works through.
pub struct Workload {
    pub id: String,
    /// Goes up when its input, its counts or its passes change.
    pub version: u32,
    /// The file it reads, or makes its input from, from the repository's root.
    /// One that makes all of its own input has none.
    pub fixture: Option<String>,
    pub counts: Vec<(&'static str, usize)>,
    /// How many passes a sample adds up, so that it takes several milliseconds.
    pub passes: u32,
}

/// A workload with its samples, as the document holds it.
pub struct Measured(Value);

impl Benchmark {
    /// Runs the target: prints the document of what `measure` gives, or on
    /// standard error why there is none.
    pub fn run(&self, measure: impl FnOnce() -> Result<Vec<Measured>, String>) -> ExitCode {
        if cfg!(debug_assertions) {
            eprintln!(
                "This benchmark was built without optimizations, so its times would not count. \
                 Run it with `cargo bench`, without `--profile`."
            );
            return ExitCode::FAILURE;
        }
        match measure() {
            Ok(workloads) => {
                let workloads: Vec<Value> = workloads.into_iter().map(|done| done.0).collect();
                let document = json!({
                    "format": FORMAT,
                    "benchmark": self.name,
                    "version": self.version,
                    "workloads": workloads,
                });
                println!("{document:#}");
                ExitCode::SUCCESS
            }
            Err(problem) => {
                eprintln!(
                    "{problem}\n\
                     If the input or what tern makes of it changed on purpose, update the numbers \
                     in {} and raise the workload's version.",
                    self.source
                );
                ExitCode::FAILURE
            }
        }
    }
}

impl Workload {
    /// Runs `pass`, which times itself and checks what it gave, for the warm-up
    /// and then the samples. A sample is the time of its passes added up, in
    /// nanoseconds.
    pub fn measure(
        self,
        mut pass: impl FnMut() -> Result<Duration, String>,
    ) -> Result<Measured, String> {
        let mut samples = Vec::with_capacity(SAMPLES);
        for index in 0..WARM_UP + SAMPLES {
            let mut total = Duration::ZERO;
            for _ in 0..self.passes {
                total += pass().map_err(|problem| format!("{}: {problem}", self.id))?;
            }
            if index >= WARM_UP {
                let nanoseconds = u64::try_from(total.as_nanos())
                    .map_err(|_| format!("{}: a sample took centuries", self.id))?;
                samples.push(nanoseconds);
            }
        }
        let mut workload = Map::new();
        workload.insert("id".to_owned(), self.id.into());
        workload.insert("version".to_owned(), self.version.into());
        if let Some(fixture) = self.fixture {
            workload.insert("fixture".to_owned(), fixture.into());
        }
        let counts: Map<String, Value> = self
            .counts
            .into_iter()
            .map(|(name, count)| (name.to_owned(), count.into()))
            .collect();
        workload.insert("counts".to_owned(), counts.into());
        workload.insert("unit".to_owned(), "ns".into());
        workload.insert("warm_up".to_owned(), WARM_UP.into());
        workload.insert("passes".to_owned(), self.passes.into());
        workload.insert("samples".to_owned(), samples.into());
        Ok(Measured(workload.into()))
    }
}

/// Refuses a result that is not the expected one, so a fast wrong answer never
/// counts.
pub fn expect<T: PartialEq + Debug>(
    what: impl Display,
    expected: T,
    found: T,
) -> Result<(), String> {
    if found == expected {
        return Ok(());
    }
    Err(format!("expected {what} to be {expected:?}, got {found:?}"))
}
