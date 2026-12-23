//! What the system itself wrote about a run that ended.
//!
//! macOS keeps a report of each crash with the names of the functions, which
//! tern cannot know as it crashes, and one of each time it ended programs for
//! their memory. Linux and Windows keep none that tern could read without
//! special rights or a debugger, so there are no folders to look in there and
//! a report goes without.
//!
//! Each file is a line of JSON about the file, then the report as JSON. Apple
//! documents most of what is read here ("Interpreting the JSON format of a
//! crash report", "Identifying high-memory use with jetsam event reports"), and
//! all of it may be missing.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use jiff::fmt::strtime;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::memory::written;
use crate::redact::Redactor;
use crate::report::Report;

/// How the names of the files that can tell of tern start: its crashes, and
/// the times memory ran out.
const NAMES: [&str; 3] = ["tern-", "tern_", "JetsamEvent-"];

/// How long after tern's last sign of life its end can be dated.
const DATED_WITHIN: SignedDuration = SignedDuration::from_mins(2);

/// The largest file read, in bytes. A crash takes a few hundred kilobytes.
const LARGEST: u64 = 16 * 1024 * 1024;

/// How many frames of a backtrace are kept.
const FRAMES: usize = 100;

/// What the system says of how a run ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemReport {
    /// In the system's words, such as "EXC_BAD_ACCESS (SIGSEGV)".
    pub reason: String,
    /// The system ended tern to have its memory back.
    pub for_memory: bool,
    /// A line for each frame of the thread that crashed.
    pub backtrace: Option<String>,
}

/// Finds the system's report of a run.
#[derive(Debug, Clone)]
pub struct SystemReports {
    folders: Vec<PathBuf>,
    redactor: Redactor,
}

impl SystemReports {
    /// Looks where the system keeps the reports of the user with this `home`.
    pub fn new(home: Option<&Path>, redactor: Redactor) -> Self {
        Self::in_folders(folders(home), redactor)
    }

    /// Looks in `folders`.
    pub fn in_folders(folders: Vec<PathBuf>, redactor: Redactor) -> Self {
        Self { folders, redactor }
    }

    /// The system's report of the run that `report` tells of.
    pub(crate) fn find(&self, report: &Report) -> Option<SystemReport> {
        self.folders
            .iter()
            .filter_map(|folder| files(folder, report.run.started_at).ok())
            .flatten()
            .find_map(|path| self.read(&fs::read_to_string(path).ok()?, report))
    }

    fn read(&self, text: &str, report: &Report) -> Option<SystemReport> {
        let mut parts = serde_json::Deserializer::from_str(text).into_iter::<Value>();
        let body = parts.nth(1)?.ok()?;
        let in_time = |date: &Value| {
            dated(date).is_some_and(|at| {
                (report.run.started_at..=report.ended_at() + DATED_WITHIN).contains(&at)
            })
        };
        if in_time(&body["captureTime"]) && is(&body["pid"], report.run.pid) {
            Some(self.crash(&body))
        } else if in_time(&body["date"]) {
            let processes = body["processes"].as_array()?;
            // The one that was ended says why. The others are only listed.
            let ended = processes.iter().find(|process| {
                is(&process["pid"], report.run.pid) && process["reason"].is_string()
            })?;
            Some(self.memory(&body, ended))
        } else {
            None
        }
    }

    fn crash(&self, body: &Value) -> SystemReport {
        let word = |value: &Value| value.as_str().map(|text| self.redactor.text(text));
        let exception = &body["exception"];
        let mut reason = word(&exception["type"]).unwrap_or_else(|| "a crash".into());
        if let Some(signal) = word(&exception["signal"]) {
            reason.push_str(&format!(" ({signal})"));
        }
        let termination = &body["termination"];
        // A signal's termination says the signal once more.
        let namespace = word(&termination["namespace"]).filter(|namespace| namespace != "SIGNAL");
        let more = [
            word(&exception["subtype"]),
            exception_name(&body["asi"]).map(|name| format!("uncaught {name}")),
            namespace.map(|namespace| match word(&termination["indicator"]) {
                Some(indicator) => format!("ended by {namespace}: {indicator}"),
                None => format!("ended by {namespace}"),
            }),
        ];
        for more in more.into_iter().flatten() {
            reason.push_str(&format!(", {more}"));
        }
        // An exception of Objective-C is thrown elsewhere than it ends tern.
        let thrown = body["lastExceptionBacktrace"].as_array();
        let faulting = body["faultingThread"]
            .as_u64()
            .and_then(|index| body["threads"].get(usize::try_from(index).ok()?))
            .and_then(|thread| thread["frames"].as_array());
        SystemReport {
            reason,
            for_memory: false,
            backtrace: thrown
                .or(faulting)
                .filter(|frames| !frames.is_empty())
                .map(|frames| self.backtrace(frames, &body["usedImages"])),
        }
    }

