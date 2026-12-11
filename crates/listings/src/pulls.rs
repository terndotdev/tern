//! The Pull Requests page: what it asks the server for, and how it orders
//! and groups what comes back.
//!
//! Ported from `pullRequestList.logic.ts` and `pullRequestListOptions.ts`
//! in `upstream/apps/web/src/components/pullRequest/`: the sorts, the groups
//! by involvement and the line counts read after the list.

use std::collections::HashMap;

use tern_protocol::ids::ProjectId;
use tern_protocol::pull_request::{ChecksState, PullRequestRef, PullRequestState, ReviewDecision};
use tern_protocol::pull_request_list::{
    LIST_STATS_LIMIT, Mergeability, PullRequestInvolvement, PullRequestListEntry,
    PullRequestListInput, PullRequestListResult, PullRequestListState, PullRequestListStatsResult,
};

use crate::query::pull_search;
use crate::read::ViewMode;

/// Upstream's `SORT_OPTIONS`, in its order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sort {
    /// Approved with passing checks first, conflicts last.
    Ready,
    /// What waits on the viewer first, in their own pull requests and in
    /// those they review.
    Blocked,
    #[default]
    Updated,
    Newest,
    Oldest,
    Largest,
    Smallest,
}

impl Sort {
    pub const ALL: [Sort; 7] = [
        Self::Ready,
        Self::Blocked,
        Self::Updated,
        Self::Newest,
        Self::Oldest,
        Self::Largest,
        Self::Smallest,
    ];
}

/// What the page shows: its menus and its search.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PullsQuery {
    pub state: PullRequestListState,
    pub involvement: PullRequestInvolvement,
    pub sort: Sort,
    pub mode: ViewMode,
    /// One project, or every one.
    pub project: Option<ProjectId>,
    /// The search field as typed.
    pub search: String,
}

impl PullsQuery {
    /// The listing to ask for, carrying on from `cursors` when it loads more.
    pub fn input(
        &self,
        cursors: Option<std::collections::BTreeMap<String, String>>,
    ) -> PullRequestListInput {
        let search = pull_search(&self.search);
        PullRequestListInput {
            state: self.state,
            involvement: Some(self.involvement),
            filters: (!search.filters.is_empty()).then_some(search.filters),
            project_id: self.project.clone(),
            cursors,
            query: (!search.text.is_empty()).then_some(search.text),
            ..PullRequestListInput::default()
        }
    }

    /// Whether anything narrows the list past its defaults, so an empty one
    /// says to widen the filters rather than that there are none.
    pub fn filtered(&self) -> bool {
        self.state != PullRequestListState::Open
            || self.involvement != PullRequestInvolvement::All
            || self.project.is_some()
            || !pull_search(&self.search).filters.is_empty()
    }
}

/// Which group a pull request falls in, upstream's `PullRequestGroupKey`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Authored,
    ReviewRequested,
    Others,
    /// The flat list's one group, with no heading.
    All,
}

/// Names a pull request across hosts and repositories.
pub type Key = (String, String, u64);

pub fn key(entry: &PullRequestListEntry) -> Key {
    (
        entry.host.to_ascii_lowercase(),
        entry.repository.to_ascii_lowercase(),
        entry.number,
    )
}

/// The pull requests read so far, with the line counts read after them.
#[derive(Debug, Clone, Default)]
pub struct Pulls {
    pub result: Option<PullRequestListResult>,
    stats: HashMap<Key, (u64, u64)>,
}

impl Pulls {
    /// Takes a listing in: the first page in place of what was read, a next
    /// page after it, each pull request once.
    pub fn take(&mut self, result: PullRequestListResult, more: bool) {
        match (&mut self.result, more) {
            (Some(held), true) => {
                let known: std::collections::HashSet<Key> = held.entries.iter().map(key).collect();
                held.entries.extend(
                    result
                        .entries
                        .into_iter()
                        .filter(|entry| !known.contains(&key(entry))),
                );
                held.errors.extend(result.errors);
                held.viewers.extend(result.viewers);
                held.truncated = result.truncated;
                held.next_cursors = result.next_cursors;
            }
            _ => self.result = Some(result),
        }
    }

    /// The pull requests whose line counts are not read yet, at most as
    /// many as one call takes.
    pub fn stats_wanted(&self) -> Vec<PullRequestRef> {
        self.entries()
            .iter()
            .filter(|entry| entry.additions == 0 && entry.deletions == 0)
            .filter(|entry| !self.stats.contains_key(&key(entry)))
            .take(LIST_STATS_LIMIT)
            .map(|entry| PullRequestRef {
                project_id: entry.project_id.clone(),
                host: Some(entry.host.clone()),
                repository: entry.repository.clone(),
                number: entry.number,
            })
            .collect()
    }

