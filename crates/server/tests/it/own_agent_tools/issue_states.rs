//! A graph says where the issues and pull requests linked to its threads stand.

use tern_protocol::issue_list::IssueStateCategory;

use super::super::coordination::Follower;
use super::super::delegated_wait::delegate;
use super::super::interrupt::wait_run;
use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn a_graph_says_where_the_issues_and_pull_requests_of_its_threads_stand() -> TestResult {
    let base = tempfile::tempdir()?;
    let (own, address, mut socket, forge) = setup(base.path(), None).await?;
    let mut client = live_agent(&own, &address, &mut socket).await?;
    let run = wait_run(&own, THREAD, 1, "running").await?;
    delegate(&own, &run, "child").await?;
    let mut follower = Follower::open(&address).await?;
    let graph = follower.until(THREAD, |_| true).await?;
    assert!(graph.threads[0].issues.is_empty());

    let url = forge.url("acme/demo/issues/7");
    let linked = client
        .invoke("link_issue", json!({ "url": url }), &[])
        .await?;
    assert_eq!(success(&linked)["alreadyLinked"], false);
    // The link shows at once, and where the issue stands once GitHub said.
    let linked = |state: bool| {
        move |graph: &tern_protocol::coordination::CoordinationGraph| {
            let issue = graph.threads[0].issues.first();
            issue.is_some_and(|issue| !state || issue.state.is_some())
        }
    };
    let graph = follower.until(THREAD, linked(false)).await?;
    let issue = &graph.threads[0].issues[0];
    assert_eq!(
        (&*issue.display_key, &*issue.title),
        ("#7", "Synthetic issue")
    );
    assert_eq!(issue.url, url);
    let graph = follower.until(THREAD, linked(true)).await?;
    let state = graph.threads[0].issues[0].state.as_ref();
    let state = state.ok_or("the issue has no state")?;
    assert_eq!(state.category, IssueStateCategory::Open);

    // Another client does not have GitHub asked again.
    let asked = forge.counts()?.1;
    let mut other = Follower::open(&address).await?;
    other.until(THREAD, linked(true)).await?;
    assert_eq!(forge.counts()?.1, asked);
    Ok(())
}
