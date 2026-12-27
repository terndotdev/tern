//! A run of tern that ended unexpectedly, as the next launch tells it.

use std::fmt::Write as _;

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::memory::{Reading, Sample, written};
use crate::native::Crash;
use crate::panics::Panic;
use crate::screen::{Action, Page};
use crate::system_reports::{SystemReport, SystemReports};

/// How many readings of the memory a run keeps, the latest ones.
const SAMPLES: usize = 30;

/// How long a panic can take to end tern: the marker is written on while the
/// panic's backtrace is read.
const ENDS_WITHIN: SignedDuration = SignedDuration::from_secs(15);

/// Where a report can be made public, when the user chooses to.
const NEW_ISSUE: &str = "https://github.com/terndotdev/tern/issues/new";

/// What is known about a run of tern. The marker holds it while the run goes
/// on, and the report after that.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    pub version: String,
    /// The commit it was built from, when the build says.
    pub commit: Option<String>,
    pub os: String,
    pub arch: String,
    pub pid: u32,
    pub started_at: Timestamp,
    /// When the marker was last written.
    pub seen_at: Timestamp,
    pub page: Page,
    pub threads: usize,
    pub tabs: usize,
    /// What the user last did, and when.
    pub last_action: Option<(Action, Timestamp)>,
    /// The memory tern held lately, the latest reading last.
    pub memory: Vec<Sample>,
    /// The most memory it held, in bytes.
    pub peak: u64,
    /// The computer's memory, in bytes.
    pub total: u64,
    /// Whether hardly any memory was left at the latest reading.
    pub low_memory: bool,
}

impl Run {
    pub(crate) fn note(&mut self, at: Timestamp, reading: Reading) {
        self.memory.push(Sample {
            at,
            resident: reading.resident,
        });
        if self.memory.len() > SAMPLES {
            self.memory.remove(0);
        }
        self.peak = self.peak.max(reading.resident);
        self.total = reading.total;
        self.low_memory = reading.is_low();
    }
}

/// What a run wrote down as it ended, beside its marker.
#[derive(Debug, Default)]
pub(crate) struct Left {
    pub panics: Vec<Panic>,
    pub crash: Option<Crash>,
}

/// Why a run ended, as far as it can be told.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Cause {
    /// tern panicked. The first of them is the likely cause of the others.
    Panic { panics: Vec<Panic> },
    /// Native code crashed, of a library or the system.
    Crash { crash: Crash },
    /// The run stopped with nothing written down: it was ended from outside,
    /// or the system took its memory back.
    Abnormal,
    /// The same, but the computer started again since: it lost power, or was
    /// forced to restart.
    Restart,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    /// Its file's name. The file does not repeat it.
    #[serde(skip)]
    pub id: String,
    pub cause: Cause,
    pub run: Run,
    /// What the system wrote about it, looked for when the user opens it.
    #[serde(default)]
    pub system: Option<SystemReport>,
    /// Whether the user saw it or put it away.
    pub read: bool,
}

impl Report {
    /// The report of `run`, which `left` this, on a computer that last started
    /// at `booted_at`.
    pub(crate) fn new(run: Run, left: Left, booted_at: Option<Timestamp>) -> Self {
        let Left { mut panics, crash } = left;
        // tern outlived the others: something caught them.
        panics.retain(|panic| panic.at + ENDS_WITHIN >= run.seen_at);
        // A panic that ended the run is heard as a crash too, and says more.
        let crash = crash.filter(|crash| panics.is_empty() || !crash.may_be_a_panic());
        let cause = if let Some(crash) = crash {
            Cause::Crash { crash }
        } else if !panics.is_empty() {
            Cause::Panic { panics }
        } else if booted_at.is_some_and(|booted_at| booted_at > run.seen_at) {
            Cause::Restart
        } else {
            Cause::Abnormal
        };
        Self {
            id: format!("{}-{}", run.seen_at.strftime("%Y%m%dT%H%M%SZ"), run.pid),
            // The user knows that the computer went down, and tern had no part
            // in it unless it used the memory up.
            read: cause == Cause::Restart && !run.low_memory,
            cause,
            run,
            system: None,
        }
    }

    /// Adds what the system wrote about the run. A panic tells it all itself.
    pub(crate) fn complete(&mut self, system: &SystemReports) {
        if self.system.is_none() && !matches!(self.cause, Cause::Panic { .. }) {
            self.system = system.find(self);
        }
    }

