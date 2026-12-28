//! What every benchmark does the same way: running a workload's passes, timing
//! them and counting what they allocate, checking what they gave and printing the
//! result in the format of `docs/performance.md`.
//!
//! It lies in the crate every other one may use, so a change to it checks them
//! all, and in a folder of its own, so cargo takes it for no benchmark. Each
//! target includes it as a module by its path.

use std::fmt::{Debug, Display};
use std::hint::black_box;
use std::ops::AddAssign;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use allocations::Allocations;
use serde_json::{Map, Value, json};

mod allocations;

/// The shape of the printed document, which `scripts/benchmark.py` reads.
const FORMAT: u32 = 1;

// Every target takes this many. A change to either is another way of timing, so
// raise the `version` of each target's `Benchmark` with it.
const WARM_UP: usize = 10;
const SAMPLES: usize = 50;
/// How many passes are counted. More than one, so that a workload which does
/// not allocate the same every time shows it.
const COUNTED: usize = 10;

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

/// Something to measure, and what one pass of it works through.
pub struct Workload {
    pub id: String,
    /// Goes up when its input, its counts or its passes change.
    pub version: u32,
    /// The file it reads, or makes its input from, from the repository's root.
    /// One that makes all of its own input has none.
    pub fixture: Option<String>,
    pub counts: Vec<(&'static str, usize)>,
    /// How many passes a timed sample adds up, so that it takes several
    /// milliseconds.
    pub passes: u32,
}

/// A workload with its samples, as the document holds it: once for its time and
/// once for each of the two counts.
pub struct Measured([Value; 3]);

/// The part of a pass that is measured, from its start until it is stopped.
/// Whatever a pass does outside of one, such as preparing its input, is neither
/// timed nor counted.
pub struct Region {
    before: Allocations,
    start: Instant,
}

/// What the regions of a pass took: none at first, and more with each one added.
/// Stopping a region gives its time and its allocations together, so a target
/// cannot hand in one without the other.
#[derive(Clone, Copy, Default)]
pub struct Cost {
    time: Duration,
    allocations: Allocations,
}

impl Region {
    pub fn start() -> Self {
        Self {
            before: allocations::so_far(),
            start: Instant::now(),
        }
    }

    pub fn stop(self) -> Cost {
        let time = self.start.elapsed();
        let after = allocations::so_far();
        Cost {
            time,
            allocations: Allocations {
                requests: after.requests - self.before.requests,
                bytes: after.bytes - self.before.bytes,
            },
        }
    }
}

impl AddAssign for Cost {
    fn add_assign(&mut self, other: Self) {
        self.time += other.time;
        self.allocations.requests += other.allocations.requests;
        self.allocations.bytes += other.allocations.bytes;
    }
}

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
        if let Err(problem) = counter_works() {
            eprintln!(
                "The benchmarks' allocator does not count: {problem}. Its counts would not be \
                 the program's, so fix crates/protocol/benches/support/allocations.rs."
            );
            return ExitCode::FAILURE;
        }
        match measure() {
            Ok(workloads) => {
                let workloads: Vec<Value> = workloads.into_iter().flat_map(|done| done.0).collect();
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

/// Whether the allocator sees each way memory is asked for: new, resized and
/// zeroed. A workload may well allocate nothing, so one that the counter misses
/// would look the same.
fn counter_works() -> Result<(), String> {
    let cost = allocations::counting(|| {
        let region = Region::start();
        let mut bytes = black_box(Vec::<u8>::with_capacity(64));
        bytes.reserve_exact(256);
        drop(black_box(bytes));
        drop(black_box(vec![0_u8; 32]));
        region.stop()
    });
    let known = Allocations {
        requests: 3,
        bytes: 64 + 256 + 32,
    };
    expect("what two known vectors ask for", known, cost.allocations)
}

impl Workload {
    /// Runs `pass`, which measures a [`Region`] and checks what it gave: for the
    /// warm-up, then for the timed samples, which add up the time of their
    /// passes, and then for the counted ones, which are a pass each.
    ///
    /// Counting takes time, so no timed pass is counted. The counted ones come
    /// last, so what a program allocates only once is there already.
    pub fn measure(
        self,
        mut pass: impl FnMut() -> Result<Cost, String>,
    ) -> Result<Measured, String> {
        let timed = self.samples(WARM_UP + SAMPLES, self.passes, &mut pass)?;
        let counted = allocations::counting(|| self.samples(COUNTED, 1, &mut pass))?;

        let nanoseconds = timed[WARM_UP..]
            .iter()
            .map(|cost| u64::try_from(cost.time.as_nanos()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| format!("{}: a sample took centuries", self.id))?;
        let count = |of: fn(&Allocations) -> u64| -> Vec<u64> {
            counted.iter().map(|cost| of(&cost.allocations)).collect()
        };
        let requests = count(|made| made.requests);
        let mut bytes = self.document("/allocated-bytes", "bytes", 0, 1, count(|made| made.bytes));
        bytes.insert("measure".to_owned(), "allocated bytes".into());
        Ok(Measured([
            self.document("", "ns", WARM_UP, self.passes, nanoseconds)
                .into(),
            self.document("/allocations", "allocations", 0, 1, requests)
                .into(),
            bytes.into(),
        ]))
    }

    /// What `count` samples of `passes` passes each cost.
    fn samples(
        &self,
        count: usize,
        passes: u32,
        pass: &mut impl FnMut() -> Result<Cost, String>,
    ) -> Result<Vec<Cost>, String> {
        let mut samples = Vec::with_capacity(count);
        for _ in 0..count {
            let mut total = Cost::default();
            for _ in 0..passes {
                total += pass().map_err(|problem| format!("{}: {problem}", self.id))?;
            }
            samples.push(total);
        }
        Ok(samples)
    }

    /// One measure of the workload with its samples, as the document holds it.
    /// `part` ends the id of what is not the time.
    fn document(
        &self,
        part: &str,
        unit: &str,
        warm_up: usize,
        passes: u32,
        samples: Vec<u64>,
    ) -> Map<String, Value> {
        let mut workload = Map::new();
        workload.insert("id".to_owned(), format!("{}{part}", self.id).into());
        workload.insert("version".to_owned(), self.version.into());
        if let Some(fixture) = &self.fixture {
            workload.insert("fixture".to_owned(), fixture.clone().into());
        }
        let counts: Map<String, Value> = self
            .counts
            .iter()
            .map(|&(name, count)| (name.to_owned(), count.into()))
            .collect();
        workload.insert("counts".to_owned(), counts.into());
        workload.insert("unit".to_owned(), unit.into());
        workload.insert("warm_up".to_owned(), warm_up.into());
        workload.insert("passes".to_owned(), passes.into());
        workload.insert("samples".to_owned(), samples.into());
        workload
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
