//! The notice a continuation run carries when background work finished while the thread was idle
//! (`notification.ts`'s `backgroundWorkNotification`): which work it was and how it ended.

use serde_json::{Value, json};

/// What kind of work finished (`BackgroundWork["kind"]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkKind {
    Subagent,
    Command,
    Monitor,
    BackgroundTask,
}

impl WorkKind {
    fn nouns(self) -> (&'static str, &'static str) {
        match self {
            Self::Subagent => ("Subagent", "subagents"),
            Self::Command => ("Command", "commands"),
            Self::Monitor => ("Monitor", "monitors"),
            Self::BackgroundTask => ("Background task", "background tasks"),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Subagent => "subagent",
            Self::Command => "command",
            Self::Monitor => "monitor",
            Self::BackgroundTask => "background_task",
        }
    }
}

/// One piece of finished work (`BackgroundWorkReport`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub kind: WorkKind,
    pub label: Option<String>,
    /// `completed`, `failed`, `cancelled`, `updated` or `unknown`.
    pub outcome: &'static str,
    /// A subagent's child thread.
    pub child_thread_id: Option<String>,
    /// A command's exit code.
    pub exit_code: Option<i64>,
}

/// `LABEL_MAX_LENGTH`, in UTF-16 units.
const LABEL_MAX_LENGTH: usize = 80;

/// `reportLabel`: the label's first line, cut to 80 characters.
pub fn report_label(label: Option<&str>) -> Option<String> {
    let first_line = label?.trim().split('\n').next()?.trim();
    if first_line.is_empty() {
        return None;
    }
    let units: Vec<u16> = first_line.encode_utf16().collect();
    if units.len() <= LABEL_MAX_LENGTH {
        return Some(first_line.to_owned());
    }
    let mut end = LABEL_MAX_LENGTH - 1;
    // A cut through a surrogate pair keeps the pair out.
    if (0xd800..=0xdbff).contains(&units[end - 1]) && (0xdc00..=0xdfff).contains(&units[end]) {
        end -= 1;
    }
    Some(format!("{}…", String::from_utf16_lossy(&units[..end])))
}

fn outcome_verb(kind: WorkKind, outcome: &str) -> &'static str {
    match outcome {
        "failed" => "failed",
        "cancelled" => "was stopped",
        "updated" if kind == WorkKind::Monitor => "reported new output",
        "updated" => "updated",
        _ => "finished",
    }
}

fn combined_outcome(reports: &[Report]) -> &'static str {
    let has = |outcome: &str| reports.iter().any(|report| report.outcome == outcome);
    if has("failed") {
        "failed"
    } else if has("cancelled") {
        "cancelled"
    } else if !reports.is_empty() && reports.iter().all(|report| report.outcome == "completed") {
        "completed"
    } else if has("updated") {
        "updated"
    } else {
        "unknown"
    }
}

fn exit_suffix(report: &Report) -> String {
    match (report.kind, report.exit_code) {
        (WorkKind::Command, Some(code)) => format!(" (exit {code})"),
        _ => String::new(),
    }
}

fn named_report(report: &Report, capitalize: bool, verb: Option<&str>) -> String {
    let noun = report.kind.nouns().0;
    let noun = if capitalize {
        noun.to_owned()
    } else {
        noun.to_lowercase()
    };
    let named = match report_label(report.label.as_deref()) {
        Some(label) => format!("{noun} \"{label}\""),
        None => noun,
    };
    let verb = verb.map(|verb| format!(" {verb}")).unwrap_or_default();
    format!("{named}{verb}{}", exit_suffix(report))
}

const OUTCOME_GROUPS: [&str; 4] = ["failed", "cancelled", "updated", "completed"];

fn group_verb(group: &str, count: usize) -> &'static str {
    match group {
        "failed" => "failed",
        "cancelled" if count == 1 => "was stopped",
        "cancelled" => "were stopped",
        "updated" => "updated",
        _ => "finished",
    }
}