    /// Takes line counts in. Those asked for and not sent are kept as
    /// unknown, so they are not asked for again.
    pub fn take_stats(&mut self, asked: &[PullRequestRef], result: PullRequestListStatsResult) {
        for reference in asked {
            let host = reference
                .host
                .clone()
                .unwrap_or_default()
                .to_ascii_lowercase();
            self.stats
                .entry((
                    host,
                    reference.repository.to_ascii_lowercase(),
                    reference.number,
                ))
                .or_insert((0, 0));
        }
        for stat in result.stats {
            let host = stat.host.unwrap_or_default().to_ascii_lowercase();
            self.stats.insert(
                (host, stat.repository.to_ascii_lowercase(), stat.number),
                (stat.additions, stat.deletions),
            );
        }
    }

    pub fn entries(&self) -> &[PullRequestListEntry] {
        self.result.as_ref().map_or(&[], |result| &result.entries)
    }

    /// `entry` with its line counts, once read.
    pub fn with_stats(&self, entry: &PullRequestListEntry) -> PullRequestListEntry {
        let mut entry = entry.clone();
        if let Some((additions, deletions)) = self.stats.get(&key(&entry))
            && entry.additions == 0
            && entry.deletions == 0
        {
            entry.additions = *additions;
            entry.deletions = *deletions;
        }
        entry
    }

    /// The rows as the page shows them, in their groups and order.
    pub fn groups(&self, query: &PullsQuery) -> Vec<(Group, Vec<PullRequestListEntry>)> {
        let viewers = self.result.as_ref().map(|result| &result.viewers);
        let authored = |entry: &PullRequestListEntry| {
            let viewer = viewers.and_then(|viewers| viewers.get(&entry.host));
            entry
                .author
                .as_ref()
                .zip(viewer)
                .is_some_and(|(author, viewer)| author.login.eq_ignore_ascii_case(viewer))
        };
        let rows: Vec<PullRequestListEntry> = self
            .entries()
            .iter()
            .map(|entry| self.with_stats(entry))
            .collect();
        let mut groups: Vec<(Group, Vec<PullRequestListEntry>)> = match query.mode {
            ViewMode::List => vec![(Group::All, rows)],
            ViewMode::Grouped => {
                let mut buckets = [
                    (Group::Authored, Vec::new()),
                    (Group::ReviewRequested, Vec::new()),
                    (Group::Others, Vec::new()),
                ];
                for row in rows {
                    let at = if authored(&row) {
                        0
                    } else if row.viewer_review_requested {
                        1
                    } else {
                        2
                    };
                    buckets[at].1.push(row);
                }
                buckets
                    .into_iter()
                    .filter(|(_, rows)| !rows.is_empty())
                    .collect()
            }
        };
        let searching = !pull_search(&query.search).text.is_empty();
        for (group, rows) in &mut groups {
            sort(rows, query.sort, *group, query.involvement, searching);
        }
        groups
    }
}

fn recency(left: &PullRequestListEntry, right: &PullRequestListEntry) -> std::cmp::Ordering {
    right.updated_at.cmp(&left.updated_at)
}

fn size(entry: &PullRequestListEntry) -> u64 {
    entry.additions + entry.deletions
}