    fn backtrace(&self, frames: &[Value], images: &Value) -> String {
        let name = |value: &Value| value.as_str().map(|name| self.redactor.name(name));
        let line = |(index, frame): (usize, &Value)| {
            let image = frame["imageIndex"]
                .as_u64()
                .and_then(|index| images.get(usize::try_from(index).ok()?))
                .and_then(|image| name(&image["name"]))
                .unwrap_or_else(|| "?".into());
            let place = match name(&frame["symbol"]) {
                Some(symbol) => format!(
                    "{symbol} + {}",
                    frame["symbolLocation"].as_u64().unwrap_or(0)
                ),
                None => format!("{:#x}", frame["imageOffset"].as_u64().unwrap_or(0)),
            };
            let source = match (name(&frame["sourceFile"]), frame["sourceLine"].as_u64()) {
                (Some(file), Some(line)) => format!(" ({file}:{line})"),
                _ => String::new(),
            };
            format!("{index:>4}: {image} {place}{source}")
        };
        let mut lines: Vec<_> = frames.iter().enumerate().take(FRAMES).map(line).collect();
        if frames.len() > FRAMES {
            lines.push("  (more frames follow)".into());
        }
        lines.join("\n")
    }

    fn memory(&self, body: &Value, ended: &Value) -> SystemReport {
        let why = ended["reason"].as_str().unwrap_or_default();
        let held = ended["rpages"]
            .as_u64()
            .zip(body["memoryStatus"]["pageSize"].as_u64())
            .and_then(|(pages, size)| pages.checked_mul(size));
        let held = held.map_or(String::new(), |held| {
            format!(", while it held {}", written(held))
        });
        SystemReport {
            reason: format!("ended to free memory ({}){held}", self.redactor.text(why)),
            for_memory: true,
            backtrace: None,
        }
    }
}

/// Where macOS keeps its reports: of the user's programs, and of the computer.
#[cfg(target_os = "macos")]
fn folders(home: Option<&Path>) -> Vec<PathBuf> {
    const REPORTS: &str = "Library/Logs/DiagnosticReports";
    home.into_iter()
        .chain([Path::new("/")])
        .map(|root| root.join(REPORTS))
        .collect()
}

#[cfg(not(target_os = "macos"))]
fn folders(_: Option<&Path>) -> Vec<PathBuf> {
    Vec::new()
}

/// The files in `folder` that can tell of a run that started at `since`, the
/// latest first.
fn files(folder: &Path, since: Timestamp) -> io::Result<Vec<PathBuf>> {
    let since = Duration::from_secs(since.as_second().try_into().unwrap_or(0));
    let mut files = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        let named = name
            .to_str()
            .is_some_and(|name| NAMES.iter().any(|start| name.starts_with(start)));
        if !named || entry.path().extension().is_none_or(|kind| kind != "ips") {
            continue;
        }
        // One that cannot be looked at is another's, or gone since.
        let Ok(about) = entry.metadata() else {
            continue;
        };
        let changed = about.modified()?.duration_since(UNIX_EPOCH);
        if let Ok(changed) = changed
            && changed >= since
            && about.is_file()
            && about.len() <= LARGEST
        {
            files.push((changed, entry.path()));
        }
    }
    files.sort_by(|a, b| b.cmp(a));
    Ok(files.into_iter().map(|(_, path)| path).collect())
}

/// "2026-12-26 10:09:58.0123 +0900", as these files write a time.
fn dated(date: &Value) -> Option<Timestamp> {
    strtime::parse("%Y-%m-%d %H:%M:%S%.f %z", date.as_str()?)
        .ok()?
        .to_timestamp()
        .ok()
}

fn is(value: &Value, pid: u32) -> bool {
    value.as_u64() == Some(pid.into())
}