    /// Whether the system may have ended tern because memory ran out.
    pub fn short_of_memory(&self) -> bool {
        match &self.system {
            Some(system) => system.for_memory,
            None => self.run.low_memory,
        }
    }

    /// When the run ended, as near as it is known.
    pub fn ended_at(&self) -> Timestamp {
        match &self.cause {
            Cause::Panic { panics } => panics.first().map_or(self.run.seen_at, |panic| panic.at),
            Cause::Crash { crash } => crash.at,
            Cause::Abnormal | Cause::Restart => self.run.seen_at,
        }
    }

    /// The whole report as Markdown, for the clipboard and the dialog. It is
    /// in English for whoever reads the issue it goes into.
    pub fn details(&self) -> String {
        let run = &self.run;
        let mut text = self.summary();
        let mut line = |line: String| {
            text.push_str(&line);
            text.push('\n');
        };
        let before_end = |at| lasted(self.ended_at().duration_since(at).as_secs().max(0));
        line(format!("- Ran for: {}", before_end(run.started_at)));
        line(format!(
            "- On screen: {}, with {} threads and {} panel tabs",
            run.page.name(),
            run.threads,
            run.tabs
        ));
        if let Some((action, at)) = run.last_action {
            line(format!(
                "- Last action: {}, {} before the end",
                action.sentence(),
                before_end(at)
            ));
        }
        if let Some(last) = run.memory.last() {
            let low = if run.low_memory {
                ". The computer was low on memory"
            } else {
                ""
            };
            // Read as it panicked, so nearer to the end.
            let end = match &self.cause {
                Cause::Panic { panics } => panics.first().and_then(|panic| panic.resident),
                Cause::Crash { .. } | Cause::Abnormal | Cause::Restart => None,
            };
            let end = end.unwrap_or(last.resident);
            line(format!(
                "- Memory: {} at the end, {} at most, of {}{low}",
                written(end),
                written(run.peak.max(end)),
                written(run.total),
            ));
            let earlier: Vec<_> = run
                .memory
                .iter()
                .map(|sample| written(sample.resident))
                .collect();
            line(format!("- Memory before the end: {}", earlier.join(", ")));
        }
        let mut backtrace = |heading: &str, frames: &str| {
            let _ = write!(text, "\n{heading}\n\n```\n{frames}\n```\n");
        };
        // It has the names of the functions, which tern's own does not.
        let system = self.system.as_ref();
        if let Some(frames) = system.and_then(|system| system.backtrace.as_ref()) {
            backtrace("Backtrace, from the system's own report:", frames);
            return text;
        }
        match &self.cause {
            Cause::Panic { panics } => {
                for (index, panic) in panics.iter().enumerate() {
                    // The summary tells the first one.
                    let heading = match index {
                        0 => "Backtrace:".into(),
                        _ => format!("Then {}", said(panic)),
                    };
                    backtrace(&heading, &panic.backtrace);
                }
            }
            Cause::Crash { crash } if !crash.backtrace.is_empty() => {
                backtrace("Backtrace:", &crash.backtrace);
            }
            Cause::Crash { .. } | Cause::Abnormal | Cause::Restart => {}
        }
        text
    }

    /// What ended and where, in a few lines.
    fn summary(&self) -> String {
        let run = &self.run;
        let commit = match &run.commit {
            Some(commit) => format!(" ({commit})"),
            None => String::new(),
        };
        let ended = match &self.cause {
            Cause::Panic { panics } => panics.first().map_or("a panic".into(), said),
            Cause::Crash { crash } => crashed(crash),
            Cause::Abnormal if self.system.is_some() => "the system".into(),
            Cause::Abnormal if run.low_memory => "unknown. Memory was running low, so the system \
                                                  may have ended tern"
                .into(),
            Cause::Abnormal => "unknown. tern was forced to quit, or the system ended it, for \
                                example to free memory"
                .into(),
            Cause::Restart => "the computer restarted or lost power while tern was open".into(),
        };
        let system = match &self.system {
            Some(system) => format!("- The system says: {}\n", system.reason),
            None => String::new(),
        };
        format!(
            "- tern: {}{commit}\n- System: {}, {}\n- Ended at: {}\n- Ended by: {ended}\n{system}",
            run.version,
            run.os,
            run.arch,
            self.ended_at().strftime("%Y-%m-%d %H:%M:%S UTC"),
        )
    }

