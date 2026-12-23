//! What a panic leaves behind. The hook writes it to a file at once, since the
//! process may not live past the panic, and the next launch reads it.
//!
//! Panics are written down whether or not they end tern: some are caught on
//! purpose, such as a diagram the Mermaid renderer fails on. The next launch
//! tells them apart by how the run went on ([`crate::Session::begin`]).

use std::any::Any;
use std::backtrace::Backtrace;
use std::fs;
use std::io::{self, Write as _};
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::memory::Meter;
use crate::redact::Redactor;
use crate::store;

/// How many panics of one run are kept, the latest ones.
const KEPT: usize = 3;

/// How many lines of a backtrace are kept.
const BACKTRACE_LINES: usize = 160;

/// What stands in for a message, or the end of one, that can hold the user's
/// data.
const LEFT_OUT: &str = "[left out for privacy]";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Panic {
    pub at: Timestamp,
    pub message: String,
    /// The source file, line and column.
    pub location: Option<String>,
    /// The thread's name, if it has one.
    pub thread: Option<String>,
    /// The process's resident memory then, in bytes.
    pub resident: Option<u64>,
    pub backtrace: String,
}

/// Writes each panic of this run to `path`.
#[derive(Debug)]
pub(crate) struct Recorder {
    path: PathBuf,
    redactor: Redactor,
    kept: Mutex<Vec<Panic>>,
}

impl Recorder {
    pub fn new(path: PathBuf, redactor: Redactor) -> Self {
        Self {
            path,
            redactor,
            kept: Mutex::default(),
        }
    }

    /// Writes down the panic a hook is told of.
    pub fn hear(&self, info: &PanicHookInfo) {
        // Before the backtrace, whose symbols take much memory themselves.
        let resident = Meter::new().and_then(|mut meter| meter.resident());
        let backtrace = Backtrace::force_capture().to_string();
        let panic = Panic {
            at: Timestamp::now(),
            message: message(info.payload()),
            location: info.location().map(ToString::to_string),
            thread: std::thread::current().name().map(str::to_owned),
            resident,
            backtrace: own_frames(&backtrace),
        };
        if let Err(error) = self.keep(panic) {
            // `eprintln!` panics when stderr is gone, and a panic in the hook
            // would end tern where this one may be caught.
            let _ = writeln!(
                io::stderr(),
                "tern could not write down this panic: {error}"
            );
        }
    }

    pub fn keep(&self, panic: Panic) -> io::Result<()> {
        let redact = |text: &str| self.redactor.text(text);
        let panic = Panic {
            message: redact(&panic.message),
            location: panic.location.as_deref().map(redact),
            thread: panic.thread.as_deref().map(redact),
            backtrace: redact(&panic.backtrace),
            ..panic
        };
        let mut kept = self
            .kept
            .lock()
            .map_err(|_| io::Error::other("another panic was being written"))?;
        // Rust panics once more to say that the first one cannot unwind.
        if !kept.is_empty() && is_aftermath(&panic.message) {
            return Ok(());
        }
        kept.push(panic);
        if kept.len() > KEPT {
            kept.remove(0);
        }
        store::write_whole(&self.path, &serde_json::to_vec_pretty(&*kept)?)
    }
}

/// The panics written to `path`, none when there is no such file.
pub(crate) fn read(path: &Path) -> Vec<Panic> {
    fs::read(path)
        .ok()
        .and_then(|text| serde_json::from_slice(&text).ok())
        .unwrap_or_default()
}

fn is_aftermath(message: &str) -> bool {
    message.starts_with("panic in a function that cannot unwind")
        || message.starts_with("panic in a destructor during cleanup")
}

/// What the panic said, as far as it cannot hold the user's data. A message
/// written out in the source is whole. One put together as tern ran can quote
/// anything, such as the text a slice was cut from, so only what the standard
/// library says around the values stays. The location tells the rest.
fn message(payload: &(dyn Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&'static str>() {
        return (*text).to_owned();
    }
    let Some(text) = payload.downcast_ref::<String>() else {
        return LEFT_OUT.to_owned();
    };
    if is_standard(text) {
        return text.clone();
    }
    let end = [": ", ";", "\n"]
        .iter()
        .filter_map(|end| text.find(end))
        .min();
    match end.map(|end| &text[..end]) {
        Some(start) if is_standard(start) => format!("{start} {LEFT_OUT}"),
        _ => LEFT_OUT.to_owned(),
    }
}

