//! The reports kept on this computer, a file each in the reports' folder.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::report::Report;
use crate::system_reports::SystemReports;

/// How many reports are kept, the latest ones, read or not.
const KEPT: usize = 20;

fn path(folder: &Path, id: &str) -> PathBuf {
    folder.join(format!("report-{id}.json"))
}

/// The ids of the reports in `folder`, the latest first: an id starts with the
/// time its run ended.
fn ids(folder: &Path) -> io::Result<Vec<String>> {
    let mut ids = Vec::new();
    for entry in fs::read_dir(folder)? {
        let name = entry?.file_name();
        let id = name
            .to_str()
            .and_then(|name| name.strip_prefix("report-")?.strip_suffix(".json"));
        ids.extend(id.map(str::to_owned));
    }
    ids.sort_unstable_by(|a, b| b.cmp(a));
    Ok(ids)
}

fn read(folder: &Path, id: &str) -> io::Result<Report> {
    let mut report: Report = serde_json::from_slice(&fs::read(path(folder, id))?)?;
    report.id = id.to_owned();
    Ok(report)
}

/// Keeps `report`, and lets go of the oldest ones past [`KEPT`].
pub(crate) fn add(folder: &Path, report: &Report) -> io::Result<()> {
    write_whole(
        &path(folder, &report.id),
        &serde_json::to_vec_pretty(report)?,
    )?;
    for id in ids(folder)?.iter().skip(KEPT) {
        // One that stays now goes with the next report.
        let _ = fs::remove_file(path(folder, id));
    }
    Ok(())
}

/// The reports in `folder` nobody read yet, the latest first. One that cannot
/// be read, such as a newer tern's, is left alone.
pub fn unread(folder: &Path) -> Vec<Report> {
    ids(folder)
        .unwrap_or_default()
        .iter()
        .filter_map(|id| read(folder, id).ok())
        .filter(|report| !report.read)
        .collect()
}

/// Remembers that the user saw these reports, or put them away, so the next
/// launch does not bring them up again. One that fails does not keep the
/// others back.
pub fn mark_read(folder: &Path, ids: &[String]) -> io::Result<()> {
    let mark = |id: &String| {
        let mut report = read(folder, id)?;
        report.read = true;
        write_whole(&path(folder, id), &serde_json::to_vec_pretty(&report)?)
    };
    ids.iter().map(mark).fold(Ok(()), io::Result::and)
}

/// Adds what the system wrote about each of `reports`, as the user opens them,
/// and remembers that they saw them. It is looked for this late because the
/// system may still be writing when tern starts again. One that fails does not
/// keep the others back.
pub fn complete(folder: &Path, system: &SystemReports, reports: &mut [Report]) -> io::Result<()> {
    let complete = |report: &mut Report| {
        report.complete(system);
        report.read = true;
        write_whole(
            &path(folder, &report.id),
            &serde_json::to_vec_pretty(report)?,
        )
    };
    reports
        .iter_mut()
        .map(complete)
        .fold(Ok(()), io::Result::and)
}

/// Writes `path` beside itself, then renames it over, so a run that ends in
/// the middle leaves the last whole file.
pub(crate) fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let partial = path.with_extension("json.partial");
    fs::write(&partial, bytes)?;
    fs::rename(partial, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    #[test]
    fn a_report_comes_back_until_it_is_read() {
        let folder = tempfile::tempdir().unwrap();
        let reports = testing::unread();
        for report in &reports {
            add(folder.path(), report).unwrap();
        }
        fs::write(
            path(folder.path(), "9-newer"),
            "{\"cause\":{\"kind\":\"alien\"}}",
        )
        .unwrap();
        assert_eq!(unread(folder.path()), reports);
        mark_read(folder.path(), &[reports[0].id.clone()]).unwrap();
        assert_eq!(unread(folder.path()), reports[1..]);
    }

    #[test]
    fn only_the_latest_reports_are_kept() {
        let folder = tempfile::tempdir().unwrap();
        for day in 0..KEPT + 5 {
            let mut report = testing::unread().remove(0);
            report.id = format!("202612{day:02}");
            add(folder.path(), &report).unwrap();
        }
        let kept = ids(folder.path()).unwrap();
        assert_eq!((kept.len(), kept[0].as_str()), (KEPT, "20261224"));
        assert_eq!(kept.last().unwrap(), "20261205");
    }

    #[test]
    fn a_folder_that_is_not_there_holds_no_reports() {
        assert_eq!(unread(Path::new("/no/such/folder")), []);
    }
}