fn join_names(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

fn reports_summary(reports: &[Report]) -> String {
    let first = &reports[0];
    if reports.len() == 1 {
        let noun = first.kind.nouns().0;
        let label = report_label(first.label.as_deref())
            .map(|label| format!(" \"{label}\""))
            .unwrap_or_default();
        return format!(
            "{noun}{label} {}{}",
            outcome_verb(first.kind, first.outcome),
            exit_suffix(first)
        );
    }
    let groups: Vec<(&str, usize)> = OUTCOME_GROUPS
        .iter()
        .filter_map(|group| {
            let count = reports
                .iter()
                .filter(|report| {
                    let outcome = if report.outcome == "unknown" {
                        "completed"
                    } else {
                        report.outcome
                    };
                    outcome == *group
                })
                .count();
            (count > 0).then_some((*group, count))
        })
        .collect();
    let unlabeled = reports
        .iter()
        .all(|report| report_label(report.label.as_deref()).is_none());
    if reports.len() > 3 || unlabeled {
        let same_kind = reports.iter().all(|report| report.kind == first.kind);
        let (noun, nouns) = if same_kind {
            first.kind.nouns()
        } else {
            WorkKind::BackgroundTask.nouns()
        };
        let parts: Vec<String> = groups
            .iter()
            .enumerate()
            .map(|(index, (group, count))| {
                let named = if index == 0 {
                    format!(
                        " {}",
                        if *count == 1 {
                            noun.to_lowercase()
                        } else {
                            nouns.to_owned()
                        }
                    )
                } else {
                    String::new()
                };
                format!("{count}{named} {}", group_verb(group, *count))
            })
            .collect();
        return join_names(&parts);
    }
    if groups.len() > 1 {
        let parts: Vec<String> = reports
            .iter()
            .enumerate()
            .map(|(index, report)| {
                named_report(
                    report,
                    index == 0,
                    Some(outcome_verb(report.kind, report.outcome)),
                )
            })
            .collect();
        return join_names(&parts);
    }
    let parts: Vec<String> = reports
        .iter()
        .enumerate()
        .map(|(index, report)| named_report(report, index == 0, None))
        .collect();
    format!(
        "{} {}",
        join_names(&parts),
        group_verb(groups[0].0, reports.len())
    )
}

fn reports_source(reports: &[Report]) -> Value {
    let first = &reports[0];
    if reports.iter().any(|report| report.kind != first.kind) {
        return json!({ "kind": "background_task" });
    }
    match (first.kind, &first.child_thread_id) {
        (WorkKind::Subagent, Some(child)) if reports.len() == 1 => {
            json!({ "kind": "subagent", "childThreadId": child })
        }
        (kind, _) => json!({ "kind": kind.as_str() }),
    }
}

/// `backgroundWorkNotification`: the notice for `reports`, `None` when there are none.
pub fn background_work_notification(reports: &[Report]) -> Option<Value> {
    if reports.is_empty() {
        return None;
    }
    Some(json!({
        "source": reports_source(reports),
        "outcome": combined_outcome(reports),
        "summary": reports_summary(reports),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(kind: WorkKind, label: Option<&str>, outcome: &'static str) -> Report {
        Report {
            kind,
            label: label.map(str::to_owned),
            outcome,
            child_thread_id: None,
            exit_code: None,
        }
    }

    #[test]
    fn one_report_names_its_work_and_how_it_ended() {
        let mut command = report(WorkKind::Command, Some("npm test\nmore"), "failed");
        command.exit_code = Some(1);
        assert_eq!(
            background_work_notification(&[command]).unwrap(),
            json!({
                "source": { "kind": "command" },
                "outcome": "failed",
                "summary": "Command \"npm test\" failed (exit 1)",
            })
        );
        let mut subagent = report(WorkKind::Subagent, None, "cancelled");
        subagent.child_thread_id = Some("thread:subagent:1".into());
        assert_eq!(
            background_work_notification(&[subagent]).unwrap()["source"],
            json!({ "kind": "subagent", "childThreadId": "thread:subagent:1" })
        );
        assert_eq!(background_work_notification(&[]), None);
    }

    #[test]
    fn several_reports_are_grouped_by_how_they_ended() {
        let named = [
            report(WorkKind::Subagent, Some("Review"), "completed"),
            report(WorkKind::Subagent, Some("Tests"), "completed"),
        ];
        assert_eq!(
            background_work_notification(&named).unwrap()["summary"],
            "Subagent \"Review\" and subagent \"Tests\" finished"
        );
        let mixed = [
            report(WorkKind::Command, Some("build"), "failed"),
            report(WorkKind::Subagent, Some("Review"), "completed"),
        ];
        let notice = background_work_notification(&mixed).unwrap();
        assert_eq!(notice["source"], json!({ "kind": "background_task" }));
        assert_eq!(notice["outcome"], "failed");
        assert_eq!(
            notice["summary"],
            "Command \"build\" failed and subagent \"Review\" finished"
        );
        let unnamed = [
            report(WorkKind::Command, None, "completed"),
            report(WorkKind::Command, None, "cancelled"),
            report(WorkKind::Command, None, "cancelled"),
        ];
        assert_eq!(
            background_work_notification(&unnamed).unwrap()["summary"],
            "2 commands were stopped and 1 finished"
        );
    }

    #[test]
    fn a_long_label_is_cut_at_eighty_characters() {
        let long = "x".repeat(100);
        assert_eq!(
            report_label(Some(&long)),
            Some(format!("{}…", "x".repeat(79)))
        );
        assert_eq!(
            report_label(Some("  \n second\nthird")),
            Some("second".into())
        );
        assert_eq!(report_label(Some("   ")), None);
    }
}
