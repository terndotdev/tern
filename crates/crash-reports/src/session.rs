//! The run of tern under way, and the marker it keeps while it goes on.
//!
//! The marker is `session-alive.json` in the reports' folder. A run that ends
//! as it should removes it, so one an earlier run left says that tern ended
//! some other way. A second tern on the same folder keeps a marker of its own,
//! `session-alive-<pid>.json`, and each run holds a lock on its marker, which
//! the system lets go of however the process ends. So a marker nobody holds is
//! a run that is over, and one of a tern still open is left alone.

use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::panic;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use jiff::{SignedDuration, Timestamp};
use sysinfo::System;

use crate::memory::{Meter, Reading};
use crate::native::{self, Images};
use crate::panics::{self, Recorder};
use crate::quit_signals;
use crate::redact::Redactor;
use crate::report::{Left, Report, Run};
use crate::screen::{Action, Page, Screen};
use crate::store;

const MARKER: &str = "session-alive";

/// How often the memory is read.
const READ_EVERY: Duration = Duration::from_secs(5);

/// How often the marker is written while nothing much changes.
const WRITE_EVERY: SignedDuration = SignedDuration::from_secs(10);

/// How much more memory than last written has the marker written at once: this
/// many bytes and a tenth more.
const GROWTH: u64 = 64 * 1024 * 1024;

/// How long starting waits for another tern that starts at the same moment.
const GATE_WAIT: Duration = Duration::from_secs(1);

/// The build of tern that runs.
#[derive(Debug, Clone, Copy)]
pub struct Build {
    pub version: &'static str,
    pub commit: Option<&'static str>,
}

/// This run of tern. Clones are the same run.
#[derive(Clone)]
pub struct Session(Arc<Shared>);

struct Shared {
    marker: PathBuf,
    /// The marker, open and locked for as long as the process lives.
    file: File,
    recorder: Arc<Recorder>,
    state: Mutex<State>,
    /// Wakes the watching thread: there is something to write, or the run is
    /// over.
    changed: Condvar,
}

struct State {
    run: Run,
    screen: Option<Screen>,
    /// The memory the marker says tern holds.
    written: u64,
    /// The marker lacks the last action.
    behind: bool,
    ended: bool,
}

impl Session {
    /// Turns what earlier runs left in `folder` into reports, then starts the
    /// marker of this one. An error means that this run leaves no report if it
    /// ends unexpectedly; what earlier ones left stays for the next launch.
    pub fn begin(folder: &Path, build: Build, redactor: &Redactor) -> io::Result<Self> {
        make_folder(folder)?;
        let _gate = gate(folder)?;
        let running = collect(folder, booted_at(), redactor)?;
        let pid = std::process::id();
        let mut name = MARKER.to_owned();
        if running
            .iter()
            .any(|marker| marker == &marker_path(folder, &name))
        {
            name = format!("{MARKER}-{pid}");
        }
        let marker = marker_path(folder, &name);
        let file = open_marker(&marker)?;
        file.try_lock()?;
        let now = Timestamp::now();
        let run = Run {
            version: build.version.into(),
            commit: build.commit.map(str::to_owned),
            os: System::long_os_version().unwrap_or_else(|_| std::env::consts::OS.into()),
            arch: std::env::consts::ARCH.into(),
            pid,
            started_at: now,
            seen_at: now,
            page: Page::NoThread,
            threads: 0,
            tabs: 0,
            last_action: None,
            memory: Vec::new(),
            peak: 0,
            total: 0,
            low_memory: false,
        };
        let session = Self(Arc::new(Shared {
            recorder: Arc::new(Recorder::new(panics_path(&marker), redactor.clone())),
            marker,
            file,
            state: Mutex::new(State {
                run,
                screen: None,
                written: 0,
                behind: false,
                ended: false,
            }),
            changed: Condvar::new(),
        }));
        session.write()?;
        Ok(session)
    }

