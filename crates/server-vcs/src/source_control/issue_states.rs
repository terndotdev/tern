//! Where several issues stand, read with one request for each repository.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{Value, json};
use tern_server_store::db::Database;

use super::github::Error;
use super::issue_detail::issue_url;
use super::issue_list::state;
use super::repository::{Reads, Repository};

impl Reads {
    /// The state of each issue of `urls`, as `issues.list` names it, by its address. One that is
    /// not in a repository of the `project`, or that GitHub does not show, is left out.
    pub(super) async fn issue_states(
        &self,
        db: &Arc<Database>,
        project: &str,
        urls: Vec<String>,
    ) -> HashMap<String, Value> {
        let mut repositories: HashMap<Repository, Vec<(u64, String)>> = HashMap::new();
        for url in urls {
            if let Some((repository, number)) = issue_url(&url) {
                let issues = repositories.entry(repository).or_default();
                issues.push((number, url));
            }
        }
        let mut states = HashMap::new();
        for (named, issues) in repositories {
            let scope = format!("{}/{}", named.owner, named.name);
            let host = Some(named.host.as_str());
            let Ok(repository) = self.route(db, project, &scope, host, false).await else {
                continue;
            };
            let all: Vec<u64> = issues.iter().map(|(number, _)| *number).collect();
            let read = match self.read_states(&repository, &all).await {
                // GitHub answers for none of them when one is gone.
                Err(Error::NotFound) if all.len() > 1 => {
                    let mut read = HashMap::new();
                    for number in all {
                        let one = self.read_states(&repository, &[number]).await;
                        read.extend(one.unwrap_or_default());
                    }
                    read
                }
                Ok(read) => read,
                Err(error) => {
                    tracing::debug!(%scope, ?error, "linked issues were not read");
                    continue;
                }
            };
            states.extend(issues.into_iter().filter_map(|(number, url)| {
                let state = read.get(&number)?;
                Some((url, state.clone()))
            }));
        }
        states
    }

    async fn read_states(
        &self,
        repository: &Repository,
        numbers: &[u64],
    ) -> Result<HashMap<u64, Value>, Error> {
        let variables = json!({ "owner": repository.owner, "name": repository.name });
        let query = query(numbers);
        let response = self
            .client
            .graphql(&repository.host, &query, variables)
            .await?;
        let read = &response.body["data"]["repository"];
        let states = numbers.iter();
        Ok(states
            .filter_map(|number| Some((*number, state(&read[alias(*number)])?)))
            .collect())
    }
}

fn alias(number: u64) -> String {
    format!("issue{number}")
}

fn query(numbers: &[u64]) -> String {
    let issues: String = numbers
        .iter()
        .map(|number| {
            let alias = alias(*number);
            format!(" {alias}:issue(number:{number}){{state stateReason}}")
        })
        .collect();
    format!(
        "query IssueStates($owner:String!,$name:String!){{\
         repository(owner:$owner name:$name){{{issues}}}}}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_request_reads_every_issue_of_a_repository() {
        assert_eq!(
            query(&[12, 7]),
            "query IssueStates($owner:String!,$name:String!){\
             repository(owner:$owner name:$name){ \
             issue12:issue(number:12){state stateReason} \
             issue7:issue(number:7){state stateReason}}}"
        );
    }
}
