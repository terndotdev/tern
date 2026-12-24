//! Moving tern to another computer (`docs/backup.md`), GPUI-free: what the
//! user chose to export or import ([`Choice`]), and what a backup file they
//! opened would change here, with the folders they moved and the files they
//! agreed to replace ([`Import`]). The server does the work.

mod import;
#[cfg(any(test, feature = "testing"))]
pub mod testing;

use std::collections::BTreeSet;

use tern_core::RpcError;
use tern_protocol::backup::{
    BACKUP_ERROR, BackupAgent, BackupError, BackupSection, BackupSize, BackupSurvey,
};

pub use import::{Import, Project};

/// What a backup file's name ends in.
pub const EXTENSION: &str = "tern-backup";

/// A part the user takes along or leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Part {
    Section(BackupSection),
    /// An AI CLI's own configuration folder.
    Agent(BackupAgent),
}

/// The parts the user chose.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choice(BTreeSet<Part>);

impl Choice {
    /// All of tern's own `sections`. A CLI's configuration goes along only
    /// once the user says so.
    pub fn of(sections: impl IntoIterator<Item = BackupSection>) -> Self {
        Self(sections.into_iter().map(Part::Section).collect())
    }

    pub fn has(&self, part: Part) -> bool {
        self.0.contains(&part)
    }

    pub fn set(&mut self, part: Part, on: bool) {
        if on {
            self.0.insert(part);
        } else {
            self.0.remove(&part);
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn sections(&self) -> Vec<BackupSection> {
        let section = |part: &Part| match part {
            Part::Section(section) => Some(*section),
            Part::Agent(_) => None,
        };
        self.0.iter().filter_map(section).collect()
    }

    pub fn agents(&self) -> Vec<BackupAgent> {
        let agent = |part: &Part| match part {
            Part::Agent(agent) => Some(*agent),
            Part::Section(_) => None,
        };
        self.0.iter().filter_map(agent).collect()
    }
}

/// The parts this computer has to export, with how much each comes to.
pub fn parts(survey: &BackupSurvey) -> Vec<(Part, BackupSize)> {
    let sections = (survey.sections.iter()).map(|size| (Part::Section(size.section), size.size));
    let agents = (survey.agents.iter()).map(|size| (Part::Agent(size.agent), size.size));
    sections.chain(agents).collect()
}

/// `bytes` as the section shows them: "12 KB", "3.4 MB", "1.2 GB".
pub fn size(bytes: u64) -> String {
    const STEP: f64 = 1024.;
    let kilobytes = bytes.div_ceil(1024);
    // The unit is picked after rounding, so 1023.97 MB reads "1.0 GB".
    let megabytes = (bytes as f64 / (STEP * STEP) * 10.).round() / 10.;
    if kilobytes < 1024 {
        format!("{kilobytes} KB")
    } else if megabytes < STEP {
        format!("{megabytes:.1} MB")
    } else {
        format!("{:.1} GB", bytes as f64 / (STEP * STEP * STEP))
    }
}

/// Why the server refused, when it said so.
pub fn refusal(error: &RpcError) -> Option<BackupError> {
    let RpcError::Failed(value) = error else {
        return None;
    };
    let error: BackupError = serde_json::from_value(value.clone()).ok()?;
    (error.tag == BACKUP_ERROR).then_some(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cli_goes_along_only_when_the_user_says_so() {
        let survey = testing::survey();
        let mut choice = Choice::of(survey.sections.iter().map(|size| size.section));
        assert_eq!(choice.sections().len(), 3);
        assert_eq!(choice.agents(), []);
        choice.set(Part::Agent(BackupAgent::Codex), true);
        choice.set(Part::Section(BackupSection::Chats), false);
        assert_eq!(choice.agents(), [BackupAgent::Codex]);
        assert_eq!(
            choice.sections(),
            [BackupSection::App, BackupSection::Server]
        );
        for (part, _) in parts(&survey) {
            choice.set(part, false);
        }
        assert!(choice.is_empty());
    }

    #[test]
    fn a_size_has_the_unit_it_is_rounded_to() {
        const MB: u64 = 1024 * 1024;
        for (bytes, shown) in [
            (0, "0 KB"),
            (1, "1 KB"),
            (MB - 1, "1.0 MB"),
            (3 * MB + MB / 2, "3.5 MB"),
            (1024 * MB - 1, "1.0 GB"),
            (1536 * MB, "1.5 GB"),
        ] {
            assert_eq!(size(bytes), shown, "{bytes}");
        }
    }
}