    /// Follows the run until it ends: writes down each panic of the process
    /// and a crash of native code, reads its memory now and then, and takes the
    /// marker away when a signal such as Ctrl-C ends it. Call it once, at
    /// launch, on the main thread.
    pub fn watch(&self) {
        let recorder = self.0.recorder.clone();
        let before = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            before(info);
            recorder.hear(info);
        }));
        if let Err(error) = native::watch(&crash_path(&self.0.marker)) {
            eprintln!("tern does not hear crashes of native code: {error}");
        }
        if let Err(error) = quit_signals::remove_on_quit(&self.0.marker) {
            eprintln!("tern does not hear the signals that end it: {error}");
        }
        let session = self.clone();
        let watching = thread::Builder::new()
            .name("tern-crash-reports".into())
            .spawn(move || session.follow());
        if let Err(error) = watching {
            eprintln!("tern does not follow its memory for a crash report: {error}");
        }
    }

    /// Notes what the window shows now. Cheap, so it can be told on every
    /// change.
    pub fn show(&self, screen: Screen) {
        let Ok(mut state) = self.0.state.lock() else {
            return;
        };
        if state.screen.as_ref() == Some(&screen) {
            return;
        }
        let action = state
            .screen
            .as_ref()
            .and_then(|before| Action::between(before, &screen));
        state.run.page = screen.page;
        state.run.threads = screen.threads;
        state.run.tabs = screen.tabs;
        state.screen = Some(screen);
        if let Some(action) = action {
            state.run.last_action = Some((action, Timestamp::now()));
            // The next moment can be the last one, so it does not wait for
            // its turn.
            state.behind = true;
            self.0.changed.notify_one();
        }
    }

    /// Ends the run as it should end, so it leaves nothing behind.
    pub fn end(&self) {
        if let Ok(mut state) = self.0.state.lock() {
            state.ended = true;
        }
        self.0.changed.notify_one();
        // An empty marker says the same where removing it fails.
        let ended = fs::remove_file(&self.0.marker).or_else(|_| self.0.file.set_len(0));
        if let Err(error) = ended {
            eprintln!("tern could not note that it quit: {error}");
        }
        for beside in [panics_path(&self.0.marker), crash_path(&self.0.marker)] {
            let _ = fs::remove_file(beside);
        }
    }

    fn follow(&self) {
        let mut meter = Meter::new();
        let mut images = Images::default();
        images.refresh();
        let mut read_at = Instant::now();
        loop {
            // Dropped before the marker is written, so the window never waits
            // for the disk.
            {
                let Ok(state) = self.0.state.lock() else {
                    return;
                };
                let wait = READ_EVERY.saturating_sub(read_at.elapsed());
                let waited = self
                    .0
                    .changed
                    .wait_timeout_while(state, wait, |state| !state.ended && !state.behind);
                match waited {
                    Ok((state, _)) if !state.ended => {}
                    _ => return,
                }
            }
            let reading = if read_at.elapsed() >= READ_EVERY {
                read_at = Instant::now();
                images.refresh();
                meter.as_mut().and_then(Meter::read)
            } else {
                None
            };
            // A marker that could not be written is written the next time.
            let _ = self.beat(Timestamp::now(), reading);
        }
    }

    /// Takes in a reading of the memory, and writes the marker when it is due.
    fn beat(&self, now: Timestamp, reading: Option<Reading>) -> io::Result<()> {
        {
            let mut state = self.0.state.lock().map_err(|_| poisoned())?;
            if let Some(reading) = reading {
                state.run.note(now, reading);
            }
            let held = reading.map_or(0, |reading| reading.resident);
            let grew = held > state.written + (state.written / 10).max(GROWTH);
            let due = now.duration_since(state.run.seen_at) >= WRITE_EVERY;
            if state.ended || !(state.behind || grew || due) {
                return Ok(());
            }
            state.run.seen_at = now;
            state.written = held.max(state.written);
            state.behind = false;
        }
        self.write()
    }

    fn write(&self) -> io::Result<()> {
        let text = {
            let state = self.0.state.lock().map_err(|_| poisoned())?;
            serde_json::to_vec_pretty(&state.run)?
        };
        // In place, since the lock is on this file. The marker is read up to
        // the end of its JSON, so what an older, longer one leaves behind it
        // for a moment does not matter.
        let mut file = &self.0.file;
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&text)?;
        file.set_len(text.len() as u64)
    }
}

fn poisoned() -> io::Error {
    io::Error::other("the state of the run was left half changed")
}

fn marker_path(folder: &Path, name: &str) -> PathBuf {
    folder.join(format!("{name}.json"))
}

/// Where the panics of the run with this marker are written.
fn panics_path(marker: &Path) -> PathBuf {
    marker.with_extension("panics")
}

/// Where a crash of native code in that run is written.
fn crash_path(marker: &Path) -> PathBuf {
    marker.with_extension("crash")
}

/// The reports' folder, which only its user can read.
fn make_folder(folder: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(folder)
}

/// Held while a run starts, so two that start at once do not take each other's
/// marker.
fn gate(folder: &Path) -> io::Result<File> {
    let gate = open_marker(&folder.join("launch.lock"))?;
    let started = Instant::now();
    loop {
        match gate.try_lock() {
            Ok(()) => return Ok(gate),
            Err(TryLockError::WouldBlock) if started.elapsed() < GATE_WAIT => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(error.into()),
        }
    }
}

