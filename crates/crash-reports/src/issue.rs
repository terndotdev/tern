//! The GitHub issue a report can be filed as: the address of the page, which
//! fills in the issue's title and body.

use tern_l10n::mac_or;
use url::Url;

use crate::report::{Cause, Report};

/// Where a report can be made public, when the user chooses to.
const NEW_ISSUE: &str = "https://github.com/terndotdev/tern/issues/new";

/// The longest address Windows opens. The other systems open longer ones, but
/// an issue reads the same from all of them.
const ADDRESS: usize = 2083;

/// How much of the address the title and the summary may take, so that a long
/// message leaves room for the backtrace.
const TITLE: usize = 300;
const SUMMARY: usize = 800;

/// Asks for the rest where it belongs, as text that shows in GitHub's preview
/// and in an issue filed without it.
const PASTE: &str = mac_or(
    "tern copied the full report when it opened this page. Paste it here with ⌘V.",
    "tern copied the full report when it opened this page. Paste it here with Ctrl+V.",
);

impl Report {
    /// The page that files the report as an issue, with what helps most to
    /// find the cause filled in. An address is too short for the rest, so the
    /// body asks to paste it: copy [`Report::details`] before opening this.
    pub fn issue_url(&self) -> String {
        let title = match &self.cause {
            Cause::Panic { panics } => {
                let place = panics.first().and_then(|panic| panic.location.as_deref());
                format!("tern panicked at {}", place.unwrap_or("an unknown place"))
            }
            Cause::Crash { crash } => format!("tern crashed with {}", crash.name),
            Cause::Abnormal | Cause::Restart => "tern quit unexpectedly".into(),
        };
        let title = fitting(&title, TITLE);
        let address = |body: &str| match Url::parse_with_params(
            NEW_ISSUE,
            [("title", title), ("body", body)],
        ) {
            Ok(url) => String::from(url),
            Err(_) => NEW_ISSUE.into(),
        };
        let room = ADDRESS.saturating_sub(address("").len());
        address(&self.issue_body(room))
    }

    /// The issue's text, with as much of the backtrace as fits in `room`
    /// characters of an address. It holds nothing the details do not, so
    /// nothing that was taken out of the report.
    fn issue_body(&self, room: usize) -> String {
        let summary = self.summary();
        let start = format!(
            "## What were you doing?\n\n\n\n## What happened\n\n{}\n{}",
            fitting(summary.trim_end(), SUMMARY),
            self.context()
        );
        let end = format!("\n## Full crash report\n\n{PASTE}\n");
        let (open, close) = ("\nTop of the backtrace:\n\n```\n", "\n```\n");
        let taken: usize = [&start, open, close, &end].into_iter().map(encoded).sum();
        // Each space of the indentation takes room too.
        let frames: Vec<_> = self
            .backtrace()
            .unwrap_or_default()
            .lines()
            .map(str::trim)
            .collect();
        let frames = frames.join("\n");
        let frames = fitting_lines(&frames, room.saturating_sub(taken));
        if frames.is_empty() {
            return start + &end;
        }
        [&start, open, frames, close, &end].concat()
    }
}

/// How many characters `c` takes in an address.
fn encoded_char(c: char) -> usize {
    match c {
        ' ' | '-' | '_' | '.' | '*' => 1,
        c if c.is_ascii_alphanumeric() => 1,
        // `%` and two digits for each byte.
        c => 3 * c.len_utf8(),
    }
}

/// How many characters `text` takes in an address.
fn encoded(text: &str) -> usize {
    text.chars().map(encoded_char).sum()
}

/// As much of the start of `text` as takes `room` characters in an address.
fn fitting(text: &str, room: usize) -> &str {
    let mut used = 0;
    let end = text.char_indices().find(|(_, c)| {
        used += encoded_char(*c);
        used > room
    });
    &text[..end.map_or(text.len(), |(at, _)| at)]
}

