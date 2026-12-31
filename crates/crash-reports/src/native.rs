//! A crash of native code, such as a graphics driver or one of the system's
//! frameworks: no panic runs, and the system ends tern. How it is heard is each
//! system's own (`unix`, `windows`). What is written down, and how the next
//! launch reads it, is the same everywhere.
//!
//! [`record`] and all it calls run in the crashed process, whose memory may be
//! broken and whose locks may never be let go. So they allocate nothing, take
//! no lock, and write each line once they have it: what goes wrong after a line
//! does not lose it.

use std::collections::HashSet;
use std::fmt::{self, Write as _};
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::Path;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::redact::Redactor;

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
mod other;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
use other as system;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use unix as system;
#[cfg(windows)]
use windows as system;

/// How many frames of the crashed thread are kept. Windows gives no more.
const FRAMES: usize = 62;

/// How many programs and libraries are told apart. A Mac app loads several
/// hundred of the system's.
const IMAGES: usize = 2048;

/// The number Windows has for every C++ exception, which a Rust panic is too.
const CPP_EXCEPTION: &str = "0xE06D7363";

/// Where a crash is written, open from the start since a crash can come from
/// having no more files to open.
static RECORD: OnceLock<File> = OnceLock::new();

/// A crash is being written.
static HEARD: AtomicBool = AtomicBool::new(false);

/// What is loaded into the process, filled from the front. Reading it takes no
/// lock.
static LOADED: [OnceLock<Image>; IMAGES] = [const { OnceLock::new() }; IMAGES];

/// A native crash, as the next launch tells it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Crash {
    pub at: Timestamp,
    /// What the system calls it: "SIGSEGV", "EXCEPTION_ACCESS_VIOLATION".
    pub name: String,
    /// The memory that could not be used, if that was it.
    pub address: Option<u64>,
    /// The thread ran out of stack, as endless recursion does.
    pub stack_overflow: bool,
    /// The thread's name, if it is known.
    pub thread: Option<String>,
    /// A line for each frame, with where it is in its program or library. The
    /// names of the functions are not known here.
    pub backtrace: String,
}

impl Crash {
    /// Whether a panic ends the run this way when nothing catches it. On macOS
    /// and Linux it aborts. On Windows Rust raises it as a C++ exception.
    pub(crate) fn may_be_a_panic(&self) -> bool {
        self.name == "SIGABRT" || self.name.contains(CPP_EXCEPTION)
    }
}

/// The program or a library, where it is in the process's memory.
#[derive(Debug)]
struct Image {
    start: usize,
    end: usize,
    name: String,
}

/// Keeps [`LOADED`] in step with what the process loads as it runs.
#[derive(Debug, Default)]
pub(crate) struct Images {
    known: HashSet<(usize, usize)>,
}

impl Images {
    pub fn refresh(&mut self) {
        for image in system::new_images(&self.known) {
            self.known.insert((image.start, image.end));
            if let Some(slot) = LOADED.get(self.known.len() - 1) {
                let _ = slot.set(image);
            }
        }
    }
}

/// Writes a crash of this process to `path`, which is empty until then. Call it
/// on the main thread. Only the first call of a process counts.
pub(crate) fn watch(path: &Path) -> io::Result<()> {
    if RECORD.set(File::create(path)?).is_err() {
        return Ok(());
    }
    system::hear()
}

/// What the system says of a crash as it happens.
struct Fault<'a> {
    name: fmt::Arguments<'a>,
    address: Option<usize>,
    stack_overflow: bool,
    /// Empty when it is not known.
    thread: &'a str,
    /// The instruction that crashed, zero when it is not known.
    pc: usize,
}

/// Whether this is the first crash. Another thread's comes too late to write.
fn is_first() -> bool {
    !HEARD.swap(true, Ordering::SeqCst)
}