/// Sorts a group's rows as upstream's `sortPullRequestGroups`: readiness and
/// what is blocked keep the host's order while a search ranks the rows.
fn sort(
    rows: &mut [PullRequestListEntry],
    by: Sort,
    group: Group,
    involvement: PullRequestInvolvement,
    searching: bool,
) {
    let open = |entry: &PullRequestListEntry| entry.state == PullRequestState::Open;
    let passing = |entry: &PullRequestListEntry| entry.checks_state == Some(ChecksState::Passing);
    match by {
        Sort::Updated => rows.sort_by(recency),
        Sort::Ready if !searching => rows.sort_by(|left, right| {
            let tier = |entry: &PullRequestListEntry| {
                if entry.mergeability == Mergeability::Conflicting {
                    4
                } else if !open(entry) {
                    3
                } else if entry.is_draft {
                    2
                } else if passing(entry) && entry.review_decision == Some(ReviewDecision::Approved)
                {
                    0
                } else if passing(entry) {
                    1
                } else {
                    2
                }
            };
            tier(left)
                .cmp(&tier(right))
                .then_with(|| (size(right) > 0).cmp(&(size(left) > 0)))
                .then_with(|| size(left).cmp(&size(right)))
                .then_with(|| recency(left, right))
        }),
        Sort::Blocked if !searching => {
            let role = match group {
                Group::Authored => PullRequestInvolvement::Authored,
                Group::ReviewRequested => PullRequestInvolvement::Reviewing,
                Group::Others | Group::All => involvement,
            };
            let tier = |entry: &PullRequestListEntry| match role {
                PullRequestInvolvement::All => 0,
                PullRequestInvolvement::Reviewing => u8::from(!open(entry)),
                PullRequestInvolvement::Authored => {
                    if !open(entry) {
                        6
                    } else if entry.mergeability == Mergeability::Conflicting {
                        0
                    } else if entry.review_decision == Some(ReviewDecision::ChangesRequested) {
                        1
                    } else if entry.checks_state == Some(ChecksState::Failing) {
                        2
                    } else if entry.is_draft {
                        3
                    } else if passing(entry)
                        && entry.review_decision == Some(ReviewDecision::Approved)
                    {
                        5
                    } else {
                        4
                    }
                }
            };
            rows.sort_by(|left, right| {
                tier(left)
                    .cmp(&tier(right))
                    .then_with(|| recency(left, right))
            });
        }
        Sort::Ready | Sort::Blocked => {}
        Sort::Newest | Sort::Oldest => rows.sort_by(|left, right| {
            let created = left.created_at.cmp(&right.created_at);
            let created = if by == Sort::Newest {
                created.reverse()
            } else {
                created
            };
            created.then_with(|| recency(left, right))
        }),
        Sort::Largest | Sort::Smallest => rows.sort_by(|left, right| {
            let sized = size(left).cmp(&size(right));
            let sized = if by == Sort::Largest {
                sized.reverse()
            } else {
                sized
            };
            (size(right) > 0)
                .cmp(&(size(left) > 0))
                .then(sized)
                .then_with(|| recency(left, right))
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    fn numbers(groups: &[(Group, Vec<PullRequestListEntry>)]) -> Vec<(Group, Vec<u64>)> {
        groups
            .iter()
            .map(|(group, rows)| (*group, rows.iter().map(|row| row.number).collect()))
            .collect()
    }

    #[test]
    fn grouped_rows_put_the_viewers_own_first_then_those_waiting_on_their_review() {
        let mut pulls = Pulls::default();
        pulls.take(testing::pull_requests(), false);
        let groups = pulls.groups(&PullsQuery::default());
        assert_eq!(
            numbers(&groups),
            [
                (Group::Authored, vec![640, 612]),
                (Group::ReviewRequested, vec![633]),
                (Group::Others, vec![41, 598]),
            ]
        );
        let flat = pulls.groups(&PullsQuery {
            mode: ViewMode::List,
            ..PullsQuery::default()
        });
        assert_eq!(numbers(&flat), [(Group::All, vec![640, 633, 41, 612, 598])]);
    }

    #[test]
    fn readiness_puts_approved_and_passing_first_and_conflicts_last() {
        let mut pulls = Pulls::default();
        pulls.take(testing::pull_requests(), false);
        let groups = pulls.groups(&PullsQuery {
            mode: ViewMode::List,
            sort: Sort::Ready,
            ..PullsQuery::default()
        });
        assert_eq!(
            numbers(&groups),
            [(Group::All, vec![633, 640, 41, 598, 612])]
        );
    }

    #[test]
    fn line_counts_read_later_size_the_rows_and_are_not_asked_for_twice() {
        let mut pulls = Pulls::default();
        pulls.take(testing::pull_requests(), false);
        let asked = pulls.stats_wanted();
        assert_eq!(asked.len(), 5);
        pulls.take_stats(&asked, testing::stats(&[(612, 900, 10), (41, 3, 1)]));
        assert!(pulls.stats_wanted().is_empty());
        let groups = pulls.groups(&PullsQuery {
            mode: ViewMode::List,
            sort: Sort::Largest,
            ..PullsQuery::default()
        });
        assert_eq!(numbers(&groups)[0].1[..2], [612, 41]);
    }

    #[test]
    fn a_next_page_adds_only_pull_requests_not_listed_yet() {
        let mut pulls = Pulls::default();
        pulls.take(testing::pull_requests(), false);
        let mut next = testing::pull_requests();
        next.entries.truncate(1);
        next.truncated = false;
        pulls.take(next, true);
        assert_eq!(pulls.entries().len(), 5);
        assert!(!pulls.result.as_ref().unwrap().truncated);
    }

    #[test]
    fn typed_qualifiers_become_filters_and_count_as_filtering() {
        let query = PullsQuery {
            search: "label:bug flaky".into(),
            ..PullsQuery::default()
        };
        let input = query.input(None);
        assert_eq!(input.query.as_deref(), Some("flaky"));
        assert_eq!(input.filters.unwrap().labels, vec![vec!["bug".to_owned()]]);
        assert!(query.filtered());
        assert!(!PullsQuery::default().filtered());
    }
}