/// The same in whole lines. Only a first line that is too long itself is cut.
fn fitting_lines(text: &str, room: usize) -> &str {
    let start = fitting(text, room);
    let rest = &text[start.len()..];
    if rest.is_empty() || rest.starts_with('\n') {
        return start;
    }
    start.rfind('\n').map_or(start, |end| &start[..end])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::Crash;
    use crate::panics::{self, Panic, Recorder};
    use crate::redact::Redactor;
    use crate::report::{Left, Run};
    use crate::testing;

    fn panicked(panic: Panic) -> Report {
        let left = Left {
            panics: vec![panic],
            crash: None,
        };
        Report::new(testing::run(), left, None)
    }

    fn crashed(backtrace: String) -> Report {
        let crash = Crash {
            backtrace,
            ..testing::crash(testing::run().seen_at)
        };
        let left = Left {
            panics: Vec::new(),
            crash: Some(crash),
        };
        Report::new(testing::run(), left, None)
    }

    fn panic() -> Panic {
        testing::panic(testing::run().seen_at)
    }

    /// The title and the body GitHub fills in, from an address every system
    /// opens.
    fn filled_in(report: &Report) -> (String, String) {
        let url = report.issue_url();
        assert!(url.len() <= 2083, "{}: {url}", url.len());
        assert!(url.starts_with("https://github.com/terndotdev/tern/issues/new?title="));
        let url = Url::parse(&url).unwrap();
        let mut fields = url.query_pairs().map(|(_, value)| value.into_owned());
        (fields.next().unwrap(), fields.next().unwrap())
    }

    /// The backtrace's lines in an issue's body.
    fn frames(body: &str) -> Vec<&str> {
        let frames = body.split("```").nth(1).unwrap_or_default();
        frames.trim().lines().collect()
    }

    #[test]
    fn an_issue_says_what_ended_tern_and_asks_for_the_rest() {
        let (title, body) = filled_in(&panicked(panic()));
        assert_eq!(title, "tern panicked at crates/app/src/workspace.rs:120:9");
        let paste = if cfg!(target_os = "macos") {
            "⌘V"
        } else {
            "Ctrl+V"
        };
        assert_eq!(
            body,
            format!(
                "## What were you doing?\n\n\n\n\
                 ## What happened\n\n\
                 - tern: 1.20261226.0 (0123abc)\n\
                 - System: macOS 26.1 Tahoe, aarch64\n\
                 - Ended at: 2026-12-26 01:10:00 UTC\n\
                 - Ended by: a panic on the main thread at crates/app/src/workspace.rs:120:9: \
                 index out of bounds: the len is 3 but the index is 7\n\
                 - Ran for: 10 min 0 s\n\
                 - On screen: the conversation, with 12 threads and 3 panel tabs\n\
                 - Last action: opened another thread, 10 s before the end\n\n\
                 Top of the backtrace:\n\n\
                 ```\n\
                 1: core::panicking::panic_fmt\n\
                 2: core::panicking::panic_bounds_check\n\
                 3: tern::workspace::Workspace::render\n\
                 at ./crates/app/src/workspace.rs:120:9\n\
                 4: gpui::window::Window::draw\n\
                 5: tern::main\n\
                 at ./crates/app/src/main.rs:471:9\n\
                 ```\n\n\
                 ## Full crash report\n\n\
                 tern copied the full report when it opened this page. \
                 Paste it here with {paste}.\n"
            )
        );
    }

    #[test]
    fn a_long_backtrace_is_cut_after_a_whole_line() {
        let frame = |index| format!("{index:>4}: tern + {:#x}", 0x85_6760 + index);
        let all: Vec<_> = (0..62).map(frame).collect();
        let (title, body) = filled_in(&crashed(all.join("\n")));
        assert_eq!(title, "tern crashed with SIGSEGV");
        let kept = frames(&body);
        assert!((20..62).contains(&kept.len()), "{}", kept.len());
        assert!(kept.iter().zip(&all).all(|(kept, all)| *kept == all.trim()));
        assert!(body.ends_with(&format!("```\n\n## Full crash report\n\n{PASTE}\n")));
    }

    #[test]
    fn whatever_is_long_leaves_room_for_the_rest() {
        let long = [
            "a".repeat(9000),
            "&?#% ".repeat(400),
            "한글/".repeat(900),
            "<alloc::vec::Vec<T> as core::ops::Drop>::drop\n".repeat(90),
        ];
        let numbers = Run {
            version: "1.20261226.10".into(),
            commit: Some("0123456789abcdef0123456789abcdef01234567".into()),
            threads: usize::MAX,
            tabs: usize::MAX,
            low_memory: true,
            ..testing::run()
        };
        for long in &long {
            let reports = [
                panicked(Panic {
                    message: long.clone(),
                    ..panic()
                }),
                panicked(Panic {
                    location: Some(long.clone()),
                    ..panic()
                }),
                panicked(Panic {
                    backtrace: long.clone(),
                    ..panic()
                }),
                panicked(Panic {
                    message: long.clone(),
                    location: Some(long.clone()),
                    thread: Some(long.clone()),
                    backtrace: long.clone(),
                    ..panic()
                }),
                crashed(long.clone()),
            ];
            for mut report in reports {
                report.run = Run {
                    seen_at: report.run.seen_at,
                    ..numbers.clone()
                };
                let (title, body) = filled_in(&report);
                assert!(title.starts_with("tern "), "{title}");
                assert!(!frames(&body).is_empty(), "{body}");
                for part in [
                    "## What were you doing?\n",
                    "- tern: 1.20261226.10 (0123456789abcdef0123456789abcdef01234567)\n",
                    "\n- Last action: opened another thread, ",
                    PASTE,
                ] {
                    assert!(body.contains(part), "{part}\n{body}");
                }
            }
        }
    }

    #[test]
    fn an_issue_without_a_backtrace_has_no_empty_block() {
        let report = Report::new(testing::run(), Left::default(), None);
        for report in [report, crashed(String::new())] {
            let (_, body) = filled_in(&report);
            assert!(
                !body.contains("backtrace") && !body.contains("```"),
                "{body}"
            );
            assert!(body.contains(&format!(
                "before the end\n\n## Full crash report\n\n{PASTE}"
            )));
        }
    }

    #[test]
    fn the_systems_backtrace_stands_in_for_terns_own() {
        let mut report = testing::crashed();
        report.system = Some(crate::SystemReport {
            reason: "EXC_BAD_ACCESS (SIGSEGV)".into(),
            for_memory: false,
            backtrace: Some("   0: AGXMetalG16G draw + 88".into()),
        });
        let (_, body) = filled_in(&report);
        assert!(body.contains("- The system says: EXC_BAD_ACCESS (SIGSEGV)\n"));
        assert_eq!(frames(&body), ["0: AGXMetalG16G draw + 88"]);
    }

    #[test]
    fn an_issue_holds_nothing_that_was_taken_out_of_the_report() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("panics");
        let recorder = Recorder::new(path.clone(), Redactor::default());
        recorder
            .keep(Panic {
                message: "no answer from https://user:pass@example.com/private?key=1".into(),
                location: Some("/Users/jane/tern/crates/app/src/main.rs:1:2".into()),
                thread: Some("jane@example.com".into()),
                backtrace: "   0: tern::main\n             at /home/jane/tern/main.rs:3:4\n   \
                            1: token=ghp_0123456789abcdef"
                    .into(),
                ..panic()
            })
            .unwrap();
        let report = panicked(panics::read(&path).remove(0));
        let (title, body) = filled_in(&report);
        assert_eq!(title, "tern panicked at ~/tern/crates/app/src/main.rs:1:2");
        assert!(frames(&body).contains(&"at ~/tern/main.rs:3:4"), "{body}");
        for private in ["jane", "pass", "private", "ghp_"] {
            assert!(!body.contains(private), "{private}\n{body}");
        }
        // Whatever it says of the run, the report the user read says too.
        let details = report.details();
        let (happened, _) = body.split_once("## Full crash report").unwrap();
        let (_, happened) = happened.split_once("## What happened").unwrap();
        for line in happened
            .lines()
            .filter(|line| *line != "Top of the backtrace:")
        {
            assert!(details.contains(line), "{line}\n{details}");
        }
    }
}