/// Whether `text` is made only of numbers and of words the standard library's
/// own messages about indexes, `unwrap` and assertions use.
fn is_standard(text: &str) -> bool {
    const WORDS: &str = "a already an and assertion at attempt attempted be boundary borrowed \
        bounds but byte called char does end ends failed for from greater in index insertion is \
        left leave len length less match matches mutably not number of on out range removal \
        right should slice source destination split start starts string swap_remove than the to \
        unwrap value when with `at` `Err` `None` `Option::unwrap()` `Result::unwrap()` \
        `Result::unwrap_err()` `Ok` `left right` == != <= < >= > copy_from_slice";
    !text.trim().is_empty()
        && text.split_whitespace().all(|word| {
            let word = word.trim_matches(['(', ')', ',', ':', '.']);
            word.bytes().all(|byte| byte.is_ascii_digit())
                || WORDS.split_whitespace().any(|known| known == word)
        })
}

/// The backtrace from the code that panicked on, without the frames of the
/// hook that took it. The standard library's files are named without the
/// commit they were built from, which would read as an id.
fn own_frames(backtrace: &str) -> String {
    let start = backtrace
        .find("core::panicking::")
        .and_then(|at| backtrace[..at].rfind('\n'))
        .map_or(0, |line| line + 1);
    let mut lines = backtrace[start..].lines().map(|line| {
        let file = line.split_once("/rustc/");
        match file.and_then(|(at, file)| Some((at, file.split_once('/')?.1))) {
            Some((at, file)) => format!("{at}rust/{file}"),
            None => line.to_owned(),
        }
    });
    let mut kept: Vec<String> = lines.by_ref().take(BACKTRACE_LINES).collect();
    if lines.next().is_some() {
        kept.push("  (more frames follow)".into());
    }
    kept.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(text: &str) -> String {
        message(&text.to_owned())
    }

    #[test]
    fn a_message_from_the_source_is_kept_whole() {
        assert_eq!(message(&"the queue is empty"), "the queue is empty");
    }

    #[test]
    fn a_message_about_numbers_is_kept_whole() {
        for text in [
            "index out of bounds: the len is 3 but the index is 7",
            "range end index 9 out of range for slice of length 4",
            "slice index starts at 5 but ends at 2",
            "removal index (is 4) should be < len (is 4)",
        ] {
            assert_eq!(said(text), text);
        }
    }

    #[test]
    fn a_message_that_quotes_a_value_loses_it() {
        for (text, kept) in [
            (
                "byte index 1 is not a char boundary; it is inside '비' (bytes 0..3) of `비밀 이야기`",
                "byte index 1 is not a char boundary",
            ),
            (
                "called `Result::unwrap()` on an `Err` value: Error(\"my secret plan\")",
                "called `Result::unwrap()` on an `Err` value",
            ),
            (
                "assertion `left == right` failed\n  left: \"mine\"\n right: \"yours\"",
                "assertion `left == right` failed",
            ),
        ] {
            assert_eq!(said(text), format!("{kept} {LEFT_OUT}"));
        }
        assert_eq!(said("no reply to: tell nobody"), LEFT_OUT);
        assert_eq!(message(&7_u8), LEFT_OUT);
    }

    fn panic(message: &str) -> Panic {
        Panic {
            message: message.into(),
            ..crate::testing::panic(Timestamp::UNIX_EPOCH)
        }
    }

    #[test]
    fn the_latest_panics_are_kept_without_the_one_that_ends_them() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("panics.json");
        let recorder = Recorder::new(path.clone(), Redactor::default());
        for message in [
            "one",
            "two",
            "three",
            "four",
            "panic in a function that cannot unwind",
        ] {
            recorder.keep(panic(message)).unwrap();
        }
        let messages: Vec<_> = read(&path).into_iter().map(|panic| panic.message).collect();
        assert_eq!(messages, ["two", "three", "four"]);
    }

    #[test]
    fn a_panic_is_written_without_the_home_folder() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("panics.json");
        let recorder = Recorder::new(path.clone(), Redactor::default());
        recorder
            .keep(Panic {
                location: Some("/Users/jo/tern/src/main.rs:1:2".into()),
                backtrace: "at /home/jo/.cargo/registry/a.rs".into(),
                ..panic("no file at /Users/jo/notes.txt")
            })
            .unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(!text.contains("jo/"), "{text}");
        assert!(text.contains("~/tern/src/main.rs:1:2"), "{text}");
    }

    #[test]
    fn the_hooks_own_frames_are_left_out() {
        let text = "   0: tern_crash_reports::panics::Recorder::hear\n   \
                    1: core::panicking::panic_fmt\n   2: tern::main";
        assert_eq!(
            own_frames(text),
            "   1: core::panicking::panic_fmt\n   2: tern::main"
        );
        assert_eq!(own_frames("   0: tern::main"), "   0: tern::main");
        assert_eq!(
            own_frames("  at /rustc/0123abc/library/core/src/panicking.rs:80:14"),
            "  at rust/library/core/src/panicking.rs:80:14"
        );
    }
}