    /// The page that files the report as an issue, with a short summary in it.
    /// The details do not fit: Windows opens no address over 2,083 characters.
    pub fn issue_url(&self) -> String {
        /// How long each part may get once it is encoded.
        const TITLE: usize = 300;
        const SUMMARY: usize = 1300;
        let title = match &self.cause {
            Cause::Panic { panics } => {
                let place = panics.first().and_then(|panic| panic.location.as_deref());
                format!("tern panicked at {}", place.unwrap_or("an unknown place"))
            }
            Cause::Crash { crash } => format!("tern crashed with {}", crash.name),
            Cause::Abnormal | Cause::Restart => "tern quit unexpectedly".into(),
        };
        let summary = self.summary();
        let (title, summary) = (fitting(&title, TITLE), fitting(&summary, SUMMARY));
        let body = format!(
            "{summary}\n<!-- Copy report in tern's dialog copies the rest. Paste it here, and say \
             what you were doing. -->\n"
        );
        match Url::parse_with_params(NEW_ISSUE, [("title", title), ("body", &body)]) {
            Ok(url) => url.into(),
            Err(_) => NEW_ISSUE.into(),
        }
    }
}

/// "a panic on the main thread at crates/app/src/main.rs:1:2: …".
fn said(panic: &Panic) -> String {
    let mut text = match &panic.thread {
        Some(thread) => format!("a panic on the {thread} thread"),
        None => "a panic on an unnamed thread".into(),
    };
    if let Some(location) = &panic.location {
        let _ = write!(text, " at {location}");
    }
    let _ = write!(text, ": {}", panic.message);
    text
}

/// "a crash in native code on the main thread: SIGSEGV at address 0x10".
fn crashed(crash: &Crash) -> String {
    let thread = match &crash.thread {
        Some(thread) => format!("the {thread} thread"),
        None => "another thread than the main one".into(),
    };
    let mut text = format!("a crash in native code on {thread}: {}", crash.name);
    if let Some(address) = crash.address {
        let _ = write!(text, " at address {address:#x}");
    }
    if crash.stack_overflow {
        text.push_str(". The thread ran out of stack");
    }
    text
}

/// As much of the start of `text` as takes `room` characters in an address.
fn fitting(text: &str, room: usize) -> &str {
    let mut used = 0;
    let end = text.char_indices().find(|(_, c)| {
        used += match c {
            ' ' | '-' | '_' | '.' | '*' => 1,
            c if c.is_ascii_alphanumeric() => 1,
            // `%` and two digits for each byte.
            c => 3 * c.len_utf8(),
        };
        used > room
    });
    &text[..end.map_or(text.len(), |(at, _)| at)]
}