fn open_marker(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

/// When this computer started.
fn booted_at() -> Option<Timestamp> {
    let seconds = System::boot_time().ok()?;
    Timestamp::from_second(seconds.try_into().ok()?).ok()
}

/// Makes a report of each run in `folder` that is over, and says which markers
/// belong to a tern still open.
fn collect(
    folder: &Path,
    booted_at: Option<Timestamp>,
    redactor: &Redactor,
) -> io::Result<Vec<PathBuf>> {
    let mut running = Vec::new();
    for entry in fs::read_dir(folder)? {
        let marker = entry?.path();
        let name = marker.file_stem().and_then(|name| name.to_str());
        if !name.is_some_and(|name| name.starts_with(MARKER))
            || marker.extension().is_none_or(|kind| kind != "json")
        {
            continue;
        }
        let mut file = open_marker(&marker)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                running.push(marker);
                continue;
            }
            Err(error) => return Err(error.into()),
        }
        let mut text = Vec::new();
        file.read_to_end(&mut text)?;
        // Windows removes no file that is open.
        drop(file);
        let (panics, crash) = (panics_path(&marker), crash_path(&marker));
        // One that holds no run, such as an empty one, tells nothing.
        let run = serde_json::Deserializer::from_slice(&text)
            .into_iter::<Run>()
            .next();
        if let Some(Ok(run)) = run {
            let left = Left {
                panics: panics::read(&panics),
                crash: native::read(&crash, redactor),
            };
            store::add(folder, &Report::new(run, left, booted_at))?;
        }
        for beside in [panics, crash] {
            let _ = fs::remove_file(beside);
        }
        fs::remove_file(marker)?;
    }
    clear_leftovers(folder)?;
    Ok(running)
}