/// The name of the Objective-C exception nobody caught, such as
/// "NSRangeException". What it says next to that can quote the user's text, so
/// it is left out.
fn exception_name(said: &Value) -> Option<String> {
    let lines = said.as_object()?.values().filter_map(Value::as_array);
    lines.flatten().filter_map(Value::as_str).find_map(|line| {
        let (_, name) = line.split_once("uncaught exception '")?;
        let (name, _) = name.split_once('\'')?;
        let plain = name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        (plain && !name.is_empty() && name.len() <= 80).then(|| name.to_owned())
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::testing;

    /// Puts `body` in a folder as the system writes it, and looks there for
    /// what tells of the crash in [`testing::crash`].
    fn find(name: &str, body: &Value) -> Option<SystemReport> {
        let folder = tempfile::tempdir().unwrap();
        let about = json!({"app_name": "tern", "bug_type": "309"});
        let text = format!("{about}\n{body:#}");
        let path = folder.path().join(name);
        fs::write(&path, text).unwrap();
        // As if written then: older files are not looked at.
        let written = UNIX_EPOCH + Duration::from_secs(testing::START.as_second() as u64 + 601);
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(written).unwrap();
        let nowhere = folder.path().join("not-there");
        SystemReports::in_folders(vec![nowhere, folder.path().to_owned()], Redactor::default())
            .find(&testing::crashed())
    }

    fn crash() -> Value {
        json!({
            "pid": 4321,
            "captureTime": "2026-12-26 10:09:59.1234 +0900",
            "procPath": "/Users/USER/tern.app/Contents/MacOS/tern",
            "exception": {
                "type": "EXC_BAD_ACCESS",
                "signal": "SIGSEGV",
                "subtype": "KERN_INVALID_ADDRESS at 0x0000000000000010",
            },
            "termination": {"namespace": "SIGNAL", "code": 11, "indicator": "Segmentation fault: 11"},
            "faultingThread": 1,
            "threads": [
                {"frames": [{"imageIndex": 0, "imageOffset": 1}]},
                {"triggered": true, "frames": [
                    {
                        "imageIndex": 1,
                        "imageOffset": 5120,
                        "symbol": "-[AGXG16GFamilyCommandBuffer renderCommandEncoderWithDescriptor:]",
                        "symbolLocation": 88,
                    },
                    {
                        "imageIndex": 0,
                        "imageOffset": 4096,
                        "symbol": "_RNvMs0_NtCs4fqI2P2rA04_4tern9workspaceNtB5_9Workspace6render",
                        "symbolLocation": 12,
                        "sourceFile": "workspace.rs",
                        "sourceLine": 120,
                    },
                    {"imageIndex": 0, "imageOffset": 255},
                    {"imageOffset": 16},
                ]},
            ],
            "usedImages": [{"name": "tern"}, {"name": "AGXMetalG16G"}],
        })
    }

    #[test]
    fn a_crash_is_told_with_the_names_of_its_functions() {
        let found = find("tern-2026-12-26-100959.ips", &crash()).unwrap();
        assert_eq!(
            found.reason,
            "EXC_BAD_ACCESS (SIGSEGV), KERN_INVALID_ADDRESS at 0x0000000000000010"
        );
        assert!(!found.for_memory);
        let backtrace = found.backtrace.unwrap();
        assert_eq!(
            backtrace.lines().collect::<Vec<_>>(),
            [
                "   0: AGXMetalG16G -[AGXG16GFamilyCommandBuffer renderCommandEncoderWithDescriptor:] + 88",
                "   1: tern _RNvMs0_NtCs4fqI2P2rA04_4tern9workspaceNtB5_9Workspace6render + 12 (workspace.rs:120)",
                "   2: tern 0xff",
                "   3: ? 0x10",
            ]
        );
    }

    #[test]
    fn an_exception_is_told_by_its_name_and_where_it_was_thrown() {
        let mut body = crash();
        body["exception"] = json!({"type": "EXC_CRASH", "signal": "SIGABRT"});
        body["termination"] = json!({"namespace": "CODESIGNING", "indicator": "Invalid Page"});
        body["asi"] = json!({"CoreFoundation": [
            "*** Terminating app due to uncaught exception 'NSRangeException', reason: \
             'cannot cut my secret plan'",
        ]});
        body["lastExceptionBacktrace"] = json!([{"imageIndex": 1, "imageOffset": 32}]);
        let found = find("tern-2026-12-26-100959.ips", &body).unwrap();
        assert_eq!(
            found.reason,
            "EXC_CRASH (SIGABRT), uncaught NSRangeException, ended by CODESIGNING: Invalid Page"
        );
        assert_eq!(found.backtrace.as_deref(), Some("   0: AGXMetalG16G 0x20"));
    }

    #[test]
    fn memory_running_out_is_told_with_how_much_tern_held() {
        let mut body = json!({
            "date": "2026-12-26 10:10:05.48 +0900",
            "memoryStatus": {"pageSize": 16384},
            "largestProcess": "tern",
            "processes": [
                {"pid": 1, "name": "another", "rpages": 9, "reason": "highwater"},
                {"pid": 4321, "name": "tern", "rpages": 786_432, "reason": "vm-pageshortage"},
            ],
        });
        let name = "JetsamEvent-2026-12-26-101005.ips";
        assert_eq!(
            find(name, &body),
            Some(SystemReport {
                reason: "ended to free memory (vm-pageshortage), while it held 12.0 GB".into(),
                for_memory: true,
                backtrace: None,
            })
        );
        // tern was open, and another program was ended.
        body["processes"][1]["reason"] = Value::Null;
        assert_eq!(find(name, &body), None);
    }

    #[test]
    fn another_runs_report_is_left_alone() {
        let name = "tern-2026-12-26-100959.ips";
        let with = |key: &str, value: Value| {
            let mut body = crash();
            body[key] = value;
            find(name, &body)
        };
        assert_eq!(with("pid", json!(4322)), None);
        assert_eq!(
            with("captureTime", json!("2026-12-25 10:09:59 +0900")),
            None
        );
        assert_eq!(with("captureTime", json!("yesterday")), None);
        assert_eq!(find("another-2026-12-26-100959.ips", &crash()), None);
        assert_eq!(find(name, &json!("not a report")), None);
        // What is missing leaves out only itself.
        let mut body = crash();
        for key in ["exception", "termination", "threads", "usedImages"] {
            body[key] = Value::Null;
        }
        let found = find(name, &body).unwrap();
        assert_eq!((found.reason.as_str(), found.backtrace), ("a crash", None));
    }
}
