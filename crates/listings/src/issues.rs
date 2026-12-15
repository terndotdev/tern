//! The Issues page: what it asks the server for, and how it groups what
//! comes back.
//!
//! Ported from `IssuesPage.tsx` and `issueListPreferences.ts` in
//! `upstream/apps/web/src/components/issue/`.

use std::collections::{BTreeMap, HashSet};

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use tern_protocol::ids::ProjectId;
use tern_protocol::issue_list::{
    IssueInvolvement, IssueListEntry, IssueListInput, IssueListResult, IssueListSort,
    IssueListState, IssueRef,
};

use crate::query::issue_search;
use crate::read::ViewMode;

/// What the page shows: its menus and its search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuesQuery {
    pub state: IssueListState,
    pub involvement: IssueInvolvement,
    pub sort: IssueListSort,
    pub mode: ViewMode,
    /// One project, or every one.
    pub project: Option<ProjectId>,
    /// The search field as typed.
    pub search: String,
}

/// The page opens on the newest issues. Upstream opens on the last updated.
impl Default for IssuesQuery {
    fn default() -> Self {
        Self {
            state: IssueListState::default(),
            involvement: IssueInvolvement::default(),
            sort: IssueListSort::Created,
            mode: ViewMode::default(),
            project: None,
            search: String::new(),
        }
    }
}

impl IssuesQuery {
    /// The listing to ask for, carrying on from `cursors` when it loads more.
    pub fn input(&self, cursors: Option<BTreeMap<String, String>>) -> IssueListInput {
        let search = issue_search(&self.search);
        IssueListInput {
            state: self.state,
            involvement: Some(self.involvement),
            project_id: self.project.clone(),
            cursors,
            query: (!search.text.is_empty()).then_some(search.text),
            labels: search.labels,
            assignee: search.assignee,
            sort: Some(self.sort),
            ..IssueListInput::default()
        }
    }

    /// Whether anything narrows the list past its defaults.
    pub fn filtered(&self) -> bool {
        let search = issue_search(&self.search);
        self.state != IssueListState::Open
            || self.involvement != IssueInvolvement::All
            || self.project.is_some()
            || !search.labels.is_empty()
            || search.assignee.is_some()
    }
}

/// Names an issue across hosts and repositories.
pub type Key = (String, String, String);

pub fn key(entry: &IssueListEntry) -> Key {
    (
        entry.host.to_ascii_lowercase(),
        entry.scope.to_ascii_lowercase(),
        entry.key.clone(),
    )
}

/// The reference the detail reads `entry` by.
pub fn reference(entry: &IssueListEntry) -> IssueRef {
    IssueRef {
        project_id: entry.project_id.clone(),
        tracker: entry.tracker.clone(),
        host: Some(entry.host.clone()),
        scope: entry.scope.clone(),
        key: entry.key.clone(),
    }
}

/// An issue's milestone as its row and its detail name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MilestoneMark {
    /// The milestone's title as GitHub has it, such as `1.20261212.0`,
    /// never shortened.
    pub title: String,
    /// The day it is due, when it has one.
    pub due: Option<Due>,
}

/// The day a milestone is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Due {
    pub date: Date,
    /// Whether it falls in `today`'s year, so the year can be left out.
    pub this_year: bool,
}

/// The milestone `entry` is in, `None` when it is in none or the server is
/// older than the field. GitHub keeps a due date as that day's midnight in
/// UTC, so the day is read in UTC: read in the local zone, a user west of
/// UTC would see the day before. A due date that does not parse is left out
/// rather than shown wrong.
pub fn milestone(entry: &IssueListEntry, today: Date) -> Option<MilestoneMark> {
    let milestone = entry.milestone.as_ref()?;
    if milestone.title.trim().is_empty() {
        return None;
    }
    let due = milestone
        .due_on
        .as_deref()
        .and_then(|due| due.parse::<Timestamp>().ok())
        .map(|due| {
            let date = due.to_zoned_datetime(TimeZone::UTC).date();
            Due {
                date,
                this_year: date.year() == today.year(),
            }
        });
    Some(MilestoneMark {
        title: milestone.title.clone(),
        due,
    })
}

/// The date `entry` is listed by under `sort`, which its row also shows the
/// age of, as GitHub does: when it was opened under newest created, its last
/// update otherwise.
pub fn listed_at(entry: &IssueListEntry, sort: IssueListSort) -> &str {
    match sort {
        IssueListSort::Updated => &entry.updated_at,
        IssueListSort::Created => &entry.created_at,
    }
}

/// The issues read so far.
#[derive(Debug, Clone, Default)]
pub struct Issues {
    pub result: Option<IssueListResult>,
}

