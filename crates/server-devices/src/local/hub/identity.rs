//! Decisions shared by the Windows restart path and its process fixtures.

use std::ffi::OsString;
use std::path::Path;

use super::{Record, hub_args};

pub(super) fn matches(record: &Record, args: &[OsString]) -> bool {
    let Some((program, args)) = args.split_first() else {
        return false;
    };
    let port = record.port.to_string();
    record.port != 0
        && record.pid != 0
        && record.pid != std::process::id()
        && Path::new(program)
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("node.exe"))
        && record
            .entry_path
            .ends_with("node_modules/expo-device-hub/dist/server/cli.mjs")
        && args == hub_args(&record.entry_path, &port, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_recorded_hub_matches_among_processes_with_the_same_name() {
        let mut record = Record {
            pid: 42,
            port: 41000,
            entry_path: "test folder/tools/expo-device-hub/0.26.1/node_modules/expo-device-hub/dist/server/cli.mjs".into(),
            #[cfg(windows)]
            started: Some(1),
            #[cfg(windows)]
            owner: Some(2),
        };
        let args: Vec<OsString> = [
            "Program Files/node.exe",
            record.entry_path.to_str().unwrap(),
            "--port",
            "41000",
            "--host",
            "127.0.0.1",
            "--require-token",
            "--hide-sidebar",
            "--hide-boot-device",
            "--platform",
            "android",
        ]
        .into_iter()
        .map(Into::into)
        .collect();
        assert!(matches(&record, &args));
        for (index, replacement) in [
            (0, "not-node.exe"),
            (1, "other/cli.mjs"),
            (3, "41001"),
            (5, "0.0.0.0"),
            (6, "--require-token-fake"),
            (10, "ios"),
        ] {
            let mut other = args.clone();
            other[index] = replacement.into();
            assert!(!matches(&record, &other));
        }
        let mut extra = args.clone();
        extra.push("extra".into());
        assert!(!matches(&record, &extra));
        assert!(!matches(&record, &args[..6]));
        record.pid = std::process::id();
        assert!(!matches(&record, &args));
    }
}