/// Writes down `fault`, then the frames `trace` finds. Those of the handler
/// itself may come first: they end at the instruction that crashed.
fn record(fault: &Fault, trace: impl FnOnce(&mut [usize; FRAMES]) -> usize) {
    let Some(file) = RECORD.get() else {
        return;
    };
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    line(
        file,
        format_args!("at {}", now.map_or(0, |now| now.as_secs())),
    );
    line(file, format_args!("name {}", fault.name));
    line(file, format_args!("thread {}", fault.thread));
    if let Some(address) = fault.address {
        line(file, format_args!("address {address:#x}"));
    }
    if fault.stack_overflow {
        line(file, format_args!("overflow"));
    }
    if fault.pc != 0 {
        frame(file, fault.pc);
    }
    let mut frames = [0; FRAMES];
    let count = trace(&mut frames).min(FRAMES);
    let frames = &frames[..count];
    let own = frames.iter().position(|&pc| pc == fault.pc);
    for &pc in &frames[own.map_or(0, |own| own + 1)..] {
        frame(file, pc);
    }
}

fn frame(file: &File, pc: usize) {
    // The latest one, where a library took the place of another.
    let image = LOADED
        .iter()
        .map_while(OnceLock::get)
        .filter(|image| (image.start..image.end).contains(&pc))
        .last();
    match image {
        Some(image) => line(
            file,
            format_args!("frame {:#x} {}", pc - image.start, image.name),
        ),
        None => line(file, format_args!("frame {pc:#x}")),
    }
}

/// Writes one line, as much of it as fits.
fn line(mut file: &File, text: fmt::Arguments) {
    struct Line {
        bytes: [u8; 256],
        len: usize,
    }

    impl fmt::Write for Line {
        fn write_str(&mut self, text: &str) -> fmt::Result {
            // The last byte is the line break's.
            let room = self.bytes.len() - 1 - self.len;
            let text = &text.as_bytes()[..text.len().min(room)];
            self.bytes[self.len..self.len + text.len()].copy_from_slice(text);
            self.len += text.len();
            Ok(())
        }
    }

    let mut line = Line {
        bytes: [0; 256],
        len: 0,
    };
    let _ = line.write_fmt(text);
    line.bytes[line.len] = b'\n';
    // There is nobody left to tell when it fails.
    let _ = file.write_all(&line.bytes[..=line.len]);
}

/// The crash written to `path`, none when there was none. The last line may be
/// cut short.
pub(crate) fn read(path: &Path, redactor: &Redactor) -> Option<Crash> {
    let text = fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&text);
    let values = |key: &'static str| {
        text.lines()
            .filter_map(move |line| Some(line.strip_prefix(key)?.trim()))
    };
    let first = |key| values(key).find(|value| !value.is_empty());
    let frames = values("frame ").enumerate().map(|(index, frame)| {
        let place = match frame.split_once(' ') {
            Some((offset, image)) => format!("{} + {offset}", redactor.name(image)),
            None => frame.to_owned(),
        };
        format!("{index:>4}: {place}")
    });
    Some(Crash {
        at: Timestamp::from_second(first("at ")?.parse().ok()?).ok()?,
        name: name(first("name ")?),
        address: first("address 0x").and_then(|hex| u64::from_str_radix(hex, 16).ok()),
        stack_overflow: values("overflow").next().is_some(),
        thread: first("thread ").map(|thread| redactor.text(thread)),
        backtrace: frames.collect::<Vec<_>>().join("\n"),
    })
}

