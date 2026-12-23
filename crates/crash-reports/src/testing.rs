//! Made-up runs, panics and reports.

use jiff::{SignedDuration, Timestamp};

use crate::memory::Sample;
use crate::native::Crash;
use crate::panics::Panic;
use crate::report::{Left, Report, Run};
use crate::screen::{Action, Page};

const MB: u64 = 1024 * 1024;

/// When the made-up run started: 2026-12-26 01:00 UTC.
pub const START: Timestamp = Timestamp::constant(1_798_246_800, 0);

fn after(seconds: i64) -> Timestamp {
    START + SignedDuration::from_secs(seconds)
}

/// A run seen last ten minutes after [`START`].
pub fn run() -> Run {
    Run {
        version: "1.20261226.0".into(),
        commit: Some("0123abc".into()),
        os: "macOS 26.1 Tahoe".into(),
        arch: "aarch64".into(),
        pid: 4321,
        started_at: START,
        seen_at: after(600),
        page: Page::Conversation,
        threads: 12,
        tabs: 3,
        last_action: Some((Action::OpenedThread, after(590))),
        memory: [398, 405, 412]
            .into_iter()
            .zip([580, 590, 600])
            .map(|(resident, second)| Sample {
                at: after(second),
                resident: resident * MB,
            })
            .collect(),
        peak: 1229 * MB,
        total: 32 * 1024 * MB,
        low_memory: false,
    }
}

pub fn panic(at: Timestamp) -> Panic {
    Panic {
        at,
        message: "index out of bounds: the len is 3 but the index is 7".into(),
        location: Some("crates/app/src/workspace.rs:120:9".into()),
        thread: Some("main".into()),
        resident: Some(412 * MB),
        backtrace: "   1: core::panicking::panic_fmt\n   \
                    2: core::panicking::panic_bounds_check\n   \
                    3: tern::workspace::Workspace::render\n             \
                    at ./crates/app/src/workspace.rs:120:9\n   \
                    4: gpui::window::Window::draw\n   \
                    5: tern::main\n             \
                    at ./crates/app/src/main.rs:471:9"
            .into(),
    }
}

pub fn crash(at: Timestamp) -> Crash {
    Crash {
        at,
        name: "SIGSEGV".into(),
        address: Some(16),
        stack_overflow: false,
        thread: Some("main".into()),
        backtrace: "   0: AGXMetalG16G + 0x1400\n   1: tern + 0x1000".into(),
    }
}

/// The report of a run that native code crashed.
pub fn crashed() -> Report {
    let left = Left {
        panics: Vec::new(),
        crash: Some(crash(after(599))),
    };
    Report::new(run(), left, None)
}

/// Reports nobody read yet, one for each way a run ends, the latest first.
pub fn unread() -> Vec<Report> {
    let low = Run {
        started_at: after(-90_000),
        seen_at: after(-80_000),
        peak: 21 * 1024 * MB,
        low_memory: true,
        ..run()
    };
    vec![
        Report::new(
            run(),
            Left {
                panics: vec![panic(after(599))],
                crash: None,
            },
            None,
        ),
        Report::new(low, Left::default(), None),
    ]
}