/// Removes what runs that a signal ended left beside their markers.
fn clear_leftovers(folder: &Path) -> io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        let beside = path
            .extension()
            .is_some_and(|kind| kind == "panics" || kind == "crash");
        let name = path.file_stem().and_then(|name| name.to_str());
        if beside
            && name.is_some_and(|name| name.starts_with(MARKER))
            && !path.with_extension("json").exists()
        {
            let _ = fs::remove_file(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cause, testing};

    const BUILD: Build = Build {
        version: "1.20261226.0",
        commit: None,
    };

    fn begin(folder: &Path) -> Session {
        Session::begin(folder, BUILD, &Redactor::default()).unwrap()
    }

    /// Ends the run as a crash does: nothing is cleaned up, and the system
    /// lets go of the marker. Closing the marker alone may not: a program
    /// another test is just starting has a copy of it until it execs.
    fn crash(session: Session) {
        session.0.file.unlock().unwrap();
        drop(session);
    }

    fn reading(resident: u64) -> Option<Reading> {
        Some(Reading {
            resident,
            available: 1 << 34,
            total: 1 << 35,
        })
    }

    fn screen(thread: &str) -> Screen {
        Screen {
            page: Page::Conversation,
            thread: Some(thread.into()),
            threads: 5,
            tabs: 2,
        }
    }

    #[test]
    fn a_run_that_quits_leaves_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let session = begin(folder.path());
        session
            .0
            .recorder
            .keep(testing::panic(Timestamp::now()))
            .unwrap();
        session.end();
        // A reading on its way as it quits brings nothing back.
        session.beat(Timestamp::now(), reading(1)).unwrap();
        crash(session);
        let names: Vec<_> = fs::read_dir(folder.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["launch.lock"]);
        begin(folder.path()).end();
        assert_eq!(store::unread(folder.path()), []);
    }

    #[test]
    fn a_run_that_stops_without_a_word_is_reported_once() {
        let folder = tempfile::tempdir().unwrap();
        let session = begin(folder.path());
        session.show(screen("secret-thread"));
        session.show(screen("other-thread"));
        let now = Timestamp::now();
        session.beat(now, reading(300 << 20)).unwrap();
        crash(session);

        begin(folder.path()).end();
        let reports = store::unread(folder.path());
        let [report] = reports.as_slice() else {
            panic!("{reports:?}");
        };
        assert_eq!(report.cause, Cause::Abnormal);
        assert_eq!((report.run.threads, report.run.tabs), (5, 2));
        assert_eq!(report.run.peak, 300 << 20);
        assert_eq!(report.run.seen_at, now);
        assert_eq!(report.run.last_action.unwrap().0, Action::OpenedThread);
        let id = report.id.clone();
        let text = fs::read_to_string(folder.path().join(format!("report-{id}.json"))).unwrap();
        assert!(!text.contains("-thread"), "{text}");

        begin(folder.path()).end();
        assert_eq!(store::unread(folder.path()).len(), 1);
    }

    #[test]
    fn a_panic_that_ended_the_run_is_its_cause() {
        let folder = tempfile::tempdir().unwrap();
        let session = begin(folder.path());
        let panic = testing::panic(Timestamp::now());
        session.0.recorder.keep(panic.clone()).unwrap();
        crash(session);
        begin(folder.path()).end();
        let causes: Vec<_> = store::unread(folder.path())
            .into_iter()
            .map(|report| report.cause)
            .collect();
        assert_eq!(
            causes,
            [Cause::Panic {
                panics: vec![panic]
            }]
        );
    }

    #[test]
    fn a_crash_of_native_code_is_the_cause() {
        let folder = tempfile::tempdir().unwrap();
        let session = begin(folder.path());
        let marker = session.0.marker.clone();
        let now = Timestamp::now().as_second();
        let written = format!("at {now}\nname SIGBUS\nthread main\nframe 0x10 tern\n");
        fs::write(crash_path(&marker), written).unwrap();
        crash(session);
        begin(folder.path()).end();
        let reports = store::unread(folder.path());
        let [report] = reports.as_slice() else {
            panic!("{reports:?}");
        };
        let Cause::Crash { crash } = &report.cause else {
            panic!("{report:?}");
        };
        assert_eq!(crash.name, "SIGBUS");
        assert!(!crash_path(&marker).exists());
    }

    #[test]
    fn what_a_signal_left_beside_a_marker_is_cleared_away() {
        let folder = tempfile::tempdir().unwrap();
        let open = begin(folder.path());
        // SIGTERM removes the marker alone. The empty record says that native
        // code did not crash.
        let gone = marker_path(folder.path(), &format!("{MARKER}-1"));
        let beside = [crash_path(&gone), panics_path(&gone)];
        let of_the_open_one = crash_path(&open.0.marker);
        for path in beside.iter().chain([&of_the_open_one]) {
            fs::write(path, "").unwrap();
        }
        begin(folder.path()).end();
        assert!(beside.iter().all(|path| !path.exists()));
        assert!(of_the_open_one.exists());
        assert_eq!(store::unread(folder.path()), []);
        open.end();
    }

    #[test]
    fn a_second_tern_leaves_the_first_ones_marker_alone() {
        let folder = tempfile::tempdir().unwrap();
        let first = begin(folder.path());
        let second = begin(folder.path());
        assert_ne!(first.0.marker, second.0.marker);
        assert_eq!(store::unread(folder.path()), []);
        crash(first);
        // A third one reports the first and not the second, still open.
        let third = begin(folder.path());
        assert_eq!(store::unread(folder.path()).len(), 1);
        assert!(second.0.marker.exists());
        second.end();
        third.end();
    }

    #[test]
    fn a_marker_that_holds_no_run_is_cleared_away() {
        let folder = tempfile::tempdir().unwrap();
        let marker = marker_path(folder.path(), MARKER);
        for text in ["", "{\"version\":", "\0\0\0"] {
            fs::write(&marker, text).unwrap();
            begin(folder.path()).end();
            assert!(!marker.exists());
        }
        assert_eq!(store::unread(folder.path()), []);
        // What an older, longer marker leaves behind a run is not read. The
        // made-up run has a fixed date, so the computer's start has one too:
        // this computer's own may be later, which makes it a restart.
        let run = serde_json::to_string(&testing::run()).unwrap();
        fs::write(&marker, run + "\n}").unwrap();
        collect(folder.path(), Some(testing::START), &Redactor::default()).unwrap();
        assert!(!marker.exists());
        assert_eq!(store::unread(folder.path()).len(), 1);
    }

    #[test]
    fn the_marker_is_written_when_due_or_when_the_memory_grew() {
        let folder = tempfile::tempdir().unwrap();
        let session = begin(folder.path());
        let start = session.0.state.lock().unwrap().run.seen_at;
        let seen_after = |seconds: i64, resident: u64| {
            session
                .beat(
                    start + SignedDuration::from_secs(seconds),
                    reading(resident),
                )
                .unwrap();
            let seen = session.0.state.lock().unwrap().run.seen_at;
            seen.duration_since(start).as_secs()
        };
        const MB: u64 = 1 << 20;
        assert_eq!(seen_after(1, 200 * MB), 1);
        assert_eq!(seen_after(6, 210 * MB), 1);
        assert_eq!(seen_after(7, 290 * MB), 7);
        assert_eq!(seen_after(12, 290 * MB), 7);
        assert_eq!(seen_after(17, 290 * MB), 17);
        session.end();
    }
}