/// A signal is written down by its name, and an exception of Windows by its
/// number.
fn name(written: &str) -> String {
    let known = match written {
        "0xC0000005" => "EXCEPTION_ACCESS_VIOLATION",
        "0xC0000006" => "EXCEPTION_IN_PAGE_ERROR",
        "0xC000001D" => "EXCEPTION_ILLEGAL_INSTRUCTION",
        "0xC000008C" => "EXCEPTION_ARRAY_BOUNDS_EXCEEDED",
        "0xC0000094" => "EXCEPTION_INT_DIVIDE_BY_ZERO",
        "0xC0000096" => "EXCEPTION_PRIV_INSTRUCTION",
        "0xC00000FD" => "EXCEPTION_STACK_OVERFLOW",
        "0xC0000374" => "STATUS_HEAP_CORRUPTION",
        "0x80000003" => "EXCEPTION_BREAKPOINT",
        CPP_EXCEPTION => "an uncaught C++ exception or Rust panic",
        _ => return written.to_owned(),
    };
    format!("{known} ({written})")
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    /// Where the crashing process writes, which says how it is to crash.
    const RECORD_AT: &str = "TERN_CRASH_TEST_RECORD";
    const CRASH_BY: &str = "TERN_CRASH_TEST_BY";

    /// Crashes a process of its own, and reads what it wrote down.
    fn crash(by: &str) -> Crash {
        let folder = tempfile::tempdir().unwrap();
        let record = folder.path().join("crash");
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "native::tests::crash_here", "--ignored"])
            .args(["--nocapture", "--test-threads=1"])
            .env(RECORD_AT, &record)
            .env(CRASH_BY, by)
            .output()
            .unwrap();
        // The handler that was there before ends the process.
        assert_eq!(
            output.status.code(),
            Some(system::testing::ENDED),
            "{output:?}"
        );
        read(&record, &Redactor::default())
            .unwrap_or_else(|| panic!("{:?}", fs::read_to_string(&record)))
    }

    #[test]
    #[ignore = "crashes, so the tests below run it in a process of its own"]
    fn crash_here() {
        // Before tern listens, so the crash ends here and not at the system,
        // which would keep a report of its own for every run of the tests.
        system::testing::end_quietly();
        watch(Path::new(&std::env::var_os(RECORD_AT).unwrap())).unwrap();
        Images::default().refresh();
        system::testing::crash(&std::env::var(CRASH_BY).unwrap());
    }

    fn own_name() -> String {
        let program = std::env::current_exe().unwrap();
        program.file_name().unwrap().to_string_lossy().into_owned()
    }

    #[test]
    fn a_crash_in_native_code_is_written_down() {
        let crash = crash("memory");
        assert!(system::testing::MEMORY.contains(&crash.name.as_str()));
        assert_eq!(crash.address, Some(16));
        assert!(!crash.stack_overflow);
        let frames: Vec<_> = crash.backtrace.lines().collect();
        assert!(frames.len() > 3, "{crash:?}");
        assert!(frames[0].contains(&own_name()), "{crash:?}");
        assert!(crash.at.duration_until(Timestamp::now()).as_secs() < 60);
    }

    #[test]
    fn running_out_of_stack_is_told_from_other_crashes() {
        let crash = crash("stack");
        assert!(crash.stack_overflow, "{crash:?}");
        // The function that calls itself shows as often as there is room.
        let own = crash.backtrace.matches(&own_name()).count();
        assert!(own > FRAMES / 2, "{crash:?}");
    }

    // Not on Windows: an abort there ends the program before any code of its own can write it down.
    #[cfg(unix)]
    #[test]
    fn an_abort_is_written_down() {
        let crash = crash("abort");
        assert_eq!((crash.name.as_str(), crash.address), ("SIGABRT", None));
    }

    #[test]
    fn a_record_cut_short_is_read_as_far_as_it_goes() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("crash");
        let read = |text: &str| {
            fs::write(&path, text).unwrap();
            read(&path, &Redactor::default())
        };
        assert_eq!(read(""), None);
        assert_eq!(read("at 1798246800\n"), None);
        let crash = read(
            "at 1798246800\nname 0xC0000005\nthread \naddress 0x10\n\
             frame 0x1f tern.exe\nframe 0x7ff",
        );
        assert_eq!(
            crash,
            Some(Crash {
                at: crate::testing::START,
                name: "EXCEPTION_ACCESS_VIOLATION (0xC0000005)".into(),
                address: Some(16),
                stack_overflow: false,
                thread: None,
                backtrace: "   0: tern.exe + 0x1f\n   1: 0x7ff".into(),
            })
        );
    }
}