impl Issues {
    /// Takes a listing in: the first page in place of what was read, a next
    /// page after it, each issue once.
    pub fn take(&mut self, result: IssueListResult, more: bool) {
        match (&mut self.result, more) {
            (Some(held), true) => {
                let known: HashSet<Key> = held.entries.iter().map(key).collect();
                held.entries.extend(
                    result
                        .entries
                        .into_iter()
                        .filter(|entry| !known.contains(&key(entry))),
                );
                held.errors.extend(result.errors);
                held.viewers.extend(result.viewers);
                held.next_cursors = result.next_cursors;
            }
            _ => self.result = Some(result),
        }
    }

    pub fn entries(&self) -> &[IssueListEntry] {
        self.result.as_ref().map_or(&[], |result| &result.entries)
    }

    /// Whether the server has more past what was read.
    pub fn has_more(&self) -> bool {
        self.result
            .as_ref()
            .is_some_and(|result| !result.next_cursors.is_empty())
    }

    /// The rows as the page shows them: by project, the projects by title,
    /// or one list, each newest first by the sort asked for.
    pub fn groups(&self, query: &IssuesQuery) -> Vec<(Option<String>, Vec<IssueListEntry>)> {
        let mut rows = self.entries().to_vec();
        rows.sort_by(|a, b| listed_at(b, query.sort).cmp(listed_at(a, query.sort)));
        match query.mode {
            ViewMode::List => vec![(None, rows)],
            ViewMode::Grouped => {
                let mut groups: BTreeMap<(String, String), Vec<IssueListEntry>> = BTreeMap::new();
                for row in rows {
                    groups
                        .entry((row.project_title.to_lowercase(), row.project_id.to_string()))
                        .or_default()
                        .push(row);
                }
                groups
                    .into_values()
                    .map(|rows| (Some(rows[0].project_title.clone()), rows))
                    .collect()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    #[test]
    fn grouped_issues_sit_under_their_project_by_title() {
        let mut issues = Issues::default();
        issues.take(testing::issues(), false);
        let groups = issues.groups(&IssuesQuery::default());
        let shape: Vec<(Option<&str>, Vec<&str>)> = groups
            .iter()
            .map(|(title, rows)| {
                (
                    title.as_deref(),
                    rows.iter().map(|row| row.key.as_str()).collect(),
                )
            })
            .collect();
        assert_eq!(
            shape,
            [
                (Some("demo"), vec!["7"]),
                (Some("tern"), vec!["636", "620", "590"]),
            ]
        );
    }

    #[test]
    fn the_sort_orders_by_the_date_it_names() {
        let mut issues = Issues::default();
        issues.take(testing::issues(), false);
        let query = IssuesQuery {
            mode: ViewMode::List,
            sort: IssueListSort::Created,
            ..IssuesQuery::default()
        };
        let keys: Vec<String> = issues.groups(&query)[0]
            .1
            .iter()
            .map(|row| row.key.clone())
            .collect();
        assert_eq!(keys, ["7", "636", "620", "590"]);
    }

    #[test]
    fn the_page_opens_on_the_newest_issues() {
        let query = IssuesQuery::default();
        assert_eq!(query.input(None).sort, Some(IssueListSort::Created));
        assert!(!query.filtered());
    }

    #[test]
    fn a_row_is_dated_by_what_the_list_is_sorted_on() {
        let rows = testing::issues().entries;
        let row = rows
            .iter()
            .find(|row| row.created_at != row.updated_at)
            .unwrap();
        assert_eq!(listed_at(row, IssueListSort::Created), row.created_at);
        assert_eq!(listed_at(row, IssueListSort::Updated), row.updated_at);
    }

    #[test]
    fn a_milestone_reads_with_its_title_as_is_and_its_day_in_utc() {
        let rows = testing::issues().entries;
        let row = |key: &str| rows.iter().find(|row| row.key == key).unwrap();
        let today = jiff::civil::date(2026, 12, 12);
        assert_eq!(
            milestone(row("636"), today),
            Some(MilestoneMark {
                title: "1.20261212.0".into(),
                due: Some(Due {
                    date: jiff::civil::date(2026, 12, 12),
                    this_year: true,
                }),
            })
        );
        assert_eq!(
            milestone(row("620"), today),
            Some(MilestoneMark {
                title: "Backlog".into(),
                due: None,
            })
        );
        assert_eq!(milestone(row("590"), today), None);
        let next_year = jiff::civil::date(2027, 1, 2);
        assert_eq!(
            milestone(row("636"), next_year).and_then(|mark| mark.due),
            Some(Due {
                date: jiff::civil::date(2026, 12, 12),
                this_year: false,
            })
        );
    }

    #[test]
    fn typed_labels_and_assignee_go_out_as_filters() {
        let query = IssuesQuery {
            search: "label:bug assignee:me slow start".into(),
            ..IssuesQuery::default()
        };
        let input = query.input(None);
        assert_eq!(input.labels, ["bug"]);
        assert_eq!(input.assignee.as_deref(), Some("me"));
        assert_eq!(input.query.as_deref(), Some("slow start"));
        assert!(query.filtered());
    }
}