/// `seconds` in its two largest units: "2 h 13 min", "45 s".
fn lasted(seconds: i64) -> String {
    let (hours, minutes) = (seconds / 3600, seconds / 60 % 60);
    if hours > 0 {
        format!("{hours} h {minutes} min")
    } else if minutes > 0 {
        format!("{minutes} min {} s", seconds % 60)
    } else {
        format!("{seconds} s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    fn at(seconds: i64) -> Timestamp {
        testing::START + SignedDuration::from_secs(seconds)
    }

    /// A run seen last ten minutes in.
    fn run() -> Run {
        Run {
            seen_at: at(600),
            ..testing::run()
        }
    }

    fn panicked<const N: usize>(panics: [Panic; N]) -> Left {
        Left {
            panics: panics.into(),
            crash: None,
        }
    }

    #[test]
    fn a_panic_the_run_went_on_from_is_not_why_it_ended() {
        let (caught, fatal) = (testing::panic(at(120)), testing::panic(at(598)));
        let report = Report::new(run(), panicked([caught.clone(), fatal.clone()]), None);
        assert_eq!(
            report.cause,
            Cause::Panic {
                panics: vec![fatal]
            }
        );
        assert_eq!(report.ended_at(), at(598));
        let report = Report::new(run(), panicked([caught]), None);
        assert_eq!(report.cause, Cause::Abnormal);
    }

    #[test]
    fn a_crash_a_panic_ends_in_is_the_panics() {
        let ended_by = |name: &str, panics: Vec<Panic>| {
            let crash = Crash {
                name: name.into(),
                ..testing::crash(at(599))
            };
            let left = Left {
                panics,
                crash: Some(crash),
            };
            Report::new(run(), left, None).cause
        };
        let is_crash = |cause| matches!(cause, Cause::Crash { .. });
        let panic = || vec![testing::panic(at(598))];
        for name in [
            "SIGABRT",
            "an uncaught C++ exception or Rust panic (0xE06D7363)",
        ] {
            assert!(!is_crash(ended_by(name, panic())), "{name}");
            assert!(is_crash(ended_by(name, vec![testing::panic(at(20))])));
            assert!(is_crash(ended_by(name, Vec::new())), "{name}");
        }
        // Something caught the panic, and then native code crashed.
        assert!(is_crash(ended_by("SIGSEGV", panic())));
    }

    #[test]
    fn the_details_tell_the_crash_in_the_systems_words_when_it_has_some() {
        let mut report = testing::crashed();
        let details = report.details();
        for line in [
            "- Ended by: a crash in native code on the main thread: SIGSEGV at address 0x10\n",
            "Backtrace:\n\n```\n   0: AGXMetalG16G + 0x1400\n",
        ] {
            assert!(details.contains(line), "{line}\n{details}");
        }
        report.system = Some(SystemReport {
            reason: "EXC_BAD_ACCESS (SIGSEGV)".into(),
            for_memory: false,
            backtrace: Some("   0: AGXMetalG16G draw + 88".into()),
        });
        let details = report.details();
        assert!(details.contains("- The system says: EXC_BAD_ACCESS (SIGSEGV)\n"));
        assert!(details.contains("report:\n\n```\n   0: AGXMetalG16G draw + 88\n"));
        assert!(!details.contains("0x1400"));
        assert!(report.issue_url().contains("crashed+with+SIGSEGV"));
    }

    #[test]
    fn a_restart_of_the_computer_is_kept_but_not_brought_up() {
        let report = Report::new(run(), Left::default(), Some(at(700)));
        assert_eq!((report.cause, report.read), (Cause::Restart, true));
        // Unless tern may have brought it down.
        let low = Run {
            low_memory: true,
            ..run()
        };
        assert!(!Report::new(low, Left::default(), Some(at(700))).read);
        // The computer started before the run did.
        let report = Report::new(run(), Left::default(), Some(at(-700)));
        assert_eq!((report.cause, report.read), (Cause::Abnormal, false));
    }

    #[test]
    fn a_run_keeps_its_latest_memory_and_its_peak() {
        let mut run = Run {
            memory: Vec::new(),
            peak: 0,
            ..run()
        };
        let reading = |resident| Reading {
            resident,
            available: 500,
            total: 1000,
        };
        for (second, resident) in (0..40).zip([100, 450].into_iter().chain([90; 38])) {
            run.note(at(second), reading(resident));
        }
        assert_eq!(run.memory.len(), SAMPLES);
        assert_eq!((run.peak, run.low_memory), (450, false));
        run.note(at(41), reading(600));
        assert!(run.low_memory);
        let almost_none = Reading {
            available: 40,
            ..reading(90)
        };
        run.note(at(42), almost_none);
        assert!(run.low_memory);
    }

    #[test]
    fn the_details_tell_the_run_and_the_panic() {
        let report = Report::new(run(), panicked([testing::panic(at(598))]), None);
        let details = report.details();
        for line in [
            "- tern: 1.20261226.0 (0123abc)",
            "- Ran for: 9 min 58 s",
            "- Last action: opened another thread, 8 s before the end",
            "- Memory: 412 MB at the end, 1.2 GB at most, of 32.0 GB",
            "- Ended by: a panic on the main thread at crates/app/src/workspace.rs:120:9: ",
            "Backtrace:\n\n```\n",
        ] {
            assert!(details.contains(line), "{line}\n{details}");
        }
    }

    #[test]
    fn the_issue_address_is_short_enough_to_open_on_windows() {
        let mut panic = testing::panic(at(598));
        panic.location = Some("한글/".repeat(200));
        panic.message = "&?#% ".repeat(400);
        let report = Report::new(run(), panicked([panic]), None);
        let url = report.issue_url();
        assert!(url.starts_with("https://github.com/terndotdev/tern/issues/new?title="));
        assert!(url.len() <= 2083, "{}", url.len());
        assert!(!url.contains("```"));
    }
}
